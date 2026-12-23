//! What the editor's window shows after Convert: the export's progress, then its result.

use super::{
    dimensions::Dimensions,
    flags,
    player::Player,
    widgets::{self, TITLE_HEIGHT, black, icons, white},
};
use crate::{
    dialog,
    exports::{
        ExportId,
        manager::{Export, ExportManager},
        queue::Status,
        view::{Dragged, copy_file, dragged_file},
    },
    ui::{format, frame::Source, window::background},
};
use gpui::{
    Animation, AnimationExt, AnyElement, Bounds, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, KeyDownEvent, MouseButton, ObjectFit, PathBuilder, Render, RenderImage,
    SharedString, Window, canvas, div, img, point, prelude::*, px, rgb,
};
use gpui_component::{h_flex, native_menu::NativeMenu, tooltip::Tooltip, v_flex};
use kap_core::Format;
use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

pub const WIDTH: f32 = 370.;
pub const HEIGHT: f32 = 392.;
const PREVIEW_HEIGHT: f32 = 200.;
const GRAY: u32 = 0xaaaaaa;

const TOOLTIP: &str = "Drag and drop to copy the recording to your desktop or an application. \
                       Click to open its parent directory";

pub enum ConversionEvent {
    /// Back to the editor.
    Back,
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = kap_conversion, no_json)]
enum Choose {
    Copy,
    ShowInFolder,
}

pub struct Conversion {
    id: ExportId,
    manager: Entity<ExportManager>,
    focus: FocusHandle,
    /// The recording's first frame.
    poster: Option<Arc<RenderImage>>,
    /// Plays a finished GIF or APNG.
    result: Option<Entity<Player>>,
    /// The file `result` was made for.
    result_file: Option<PathBuf>,
    status: Status,
    /// Hovering the progress offers to cancel; both fade.
    cancel: Fade,
    tooltip: bool,
    asking: bool,
}

/// An opacity on its way to 0 or 1.
#[derive(Clone, Copy)]
struct Fade {
    shown: bool,
    from: f32,
    since: Instant,
}

impl Fade {
    const DURATION: f32 = 0.35;

    fn at(&self, now: Instant) -> f32 {
        let time = now.saturating_duration_since(self.since).as_secs_f32() / Self::DURATION;
        let to = f32::from(u8::from(self.shown));
        self.from + (to - self.from) * widgets::ease(time)
    }

    fn turn(&mut self, shown: bool, now: Instant) {
        if self.shown != shown {
            *self = Self {
                from: self.at(now),
                shown,
                since: now,
            };
        }
    }
}

impl EventEmitter<ConversionEvent> for Conversion {}

impl Focusable for Conversion {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Conversion {
    pub fn new(
        id: ExportId,
        manager: Entity<ExportManager>,
        source: Source,
        video: Dimensions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&manager, window, |this, _, window, cx| {
            this.follow(window, cx);
            cx.notify();
        })
        .detach();
        cx.on_release_in(window, |this, window, _| {
            if let Some(image) = this.poster.take() {
                let _ = window.drop_image(image);
            }
        })
        .detach();
        let size = video.fit(2 * WIDTH as u32, 2 * PREVIEW_HEIGHT as u32);
        background(
            window,
            cx,
            move || source.still(0., size),
            |this, image, _, cx| {
                this.poster = image.ok();
                cx.notify();
            },
        )
        .detach();
        let mut this = Self {
            id,
            manager,
            focus: cx.focus_handle(),
            poster: None,
            result: None,
            result_file: None,
            status: Status::Queued,
            cancel: Fade {
                shown: false,
                from: 0.,
                since: Instant::now(),
            },
            tooltip: !flags::is_set(flags::DRAG_TOOLTIP, cx),
            asking: false,
        };
        this.follow(window, cx);
        this
    }

    fn export<'a>(&self, cx: &'a gpui::App) -> Option<&'a Export> {
        let exports = self.manager.read(cx).exports();
        exports.iter().find(|export| export.id == self.id)
    }

    pub fn in_progress(&self) -> bool {
        self.status.is_active()
    }

    fn output(&self, cx: &gpui::App) -> Option<PathBuf> {
        Some(self.export(cx)?.output.as_ref()?.file.clone())
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.status;
        self.status = self.manager.read(cx).status(self.id);
        if self.status == Status::Failed
            && before != Status::Failed
            && let Some(error) = self.export(cx).and_then(|export| export.error.clone())
        {
            // Not while the manager is telling its observers.
            cx.defer(move |cx| dialog::error("Export failed", error, cx));
        }
        self.show_result(window, cx);
    }

    /// Kap 3 shows the exported file itself where a browser shows it as an image.
    fn show_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_image = self.export(cx).is_some_and(|export| {
            matches!(export.request.options.format, Format::Gif | Format::Apng)
        });
        let file = self.output(cx).filter(|_| is_image);
        if file == self.result_file {
            return;
        }
        self.result_file = file.clone();
        self.result = None;
        let Some(file) = file else { return };
        background(
            window,
            cx,
            move || {
                let info = kap_core::ffmpeg::probe(&file);
                (Source::new(file, false), info)
            },
            |this, (source, info), window, cx| {
                let Ok(info) = info else { return };
                if this.result_file.as_ref() != Some(&source.file) {
                    return;
                }
                let player = cx.new(|cx| Player::new(source, &info, window, cx));
                player.update(cx, |player, cx| player.play(cx));
                cx.observe(&player, |_, _, cx| cx.notify()).detach();
                this.result = Some(player);
                cx.notify();
            },
        )
        .detach();
    }

    fn cancel_export(&mut self, cx: &mut Context<Self>) {
        let id = self.id;
        self.manager
            .update(cx, |manager, cx| manager.cancel(id, cx));
    }

    fn ask_and_cancel(&mut self, cx: &mut Context<Self>) {
        if !self.in_progress() || self.asking {
            return;
        }
        self.asking = true;
        let answer = dialog::ask(
            "Are you sure you want to discard this conversion?",
            "Any progress will be lost.",
            &["Cancel", "Discard"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.asking = false;
                if answer == Some(1) && this.in_progress() {
                    this.cancel_export(cx);
                }
            });
        })
        .detach();
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.in_progress() {
            self.cancel_export(cx);
        }
        cx.emit(ConversionEvent::Back);
    }

    fn choose(&mut self, choice: &Choose, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.output(cx) else { return };
        match choice {
            Choose::Copy => copy_file(file, window, cx),
            Choose::ShowInFolder => cx.reveal_path(&file),
        }
    }

    fn title_bar(&self, output: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let gray = |id: &'static str| {
            h_flex()
                .id(id)
                .h(px(24.))
                .justify_center()
                .rounded(px(4.))
                .bg(rgb(0x666666))
                .active(|style| style.bg(white(0.2)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        let menu_bounds = Rc::new(Cell::new(Bounds::default()));
        h_flex()
            .h(TITLE_HEIGHT)
            .flex_shrink_0()
            .pr(px(12.))
            .justify_between()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(
                h_flex()
                    .map(|left| {
                        if widgets::draws_title_bar() {
                            left.child(widgets::traffic_lights(false, |_, window, cx| {
                                super::view::request_close(window, cx);
                            }))
                        } else {
                            left.pl(px(12.))
                        }
                    })
                    .child(
                        gray("back")
                            .debug_selector(|| "conversion-back".into())
                            .w(px(24.))
                            .child(widgets::icon(icons::BACK, 24., gpui::white()))
                            .on_click(cx.listener(|this, _, _, cx| this.go_back(cx))),
                    ),
            )
            .child(
                h_flex()
                    .when(self.status.can_retry(), |right| {
                        right.child(
                            gray("retry")
                                .px(px(8.))
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .child("Retry")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let id = this.id;
                                    this.manager.update(cx, |manager, cx| manager.retry(id, cx));
                                })),
                        )
                    })
                    .when(output, |right| {
                        right.child(
                            gray("more")
                                .w(px(24.))
                                .child(
                                    div()
                                        .relative()
                                        .size(px(20.))
                                        .child(widgets::measure(menu_bounds.clone()))
                                        .child(widgets::icon(icons::MORE, 20., gpui::white())),
                                )
                                .on_click(move |_, window, cx| {
                                    let label = if cfg!(target_os = "macos") {
                                        "Show in Finder"
                                    } else {
                                        "Show in Folder"
                                    };
                                    NativeMenu::new()
                                        .menu("Copy", Box::new(Choose::Copy))
                                        .separator()
                                        .menu(label, Box::new(Choose::ShowInFolder))
                                        .show(menu_bounds.get().bottom_left(), window, cx);
                                }),
                        )
                    }),
            )
    }

    fn progress(&self, fraction: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let now = Instant::now();
        let opacity = self.cancel.at(now);
        if opacity != f32::from(u8::from(self.cancel.shown)) {
            window.request_animation_frame();
        }
        let centered = |size: f32| {
            div()
                .absolute()
                .left(px((WIDTH - size) / 2.))
                .top(px((PREVIEW_HEIGHT - size) / 2.))
                .size(px(size))
        };
        div()
            .id("progress")
            .absolute()
            .inset_0()
            .bg(black(0.5))
            .child(centered(48.).child(if fraction == 0. {
                widgets::spinner("spinner", 48.).into_any_element()
            } else {
                widgets::progress_circle(48., fraction).into_any_element()
            }))
            .child(
                centered(24.)
                    .id("cancel")
                    .opacity(opacity)
                    .child(widgets::icon(icons::CANCEL, 24., gpui::white()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.ask_and_cancel(cx);
                    })),
            )
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.cancel.turn(*hovered, Instant::now());
                cx.notify();
            }))
            .into_any_element()
    }

    fn preview(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let fraction = self.export(cx).and_then(|export| export.fraction);
        let output = self.output(cx);
        let image = match &self.result {
            Some(player) => player.read(cx).image().or_else(|| self.poster.clone()),
            None => self.poster.clone(),
        };
        div()
            .id("video-preview")
            .relative()
            .w_full()
            .h(px(PREVIEW_HEIGHT))
            .flex_shrink_0()
            .bg(gpui::black())
            .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Contain)))
            .when(self.in_progress(), |preview| {
                preview.child(self.progress(fraction.unwrap_or(0.), window, cx))
            })
            .when_some(output, |preview, file| {
                let name = SharedString::from(
                    file.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                );
                let reveal = file.clone();
                preview
                    .on_click(move |_, _, cx| cx.reveal_path(&reveal))
                    .on_drag(file, move |_, _, _, cx| {
                        let name = name.clone();
                        cx.new(|_| Dragged(name))
                    })
                    .external_drag_payload(dragged_file)
            })
    }

    fn details(&self, export: &Export, reveal: Option<PathBuf>) -> impl IntoElement + use<> {
        let options = &export.request.options;
        let description = format!(
            "{} x {} at {} FPS",
            options.width, options.height, options.fps
        );
        let (title, error) = (export.title_with_format(), export.error.clone());
        let full_title = title.clone();
        v_flex()
            .flex_shrink_0()
            .w_full()
            .p(px(24.))
            .text_color(gpui::white())
            .child(
                div()
                    .id("message")
                    .pb(px(24.))
                    .border_b_1()
                    .border_color(rgb(0x404040))
                    .text_color(rgb(GRAY))
                    .text_size(px(14.))
                    .line_height(px(16.))
                    .child(export.message.clone())
                    .when_some(error, |message, error| {
                        message.tooltip(move |window, cx| {
                            Tooltip::new(error.clone()).build(window, cx)
                        })
                    }),
            )
            .child(
                h_flex()
                    .items_start()
                    .pt(px(24.))
                    .line_height(px(20.))
                    .text_size(px(14.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id("title")
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(title)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(full_title.clone()).build(window, cx)
                                    })
                                    .when_some(reveal, |title, file| {
                                        title.on_click(move |_, _, cx| cx.reveal_path(&file))
                                    }),
                            )
                            .child(
                                div()
                                    .text_color(rgb(GRAY))
                                    .text_size(px(12.))
                                    .child(description),
                            ),
                    )
                    .children(export.output.as_ref().map(|output| {
                        div()
                            .flex_shrink_0()
                            .ml(px(8.))
                            .child(format::bytes(output.bytes))
                    })),
            )
    }

    /// Explains dragging until it is clicked once.
    fn drag_tooltip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let border = white(0.4);
        let arrow = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let middle = bounds.center().x;
                let triangle = |half: f32, top: f32| {
                    let mut path = PathBuilder::fill();
                    path.move_to(point(middle - px(half), bounds.bottom()));
                    path.line_to(point(middle, bounds.top() + px(top)));
                    path.line_to(point(middle + px(half), bounds.bottom()));
                    path.close();
                    path.build()
                };
                for (half, top, color) in [
                    (9., 0., gpui::Hsla::from(rgb(0x7a7a7a))),
                    (8., 1.5, rgb(widgets::BACKGROUND).into()),
                ] {
                    if let Ok(path) = triangle(half, top) {
                        window.paint_path(path, color);
                    }
                }
            },
        );
        v_flex()
            .absolute()
            .top(TITLE_HEIGHT + px(PREVIEW_HEIGHT + 3.))
            .left(px((WIDTH - 300.) / 2.))
            .w(px(300.))
            .opacity(0.9)
            .child(
                div()
                    .id("drag-tooltip")
                    .mt(px(7.))
                    .px(px(21.))
                    .py(px(8.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(border)
                    .bg(rgb(widgets::BACKGROUND))
                    .text_size(px(13.))
                    .line_height(px(16.))
                    .text_color(gpui::white())
                    .text_center()
                    .occlude()
                    .child(TOOLTIP)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tooltip = false;
                        flags::set(flags::DRAG_TOOLTIP, cx);
                        cx.notify();
                    })),
            )
            .child(arrow.absolute().top_0().w_full().h(px(8.5)))
            .with_animation(
                "drag-tooltip-fade",
                Animation::new(Duration::from_millis(300)),
                |tooltip, time| tooltip.opacity(0.9 * time),
            )
    }
}

impl Render for Conversion {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(player) = &self.result
            && player.read(cx).is_playing()
        {
            player.update(cx, |player, cx| player.tick(Instant::now(), window, cx));
            window.request_animation_frame();
        }
        let output = self.output(cx);
        let title_bar = self.title_bar(output.is_some(), cx);
        let preview = self.preview(window, cx);
        // Gone once it was taken off the list in the exports window.
        let details = self
            .export(cx)
            .map(|export| self.details(export, output.clone()));
        v_flex()
            .size_full()
            .items_center()
            .track_focus(&self.focus)
            .key_context("Conversion")
            .on_action(cx.listener(Self::choose))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.ask_and_cancel(cx);
                    cx.stop_propagation();
                }
            }))
            .bg(rgb(widgets::BACKGROUND))
            .child(
                v_flex()
                    .relative()
                    .w(px(WIDTH))
                    .h_full()
                    .child(title_bar)
                    .child(preview)
                    .children(details)
                    .when(output.is_some() && self.tooltip, |view| {
                        view.child(self.drag_tooltip(cx))
                    }),
            )
    }
}
