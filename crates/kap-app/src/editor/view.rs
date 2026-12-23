//! The editor window: video, play bar and options.

use super::{
    dimensions::Dimensions,
    options::{Estimate, Options},
    player::{Player, Preview},
    timeline::Trim,
};
use crate::{
    exports::save,
    ui::{
        format,
        frame::Source,
        platform,
        window::{TITLE_HEIGHT, background},
    },
};
use gpui::{
    Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Focusable, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, Pixels, Render, SharedString, Window, canvas, div, hsla, img, linear_color_stop,
    linear_gradient, prelude::*, px, relative, rgb,
};
use gpui_component::{
    ActiveTheme, Icon, IconName, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonCustomVariant, ButtonVariants},
    h_flex,
    menu::{DropdownMenu, PopupMenuItem},
    notification::Notification,
    v_flex,
};
use kap_core::VideoInfo;
use std::{path::PathBuf, time::Instant};

const HANDLE_REACH: Pixels = px(8.);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Scrub { was_playing: bool },
    Start { was_playing: bool },
    End { was_playing: bool },
    Volume,
}

pub struct Editor {
    file: PathBuf,
    title: SharedString,
    pub player: Entity<Player>,
    preview: Entity<Preview>,
    pub options: Entity<Options>,
    focus: FocusHandle,
    bar: Bounds<Pixels>,
    volume_bar: Bounds<Pixels>,
    drag: Option<Drag>,
    hover: Option<Pixels>,
    /// The pointer is over the video or something on top of it, which shows the controls.
    pub(super) mouse_over: bool,
    /// Playback stopped only because the window lost focus.
    paused_by_blur: bool,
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let player = cx.new(|cx| Player::new(source.clone(), &info, window, cx));
        let preview = cx.new(|cx| Preview::new(source, &info, window, cx));
        let options = cx.new(|cx| {
            Options::new(
                file.clone(),
                title.clone(),
                &info,
                player.clone(),
                window,
                cx,
            )
        });
        cx.observe(&player, |_, _, cx| cx.notify()).detach();
        cx.observe(&preview, |_, _, cx| cx.notify()).detach();
        cx.observe(&options, |_, _, cx| cx.notify()).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.activation_changed(window.is_window_active(), cx)
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        player.update(cx, |player, cx| player.request_still(window, cx));
        Self {
            file,
            title,
            player,
            preview,
            options,
            focus,
            bar: Bounds::default(),
            volume_bar: Bounds::default(),
            drag: None,
            hover: None,
            mouse_over: false,
            // Starts playing as soon as the window becomes active.
            paused_by_blur: true,
        }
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
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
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
            "escape" => window.remove_window(),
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
            self.drag_to(event.position.x, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn drag_to(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag == Some(Drag::Volume) {
            let bar = self.volume_bar;
            if bar.size.width > px(0.) {
                let volume = (x - bar.left()) / bar.size.width;
                self.player
                    .update(cx, |player, cx| player.set_volume(volume, cx));
            }
            return;
        }
        let Some(time) = time_at(&self.player.read(cx).trim, self.bar, x) else {
            return;
        };
        self.player.update(cx, |player, cx| match self.drag {
            Some(Drag::Scrub { .. }) => player.seek(time, window, cx),
            Some(Drag::Start { .. }) => player.set_trim_start(time, window, cx),
            Some(Drag::End { .. }) => player.set_trim_end(time, window, cx),
            Some(Drag::Volume) | None => {}
        });
    }

    fn drag_end(&mut self, cx: &mut Context<Self>) {
        if let Some(
            Drag::Scrub { was_playing: true }
            | Drag::Start { was_playing: true }
            | Drag::End { was_playing: true },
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
        let answer =
            cx.prompt_for_new_path(&dir, Some(&save::candidate(&self.title, &extension, 0)));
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
            let _ = this.update_in(cx, |_, window, cx| {
                window.push_notification(
                    match result {
                        Ok(()) => Notification::success("Original saved"),
                        Err(error) => Notification::error(error),
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    fn copy_original(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.file.clone();
        background(
            window,
            cx,
            move || platform::copy_file(&file),
            |_, result, window, cx| {
                window.push_notification(
                    match result {
                        Ok(()) => Notification::success("Original copied"),
                        Err(error) => Notification::error(error.to_string()),
                    },
                    cx,
                );
            },
        )
        .detach();
    }

    fn video(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let player = self.player.clone();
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
                                this.drag_to(event.position.x, window, cx);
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

    fn play_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let player = self.player.read(cx);
        let (trim, time) = (player.trim, player.time());
        let (start, end) = (trim.fraction(trim.start), trim.fraction(trim.end));
        let position = trim.fraction(trim.clamp(time));
        let view = cx.entity();
        let track = |from: f32, to: f32| {
            div()
                .absolute()
                .top(px(10.))
                .h(px(4.))
                .rounded(px(2.))
                .left(relative(from))
                .w(relative((to - from).max(0.)))
        };
        let handle = |at: f32| {
            div()
                .absolute()
                .top(px(3.))
                .left(relative(at))
                .ml(px(-3.))
                .w(px(6.))
                .h(px(18.))
                .rounded(px(2.))
                .bg(gpui::white())
                .shadow_sm()
                .cursor(CursorStyle::ResizeLeftRight)
        };
        div()
            .id("play-bar")
            .debug_selector(|| "play-bar".into())
            .relative()
            .flex_1()
            .h(px(24.))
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
            .child(track(0., 1.).bg(white(0.2)))
            .child(track(start, end).bg(white(0.4)))
            .child(track(start, position).bg(linear_gradient(
                90.,
                linear_color_stop(rgb(0x9300ff), 0.),
                linear_color_stop(rgb(0x05e6b5), 1.),
            )))
            .child(handle(start))
            .child(handle(end))
            .children(self.hover_preview(&trim, cx))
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
    }

    /// Frame and time above the pointer. While dragging the video itself shows the frame, so only
    /// the time is needed.
    fn hover_preview(&self, trim: &Trim, cx: &gpui::App) -> Option<impl IntoElement + use<>> {
        let dragging = self.drag.is_some_and(|drag| drag != Drag::Volume);
        let x = if dragging {
            self.bar.left() + self.bar.size.width * trim.fraction(self.player.read(cx).time())
        } else {
            self.hover?
        };
        let time = time_at(trim, self.bar, x)?;
        let label = if trim.contains(time) {
            format!(
                "{} ({})",
                format::precise_time(time - trim.start),
                format::time(trim.length())
            )
        } else {
            format::precise_time(time)
        };
        let preview = self.preview.read(cx);
        let Dimensions { width, height } = preview.size;
        let (width, height) = (px(width as f32 / 2.), px(height as f32 / 2.));
        let box_width = width.max(px(110.));
        let left = (x - self.bar.left() - box_width / 2.)
            .min(self.bar.size.width - box_width)
            .max(px(0.));
        Some(
            v_flex()
                .absolute()
                .bottom(px(30.))
                .left(left)
                .w(box_width)
                .items_center()
                .gap_1()
                .children((!dragging).then(|| preview.image()).flatten().map(|image| {
                    img(image)
                        .w(width)
                        .h(height)
                        .rounded(px(4.))
                        .border_1()
                        .border_color(white(0.3))
                }))
                .child(
                    div()
                        .px_2()
                        .rounded(px(4.))
                        .bg(black(0.7))
                        .text_xs()
                        .text_color(gpui::white())
                        .child(label),
                ),
        )
    }

    fn volume(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let player = self.player.read(cx);
        if !player.has_audio() {
            return None;
        }
        let level = if player.is_muted() {
            0.
        } else {
            player.volume()
        };
        let muted = player.is_muted();
        // The default icon bundle has no speaker.
        let icon: &[u8] = if muted {
            include_bytes!("../../assets/volume-x.svg")
        } else {
            include_bytes!("../../assets/volume-2.svg")
        };
        let view = cx.entity();
        Some(
            h_flex()
                .gap_1()
                .child(
                    overlay_button("mute", cx)
                        .icon(Icon::empty().data(icon))
                        .tooltip(if muted { "Unmute" } else { "Mute" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.player.update(cx, |player, cx| {
                                if muted && player.volume() == 0. {
                                    player.set_volume(1., cx);
                                } else {
                                    player.set_muted(!muted, cx);
                                }
                            });
                        })),
                )
                .child(
                    div()
                        .id("volume")
                        .relative()
                        .w(px(52.))
                        .h(px(24.))
                        .child(
                            canvas(
                                move |bounds, _, cx| {
                                    view.update(cx, |this, _| this.volume_bar = bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(10.))
                                .w_full()
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(white(0.3))
                                .child(
                                    div()
                                        .h_full()
                                        .rounded(px(2.))
                                        .w(relative(level))
                                        .bg(gpui::white()),
                                ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                this.drag = Some(Drag::Volume);
                                this.drag_to(event.position.x, window, cx);
                                cx.stop_propagation();
                            }),
                        ),
                ),
        )
    }

    fn controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let player = self.player.read(cx);
        let playing = player.is_playing();
        let trim = player.trim;
        let current = format::time(trim.clamp(player.time()) - trim.start);
        let total = format::time(trim.length());
        let estimate = match self.options.read(cx).estimate {
            Estimate::Hidden => None,
            Estimate::Running => Some("Estimating GIF size…".to_owned()),
            Estimate::Ready(bytes) => Some(format!("GIF ~{}", format::bytes(bytes))),
            Estimate::Failed => Some("GIF size unavailable".to_owned()),
        };
        let this = cx.weak_entity();
        v_flex()
            .id("controls")
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .px_3()
            .pb_2()
            .pt_8()
            .bg(linear_gradient(
                180.,
                linear_color_stop(black(0.), 0.),
                linear_color_stop(black(0.65), 1.),
            ))
            .text_xs()
            .text_color(gpui::white())
            // Clicks between the controls must not reach the video.
            .occlude()
            .children(estimate.map(|text| div().w_full().flex().justify_end().pb_1().child(text)))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        overlay_button("play", cx)
                            .icon(if playing {
                                IconName::Pause
                            } else {
                                IconName::Play
                            })
                            .tooltip(if playing { "Pause" } else { "Play" })
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus, cx);
                                this.toggle(cx);
                            })),
                    )
                    .child(div().min_w(px(34.)).child(current))
                    .child(self.play_bar(cx))
                    .child(div().min_w(px(34.)).child(total))
                    .children(self.volume(cx))
                    .child(
                        overlay_button("more", cx)
                            .icon(IconName::Ellipsis)
                            .tooltip("More")
                            .dropdown_menu_with_anchor(
                                gpui::Anchor::BottomRight,
                                move |menu, _, _| {
                                    let (save, copy) = (this.clone(), this.clone());
                                    menu.item(PopupMenuItem::new("Save Original…").on_click(
                                        move |_, window, cx| {
                                            let _ = save.update(cx, |this, cx| {
                                                this.save_original(window, cx)
                                            });
                                        },
                                    ))
                                    .item(
                                        PopupMenuItem::new("Copy Original").on_click(
                                            move |_, window, cx| {
                                                let _ = copy.update(cx, |this, cx| {
                                                    this.copy_original(window, cx)
                                                });
                                            },
                                        ),
                                    )
                                },
                            ),
                    ),
            )
    }
}

fn white(opacity: f32) -> Hsla {
    hsla(0., 0., 1., opacity)
}

fn black(opacity: f32) -> Hsla {
    hsla(0., 0., 0., opacity)
}

/// White on the video in both themes.
fn overlay_button(id: &'static str, cx: &gpui::App) -> Button {
    Button::new(id).small().custom(
        ButtonCustomVariant::new(cx)
            .color(white(0.))
            .foreground(white(1.))
            .hover_foreground(white(1.))
            .hover(white(0.2))
            .active(white(0.3)),
    )
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.player.read(cx).is_playing() {
            self.player
                .update(cx, |player, cx| player.tick(Instant::now(), window, cx));
            window.request_animation_frame();
        }
        let show_controls =
            self.mouse_over || self.drag.is_some() || !self.player.read(cx).is_playing();
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .key_context("Editor")
            .on_key_down(cx.listener(Self::key_down))
            .bg(cx.theme().background)
            .when(cfg!(target_os = "macos"), |root| {
                root.child(
                    h_flex()
                        .h(TITLE_HEIGHT)
                        .flex_shrink_0()
                        .justify_center()
                        .text_sm()
                        .text_color(cx.theme().foreground)
                        .child(self.title.clone()),
                )
            })
            .child(
                div()
                    .id("stage")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .bg(gpui::black())
                    .child(self.video(window, cx))
                    .when(show_controls, |stage| stage.child(self.controls(cx)))
                    .child(self.pointer_tracker(cx))
                    .child(self.drag_tracker(cx)),
            )
            .child(self.options.clone())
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
