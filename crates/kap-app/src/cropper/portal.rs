//! Shown where apps can't draw over a chosen part of the screen, which is the case on Wayland.
//! The desktop asks what to share once recording starts.
use super::{
    action_bar::{microphone_button, settings_button},
    close, current_mut,
    widgets::{Palette, record_button},
};
use crate::{
    recorder::{self, Target},
    state::{self, AppState},
};
use gpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Render, Subscription, Task, TitlebarOptions,
    Window, WindowBounds, WindowKind, WindowOptions, div, prelude::*, px, size,
};
use gpui_component::Root;

struct Portal {
    focus: FocusHandle,
    _subscriptions: [Subscription; 2],
}

pub fn open(cx: &mut App) -> Task<()> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(320.), px(170.)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Kap".into()),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        is_resizable: false,
        app_id: Some("com.wulkano.kap.native".into()),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let handle = window.window_handle();
        if let Some(open) = current_mut(cx) {
            open.portal = Some(handle);
        }
        let settings = AppState::global(cx).settings.clone();
        let view = cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            Portal {
                focus,
                _subscriptions: [
                    cx.observe(&settings, |_, _, cx| cx.notify()),
                    cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
                ],
            }
        });
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |_| {
        if let Err(error) = opened.await {
            log::error!("Could not open the recording window: {error}");
        }
    })
}

fn record(cx: &mut App) {
    recorder::start(Target::default(), cx);
}

impl Render for Portal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::of(window);
        div()
            .track_focus(&self.focus)
            .on_key_down(
                |event: &KeyDownEvent, _, cx| match event.keystroke.key.as_str() {
                    "escape" => close(cx),
                    "enter" => record(cx),
                    _ => {}
                },
            )
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .bg(palette.bar)
            .text_color(palette.text)
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(24.))
                    .child(microphone_button(state::settings(cx).record_audio, palette))
                    .child(record_button(true, |_, _, cx| record(cx)))
                    .child(settings_button(palette)),
            )
            .child(
                div()
                    .text_color(palette.icon)
                    .child("Your desktop will ask what to record."),
            )
    }
}
