//! The view covering one display.
use super::{
    Session, action_bar, activate, close, display_bounds,
    geometry::{Area, Handle, Hit, Pos, Ratio, Released, Selection, on_pixels, pos, slide},
    may_follow_pointer,
};
use crate::{
    recorder::{self, Phase, Recorder, Target},
    state,
};
use gpui::{
    Context, CursorStyle, Div, Entity, FocusHandle, KeyDownEvent, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderImage, Subscription, Window,
    black, canvas, div, img, prelude::*, px, rgb, white,
};
use gpui_component::input::{InputEvent, InputState};
use kap_core::Rect;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Remembered between recordings, as `cropper` in the settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    display_id: u64,
    area: Option<Rect>,
    ratio: Option<(u32, u32)>,
    ratio_locked: bool,
    /// Whether the size controls are shown.
    advanced: bool,
    bar: Option<(f64, f64)>,
}

const SETTINGS_KEY: &str = "cropper";

pub struct Overlay {
    display_id: u64,
    /// A picture of the screen, where the overlay can't be transparent.
    backdrop: Option<Arc<RenderImage>>,
    pub selection: Selection,
    /// The app whose window is selected.
    pub selected_app: Option<String>,
    /// Top left of the action bar.
    pub bar: Pos,
    /// Where the bar was grabbed, relative to its corner.
    bar_grab: Option<Pos>,
    pub advanced: bool,
    pub width: Entity<InputState>,
    pub height: Entity<InputState>,
    pointer: Pos,
    focus: FocusHandle,
    active: bool,
    /// Whether the overlay only marks what is being recorded.
    recording: bool,
    /// The cursor of the last frame.
    shown_cursor: CursorStyle,
    #[cfg(test)]
    pub frames: usize,
    _subscriptions: Vec<Subscription>,
}

fn at(point: Point<Pixels>) -> Pos {
    pos(point.x.as_f32().into(), point.y.as_f32().into())
}

fn length(value: f64) -> Pixels {
    px(value as f32)
}

/// An absolutely positioned box.
fn place(rect: Rect) -> Div {
    div()
        .absolute()
        .left(length(rect.x))
        .top(length(rect.y))
        .w(length(rect.width))
        .h(length(rect.height))
}

impl Overlay {
    pub fn new(
        display_id: u64,
        display: Rect,
        backdrop: Option<Arc<RenderImage>>,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let screen = Area {
            width: display.width,
            height: display.height,
        };
        let mut selection = Selection::new(screen);
        let active = session.read(cx).active == display_id;
        let saved: Saved = state::settings(cx)
            .extra
            .get(SETTINGS_KEY)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        let mut bar = action_bar::default_position(screen);
        if saved.display_id == display_id {
            selection.locked = saved.ratio_locked;
            if let Some((width, height)) = saved.ratio.filter(|ratio| ratio.0 > 0 && ratio.1 > 0) {
                selection.ratio = Ratio(width, height);
            }
            if let (true, Some(area)) = (active, saved.area) {
                selection.set(area);
            }
            if let Some((x, y)) = saved.bar {
                // The resolution may be lower now.
                bar = slide(pos(x, y), Pos::default(), action_bar::SIZE, screen);
            }
        }

        let settings = state::AppState::global(cx).settings.clone();
        let width = cx.new(|cx| InputState::new(window, cx));
        let height = cx.new(|cx| InputState::new(window, cx));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let this = Self {
            display_id,
            backdrop,
            bar,
            bar_grab: None,
            advanced: saved.advanced,
            pointer: Pos::default(),
            focus,
            active,
            recording: recorder::phase(cx) != Phase::Idle,
            shown_cursor: CursorStyle::Arrow,
            #[cfg(test)]
            frames: 0,
            _subscriptions: vec![
                cx.subscribe_in(&width, window, |this, input, event, window, cx| {
                    this.size_typed(input, true, event, window, cx);
                }),
                cx.subscribe_in(&height, window, |this, input, event, window, cx| {
                    this.size_typed(input, false, event, window, cx);
                }),
                cx.observe_in(&session, window, |this, session, window, cx| {
                    let active = session.read(cx).active == this.display_id;
                    if this.active && !active {
                        this.selection.clear();
                        this.selected_app = None;
                        this.show_size(window, cx);
                    }
                    this.active = active;
                    cx.notify();
                }),
                // The recorder also reports every second that passes, which changes nothing here.
                cx.observe(&Recorder::global(cx), |this, recorder, cx| {
                    let recording = recorder.read(cx).phase() != Phase::Idle;
                    if this.recording != recording {
                        this.recording = recording;
                        cx.notify();
                    }
                }),
                // Only the action bar shows settings.
                cx.observe(&settings, |this, _, cx| {
                    if this.active {
                        cx.notify();
                    }
                }),
                cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            ],
            width,
            height,
            selection,
            selected_app: None,
        };
        this.show_size(window, cx);
        this
    }

    /// Whether another display may take over without losing anything.
    pub fn is_untouched(&self) -> bool {
        self.selection.rect.is_none() && !self.selection.is_dragging() && self.bar_grab.is_none()
    }

    /// Whether only part of the display would be recorded.
    pub fn crops(&self) -> bool {
        self.selection.crop().is_some()
    }

    fn save(&self, cx: &mut Context<Self>) {
        let saved = Saved {
            display_id: self.display_id,
            area: self.selection.rect,
            ratio: Some((self.selection.ratio.0, self.selection.ratio.1)),
            ratio_locked: self.selection.locked,
            advanced: self.advanced,
            bar: Some((self.bar.x, self.bar.y)),
        };
        match serde_json::to_value(saved) {
            Ok(value) => state::update_settings(cx, |settings| {
                settings.extra.insert(SETTINGS_KEY.into(), value);
            }),
            Err(error) => log::error!("Could not remember the selection: {error}"),
        }
    }

    /// Applies a change to the selection and remembers it.
    pub fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Selection),
    ) {
        self.selected_app = None;
        change(&mut self.selection);
        self.show_size(window, cx);
        // Full screen is a mode; the area to return to stays remembered.
        if !self.selection.is_fullscreen() {
            self.save(cx);
        }
        cx.notify();
    }

    pub fn select(&mut self, app: String, area: Rect, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(window, cx, |selection| {
            // A window rarely matches the locked ratio.
            selection.locked = false;
            selection.set(area);
        });
        self.selected_app = Some(app);
    }

    /// Updates the size fields, except the one being typed in.
    fn show_size(&self, window: &mut Window, cx: &mut Context<Self>) {
        let rect = self.selection.rect;
        for (input, value) in [
            (&self.width, rect.map(|rect| rect.width)),
            (&self.height, rect.map(|rect| rect.height)),
        ] {
            let text = value.map_or(String::new(), |value| value.to_string());
            input.update(cx, |input, cx| {
                if input.value() != text {
                    input.set_value(text, window, cx);
                }
            });
        }
    }

    fn size_typed(
        &mut self,
        input: &Entity<InputState>,
        is_width: bool,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.focus.focus(window, cx),
            InputEvent::Blur => {}
            _ => return,
        }
        let text = input.read(cx).value();
        let shown = self.selection.rect.map(|rect| {
            let value = if is_width { rect.width } else { rect.height };
            value.to_string()
        });
        if shown.as_deref().unwrap_or_default() == text.as_ref() {
            return;
        }
        match text.trim().parse::<u32>() {
            Ok(value) => {
                let value = Some(f64::from(value));
                self.edit(window, cx, |selection| {
                    if is_width {
                        selection.set_size(value, None);
                    } else {
                        selection.set_size(None, value);
                    }
                });
            }
            // Not a number: back to the last valid size.
            Err(_) => self.show_size(window, cx),
        }
    }

    pub fn toggle_advanced(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.advanced = !self.advanced;
        self.edit(window, cx, |selection| {
            if selection.is_fullscreen() {
                selection.toggle_fullscreen();
            }
            if selection.rect.is_none() {
                selection.set(selection.default_rect());
            }
        });
    }

    pub fn grab_bar(&mut self, event: &MouseDownEvent) {
        let pointer = at(event.position);
        self.bar_grab = Some(pos(pointer.x - self.bar.x, pointer.y - self.bar.y));
    }

    pub fn record(&mut self, cx: &mut Context<Self>) {
        if self.selection.rect.is_none() || recorder::phase(cx) != Phase::Idle {
            return;
        }
        recorder::start(
            Target {
                display_id: self.display_id,
                display: display_bounds(self.display_id, cx),
                crop: self.selection.crop(),
            },
            cx,
        );
    }

    fn pressed(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.pointer = at(event.position);
        self.focus.focus(window, cx);
        if event.click_count == 2 && self.selection.hit(self.pointer) == Hit::Inside {
            self.selection.release();
            return self.record(cx);
        }
        activate(self.display_id, cx);
        self.selected_app = None;
        self.selection.press(self.pointer);
        cx.notify();
    }

    fn moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.pointer = at(event.position);
        let screen = self.selection.screen;
        if let Some(grab) = self.bar_grab {
            let delta = pos(self.pointer.x - grab.x, self.pointer.y - grab.y);
            self.bar = slide(Pos::default(), delta, action_bar::SIZE, screen);
            return cx.notify();
        }
        if self.selection.is_dragging() {
            let Modifiers { shift, alt, .. } = event.modifiers;
            self.selection.drag_to(self.pointer, shift, alt);
            self.show_size(window, cx);
            return cx.notify();
        }
        if !self.active && may_follow_pointer(cx) {
            activate(self.display_id, cx);
        }
        // The cursor depends on what is below it.
        if self.cursor() != self.shown_cursor {
            cx.notify();
        }
    }

    fn released(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bar_grab.take().is_some() {
            return self.save(cx);
        }
        match self.selection.release() {
            Released::Nothing => {}
            Released::ClickedOutside => close(cx),
            Released::Changed => self.edit(window, cx, |_| {}),
        }
    }

    fn key_pressed(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let step = if event.keystroke.modifiers.shift {
            10.
        } else {
            1.
        };
        let typing = !self.focus.is_focused(window);
        match event.keystroke.key.as_str() {
            "escape" => close(cx),
            // These belong to the size field while it has the focus.
            _ if typing => return,
            "enter" => self.record(cx),
            "left" => self.edit(window, cx, |selection| selection.nudge(-step, 0.)),
            "right" => self.edit(window, cx, |selection| selection.nudge(step, 0.)),
            "up" => self.edit(window, cx, |selection| selection.nudge(0., -step)),
            "down" => self.edit(window, cx, |selection| selection.nudge(0., step)),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn cursor(&self) -> CursorStyle {
        if self.bar_grab.is_some() {
            return CursorStyle::ClosedHand;
        }
        if self.selection.is_moving() {
            return CursorStyle::ClosedHand;
        }
        match self.selection.hit(self.pointer) {
            _ if !self.active => CursorStyle::Crosshair,
            Hit::Handle(handle) => handle_cursor(handle),
            Hit::Inside if !self.selection.is_resizing() && !self.selection.covers_screen() => {
                CursorStyle::Arrow
            }
            _ => CursorStyle::Crosshair,
        }
    }

    /// The four dimmed areas around the selection.
    fn dims(&self, opacity: f32, scale: f32) -> impl Iterator<Item = Div> + use<> {
        let Area { width, height } = self.selection.screen;
        let hole = on_pixels(self.selection.rect.unwrap_or_default(), scale.into());
        let bottom = hole.y + hole.height;
        let right = hole.x + hole.width;
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        [
            rect(0., 0., width, hole.y),
            rect(0., bottom, width, height - bottom),
            rect(0., hole.y, hole.x, hole.height),
            rect(right, hole.y, width - right, hole.height),
        ]
        .into_iter()
        .map(move |rect| place(rect).bg(black().opacity(opacity)))
    }

    fn outline(&self, handles: bool, scale: f32) -> Option<Div> {
        let rect = on_pixels(self.selection.rect?, scale.into());
        // Whole device pixels, or rounding could move the line into the recording.
        let width = px(scale.round().max(1.) / scale);
        // Just outside, so the line is never part of the recording. An element's border covers
        // its children, so both lines are elements of their own.
        let line = || div().absolute().inset(-width).border(width);
        let handles = handles
            .then(|| self.selection.handles())
            .into_iter()
            .flatten()
            .map(|handle| {
                let center = handle.position(Rect {
                    x: 0.,
                    y: 0.,
                    ..rect
                });
                place(Rect {
                    x: center.x - 4.,
                    y: center.y - 4.,
                    width: 8.,
                    height: 8.,
                })
                .rounded_full()
                .bg(white())
                .border_1()
                .border_color(rgb(0x808080))
            });
        Some(
            place(rect)
                .child(line().border_color(white()))
                .child(line().border_dashed().border_color(black()))
                .children(handles),
        )
    }

    /// The size next to the pointer, on whichever side has room.
    fn size_tag(&self) -> Option<Div> {
        let rect = self.selection.rect?;
        let screen = self.selection.screen;
        let text = || {
            div()
                .flex()
                .flex_col()
                .child(rect.width.to_string())
                .child(rect.height.to_string())
        };
        let tag = div()
            .absolute()
            .p(px(10.))
            .text_size(px(6.))
            .line_height(px(7.))
            .child(
                div()
                    .relative()
                    .text_color(black())
                    // The shadow that keeps the text readable on dark windows.
                    .child(
                        text()
                            .absolute()
                            .left(px(1.))
                            .top(px(1.))
                            .text_color(white()),
                    )
                    .child(text()),
            );
        let (x, y) = (self.pointer.x, self.pointer.y);
        let tag = if screen.width - x < 40. {
            tag.right(length(screen.width - x))
        } else {
            tag.left(length(x))
        };
        Some(if screen.height - y < 35. {
            tag.bottom(length(screen.height - y))
        } else {
            tag.top(length(y))
        })
    }

    pub fn set_ratio(&mut self, ratio: Ratio, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(window, cx, |selection| selection.set_ratio(ratio));
    }
}

fn handle_cursor(handle: Handle) -> CursorStyle {
    match (handle.x, handle.y) {
        (0, _) => CursorStyle::ResizeUpDown,
        (_, 0) => CursorStyle::ResizeLeftRight,
        (x, y) if x == y => CursorStyle::ResizeUpLeftDownRight,
        _ => CursorStyle::ResizeUpRightDownLeft,
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.frames += 1;
        }
        let base = div().size_full().relative().overflow_hidden();
        let scale = window.scale_factor();
        // Reading the recorder here would redraw the overlay whenever it notifies.
        if self.recording {
            return base
                .children(self.dims(0.1, scale))
                .children(self.active.then(|| self.outline(false, scale)).flatten())
                .into_any_element();
        }
        // Not on a mere press, or the bar would flicker with each click on the full screen.
        let busy = self.selection.is_moving() || self.selection.is_resizing();
        let view = cx.entity();
        self.shown_cursor = self.cursor();
        base.id("overlay")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key_pressed))
            .cursor(self.shown_cursor)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            // Unlike element listeners these also fire while dragging past the edge.
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        window.on_mouse_event({
                            let view = view.clone();
                            move |event: &MouseMoveEvent, phase, window, cx| {
                                if phase.bubble() {
                                    view.update(cx, |this, cx| this.moved(event, window, cx));
                                }
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase.bubble() && event.button == MouseButton::Left {
                                view.update(cx, |this, cx| this.released(window, cx));
                            }
                        });
                    },
                )
                .size_0(),
            )
            .children(
                self.backdrop
                    .clone()
                    .map(|picture| img(picture).absolute().size_full()),
            )
            .children(self.dims(0.5, scale))
            .when(self.active, |this| {
                this.children(self.outline(!self.selection.is_moving(), scale))
            })
            .when(self.selection.is_resizing(), |this| {
                this.children(self.size_tag())
            })
            .when(self.active && !busy, |this| {
                this.child(action_bar::render(self, window, cx))
            })
            .into_any_element()
    }
}
