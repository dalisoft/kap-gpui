//! The editor window: video, play bar and options.

use super::{
    conversion::{self, Conversion, ConversionEvent},
    dimensions::Dimensions,
    flags, is_new_recording,
    keys::Keys,
    options::{Estimate, Options, OptionsEvent, has_sound},
    player::{Player, Preview},
    resize::resize,
    timeline::Trim,
    widgets::{self, TITLE_HEIGHT, black, icons, shadowed_icon, shadowed_text, white},
};
use crate::{
    dialog,
    exports::{self, ExportId, save, view::copy_file},
    ui::{format, frame::Source},
};
use gpui::{
    Animation, AnimationExt, AnyElement, Bounds, BoxShadow, ClickEvent, Context, DispatchPhase,
    Entity, EntityId, FocusHandle, Focusable, Global, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point, Render, ScrollEvent,
    SharedString, Size, Task, Window, canvas, div, img, linear_color_stop, linear_gradient,
    prelude::*, px, relative, rgb,
};
use gpui_component::{
    ActiveTheme, Icon, IconName, Sizable, StyledExt, WindowExt, h_flex, native_menu::NativeMenu,
    v_flex,
};
use kap_core::{VideoInfo, keys::Caption};
use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};

/// How long the title bar and the controls take to slide in or out.
const REVEAL: f32 = 0.12;
/// Fading to and from the conversion view.
const FADE_OUT: Duration = Duration::from_millis(400);
const FADE_IN: Duration = Duration::from_millis(1400);
const CONTROLS_HEIGHT: f32 = 64.;
/// `text-shadow: 1px 1px rgba(0, 0, 0, .1)`
const TIME_SHADOW: &[(f32, f32, f32)] = &[(1., 1., 0.1)];
/// `text-shadow: 0 1px 2px #000`, whose blur is made of several copies.
const ESTIMATE_SHADOW: &[(f32, f32, f32)] = &[
    (0., 1., 0.35),
    (-1., 1., 0.2),
    (1., 1., 0.2),
    (0., 2., 0.25),
    (0., 0., 0.25),
];
const HANDLE_REACH: Pixels = px(8.);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Scrub {
        was_playing: bool,
    },
    Start {
        was_playing: bool,
    },
    End {
        was_playing: bool,
    },
    /// The caption with the keys. `grip` is where it was grabbed.
    Keys {
        was_playing: bool,
        grip: Point<Pixels>,
    },
}

/// Picked in the video's menu.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = kap_video, no_json)]
enum Choose {
    Snapshot,
    SaveOriginal,
    CopyOriginal,
    ShowKeys,
    ResetKeys,
}

/// How far the title bar and controls are in, from 0 to 1.
#[derive(Clone, Copy)]
struct Reveal {
    shown: bool,
    from: f32,
    since: Instant,
}

impl Reveal {
    fn at(&self, now: Instant) -> f32 {
        let time = now.saturating_duration_since(self.since).as_secs_f32() / REVEAL;
        let to = f32::from(u8::from(self.shown));
        self.from + (to - self.from) * widgets::ease(time)
    }
}

/// The window shows either the editor or an export's progress and fades between them.
enum Showing {
    Editor,
    Conversion(Entity<Conversion>),
}

pub struct Editor {
    file: PathBuf,
    title: SharedString,
    pub player: Entity<Player>,
    preview: Entity<Preview>,
    pub options: Entity<Options>,
    pub keys: Entity<Keys>,
    focus: FocusHandle,
    bar: Bounds<Pixels>,
    drag: Option<Drag>,
    hover: Option<Pixels>,
    /// The pointer is over the video or something on top of it, which shows the controls.
    pub(super) mouse_over: bool,
    reveal: Reveal,
    video: Dimensions,
    showing: Showing,
    /// What comes after fading out.
    next: Option<Showing>,
    /// Counts the fades, so each one is a new animation.
    fades: usize,
    /// The editor's size while the smaller conversion view is shown.
    editor_size: Option<Size<Pixels>>,
    /// Playback stopped only because the window lost focus.
    paused_by_blur: bool,
    /// A question about closing the window is open.
    closing: bool,
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Time under the pointer, or `None` before the bar was laid out.
fn time_at(trim: &Trim, bar: Bounds<Pixels>, x: Pixels) -> Option<f64> {
    (bar.size.width > px(0.)).then(|| trim.time_at((x - bar.left()) / bar.size.width))
}

fn handle_at(trim: &Trim, bar: Bounds<Pixels>, x: Pixels, was_playing: bool) -> Drag {
    let distance = |time| (bar.left() + bar.size.width * trim.fraction(time) - x).abs();
    let (start, end) = (distance(trim.start), distance(trim.end));
    // When both are in reach, prefer the one that can still move that way.
    if start <= HANDLE_REACH && (start < end || (start == end && trim.start > 0.)) {
        Drag::Start { was_playing }
    } else if end <= HANDLE_REACH {
        Drag::End { was_playing }
    } else {
        Drag::Scrub { was_playing }
    }
}

impl Editor {
    pub fn new(
        file: PathBuf,
        title: SharedString,
        info: VideoInfo,
        source: Source,
        captions: Vec<Caption>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let player = cx.new(|cx| Player::new(source.clone(), &info, window, cx));
        let preview = cx.new(|cx| Preview::new(source, &info, window, cx));
        let video = Dimensions {
            width: info.width,
            height: info.height,
        };
        let keys = cx.new(|cx| Keys::new(captions, video, window, cx));
        let focus = cx.focus_handle();
        let options = cx.new(|cx| {
            Options::new(
                file.clone(),
                title.clone(),
                &info,
                player.clone(),
                keys.clone(),
                focus.clone(),
                window,
                cx,
            )
        });
        cx.observe(&player, |_, _, cx| cx.notify()).detach();
        cx.observe(&preview, |_, _, cx| cx.notify()).detach();
        cx.observe(&options, |_, _, cx| cx.notify()).detach();
        cx.observe(&keys, |_, _, cx| cx.notify()).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.activation_changed(window.is_window_active(), cx)
        })
        .detach();
        cx.subscribe_in(&options, window, |this, _, event, window, cx| {
            let OptionsEvent::Converting(id) = event;
            this.show_conversion(*id, window, cx);
        })
        .detach();
        #[cfg(target_os = "macos")]
        window.set_native_titlebar_visibility(false);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        // On macOS, a dot in the close button.
        window.set_window_edited(is_new_recording(&file, cx));
        let id = cx.entity_id();
        cx.on_release(move |_, cx| {
            cx.default_global::<Asking>().0.remove(&id);
        })
        .detach();
        window.focus(&focus, cx);
        player.update(cx, |player, cx| player.request_still(window, cx));
        Self {
            file,
            title,
            player,
            preview,
            options,
            keys,
            focus,
            bar: Bounds::default(),
            drag: None,
            hover: None,
            mouse_over: false,
            reveal: Reveal {
                shown: false,
                from: 0.,
                since: Instant::now(),
            },
            video,
            showing: Showing::Editor,
            next: None,
            fades: 0,
            editor_size: None,
            // Starts playing as soon as the window becomes active.
            paused_by_blur: true,
            closing: false,
        }
    }

    fn is_editing(&self) -> bool {
        self.next.is_none() && matches!(self.showing, Showing::Editor)
    }

    /// Tells once that the export goes on without the window, and asks before a new recording is
    /// discarded. Closes the window itself after the answers.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closing {
            is_asking(cx);
            return false;
        }
        let exporting = matches!(&self.showing, Showing::Conversion(conversion)
            if conversion.read(cx).in_progress());
        let tell = exporting && !flags::is_set(flags::BACKGROUND_CONVERSION, cx);
        let ask = is_new_recording(&self.file, cx);
        if !tell && !ask {
            return true;
        }
        self.close(tell, ask, window, cx).detach();
        false
    }

    /// Asks before a new recording is discarded because Kap quits. `None` for other videos.
    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Task<bool>> {
        if !is_new_recording(&self.file, cx) {
            return None;
        }
        // Either way, the question belongs to a window that can be seen.
        window.activate_window();
        cx.activate(true);
        Some(if self.closing {
            Task::ready(false)
        } else {
            self.close(false, true, window, cx)
        })
    }

    fn set_closing(&mut self, closing: bool, cx: &mut Context<Self>) {
        self.closing = closing;
        let id = cx.entity_id();
        let asking = &mut cx.default_global::<Asking>().0;
        if closing {
            asking.insert(id);
        } else {
            asking.remove(&id);
        }
    }

    /// Closes the window after the answers. Returns whether it did.
    fn close(
        &mut self,
        tell: bool,
        ask: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        self.set_closing(true, cx);
        cx.spawn_in(window, async move |this, cx| {
            let answers = async {
                if tell {
                    let answer = cx.update(|_, cx| {
                        flags::set(flags::BACKGROUND_CONVERSION, cx);
                        dialog::ask(
                            "Your export will continue in the background.",
                            "You can access it through the Export History window.",
                            &["OK"],
                            cx,
                        )
                    })?;
                    answer.await;
                }
                if ask {
                    let answer = cx.update(|_, cx| {
                        dialog::ask(
                            "Are you sure that you want to discard this recording?",
                            "You will no longer be able to edit and export the original recording.",
                            &["Cancel", "Discard"],
                            cx,
                        )
                    })?;
                    if answer.await != Some(1) {
                        return this.update(cx, |this, cx| {
                            this.set_closing(false, cx);
                            false
                        });
                    }
                }
                cx.update(|window, _| {
                    window.remove_window();
                    true
                })
            };
            // It fails when the window is already gone.
            answers.await.unwrap_or(true)
        })
    }

    pub(super) fn show_conversion(
        &mut self,
        id: ExportId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(manager) = exports::manager(cx) else {
            return;
        };
        self.paused_by_blur = false;
        self.player.update(cx, |player, cx| player.pause(cx));
        let source = self.player.read(cx).source.clone();
        let video = self.video;
        let conversion = cx.new(|cx| Conversion::new(id, manager, source, video, window, cx));
        cx.subscribe_in(&conversion, window, |this, _, event, window, cx| {
            let ConversionEvent::Back = event;
            this.fade_to(Showing::Editor, window, cx);
        })
        .detach();
        self.fade_to(Showing::Conversion(conversion), window, cx);
    }

    fn fade_to(&mut self, next: Showing, window: &mut Window, cx: &mut Context<Self>) {
        if self.next.replace(next).is_some() {
            return;
        }
        self.fades += 1;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(FADE_OUT).await;
            let _ = this.update_in(cx, |this, window, cx| this.faded_out(window, cx));
        })
        .detach();
    }

    fn faded_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.next.take() else {
            return;
        };
        self.fades += 1;
        self.showing = next;
        match &self.showing {
            Showing::Conversion(conversion) => {
                window.focus(&conversion.focus_handle(cx), cx);
                // A full screen window can't change its size.
                if !window.is_fullscreen() {
                    self.editor_size = Some(window.viewport_size());
                    let size = gpui::size(px(conversion::WIDTH), px(conversion::HEIGHT));
                    resize(size, false, window, cx);
                }
            }
            Showing::Editor => {
                window.focus(&self.focus, cx);
                if let Some(size) = self.editor_size.take() {
                    resize(size, true, window, cx);
                }
                if window.is_window_active() {
                    self.player.update(cx, |player, cx| player.play(cx));
                } else {
                    self.paused_by_blur = true;
                }
            }
        }
        cx.notify();
    }

    fn activation_changed(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            if std::mem::take(&mut self.paused_by_blur) {
                self.player.update(cx, |player, cx| player.play(cx));
            }
        } else if self.player.read(cx).is_playing() {
            self.paused_by_blur = true;
            self.player.update(cx, |player, cx| player.pause(cx));
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.paused_by_blur = false;
        self.player.update(cx, |player, cx| player.toggle(cx));
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing() {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.secondary(cx) && !modifiers.shift && keystroke.key == "s" {
            self.save_original(window, cx);
            cx.stop_propagation();
            return;
        }
        let typing = window.focused_input(cx).is_some();
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        if typing {
            if keystroke.key == "escape" {
                window.focus(&self.focus, cx);
                cx.stop_propagation();
            }
            return;
        }
        let step = if modifiers.shift { 10. } else { 1. };
        match keystroke.key.as_str() {
            // A focused button uses the space bar itself.
            "space" if !self.focus.is_focused(window) => return,
            "space" if event.is_held => {}
            "space" => self.toggle(cx),
            "left" | "right" => {
                let step = if keystroke.key == "left" { -step } else { step };
                self.paused_by_blur = false;
                self.player
                    .update(cx, |player, cx| player.step(step, window, cx));
            }
            "home" | "end" => {
                let to_start = keystroke.key == "home";
                self.player.update(cx, |player, cx| {
                    let time = if to_start {
                        player.trim.start
                    } else {
                        player.trim.end
                    };
                    player.pause(cx);
                    player.seek(time, window, cx);
                });
            }
            "i" => self.player.update(cx, |player, cx| {
                let time = player.time();
                player.set_trim_start(time, window, cx);
            }),
            "o" => self.player.update(cx, |player, cx| {
                let time = player.time();
                player.set_trim_end(time, window, cx);
            }),
            "escape" => {
                if self.may_close(window, cx) {
                    window.remove_window();
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn bar_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let player = self.player.read(cx);
        let was_playing = player.is_playing();
        let drag = handle_at(&player.trim, self.bar, event.position.x, was_playing);
        self.drag = Some(drag);
        self.player.update(cx, |player, cx| player.pause(cx));
        if matches!(drag, Drag::Scrub { .. }) {
            self.drag_to(event.position, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn drag_to(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Drag::Keys { grip, .. }) = self.drag {
            return self
                .keys
                .update(cx, |keys, cx| keys.move_to(position - grip, cx));
        }
        let Some(time) = time_at(&self.player.read(cx).trim, self.bar, position.x) else {
            return;
        };
        self.player.update(cx, |player, cx| match self.drag {
            Some(Drag::Scrub { .. }) => player.seek(time, window, cx),
            Some(Drag::Start { .. }) => player.set_trim_start(time, window, cx),
            Some(Drag::End { .. }) => player.set_trim_end(time, window, cx),
            Some(Drag::Keys { .. }) | None => {}
        });
    }

    fn drag_end(&mut self, cx: &mut Context<Self>) {
        if matches!(self.drag, Some(Drag::Keys { .. })) {
            self.keys.update(cx, |keys, cx| keys.remember_position(cx));
        }
        if let Some(
            Drag::Scrub { was_playing: true }
            | Drag::Start { was_playing: true }
            | Drag::End { was_playing: true }
            | Drag::Keys {
                was_playing: true, ..
            },
        ) = self.drag.take()
        {
            self.player.update(cx, |player, cx| player.play(cx))
        }
        cx.notify();
    }

    fn save_original(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let extension = self
            .file
            .extension()
            .map_or("mp4".to_owned(), |ext| ext.to_string_lossy().into_owned());
        let dir = crate::state::settings(cx).kaptures_dir.clone();
        let answer = cx.prompt_for_new_path(&dir, Some(&save::with_title(&self.title, &extension)));
        let source = self.file.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = match answer.await {
                Ok(Ok(Some(path))) => {
                    let target = save::with_extension(path, &extension);
                    cx.background_spawn(async move {
                        save::save_as(&source, &target, &source, &Default::default())
                    })
                    .await
                    .map(|_| ())
                    .map_err(|error| error.to_string())
                }
                Ok(Err(error)) => Err(error.to_string()),
                Ok(Ok(None)) | Err(_) => return,
            };
            if let Err(error) = result {
                let _ = this.update(cx, |_, cx| {
                    dialog::error("Could not save the original.", error, cx);
                });
            }
        })
        .detach();
    }

    fn save_snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let time = self.player.read(cx).time();
        let dir = crate::state::settings(cx).kaptures_dir.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        // Named like a recording made now, but for the first word.
        let name = kap_core::history::timestamped_name(now).replacen("Kapture", "Snapshot", 1);
        let answer = cx.prompt_for_new_path(&dir, Some(&format!("{name}.jpg")));
        let file = self.file.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = match answer.await {
                Ok(Ok(Some(path))) => {
                    let target = save::with_extension(path, "jpg");
                    cx.background_spawn(async move { snapshot(&file, time, &target) })
                        .await
                }
                Ok(Err(error)) => Err(error.to_string()),
                Ok(Ok(None)) | Err(_) => return,
            };
            if let Err(error) = result {
                let _ = this.update(cx, |_, cx| {
                    dialog::error("Could not save the snapshot.", error, cx);
                });
            }
        })
        .detach();
    }

    fn choose(&mut self, choice: &Choose, window: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Choose::Snapshot => self.save_snapshot(window, cx),
            Choose::SaveOriginal => self.save_original(window, cx),
            Choose::CopyOriginal => copy_file(self.file.clone(), window, cx),
            Choose::ShowKeys => self.keys.update(cx, |keys, cx| keys.toggle(cx)),
            Choose::ResetKeys => self.keys.update(cx, |keys, cx| keys.reset_position(cx)),
        }
    }

    fn open_menu(&self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        // Kap 3 has the original in its File menu, which only macOS has.
        let mut menu = NativeMenu::new()
            .menu("Snapshot", Box::new(Choose::Snapshot))
            .separator()
            .menu("Save Original…", Box::new(Choose::SaveOriginal))
            .menu("Copy Original", Box::new(Choose::CopyOriginal));
        let keys = self.keys.read(cx);
        if !keys.is_empty() {
            menu = menu
                .separator()
                .menu_with_check("Show Keys", keys.shown, Box::new(Choose::ShowKeys))
                .menu("Reset Key Position", Box::new(Choose::ResetKeys));
        }
        menu.show(position, window, cx);
    }

    fn video(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let player = self.player.clone();
        let keys = self.keys.clone();
        let image = self.player.read(cx).image();
        let error = self.player.read(cx).error.clone();
        let scale = window.scale_factor();
        div()
            .id("video")
            .absolute()
            .inset_0()
            .child(
                canvas(
                    move |bounds, window, cx| {
                        keys.update(cx, |keys, cx| keys.set_stage(bounds, cx));
                        let pixels = |length: Pixels| (f32::from(length) * scale).round() as u32;
                        player.update(cx, |player, cx| {
                            player.set_view_size(
                                pixels(bounds.size.width),
                                pixels(bounds.size.height),
                                window,
                                cx,
                            );
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Contain)))
            .children(error.map(|error| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_8()
                    .text_sm()
                    .text_color(gpui::white())
                    .child(error)
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.toggle(cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.open_menu(event.position, window, cx);
                }),
            )
    }

    /// The pressed keys, which can be dragged to another place.
    fn key_caption(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (image, bounds) = self.keys.read(cx).picture()?;
        let stage = self.keys.read(cx).stage();
        let place = bounds.origin - stage.origin;
        Some(
            div()
                .id("keys")
                .debug_selector(|| "keys".into())
                .absolute()
                .left(place.x)
                .top(place.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .cursor_move()
                .occlude()
                .child(img(image).size_full().object_fit(ObjectFit::Fill))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.drag = Some(Drag::Keys {
                            was_playing: this.player.read(cx).is_playing(),
                            grip: event.position - bounds.origin,
                        });
                        // Otherwise the caption could end while it is being moved.
                        this.player.update(cx, |player, cx| player.pause(cx));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.open_menu(event.position, window, cx);
                    }),
                ),
        )
    }

    /// Whether the pointer is over the video. Goes by position: the controls and their menu cover
    /// the video, so `on_hover` would hide them as soon as the pointer reaches them.
    fn pointer_tracker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let set = move |mouse_over: bool, cx: &mut gpui::App| {
                    view.update(cx, |this, cx| {
                        if this.mouse_over != mouse_over {
                            this.mouse_over = mouse_over;
                            cx.notify();
                        }
                    });
                };
                let exited = set.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        set(bounds.contains(&event.position), cx);
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        exited(false, cx);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// Registers window-wide mouse handlers while dragging, so the pointer may leave the bar.
    fn drag_tracker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, dragging) = (cx.entity(), self.drag.is_some());
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let moved = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        moved.update(cx, |this, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                this.drag_to(event.position, window, cx);
                            } else {
                                // The button was released outside the window.
                                this.drag_end(cx);
                            }
                        });
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        view.update(cx, |this, cx| this.drag_end(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// `reveal` moves the bar from the video's bottom edge, over its full width, to its place among
    /// the controls.
    fn play_bar(&self, reveal: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let player = self.player.read(cx);
        let trim = player.trim;
        let (start, end) = (trim.fraction(trim.start), trim.fraction(trim.end));
        let position = trim.fraction(trim.clamp(player.time()));
        let shown = self.reveal.shown;
        let view = cx.entity();
        let part = |from: f32, to: f32| {
            div()
                .absolute()
                .top(px(6.))
                .h(px(4.))
                .left(relative(from))
                .w(relative((to - from).max(0.)))
        };
        // GPUI's gradients have two colors, so Kap 3's three take two halves.
        let gradient = |from: (u32, f32), to: (u32, f32)| {
            linear_gradient(
                90.,
                linear_color_stop(rgb(from.0), from.1),
                linear_color_stop(rgb(to.0), to.1),
            )
        };
        let middle = start + (position - start) * 0.49;
        let handle = |at: f32| {
            div()
                .absolute()
                .top_0()
                .left(relative(at))
                // The handles stay within the bar.
                .ml(px(-5. * at))
                .w(px(5.))
                .h(px(16.))
                .rounded(px(2.))
                .bg(gpui::white())
                .shadow(vec![
                    BoxShadow::new(px(0.), px(1.), black(0.1)).blur_radius(px(2.)),
                ])
        };
        div()
            .id("play-bar")
            .debug_selector(|| "play-bar".into())
            .absolute()
            .left(relative(0.2 * reveal))
            .w(relative(1. - 0.4 * reveal))
            // 4 of its 16 pixels are visible, the rest is for the handles.
            .bottom(px(30. * reveal - 6.))
            .h(px(16.))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        view.update(cx, |this, _| this.bar = bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                part(0., 1.)
                    .bg(white(0.2))
                    .when(shown, |bar| bar.rounded(px(2.))),
            )
            .child(part(start, end).rounded(px(2.)).bg(white(0.4)))
            .child(
                part(start, middle)
                    .rounded_l(px(2.))
                    .bg(gradient((0x9300ff, 0.), (0x5272e2, 1.))),
            )
            .child(
                part(middle, position)
                    .rounded_r(px(2.))
                    .bg(gradient((0x5272e2, 0.), (0x05e6b5, 0.49 / 0.51))),
            )
            .child(part(start, position).rounded(px(2.)).shadow(vec![
                BoxShadow::new(px(0.), px(0.), white(0.1))
                    .spread_radius(px(0.5))
                    .inset(),
            ]))
            .when(shown, |bar| {
                bar.child(handle(start))
                    .child(handle(end))
                    .children(self.hover_preview(&trim, cx))
                    // Clicks here must not reach the video.
                    .occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::bar_down))
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.hover = Some(event.position.x);
                        if this.drag.is_none()
                            && let Some(time) =
                                time_at(&this.player.read(cx).trim, this.bar, event.position.x)
                        {
                            this.preview
                                .update(cx, |preview, cx| preview.request(time, window, cx));
                        }
                        cx.notify();
                    }))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !hovered {
                            this.hover = None;
                            cx.notify();
                        }
                    }))
            })
    }

    /// Frame and time above the pointer. While dragging the video itself shows the frame, so only
    /// the time is needed.
    fn hover_preview(&self, trim: &Trim, cx: &gpui::App) -> Option<impl IntoElement + use<>> {
        const WIDTH: f32 = 132.;
        const HEIGHT: f32 = 88.;
        let dragging = self.drag.is_some();
        let time = if dragging {
            self.player.read(cx).time()
        } else {
            time_at(trim, self.bar, self.hover?)?
        };
        let label = if dragging {
            format!("{} ({})", format::time(time), format::time(trim.length()))
        } else if trim.contains(time) {
            format!(
                "{} ({})",
                format::time(time - trim.start),
                format::time(trim.length())
            )
        } else {
            format::time(time)
        };
        let image = (!dragging).then(|| self.preview.read(cx).image()).flatten();
        Some(
            div()
                .absolute()
                .left(relative(trim.fraction(time)))
                .ml(px(-WIDTH / 2.))
                // 20 above the bar, which has 6 around it here.
                .bottom(px(26.))
                .w(px(WIDTH))
                .h(px(HEIGHT))
                .children(image.map(|image| {
                    img(image)
                        .absolute()
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                }))
                .child(
                    h_flex()
                        .absolute()
                        .bottom(px(8.))
                        .w_full()
                        .justify_center()
                        .child(
                            h_flex()
                                .h(px(24.))
                                .px(px(8.))
                                .rounded(px(4.))
                                .bg(black(0.4))
                                .text_size(px(12.))
                                .whitespace_nowrap()
                                .text_color(gpui::white())
                                .child(label),
                        ),
                ),
        )
    }

    /// Turns the sound on and off. Scrolling over it changes the volume, which Kap 3 can't.
    fn mute_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let player = self.player.read(cx);
        let can_unmute = has_sound(self.options.read(cx).format) && player.has_audio();
        let muted = player.is_muted();
        let (data, color) = if muted {
            (icons::VOLUME_OFF, white(if can_unmute { 1. } else { 0.4 }))
        } else {
            (icons::VOLUME_HIGH, gpui::white())
        };
        div()
            .id("mute")
            .ml(px(16.))
            .flex_shrink_0()
            .child(shadowed_icon(data, 24., color))
            .when(can_unmute, |button| {
                button
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.player.update(cx, |player, cx| {
                            if muted && player.volume() == 0. {
                                player.set_volume(1., cx);
                            } else {
                                player.set_muted(!muted, cx);
                            }
                        });
                    }))
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        let lines = event.delta.pixel_delta(px(20.)).y / px(20.);
                        this.player.update(cx, |player, cx| {
                            player.set_volume(player.volume() + lines * 0.05, cx);
                        });
                        cx.stop_propagation();
                    }))
            })
    }

    fn controls(&self, reveal: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let player = self.player.read(cx);
        let playing = player.is_playing();
        let time = |seconds| {
            shadowed_text(format::time(seconds).into(), TIME_SHADOW)
                .w(px(46.))
                .flex_shrink_0()
        };
        let current = time(player.time());
        let total = time(player.trim.duration);
        let estimate = match self.options.read(cx).estimate {
            Estimate::Hidden => None,
            Estimate::Running => Some("Estimating GIF size...".to_owned()),
            Estimate::Ready(bytes) => Some(format!("GIF ~{}", format::bytes(bytes))),
            Estimate::Failed => Some("GIF size unavailable".to_owned()),
        };
        let side = || h_flex().w(relative(0.2)).h_full().px(px(16.));
        h_flex()
            .id("controls")
            .absolute()
            .left_0()
            .w_full()
            .h(px(CONTROLS_HEIGHT))
            .bottom(px(CONTROLS_HEIGHT * (reveal - 1.)))
            .py(px(16.))
            .justify_between()
            .bg(linear_gradient(
                180.,
                linear_color_stop(black(0.), 0.),
                linear_color_stop(black(0.4), 1.),
            ))
            .text_size(px(12.))
            .line_height(px(14.))
            .text_color(gpui::white())
            // Clicks between the controls must not reach the video.
            .occlude()
            .child(
                side()
                    .child(
                        div()
                            .id("play")
                            .mr(px(16.))
                            .child(shadowed_icon(
                                if playing { icons::PAUSE } else { icons::PLAY },
                                26.,
                                gpui::white(),
                            ))
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus, cx);
                                this.toggle(cx);
                            })),
                    )
                    .child(current),
            )
            .child(
                side()
                    .relative()
                    .justify_end()
                    .children(estimate.map(|text| {
                        h_flex()
                            .absolute()
                            .right(px(16.))
                            .bottom(px(32.))
                            .justify_end()
                            .whitespace_nowrap()
                            .child(shadowed_text(text.into(), ESTIMATE_SHADOW))
                    }))
                    .child(total)
                    .child(self.mute_button(cx)),
            )
    }

    fn title_bar(&self, reveal: f32) -> impl IntoElement + use<> {
        h_flex()
            .id("title-bar")
            .absolute()
            .left_0()
            .w_full()
            .h(TITLE_HEIGHT)
            .top(TITLE_HEIGHT * (reveal - 1.))
            .bg(black(0.2))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .on_click(|event: &ClickEvent, window, _| {
                if event.click_count() == 2 {
                    window.zoom_window();
                }
            })
            .child(
                h_flex()
                    .absolute()
                    .size_full()
                    .justify_center()
                    .text_size(px(14.))
                    .text_color(gpui::white())
                    .child(self.title.clone()),
            )
            .child(widgets::traffic_lights(true, |_, window, cx| {
                request_close(window, cx)
            }))
    }

    /// Slides the title bar and the controls in or out.
    fn update_reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        let now = Instant::now();
        // The slider's bubble lies on the video but belongs to the options.
        let over_video = self.mouse_over && !self.options.read(cx).fps_popup_is_open();
        // The controls would cover the lower part, where the keys may go too.
        let shown = match self.drag {
            Some(Drag::Keys { .. }) => false,
            Some(_) => true,
            None => over_video,
        };
        if shown != self.reveal.shown {
            self.reveal = Reveal {
                from: self.reveal.at(now),
                shown,
                since: now,
            };
            if !shown {
                self.hover = None;
            }
        }
        let reveal = self.reveal.at(now);
        if reveal != f32::from(u8::from(shown)) {
            window.request_animation_frame();
        }
        reveal
    }

    fn editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.player.read(cx).is_playing() {
            self.player
                .update(cx, |player, cx| player.tick(Instant::now(), window, cx));
            window.request_animation_frame();
        }
        let reveal = self.update_reveal(window, cx);
        let time = self.player.read(cx).time();
        self.keys
            .update(cx, |keys, cx| keys.follow(time, window, cx));
        v_flex()
            .size_full()
            .child(
                div()
                    .id("stage")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .bg(gpui::black())
                    .child(self.video(window, cx))
                    .children(self.key_caption(cx))
                    .when(reveal > 0., |stage| stage.child(self.controls(reveal, cx)))
                    .child(self.play_bar(reveal, cx))
                    .when(reveal > 0. && widgets::draws_title_bar(), |stage| {
                        stage.child(self.title_bar(reveal))
                    })
                    .child(self.pointer_tracker(cx))
                    .child(self.drag_tracker(cx)),
            )
            .child(self.options.clone())
            .into_any_element()
    }
}

fn editor_in(window: &Window, cx: &gpui::App) -> Option<Entity<Editor>> {
    let root = window.root::<gpui_component::Root>().flatten()?;
    root.read(cx).view().clone().downcast::<Editor>().ok()
}

/// Closes a window with the same questions as its system button.
pub fn request_close(window: &mut Window, cx: &mut gpui::App) {
    let may_close = editor_in(window, cx)
        .is_none_or(|editor| editor.update(cx, |editor, cx| editor.may_close(window, cx)));
    if may_close {
        window.remove_window();
    }
}

/// Editors with an open question about closing them.
#[derive(Default)]
struct Asking(HashSet<EntityId>);
impl Global for Asking {}

/// Whether an editor waits for the answer to a question about closing it. Brings the question
/// forward.
pub fn is_asking(cx: &mut gpui::App) -> bool {
    let asking = !cx.default_global::<Asking>().0.is_empty();
    if asking {
        // Later, because this may come from one of the windows.
        cx.defer(dialog::show_open);
    }
    asking
}

/// Closes the editors of new recordings one after the other, asking each time. Returns false as
/// soon as the user keeps one.
pub fn discard_all(cx: &mut gpui::App) -> Task<bool> {
    cx.spawn(async move |cx| {
        for window in cx.update(|cx| cx.windows()) {
            let discarded = window.update(cx, |_, window, cx| {
                editor_in(window, cx)?.update(cx, |editor, cx| editor.discard(window, cx))
            });
            if let Ok(Some(discarded)) = discarded
                && !discarded.await
            {
                return false;
            }
        }
        true
    })
}

/// One frame of the video as a JPEG.
fn snapshot(video: &std::path::Path, time: f64, target: &std::path::Path) -> Result<(), String> {
    use kap_core::ffmpeg::{command, ffmpeg_path};
    let output = command(ffmpeg_path().map_err(|error| error.to_string())?)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"])
        .args(["-ss", &format!("{time:.6}"), "-i"])
        .arg(video)
        .args(["-frames:v", "1"])
        .arg(target)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() && target.is_file() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.showing {
            Showing::Editor => self.editor(window, cx),
            Showing::Conversion(conversion) => conversion.clone().into_any_element(),
        };
        let (fades, leaving) = (self.fades, self.next.is_some());
        let content = div().size_full().child(content);
        let content = if fades == 0 {
            content.into_any_element()
        } else {
            let animation = if leaving {
                Animation::new(FADE_OUT).with_easing(|time| 1. - widgets::ease(time))
            } else {
                Animation::new(FADE_IN).with_easing(gpui::ease_out_quint())
            };
            content
                .with_animation(("fade", fades), animation, |content, opacity| {
                    content.opacity(opacity)
                })
                .into_any_element()
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Editor")
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::choose))
            .on_action(cx.listener(|this, choice, window, cx| {
                this.options
                    .update(cx, |options, cx| options.choose(choice, window, cx));
            }))
            .bg(rgb(widgets::BACKGROUND))
            .child(content)
            // Nothing can be clicked twice while it fades out.
            .when(leaving, |root| {
                root.child(div().id("fading").absolute().inset_0().occlude())
            })
    }
}

/// Shown instead of the editor when the file can't be read.
pub struct Failed {
    pub message: SharedString,
    pub file: SharedString,
    pub focus: FocusHandle,
}

impl Render for Failed {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .items_center()
            .justify_center()
            .gap_2()
            .p_8()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                Icon::new(IconName::TriangleAlert)
                    .large()
                    .text_color(cx.theme().warning),
            )
            .child(div().font_semibold().child("This video can’t be opened"))
            .child(div().text_sm().text_center().child(self.message.clone()))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.file.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn pointer_picks_the_nearest_handle() {
        let bar = Bounds::new(point(px(100.), px(0.)), size(px(200.), px(24.)));
        let mut trim = Trim::new(10.);
        trim.set_start(2.);
        trim.set_end(8.);
        let at = |trim: &Trim, x| handle_at(trim, bar, px(x), false);
        assert_eq!(at(&trim, 143.), Drag::Start { was_playing: false });
        assert_eq!(at(&trim, 255.), Drag::End { was_playing: false });
        assert_eq!(at(&trim, 200.), Drag::Scrub { was_playing: false });
        assert_eq!(time_at(&trim, bar, px(200.)), Some(5.));
        assert_eq!(time_at(&trim, bar, px(0.)), Some(0.));
        assert_eq!(time_at(&trim, Bounds::default(), px(0.)), None);
        // Handles on top of each other at the very end: only the start can move.
        let trim = Trim {
            start: 9.9,
            end: 10.,
            duration: 10.,
        };
        assert_eq!(at(&trim, 297.), Drag::Start { was_playing: false });
    }
}
