//! The bar under the video: size, frame rate, format, plugins and Convert.

use super::{
    dimensions::{Dimensions, PERCENTAGES, clamp_fps, max_fps, parse_number},
    player::Player,
    share::Share,
};
use crate::{
    exports::{self, ExportRequest, Target, save},
    state,
    ui::{
        catalog::Catalog,
        platform::{self, OpenApp},
        window::background,
    },
};
use gpui::{Context, Entity, Render, SharedString, Task, Window, div, prelude::*, px};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    notification::Notification,
    slider::{Slider, SliderEvent, SliderState},
};
use kap_core::{CancelToken, ConversionOptions, EditService, Format, VideoInfo};
use std::{collections::HashMap, path::PathBuf, time::Duration};

pub const HEIGHT: f32 = 48.;
const ESTIMATE_DELAY: Duration = Duration::from_millis(500);
const FPS_SAVE_DELAY: Duration = Duration::from_secs(1);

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
    catalog: Entity<Catalog>,
    apps: HashMap<&'static str, Vec<OpenApp>>,
    width_input: Entity<InputState>,
    height_input: Entity<InputState>,
    fps_input: Entity<InputState>,
    fps_slider: Entity<SliderState>,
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
    pub fn new(
        file: PathBuf,
        title: SharedString,
        info: &VideoInfo,
        player: Entity<Player>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = Dimensions {
            width: info.width,
            height: info.height,
        };
        let format = state::settings(cx).last_format;
        let fps = remembered_fps(format, info.fps, cx);
        let input = |value: u32, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()))
        };
        let width_input = input(source.width, window, cx);
        let height_input = input(source.height, window, cx);
        let fps_input = input(fps, window, cx);
        let max = max_fps(info.fps);
        let fps_slider = cx.new(|_| {
            SliderState::new()
                .min(super::dimensions::MIN_FPS.min(max) as f32)
                .max(max as f32)
                .step(1.)
                .default_value(fps as f32)
        });
        for input in [&width_input, &height_input, &fps_input] {
            cx.subscribe_in(input, window, Self::on_input).detach();
        }
        cx.subscribe_in(&fps_slider, window, |this, _, event, window, cx| {
            let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
            this.set_fps(value.start().round() as u32, window, cx);
        })
        .detach();
        let catalog = Catalog::global(cx);
        cx.observe_in(&catalog, window, |this, _, _, cx| {
            this.drop_missing_plugins(cx);
            this.update_estimate(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&player, |this, _, cx| this.update_estimate(cx))
            .detach();
        let settings = state::AppState::global(cx).settings.clone();
        cx.observe(&settings, |this, _, cx| this.update_estimate(cx))
            .detach();

        let mut options = Self {
            file,
            title,
            source,
            source_fps: info.fps,
            size: source,
            fps,
            format,
            share: Share::default(),
            share_chosen: false,
            edit: None,
            player,
            catalog,
            apps: HashMap::new(),
            width_input,
            height_input,
            fps_input,
            fps_slider,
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
        if !matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
            return;
        }
        let value = parse_number(&input.read(cx).value());
        if *input == self.fps_input {
            self.set_fps(value.unwrap_or(self.fps), window, cx);
        } else {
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
        self.fps_slider.update(cx, |slider, cx| {
            if slider.value().start() != fps as f32 {
                slider.set_value(fps as f32, window, cx);
            }
        });
        self.update_estimate(cx);
        cx.notify();
    }

    pub fn set_format(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_fps.take().is_some() {
            remember_fps(self.format, self.fps, cx);
        }
        self.format = format;
        self.share_chosen = false;
        self.share = self.remembered_share(cx);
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

    fn remembered_share(&self, cx: &gpui::App) -> Share {
        let catalog = self.catalog.read(cx);
        state::settings(cx)
            .share_history
            .get(&self.format)
            .and_then(|id| Share::from_id(id))
            .into_iter()
            .chain([self.share.clone()])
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
        let dir = state::settings(cx).kaptures_dir.clone();
        let name = save::candidate(&self.title, extension, 0);
        self.asking = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let made = dir.clone();
            let _ = cx
                .background_spawn(async move { std::fs::create_dir_all(made) })
                .await;
            let Ok(answer) = cx.update(|_, cx| cx.prompt_for_new_path(&dir, Some(&name))) else {
                return;
            };
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.asking = false;
                cx.notify();
                match answer {
                    Ok(Ok(Some(path))) => {
                        let path = save::with_extension(path, extension);
                        let title = path
                            .file_stem()
                            .map(|stem| stem.to_string_lossy().into_owned())
                            .unwrap_or_else(|| this.title.to_string());
                        this.add_export(Target::SaveAs(path), title, cx);
                    }
                    Ok(Err(error)) => window.push_notification(
                        Notification::error(format!("Could not open the save dialog: {error}")),
                        cx,
                    ),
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
        exports::add(
            ExportRequest {
                title,
                options: self.conversion(cx),
                target,
            },
            cx,
        );
        exports::open(cx);
    }

    fn size_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (this, source, size) = (cx.weak_entity(), self.source, self.size);
        Button::new("percent")
            .small()
            .label(format!("{}%", source.percent_of(size)))
            .tooltip("Scale")
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                PERCENTAGES.into_iter().fold(menu, |menu, percent| {
                    let option = source.percent(percent);
                    let name = if percent == 100 {
                        "Original".to_owned()
                    } else {
                        format!("{percent}%")
                    };
                    let this = this.clone();
                    menu.item(
                        PopupMenuItem::new(format!(
                            "{} × {} ({name})",
                            option.width, option.height
                        ))
                        .checked(option == size)
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.set_size(option, window, cx));
                        }),
                    )
                })
            })
    }

    fn format_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (this, current) = (cx.weak_entity(), self.format);
        Button::new("format")
            .small()
            .label(current.label())
            .tooltip("Format")
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                Format::ALL.into_iter().fold(menu, |menu, format| {
                    let this = this.clone();
                    menu.item(
                        PopupMenuItem::new(format.label())
                            .checked(format == current)
                            .on_click(move |_, window, cx| {
                                let _ =
                                    this.update(cx, |this, cx| this.set_format(format, window, cx));
                            }),
                    )
                })
            })
    }

    fn edit_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let services: Vec<EditService> = self
            .catalog
            .read(cx)
            .edit_services()
            .map(|(plugin, service)| EditService {
                plugin: plugin.name.clone(),
                service: service.title.clone(),
            })
            .collect();
        if services.is_empty() {
            return None;
        }
        let (this, current) = (cx.weak_entity(), self.edit.clone());
        let label = current
            .as_ref()
            .map_or("No Edit".to_owned(), |edit| edit.service.clone());
        Some(
            Button::new("edit")
                .small()
                .label(label)
                .tooltip("Edit plugin")
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    let choices = std::iter::once(None).chain(services.iter().cloned().map(Some));
                    choices.fold(menu, |menu, choice| {
                        let this = this.clone();
                        let label = choice
                            .as_ref()
                            .map_or("None".to_owned(), |edit| edit.service.clone());
                        menu.item(
                            PopupMenuItem::new(label)
                                .checked(choice == current)
                                .on_click(move |_, _, cx| {
                                    let _ = this.update(cx, |this, cx| {
                                        this.edit = choice.clone();
                                        this.update_estimate(cx);
                                        cx.notify();
                                    });
                                }),
                        )
                    })
                }),
        )
    }

    fn share_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut groups = vec![vec![Share::SaveToDisk, Share::SaveAs, Share::Copy]];
        let apps = self.apps.get(self.format.extension());
        groups.push(match apps {
            Some(apps) if !apps.is_empty() => apps
                .iter()
                .map(|app| Share::OpenWith(Some(app.clone())))
                .collect(),
            _ => vec![Share::OpenWith(None)],
        });
        groups.push(
            self.catalog
                .read(cx)
                .share_services(self.format)
                .map(|(plugin, service)| Share::Plugin {
                    plugin: plugin.name.clone(),
                    service: service.title.clone(),
                })
                .collect(),
        );
        let has_plugins = groups.last().is_some_and(|group| !group.is_empty());
        let (this, current) = (cx.weak_entity(), self.share.clone());
        Button::new("share")
            .small()
            .label(self.share.label())
            .tooltip("Destination")
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (index, group) in groups.iter().filter(|g| !g.is_empty()).enumerate() {
                    if index > 0 {
                        menu = menu.separator();
                    }
                    for share in group {
                        let (this, share) = (this.clone(), share.clone());
                        let label = match &share {
                            Share::OpenWith(Some(app)) if app.is_default => {
                                format!("{} (default)", app.name).into()
                            }
                            share => share.label(),
                        };
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .checked(share == current)
                                .on_click(move |_, _, cx| {
                                    let _ = this.update(cx, |this, cx| {
                                        this.share = share.clone();
                                        this.share_chosen = true;
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                }
                if !has_plugins {
                    menu = menu.separator().item(
                        PopupMenuItem::new("Get Plugins…")
                            .on_click(|_, _, cx| crate::preferences::open_plugins(cx)),
                    );
                }
                menu
            })
    }
}

fn remembered_fps(format: Format, source_fps: f64, cx: &gpui::App) -> u32 {
    let remembered = state::settings(cx).fps_history.get(&format).copied();
    clamp_fps(remembered.unwrap_or(60), source_fps)
}

fn remember_fps(format: Format, fps: u32, cx: &mut gpui::App) {
    state::update_settings(cx, |settings| {
        settings.fps_history.insert(format, fps);
    });
}

impl Render for Options {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = |text: &'static str| div().text_xs().child(text);
        h_flex()
            .h(px(HEIGHT))
            .flex_shrink_0()
            .w_full()
            .px_3()
            .gap_3()
            .justify_between()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_1p5()
                    .child(label("Size"))
                    .child(
                        div()
                            .w(px(58.))
                            .child(Input::new(&self.width_input).small().aria_label("Width")),
                    )
                    .child(
                        div()
                            .w(px(58.))
                            .child(Input::new(&self.height_input).small().aria_label("Height")),
                    )
                    .child(self.size_menu(cx))
                    .child(div().w_1())
                    .child(label("FPS"))
                    .child(
                        div()
                            .w(px(72.))
                            .px_1()
                            .child(Slider::new(&self.fps_slider).accessibility_label("FPS")),
                    )
                    .child(
                        div()
                            .w(px(44.))
                            .child(Input::new(&self.fps_input).small().aria_label("FPS")),
                    ),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .children(self.edit_menu(cx))
                    .child(self.format_menu(cx))
                    .child(self.share_menu(cx))
                    .child(
                        Button::new("convert")
                            .small()
                            .primary()
                            .label("Convert")
                            .disabled(self.asking)
                            .on_click(cx.listener(|this, _, window, cx| this.convert(window, cx))),
                    ),
            )
    }
}
