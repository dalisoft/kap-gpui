//! A small message window, because Kap usually has no window a native sheet could belong to.
use gpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, SharedString, Task, TitlebarOptions, Window,
    WindowBounds, WindowKind, WindowOptions, div, prelude::*, px, size,
};
use gpui_component::{
    ActiveTheme as _, Root,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};

struct Dialog {
    title: SharedString,
    detail: SharedString,
    buttons: Vec<SharedString>,
    /// Closing the window drops it, which answers `None`.
    answer: async_channel::Sender<usize>,
    focus: FocusHandle,
}

impl Dialog {
    fn answer(&self, index: usize, window: &mut Window) {
        let _ = self.answer.try_send(index);
        window.remove_window();
    }
}

impl Render for Dialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let last = self.buttons.len() - 1;
        v_flex()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, _| {
                match event.keystroke.key.as_str() {
                    "enter" => this.answer(last, window),
                    "escape" => window.remove_window(),
                    _ => {}
                }
            }))
            .size_full()
            .gap_2()
            .px_5()
            .pt(px(36.))
            .pb_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .id("detail")
                    .flex_1()
                    .overflow_y_scroll()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.detail.clone()),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .children(self.buttons.iter().enumerate().map(|(index, label)| {
                        Button::new(index)
                            .label(label.clone())
                            .when(index == last, |button| button.primary())
                            .on_click(cx.listener(move |this, _, window, _| {
                                this.answer(index, window);
                            }))
                    })),
            )
    }
}

/// Shows a question. The last button is the default; closing the window answers `None`.
pub fn ask(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    buttons: &[&'static str],
    cx: &mut App,
) -> Task<Option<usize>> {
    let (title, detail) = (title.into(), detail.into());
    let (answer, answered) = async_channel::bounded(1);
    // Grows with the text up to a point, after which it scrolls.
    let lines: usize = detail.lines().map(|line| 1 + line.len() / 62).sum();
    let bounds = Bounds::centered(
        None,
        size(px(460.), px(130. + 20. * lines.min(12) as f32)),
        cx,
    );
    let buttons = buttons.iter().map(|label| (*label).into()).collect();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Kap".into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: None,
        }),
        // Above the editor, but not above system dialogs.
        kind: WindowKind::Floating,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| Dialog {
            title,
            detail,
            buttons,
            answer,
            focus: cx.focus_handle(),
        });
        let focus = view.read(cx).focus.clone();
        focus.focus(window, cx);
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |_| {
        if let Err(error) = opened.await {
            log::error!("Could not show a message: {error}");
        }
    })
    .detach();
    cx.activate(true);
    cx.background_spawn(async move { answered.recv().await.ok() })
}

pub fn error(title: impl Into<SharedString>, detail: impl Into<SharedString>, cx: &mut App) {
    let (title, detail) = (title.into(), detail.into());
    log::error!("{title} {detail}");
    ask(title, detail, &["OK"], cx).detach();
}
