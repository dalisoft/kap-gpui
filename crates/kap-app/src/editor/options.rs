//! The bar under the video: size, frame rate, format, plugins and Convert.

use super::{
    dimensions::{Dimensions, PERCENTAGES, clamp_fps, max_fps, parse_number},
    keys::Keys,
    player::Player,
    share::Share,
    widgets::{self, Clear, icons},
};
use crate::{
    dialog,
    exports::{self, ExportId, ExportRequest, Target, save},
    state,
    ui::{
        catalog::Catalog,
        platform::{self, OpenApp},
        window::background,
    },
};
use gpui::{
    Animation, AnimationExt, AnyElement, Bounds, BoxShadow, Context, DispatchPhase, Entity,
    EventEmitter, FocusHandle, Focusable, Global, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Render, SharedString, Task, TextAlign, Window, anchored,
    canvas, deferred, div, point, prelude::*, px, rgb,
};
use gpui_component::{
    ActiveTheme, Sizable as _, h_flex,
    input::{Input, InputEvent, InputState},
    native_menu::NativeMenu,
};
use kap_core::{CancelToken, ConversionOptions, EditService, Format, VideoInfo};
use std::{collections::HashMap, path::PathBuf, time::Duration};

pub const HEIGHT: f32 = 48.;
/// Until another rate was chosen for a format.
const DEFAULT_FPS: u32 = 30;
const ESTIMATE_DELAY: Duration = Duration::from_millis(500);
const FPS_SAVE_DELAY: Duration = Duration::from_secs(1);
const SLIDER_WIDTH: Pixels = px(144.);
const THUMB: Pixels = px(16.);

/// Kap 3's names, which leave out the dot in "H.264".
fn format_label(format: Format) -> &'static str {
    match format {
        Format::Hevc => "MP4 (H265)",
        Format::Mp4 => "MP4 (H264)",
        format => format.label(),
    }
}

/// The last used format comes first, then Kap 3's order for new users.
fn format_order(last: Format) -> impl Iterator<Item = Format> {
    [
        Format::Hevc,
        Format::Gif,
        Format::Mp4,
        Format::Webm,
        Format::Av1,
        Format::Apng,
    ]
    .into_iter()
    .filter(move |format| *format != last)
    .fold(vec![last], |mut order, format| {
        order.push(format);
        order
    })
    .into_iter()
}

pub fn has_sound(format: Format) -> bool {
    !matches!(format, Format::Gif | Format::Apng)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Estimate {
    /// Not a GIF, or an edit plugin makes the size unpredictable.
    #[default]
    Hidden,
    Running,
    Ready(u64),
    Failed,
}

/// Everything the size of a GIF depends on.
#[derive(Clone, Debug, PartialEq)]
struct EstimateKey {
    options: ConversionOptions,
    loops: bool,
    lossy: bool,
}

/// Picked in one of the option bar's menus.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = kap_editor, no_json)]
pub enum Choose {
    Size(Dimensions),
    Format(Format),
    Edit(EditService),
    Share(Share),
    GetPlugins,
}

/// Where the last export was saved since Kap started. The next save dialog begins there.
struct LastFolder(PathBuf);
impl Global for LastFolder {}

pub enum OptionsEvent {
    /// The editor shows this export's progress.
    Converting(ExportId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Width,
    Height,
    Fps,
}

pub struct Options {
    file: PathBuf,
    title: SharedString,
    source: Dimensions,
    source_fps: f64,
    pub size: Dimensions,
    pub fps: u32,
    pub format: Format,
    pub share: Share,
    /// Picked by hand, so remembered values no longer apply.
    share_chosen: bool,
    edit: Option<EditService>,
    player: Entity<Player>,
    keys: Entity<Keys>,
    catalog: Entity<Catalog>,
    apps: HashMap<&'static str, Vec<OpenApp>>,
    width_input: Entity<InputState>,
    height_input: Entity<InputState>,
    fps_input: Entity<InputState>,
    /// The slider above the frame rate, open while its field has the focus.
    fps_popup: bool,
    slider: Bounds<Pixels>,
    sliding: bool,
    /// The slider was used, so its thumb has a ring.
    slider_focused: bool,
    /// The field with an invalid value, plus a count that restarts the animation.
    shake: Option<(Field, usize)>,
    shakes: usize,
    /// Where the focus goes from a field.
    editor_focus: FocusHandle,
    /// Set while a silent format mutes a video that had sound on.
    muted_by_format: bool,
    save_fps: Option<Task<()>>,
    pub estimate: Estimate,
    estimate_key: Option<EstimateKey>,
    estimate_cancel: CancelToken,
    estimate_task: Option<Task<()>>,
    asking: bool,
}

impl Drop for Options {
    fn drop(&mut self) {
        self.estimate_cancel.cancel();
    }
}

impl Options {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        file: PathBuf,
        title: SharedString,
        info: &VideoInfo,
        player: Entity<Player>,
        keys: Entity<Keys>,
        editor_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = Dimensions {
            width: info.width,
            height: info.height,
        };
        let size = source.default_export();
        let format = state::settings(cx).last_format;
        let fps = remembered_fps(format, info.fps, cx);
        let input = |value: u32, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()))
        };
        let width_input = input(size.width, window, cx);
        let height_input = input(size.height, window, cx);
        let fps_input = input(fps, window, cx);
        for input in [&width_input, &height_input, &fps_input] {
            cx.subscribe_in(input, window, Self::on_input).detach();
        }
        let catalog = Catalog::global(cx);
        cx.observe_in(&catalog, window, |this, _, _, cx| {
            this.drop_missing_plugins(cx);
            this.update_estimate(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&player, |this, _, cx| this.update_estimate(cx))
            .detach();
        cx.observe(&keys, |this, _, cx| this.update_estimate(cx))
            .detach();
        let settings = state::AppState::global(cx).settings.clone();
        cx.observe(&settings, |this, _, cx| this.update_estimate(cx))
            .detach();

        let mut options = Self {
            file,
            title,
            source,
            source_fps: info.fps,
            size,
            fps,
            format,
            share: Share::default(),
            share_chosen: false,
            edit: None,
            player,
            keys,
            catalog,
            apps: HashMap::new(),
            width_input,
            height_input,
            fps_input,
            fps_popup: false,
            slider: Bounds::default(),
            sliding: false,
            slider_focused: false,
            shake: None,
            shakes: 0,
            editor_focus,
            muted_by_format: false,
            save_fps: None,
            estimate: Estimate::Hidden,
            estimate_key: None,
            estimate_cancel: CancelToken::new(),
            estimate_task: None,
            asking: false,
        };
        options.share = options.remembered_share(cx);
        options.update_mute(cx);
        options.load_apps(window, cx);
        options.update_estimate(cx);
        options
    }

    fn on_input(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_fps = *input == self.fps_input;
        match event {
            InputEvent::Focus if is_fps => {
                self.fps_popup = true;
                self.slider_focused = false;
                cx.notify();
            }
            InputEvent::Blur if is_fps => {
                self.fps_popup = false;
                cx.notify();
            }
            _ => {}
        }
        if !matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
            return;
        }
        let value = parse_number(&input.read(cx).value());
        if is_fps {
            if value.is_none_or(|fps| clamp_fps(fps, self.source_fps) != fps) {
                self.start_shaking(Field::Fps);
            }
            self.set_fps(value.unwrap_or(self.fps), window, cx);
        } else {
            let (field, max, minimum) = if *input == self.width_input {
                (
                    Field::Width,
                    self.source.width,
                    self.source.with_width(1).width,
                )
            } else {
                (
                    Field::Height,
                    self.source.height,
                    self.source.with_height(1).height,
                )
            };
            if value.is_none_or(|value| !(minimum..=max).contains(&value)) {
                self.start_shaking(field);
            }
            let size = match value {
                None => self.size,
                // Leaving a field untouched must not change the other side through rounding.
                Some(value) if *input == self.width_input && value != self.size.width => {
                    self.source.with_width(value)
                }
                Some(value) if *input == self.height_input && value != self.size.height => {
                    self.source.with_height(value)
                }
                Some(_) => self.size,
            };
            self.set_size(size, window, cx);
        }
    }

    fn start_shaking(&mut self, field: Field) {
        self.shakes += 1;
        self.shake = Some((field, self.shakes));
    }

    /// Up and down change the number in a field, by ten with Shift. It counts once the field is
    /// left or confirmed.
    fn step_field(
        &mut self,
        field: Field,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = if event.keystroke.modifiers.shift {
            10
        } else {
            1
        };
        let (input, max) = match field {
            Field::Width => (&self.width_input, self.source.width),
            Field::Height => (&self.height_input, self.source.height),
            Field::Fps => return,
        };
        let Some(value) = parse_number(&input.read(cx).value()) else {
            return;
        };
        let value = match event.keystroke.key.as_str() {
            "up" => value.saturating_add(step).min(max),
            "down" => value.saturating_sub(step).max(1),
            _ => return,
        };
        input.update(cx, |input, cx| {
            input.set_value(value.to_string(), window, cx)
        });
        cx.stop_propagation();
    }

    pub fn fps_popup_is_open(&self) -> bool {
        self.fps_popup
    }

    pub fn set_size(&mut self, size: Dimensions, window: &mut Window, cx: &mut Context<Self>) {
        self.size = size;
        for (input, value) in [
            (&self.width_input, size.width),
            (&self.height_input, size.height),
        ] {
            input.update(cx, |input, cx| {
                input.set_value(value.to_string(), window, cx)
            });
        }
        self.update_estimate(cx);
        cx.notify();
    }

    pub fn set_fps(&mut self, fps: u32, window: &mut Window, cx: &mut Context<Self>) {
        let fps = clamp_fps(fps, self.source_fps);
        let changed = fps != self.fps;
        self.show_fps(fps, window, cx);
        if changed {
            let format = self.format;
            // Dragging the slider would otherwise write the settings file for every step.
            self.save_fps = Some(cx.spawn(async move |_, cx| {
                cx.background_executor().timer(FPS_SAVE_DELAY).await;
                cx.update(|cx| remember_fps(format, fps, cx));
            }));
        }
    }

    fn show_fps(&mut self, fps: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.fps = fps;
        self.fps_input
            .update(cx, |input, cx| input.set_value(fps.to_string(), window, cx));
        self.update_estimate(cx);
        cx.notify();
    }

    pub fn set_format(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_fps.take().is_some() {
            remember_fps(self.format, self.fps, cx);
        }
        // An app that opens one kind of file may not open another.
        let same_file = format.extension() == self.format.extension();
        self.format = format;
        self.share_chosen = self.share.is_available(format, self.catalog.read(cx))
            && (same_file || !matches!(self.share, Share::OpenWith(_)));
        if !self.share_chosen {
            self.share = self.remembered_share(cx);
        }
        self.update_mute(cx);
        let fps = remembered_fps(format, self.source_fps, cx);
        self.show_fps(fps, window, cx);
        self.load_apps(window, cx);
    }

    /// GIF and APNG have no sound, so the preview is silent too.
    fn update_mute(&mut self, cx: &mut Context<Self>) {
        let silent = !has_sound(self.format);
        if silent != self.muted_by_format {
            let is_muted = self.player.read(cx).is_muted();
            if silent && is_muted {
                return;
            }
            self.muted_by_format = silent;
            self.player
                .update(cx, |player, cx| player.set_muted(silent, cx));
        }
    }

    /// Never an app: as in Kap 3, opening the result in one is chosen for each export.
    fn remembered_share(&self, cx: &gpui::App) -> Share {
        let catalog = self.catalog.read(cx);
        state::settings(cx)
            .share_history
            .get(&self.format)
            .and_then(|id| Share::from_id(id))
            .into_iter()
            .filter(|share| !matches!(share, Share::OpenWith(_)))
            .find(|share| share.is_available(self.format, catalog))
            .unwrap_or_default()
    }

    fn drop_missing_plugins(&mut self, cx: &mut Context<Self>) {
        self.share = if !self.share_chosen {
            // The catalog loads after the editor opens.
            self.remembered_share(cx)
        } else if self.share.is_available(self.format, self.catalog.read(cx)) {
            self.share.clone()
        } else {
            Share::default()
        };
        if let Some(edit) = &self.edit
            && !self
                .catalog
                .read(cx)
                .edit_services()
                .any(|(plugin, service)| {
                    plugin.name == edit.plugin && service.title == edit.service
                })
        {
            self.edit = None;
        }
    }

    fn load_apps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let extension = self.format.extension();
        if cfg!(target_os = "macos") && !self.apps.contains_key(extension) {
            background(
                window,
                cx,
                move || platform::apps_for(extension),
                move |this, apps, _, cx| {
                    this.apps.insert(extension, apps);
                    cx.notify();
                },
            )
            .detach();
        }
    }

    pub fn conversion(&self, cx: &gpui::App) -> ConversionOptions {
        let player = self.player.read(cx);
        ConversionOptions {
            input: self.file.clone(),
            format: self.format,
            start: player.trim.start,
            end: player.trim.end,
            width: self.size.width,
            height: self.size.height,
            fps: self.fps,
            should_crop: !player.trim.is_full() || self.size != self.source,
            mute: player.is_muted(),
            edit_service: self.edit.clone(),
            keys: self.keys.read(cx).overlay(),
        }
    }

    fn update_estimate(&mut self, cx: &mut Context<Self>) {
        let options = self.conversion(cx);
        let settings = state::settings(cx).clone();
        let key =
            (self.format == Format::Gif && self.edit.is_none() && options.end > options.start)
                .then_some(EstimateKey {
                    options,
                    loops: settings.loop_exports,
                    lossy: settings.lossy_compression,
                });
        if key == self.estimate_key {
            return;
        }
        self.estimate_key = key.clone();
        self.estimate_cancel.cancel();
        self.estimate_task = None;
        self.estimate = Estimate::Hidden;
        cx.notify();
        let Some(key) = key else { return };
        self.estimate = Estimate::Running;
        let cancel = CancelToken::new();
        self.estimate_cancel = cancel.clone();
        self.estimate_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ESTIMATE_DELAY).await;
            let result = cx
                .background_spawn(async move {
                    kap_core::gif_estimate::estimate(&key.options, &settings, &cancel)
                })
                .await;
            // Dropping the task on a newer change keeps old results from arriving here.
            let _ = this.update(cx, |this, cx| {
                this.estimate = match result {
                    Ok(bytes) => Estimate::Ready(bytes),
                    Err(error) => {
                        log::debug!("GIF size estimate: {error}");
                        Estimate::Failed
                    }
                };
                cx.notify();
            });
        }));
    }

    fn convert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.share.target() {
            Some(target) => self.add_export(target, self.title.to_string(), cx),
            None => self.ask_and_convert(window, cx),
        }
    }

    fn ask_and_convert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let extension = self.format.extension();
        let last = cx.try_global::<LastFolder>().map(|last| last.0.clone());
        let kaptures = state::settings(cx).kaptures_dir.clone();
        let name = save::with_title(&self.title, extension);
        self.asking = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let dir = cx
                .background_spawn(async move {
                    last.filter(|dir| dir.is_dir()).unwrap_or_else(|| {
                        // The dialog falls back to another folder when this one is missing.
                        let _ = std::fs::create_dir_all(&kaptures);
                        kaptures
                    })
                })
                .await;
            let Ok(answer) = cx.update(|_, cx| cx.prompt_for_new_path(&dir, Some(&name))) else {
                return;
            };
            let answer = answer.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.asking = false;
                cx.notify();
                match answer {
                    Ok(Ok(Some(path))) => {
                        let path = save::with_extension(path, extension);
                        if let Some(folder) = path.parent() {
                            cx.set_global(LastFolder(folder.into()));
                        }
                        let title = path
                            .file_stem()
                            .map(|stem| stem.to_string_lossy().into_owned())
                            .unwrap_or_else(|| this.title.to_string());
                        this.add_export(Target::SaveToDisk(path), title, cx);
                    }
                    Ok(Err(error)) => {
                        dialog::error("Could not open the save dialog.", error.to_string(), cx)
                    }
                    Ok(Ok(None)) | Err(_) => {}
                }
            });
        })
        .detach();
    }

    fn add_export(&mut self, target: Target, title: String, cx: &mut Context<Self>) {
        if self.save_fps.take().is_some() {
            remember_fps(self.format, self.fps, cx);
        }
        let (format, share) = (self.format, self.share.id());
        state::update_settings(cx, |settings| {
            settings.last_format = format;
            settings.share_history.insert(format, share);
        });
        let id = exports::add(
            ExportRequest {
                title,
                options: self.conversion(cx),
                target,
            },
            cx,
        );
        if let Some(id) = id {
            cx.emit(OptionsEvent::Converting(id));
        }
    }

    pub fn choose(&mut self, choice: &Choose, window: &mut Window, cx: &mut Context<Self>) {
        match choice.clone() {
            Choose::Size(size) => self.set_size(size, window, cx),
            Choose::Format(format) => self.set_format(format, window, cx),
            Choose::Edit(edit) => self.set_edit(Some(edit), cx),
            Choose::Share(share) => {
                self.share = share;
                self.share_chosen = true;
                cx.notify();
            }
            Choose::GetPlugins => crate::preferences::open_plugins(cx),
        }
    }

    fn set_edit(&mut self, edit: Option<EditService>, cx: &mut Context<Self>) {
        self.edit = edit;
        self.update_estimate(cx);
        cx.notify();
    }

    fn size_menu(&self) -> NativeMenu {
        let options = PERCENTAGES.map(|percent| (percent, self.source.percent(percent)));
        let mut menu = NativeMenu::new();
        if options
            .iter()
            .all(|(_, size)| size.width != self.size.width)
        {
            menu = menu
                .menu_with_check("Custom", true, Box::new(Choose::Size(self.size)))
                .separator();
        }
        options.into_iter().fold(menu, |menu, (percent, size)| {
            let name = if percent == 100 {
                "Original".to_owned()
            } else {
                format!("{percent}%")
            };
            menu.menu_with_check(
                format!("{} x {} ({name})", size.width, size.height),
                size.width == self.size.width,
                Box::new(Choose::Size(size)),
            )
        })
    }

    fn format_menu(&self, cx: &gpui::App) -> NativeMenu {
        format_order(state::settings(cx).last_format).fold(NativeMenu::new(), |menu, format| {
            menu.menu_with_check(
                format_label(format),
                format == self.format,
                Box::new(Choose::Format(format)),
            )
        })
    }

    fn edit_services(&self, cx: &gpui::App) -> Vec<EditService> {
        self.catalog
            .read(cx)
            .edit_services()
            .map(|(plugin, service)| EditService {
                plugin: plugin.name.clone(),
                service: service.title.clone(),
            })
            .collect()
    }

    fn edit_menu(&self, cx: &gpui::App) -> NativeMenu {
        self.edit_services(cx)
            .into_iter()
            .fold(NativeMenu::new(), |menu, edit| {
                menu.menu_with_check(
                    edit.service.clone(),
                    self.edit.as_ref() == Some(&edit),
                    Box::new(Choose::Edit(edit)),
                )
            })
    }

    /// Plugins, then the built-in destinations. The last used one comes first.
    fn shares(&self, cx: &gpui::App) -> Vec<Share> {
        let mut shares: Vec<Share> = self
            .catalog
            .read(cx)
            .share_services(self.format)
            .map(|(plugin, service)| Share::Plugin {
                plugin: plugin.name.clone(),
                service: service.title.clone(),
            })
            .collect();
        shares.extend([Share::Copy, Share::SaveToDisk, Share::OpenWith(None)]);
        let last = state::settings(cx).share_history.get(&self.format);
        let last = last.and_then(|last| Share::from_id(last));
        shares.sort_by_key(|share| last.as_ref() != Some(share));
        shares
    }

    fn share_menu(&self, cx: &gpui::App) -> NativeMenu {
        let no_apps = Vec::new();
        let apps = self.apps.get(self.format.extension()).unwrap_or(&no_apps);
        let shares = self.shares(cx);
        let has_plugins = shares
            .iter()
            .any(|share| matches!(share, Share::Plugin { .. }));
        let mut menu = NativeMenu::new();
        for share in shares {
            if share == Share::OpenWith(None) && !apps.is_empty() {
                let mut submenu = NativeMenu::new();
                for (index, app) in apps.iter().enumerate() {
                    if index == 1 && apps[0].is_default {
                        submenu = submenu.separator();
                    }
                    let label = if app.is_default {
                        format!("{} (default)", app.name)
                    } else {
                        app.name.clone()
                    };
                    let share = Share::OpenWith(Some(app.clone()));
                    submenu = submenu.menu_with_check(
                        label,
                        share == self.share,
                        Box::new(Choose::Share(share)),
                    );
                }
                menu = menu.submenu("Open With…", submenu);
            } else {
                menu = menu.menu_with_check(
                    share.label(),
                    share == self.share,
                    Box::new(Choose::Share(share)),
                );
            }
        }
        if !has_plugins {
            menu = menu
                .separator()
                .menu("Get Plugins…", Box::new(Choose::GetPlugins));
        }
        menu
    }

    /// A select whose menu is built when it opens.
    fn select(
        &self,
        id: &'static str,
        width: f32,
        label: SharedString,
        clear: Option<Clear>,
        menu: fn(&Self, &gpui::App) -> NativeMenu,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        widgets::select(id, width, label, clear, move |position, window, cx| {
            if let Ok(menu) = this.read_with(cx, menu) {
                menu.show(position, window, cx);
            }
        })
    }

    fn field(&self, field: Field, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (input, width, padding, name) = match field {
            Field::Width => (&self.width_input, 48., 4., "Width"),
            Field::Height => (&self.height_input, 48., 4., "Height"),
            Field::Fps => (&self.fps_input, 32., 0., "FPS"),
        };
        let element = widgets::control(div().id(name))
            .relative()
            .flex()
            .items_center()
            .w(px(width))
            .map(|element| match field {
                Field::Width => element.rounded_l(px(4.)),
                Field::Height => element.rounded_r(px(4.)).ml(px(1.)).mr(px(8.)),
                Field::Fps => element.rounded(px(4.)),
            })
            .map(|element| {
                if input.read(cx).focus_handle(cx).is_focused(window) {
                    element.bg(widgets::white(0.2))
                } else {
                    element.hover(|style| style.bg(widgets::white(0.2)))
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(move |this, event, window, cx| {
                this.step_field(field, event, window, cx);
            }))
            .child(
                Input::new(input)
                    .small()
                    .appearance(false)
                    .aria_label(name)
                    .px(px(padding))
                    .text_align(TextAlign::Center)
                    .text_size(px(12.))
                    .text_color(gpui::white()),
            );
        match self.shake {
            Some((shaking, count)) if shaking == field => element
                .with_animation(
                    ("shake", count),
                    Animation::new(Duration::from_millis(820)),
                    move |element, time| element.left(px(shake_offset(field, time))),
                )
                .into_any_element(),
            _ => element.into_any_element(),
        }
    }

    fn slide_to(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        let (min, max) = self.fps_range();
        let fps = slider_value(x - self.slider.left(), min, max);
        self.set_fps(fps, window, cx);
    }

    fn fps_range(&self) -> (u32, u32) {
        let max = max_fps(self.source_fps);
        (super::dimensions::MIN_FPS.min(max), max)
    }

    fn close_fps_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The field commits its number when it loses the focus.
        window.focus(&self.editor_focus, cx);
        self.fps_popup = false;
        cx.notify();
    }

    /// Follows the pointer outside of the slider too, until the button is released.
    fn slide_tracker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, sliding) = (cx.entity(), self.sliding);
        let measured = view.clone();
        canvas(
            move |bounds, _, cx| measured.update(cx, |this, _| this.slider = bounds),
            move |_, _, window, _| {
                if !sliding {
                    return;
                }
                let moved = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        moved.update(cx, |this, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                this.slide_to(event.position.x, window, cx);
                            } else {
                                this.sliding = false;
                                cx.notify();
                            }
                        });
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        view.update(cx, |this, cx| {
                            this.sliding = false;
                            cx.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// The slider in its bubble above the field.
    fn fps_bubble(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        // Kap 3's `--slider-*` variables.
        let (bubble, track, thumb, ring) = if cx.theme().is_dark() {
            (
                rgb(widgets::BACKGROUND).into(),
                widgets::white(0.1),
                rgb(widgets::STORM),
                rgb(0xffffff),
            )
        } else {
            (
                widgets::white(0.85),
                gpui::white(),
                rgb(0xffffff),
                rgb(0x007aff),
            )
        };
        let (min, max) = self.fps_range();
        let fraction = (self.fps - min) as f32 / (max - min).max(1) as f32;
        let shadow = |y: f32, blur: f32| {
            vec![BoxShadow::new(px(0.), px(y), widgets::black(0.4)).blur_radius(px(blur))]
        };
        div()
            .id("fps-popup")
            .absolute()
            .bottom(px(40.))
            // Wider than the field, which it is centered on. A range input has a margin of 2.
            .left(px(16. - 106.))
            .w(px(212.))
            .h(px(48.))
            .rounded(px(2.))
            .bg(bubble)
            .shadow(shadow(8., 16.))
            .occlude()
            .child(
                div()
                    .absolute()
                    .top(px(48.))
                    .left(px(94.))
                    .child(widgets::icon(icons::TOOLTIP, 24., bubble)),
            )
            .child(
                div()
                    .id("fps-slider")
                    .absolute()
                    .left(px(34.))
                    .top(px(16.))
                    .w(SLIDER_WIDTH)
                    .h(THUMB)
                    .child(self.slide_tracker(cx))
                    .child(
                        div()
                            .absolute()
                            .top(px(6.))
                            .w_full()
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(track)
                            .shadow(shadow(0., 1.)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left((SLIDER_WIDTH - THUMB) * fraction)
                            .size(THUMB)
                            .rounded_full()
                            .bg(thumb)
                            .shadow(shadow(1., 2.))
                            .when(self.slider_focused, |thumb| {
                                thumb.border_1().border_color(ring)
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.sliding = true;
                            this.slider_focused = true;
                            this.slide_to(event.position.x, window, cx);
                            cx.stop_propagation();
                        }),
                    ),
            )
    }

    fn fps(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let field = self.field(Field::Fps, window, cx);
        div()
            .relative()
            .w(px(32.))
            .h(px(24.))
            .flex_shrink_0()
            .map(|element| {
                if !self.fps_popup {
                    return element.child(field);
                }
                // Clicks anywhere else only close the slider.
                let overlay = div()
                    .id("fps-overlay")
                    .w(window.viewport_size().width)
                    .h(window.viewport_size().height)
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.close_fps_popup(window, cx)),
                    );
                element
                    .child(
                        deferred(anchored().position(point(px(0.), px(0.))).child(overlay))
                            .with_priority(1),
                    )
                    .child(
                        deferred(
                            div()
                                .absolute()
                                .size_full()
                                .child(div().occlude().child(field))
                                .child(self.fps_bubble(cx)),
                        )
                        .with_priority(2),
                    )
            })
    }

    /// Adds an edit plugin, or chooses, configures and removes it.
    fn edit_controls(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(edit) = &self.edit else {
            let first = self.edit_services(cx).into_iter().next();
            return first
                .map(|first| {
                    widgets::button("add-edit")
                        .px(px(8.))
                        .mr(px(8.))
                        .child("+")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_edit(Some(first.clone()), cx);
                        }))
                        .into_any_element()
                })
                .into_iter()
                .collect();
        };
        let has_config = self
            .catalog
            .read(cx)
            .edit_services()
            .any(|(plugin, service)| {
                plugin.name == edit.plugin
                    && service.title == edit.service
                    && !service.config.is_empty()
            });
        let mut controls = Vec::new();
        if has_config {
            controls.push(
                widgets::button("configure-edit")
                    .px(px(8.))
                    .mr(px(8.))
                    .child(widgets::icon(icons::GEAR, 12., gpui::white()))
                    .on_click(|_, _, cx| crate::preferences::open_plugins(cx))
                    .into_any_element(),
            );
        }
        let this = cx.weak_entity();
        let clear = Clear {
            hover: if cx.theme().is_dark() {
                0xdddddd
            } else {
                0x606060
            },
            on_click: Box::new(move |_, cx| {
                let _ = this.update(cx, |this, cx| this.set_edit(None, cx));
            }),
        };
        let label = edit.service.clone();
        controls.push(
            div()
                .mr(px(8.))
                .child(self.select("edit", 128., label.into(), Some(clear), Self::edit_menu, cx))
                .into_any_element(),
        );
        controls
    }
}

fn remembered_fps(format: Format, source_fps: f64, cx: &gpui::App) -> u32 {
    let remembered = state::settings(cx).fps_history.get(&format).copied();
    clamp_fps(remembered.unwrap_or(DEFAULT_FPS), source_fps)
}

fn remember_fps(format: Format, fps: u32, cx: &mut gpui::App) {
    state::update_settings(cx, |settings| {
        settings.fps_history.insert(format, fps);
    });
}

/// What a click or drag at `x` in the slider means. The thumb's middle follows the pointer.
fn slider_value(x: Pixels, min: u32, max: u32) -> u32 {
    let fraction = ((x - THUMB / 2.) / (SLIDER_WIDTH - THUMB)).clamp(0., 1.);
    min + (fraction * (max - min) as f32).round() as u32
}

/// Kap 3's `shake` animations. The sides of the size fields that touch stay in place.
fn shake_offset(field: Field, time: f32) -> f32 {
    let steps: [f32; 11] = match field {
        Field::Width => [0., -1., 0., -4., 0., -4., 0., -4., 0., -1., 0.],
        Field::Height => [0., 1., 0., 4., 0., 4., 0., 4., 0., 1., 0.],
        Field::Fps => [0., -1., 2., -4., 4., -4., 4., -4., 2., -1., 0.],
    };
    let position = time.clamp(0., 1.) * 10.;
    let index = (position as usize).min(9);
    steps[index] + (steps[index + 1] - steps[index]) * (position - index as f32)
}

impl EventEmitter<OptionsEvent> for Options {}

impl Render for Options {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = |text: &'static str| div().mr(px(8.)).child(text);
        h_flex()
            .h(px(HEIGHT))
            .flex_shrink_0()
            .w_full()
            .px(px(16.))
            .justify_between()
            .bg(rgb(widgets::BACKGROUND))
            .text_size(px(12.))
            .line_height(px(14.))
            .text_color(gpui::white())
            .when(widgets::draws_title_bar(), |bar| {
                bar.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            })
            .child(
                h_flex()
                    .child(label("Size"))
                    .child(self.field(Field::Width, window, cx))
                    .child(self.field(Field::Height, window, cx))
                    .child(div().mr(px(8.)).child(self.select(
                        "percent",
                        68.,
                        format!("{}%", self.source.percent_of(self.size)).into(),
                        None,
                        |this, _| this.size_menu(),
                        cx,
                    )))
                    .child(label("FPS"))
                    .child(self.fps(window, cx)),
            )
            .child(
                h_flex()
                    .children(self.edit_controls(cx))
                    .child(div().mr(px(8.)).child(self.select(
                        "format",
                        112.,
                        format_label(self.format).into(),
                        None,
                        Self::format_menu,
                        cx,
                    )))
                    .child(div().mr(px(8.)).child(self.select(
                        "share",
                        128.,
                        self.share.label(),
                        None,
                        Self::share_menu,
                        cx,
                    )))
                    .child(
                        widgets::button("convert")
                            .w(px(72.))
                            .child("Convert")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.asking {
                                    this.convert(window, cx);
                                }
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_format_comes_first() {
        let order: Vec<_> = format_order(Format::Gif).collect();
        assert_eq!(order[..3], [Format::Gif, Format::Hevc, Format::Mp4]);
        assert_eq!(order.len(), Format::ALL.len());
    }

    #[test]
    fn slider_reaches_both_ends() {
        assert_eq!(slider_value(px(-20.), 5, 30), 5);
        assert_eq!(slider_value(px(8.), 5, 30), 5);
        assert_eq!(slider_value(px(136.), 5, 30), 30);
        assert_eq!(slider_value(px(500.), 5, 30), 30);
        assert_eq!(slider_value(px(50.), 3, 3), 3);
    }

    #[test]
    fn shaking_ends_where_it_began() {
        for field in [Field::Width, Field::Height, Field::Fps] {
            assert_eq!(shake_offset(field, 0.), 0.);
            assert_eq!(shake_offset(field, 1.), 0.);
        }
        assert_eq!(shake_offset(Field::Width, 0.3), -4.);
    }
}
