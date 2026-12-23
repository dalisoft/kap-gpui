//! Stops and pauses the recording from a window, on desktops without a tray.
use crate::{
    commands::format_time,
    recorder::{self, Phase, Recorder},
    tray,
};
use gpui::{
    AnyWindowHandle, App, Bounds, Context, Global, Render, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowKind, WindowOptions, div, prelude::*, px, size,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Root,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};

#[derive(Default)]
struct State {
    window: Option<AnyWindowHandle>,
    /// The phase of the last change, to see recordings begin and end.
    phase: Phase,
}
impl Global for State {}

struct Controls {
    _recorder: Subscription,
}

pub fn init(cx: &mut App) {
    cx.observe(&Recorder::global(cx), |_, cx| {
        let phase = recorder::phase(cx);
        let before = std::mem::replace(&mut cx.default_global::<State>().phase, phase);
        if phase == Phase::Idle {
            close(cx);
        } else if before == Phase::Idle && !tray::is_available(cx) {
            // Reachable from the taskbar without being part of the recording.
            open(true, cx);
        }
    })
    .detach();
}

/// Shows the window in front, also when it was minimized or closed.
pub fn show(cx: &mut App) {
    // A new window, because Wayland can't restore a minimized one.
    close(cx);
    open(false, cx);
}

fn close(cx: &mut App) {
    let Some(window) = cx.default_global::<State>().window.take() else {
        return;
    };
    // The caller may be handling one of its clicks.
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    });
}

fn open(minimized: bool, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(300.), px(120.)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Kap is recording".into()),
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        focus: !minimized,
        is_resizable: false,
        app_id: Some("com.wulkano.kap.native".into()),
        ..Default::default()
    };
    let opened = cx.open_window(options, move |window, cx| {
        cx.default_global::<State>().window = Some(window.window_handle());
        if minimized {
            window.minimize_window();
        } else {
            window.activate_window();
        }
        let view = cx.new(|cx| Controls {
            _recorder: cx.observe(&Recorder::global(cx), |_, _, cx| cx.notify()),
        });
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |_| {
        if let Err(error) = opened.await {
            log::error!("Could not show the recording's controls: {error}");
        }
    })
    .detach();
}

impl Render for Controls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recorder = Recorder::global(cx).read(cx);
        let (phase, time) = (recorder.phase(), format_time(recorder.elapsed()));
        let paused = phase == Phase::Paused;
        let running = paused || phase == Phase::Recording;
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(div().child(if paused {
                format!("{time} (paused)")
            } else {
                time
            }))
            .child(
                h_flex()
                    .gap_2()
                    .when(kap_capture::capabilities().pause, |row| {
                        row.child(
                            Button::new("pause")
                                .label(if paused { "Resume" } else { "Pause" })
                                .disabled(!running)
                                .on_click(move |_, _, cx| {
                                    if paused {
                                        recorder::resume(cx);
                                    } else {
                                        recorder::pause(cx);
                                    }
                                }),
                        )
                    })
                    .child(
                        Button::new("stop")
                            .label("Stop")
                            .primary()
                            .disabled(!running && phase != Phase::Starting)
                            .on_click(|_, _, cx| recorder::stop(cx)),
                    ),
            )
    }
}
