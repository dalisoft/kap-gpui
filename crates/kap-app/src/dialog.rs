//! A small message window, because Kap usually has no window a native sheet could belong to.
use crate::ui::{
    icons::app_icon,
    style::{Palette, palette},
};
use gpui::{
    App, Bounds, Context, FocusHandle, FontWeight, IndentAdjustment, KeyDownEvent, LineFragment,
    PathPromptOptions, Role, SharedString, Task, TextRun, TitlebarOptions, Window, WindowBounds,
    WindowKind, WindowOptions, WindowTextSystem, div, font, img, prelude::*, px, size,
};
use gpui_component::Root;
use std::path::{Path, PathBuf};

/// The original's smallest window, the title bar of macOS included.
const WIDTH: f32 = 420.;
const MIN_HEIGHT: f32 = 122.;
/// The icon with its padding.
const ICON_COLUMN: f32 = 106.;
/// Between the text or the buttons and the edge.
const MARGIN: f32 = 24.;
const BUTTON_TEXT: f32 = 12.5;
const BUTTON_PADDING: f32 = 20.;
const BUTTON_GAP: f32 = 16.;
const DETAIL_LINE: f32 = 13.5;
const TITLE_LINE: f32 = 15.;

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

    fn button(
        &self,
        index: usize,
        label: SharedString,
        colors: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let default = index + 1 == self.buttons.len();
        let (kap, dark) = (colors.kap, colors.dark);
        let bright = gpui::white().opacity(0.2);
        div()
            .id(index)
            .role(Role::Button)
            .aria_label(label.clone())
            .flex_shrink_0()
            .debug_selector(|| format!("dialog-button-{index}"))
            .px(px(BUTTON_PADDING))
            .py(px(4.))
            .rounded(px(4.))
            .text_size(px(BUTTON_TEXT))
            .line_height(px(15.))
            .text_color(colors.title)
            .whitespace_nowrap()
            .map(|button| {
                if dark {
                    button
                        .bg(if default {
                            bright
                        } else {
                            gpui::white().opacity(0.1)
                        })
                        .active(move |style| style.bg(bright))
                } else {
                    button
                        .bg(gpui::rgb(0xefefef))
                        .border_1()
                        .border_color(if default {
                            kap.into()
                        } else {
                            gpui::black().opacity(0.2)
                        })
                        .shadow(vec![gpui::BoxShadow {
                            color: gpui::black().opacity(0.05),
                            offset: gpui::point(px(0.), px(1.)),
                            blur_radius: px(0.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        .active(move |style| style.border_color(kap))
                }
            })
            .child(label)
            .on_click(cx.listener(move |this, _, window, _| this.answer(index, window)))
    }
}

impl Render for Dialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let last = self.buttons.len().saturating_sub(1);
        let buttons: Vec<_> = self
            .buttons
            .clone()
            .into_iter()
            .enumerate()
            .map(|(index, label)| self.button(index, label, &colors, cx))
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .pt(px(24.))
            .pr(px(MARGIN))
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(TITLE_LINE))
                    .font_weight(FontWeight::BOLD)
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .id("detail")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .mt(px(8.))
                    .text_size(px(11.25))
                    .line_height(px(DETAIL_LINE))
                    .child(self.detail.clone()),
            );
        div()
            .flex()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, _| {
                match event.keystroke.key.as_str() {
                    "enter" => this.answer(last, window),
                    "escape" => window.remove_window(),
                    _ => {}
                }
            }))
            .bg(colors.dialog_background)
            .text_color(colors.title)
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(24.))
                    .child(img(app_icon()).size(px(58.))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(body)
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .justify_end()
                            .gap(px(BUTTON_GAP))
                            .pt(px(16.))
                            .pr(px(MARGIN))
                            .pb(px(16.))
                            .children(buttons),
                    ),
            )
    }
}

/// How wide the window must be for all of its buttons.
fn width_for(buttons: &[SharedString], cx: &App) -> f32 {
    let text_system = WindowTextSystem::new(cx.text_system().clone());
    let texts: f32 = buttons
        .iter()
        .map(|label| {
            let run = TextRun {
                len: label.len(),
                font: font(".SystemUIFont"),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = text_system.layout_line(label, px(BUTTON_TEXT), &[run], None);
            // With the borders.
            f32::from(line.width).ceil() + 2. * BUTTON_PADDING + 2.
        })
        .sum();
    let gaps = BUTTON_GAP * buttons.len().saturating_sub(1) as f32;
    (ICON_COLUMN + texts + gaps + MARGIN).max(WIDTH)
}

/// How many lines `text` takes in a dialog of this width.
fn lines(text: &str, size: f32, width: f32, cx: &App) -> usize {
    let mut wrapper = cx
        .text_system()
        .line_wrapper(font(".SystemUIFont"), px(size));
    text.lines()
        .map(|line| {
            let fragments = [LineFragment::text(line)];
            1 + wrapper
                .wrap_line(
                    &fragments,
                    px(width - ICON_COLUMN - MARGIN),
                    IndentAdjustment::NoIndent,
                )
                .count()
        })
        .sum()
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
    let buttons: Vec<SharedString> = buttons.iter().map(|label| (*label).into()).collect();
    let width = width_for(&buttons, cx);
    // Grows with the text up to a point, after which it scrolls.
    let title_height = TITLE_LINE * lines(&title, 12.5, width, cx) as f32;
    let detail_height = (DETAIL_LINE * lines(&detail, 11.25, width, cx) as f32).min(400.);
    // Padding above, between and around the buttons, which are 25 high.
    let height = (24. + title_height + 8. + detail_height + 16. + 25. + 16.).max(MIN_HEIGHT);
    // Where the user just clicked, which may not be the main display.
    let display = crate::native::pointer_display()
        .and_then(|id| {
            cx.displays()
                .into_iter()
                .find(|display| u64::from(display.id()) == id)
        })
        .map(|display| display.id());
    let bounds = Bounds::centered(display, size(px(width), px(height)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: display,
        // macOS decides about the desktop when it shows the window, so `bring_forward` does that.
        show: cfg!(not(target_os = "macos")),
        titlebar: Some(TitlebarOptions {
            // The original's title bar is empty, but others name the window after it.
            title: Some(if cfg!(target_os = "macos") { "" } else { "Kap" }.into()),
            appears_transparent: false,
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
    cx.spawn(async move |cx| match opened.await {
        Ok(window) => cx.update(|cx| {
            let _ = window.update(cx, |_, window, _| bring_forward(window));
        }),
        Err(error) => log::error!("Could not show a message: {error}"),
    })
    .detach();
    cx.activate(true);
    cx.background_spawn(async move { answered.recv().await.ok() })
}

/// Asks for a new file. `None` means that the user canceled.
pub fn save_file(
    dir: &Path,
    name: &str,
    window: &Window,
    cx: &App,
) -> Task<Result<Option<PathBuf>, String>> {
    #[cfg(target_os = "macos")]
    if let Some(window) = crate::native::NativeWindow::of(window) {
        let (dir, name) = (dir.to_owned(), name.to_owned());
        return cx.spawn(async move |_| sheet_answer(window.save_file(&dir, &name)).await);
    }
    let _ = window;
    let answer = cx.prompt_for_new_path(dir, Some(name));
    cx.background_spawn(async move {
        match answer.await {
            Ok(chosen) => chosen.map_err(|error| error.to_string()),
            Err(_) => Ok(None),
        }
    })
}

/// Asks for a folder. `button` is what confirms it.
pub fn choose_folder(
    button: &'static str,
    window: &Window,
    cx: &App,
) -> Task<Result<Option<PathBuf>, String>> {
    #[cfg(target_os = "macos")]
    if let Some(window) = crate::native::NativeWindow::of(window) {
        return cx.spawn(async move |_| sheet_answer(window.choose_folder(button)).await);
    }
    let _ = window;
    let answer = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(button.into()),
    });
    cx.background_spawn(async move {
        match answer.await {
            Ok(Ok(chosen)) => Ok(chosen.and_then(|paths| paths.into_iter().next())),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Ok(None),
        }
    })
}

#[cfg(target_os = "macos")]
async fn sheet_answer(
    sheet: Option<async_channel::Receiver<crate::native::Chosen>>,
) -> Result<Option<PathBuf>, String> {
    let failed = || "macOS did not show it.".to_owned();
    match sheet.ok_or_else(failed)?.recv().await {
        Ok(chosen) => chosen.map_err(|()| failed()),
        // Its window was closed.
        Err(_) => Ok(None),
    }
}

/// An unseen question would block the window it is about.
fn bring_forward(window: &mut Window) {
    window.activate_window();
    #[cfg(target_os = "macos")]
    if let Some(window) = crate::native::NativeWindow::of(window) {
        window.keep_visible();
    }
}

/// Shows the open questions again, for a user who overlooked them.
pub fn show_open(cx: &mut App) {
    for window in cx.windows() {
        let _ = window.update(cx, |_, window, cx| {
            let root = window.root::<Root>().flatten();
            if root.is_some_and(|root| root.read(cx).view().clone().downcast::<Dialog>().is_ok()) {
                bring_forward(window);
            }
        });
    }
    cx.activate(true);
}

pub fn error(title: impl Into<SharedString>, detail: impl Into<SharedString>, cx: &mut App) {
    let (title, detail) = (title.into(), detail.into());
    log::error!("{title} {detail}");
    ask(title, detail, &["OK"], cx).detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    fn every_button_is_inside_the_window(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let width = |buttons: &[&'static str]| {
            let answer = cx.update(|cx| ask("Question", "Detail", buttons, cx));
            cx.run_until_parked();
            let window = *cx.windows().last().unwrap();
            let cx = &mut VisualTestContext::from_window(window, cx);
            let mut bounds = |index: usize| {
                let name: &'static str = format!("dialog-button-{index}").leak();
                cx.debug_bounds(name).unwrap()
            };
            let (first, last) = (bounds(0), bounds(buttons.len() - 1));
            let width = cx.update(|window, _| window.viewport_size().width);
            assert!(first.left() >= px(ICON_COLUMN), "{first:?}");
            assert!(last.right() <= width - px(MARGIN), "{last:?} of {width}");
            cx.update(|window, _| window.remove_window());
            drop(answer);
            width
        };
        assert_eq!(width(&["OK"]), px(WIDTH));
        assert!(width(&["Cancel", "Turn Off Key Presses", "Open System Settings"]) > px(WIDTH));
    }
}
