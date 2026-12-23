//! A field that records a keyboard shortcut.

use super::accelerator;
use gpui::{
    ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    Render, SharedString, Window, div, prelude::*, px,
};
use gpui_component::{
    ActiveTheme, IconName, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
};

/// The new accelerator, empty when cleared.
pub struct ShortcutChanged(pub String);

pub struct ShortcutInput {
    value: String,
    focus: FocusHandle,
    error: bool,
}

impl EventEmitter<ShortcutChanged> for ShortcutInput {}

impl Focusable for ShortcutInput {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ShortcutInput {
    pub fn new(value: impl Into<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        cx.on_blur(&focus, window, |this, _, cx| {
            this.error = false;
            cx.notify();
        })
        .detach();
        Self {
            value: value.into(),
            focus,
            error: false,
        }
    }

    fn set(&mut self, value: String, cx: &mut Context<Self>) {
        self.error = false;
        if value != self.value {
            self.value = value.clone();
            cx.emit(ShortcutChanged(value));
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if !keystroke.modifiers.modified() {
            match keystroke.key.as_str() {
                "tab" => return,
                "escape" => {
                    window.blur(cx);
                    cx.stop_propagation();
                    return;
                }
                "backspace" | "delete" => {
                    self.set(String::new(), cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        // Pressing a modifier alone may arrive as a key on some platforms.
        if matches!(
            keystroke.key.as_str(),
            "" | "shift" | "control" | "alt" | "platform" | "function"
        ) {
            return;
        }
        cx.stop_propagation();
        if keystroke.modifiers.secondary(cx)
            && keystroke.modifiers.number_of_modifiers() == 1
            && keystroke.key == "v"
        {
            let pasted = cx
                .read_from_clipboard()
                .as_ref()
                .and_then(ClipboardItem::text)
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty() && accelerator::is_valid(text));
            match pasted {
                Some(text) => self.set(text, cx),
                None => self.fail(cx),
            }
            return;
        }
        match accelerator::from_keystroke(keystroke) {
            Some(value) => self.set(value, cx),
            None => self.fail(cx),
        }
    }

    fn fail(&mut self, cx: &mut Context<Self>) {
        self.error = true;
        cx.notify();
    }
}

impl Render for ShortcutInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let theme = cx.theme();
        let hint: Option<SharedString> = if self.error {
            Some("Add Ctrl, Alt or Command".into())
        } else if focused && self.value.is_empty() {
            Some("Press a shortcut".into())
        } else if self.value.is_empty() {
            Some("Not set".into())
        } else {
            None
        };
        h_flex()
            .id("shortcut")
            .track_focus(&self.focus)
            .key_context("ShortcutInput")
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .h(px(28.))
            .min_w(px(190.))
            .px_2()
            .gap_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(if self.error {
                theme.danger
            } else if focused {
                theme.ring
            } else {
                theme.input
            })
            .text_xs()
            .children(hint.map(|hint| {
                div()
                    .flex_1()
                    .text_color(if self.error {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(hint)
            }))
            .when(!self.error, |field| {
                field.children(
                    accelerator::display_keys(&self.value)
                        .into_iter()
                        .map(|key| {
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.muted)
                                .child(key)
                        }),
                )
            })
            .when(!self.value.is_empty() && !self.error, |field| {
                field.child(div().flex_1()).child(
                    Button::new("clear")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Clear shortcut")
                        .on_click(cx.listener(|this, _, _, cx| this.set(String::new(), cx))),
                )
            })
    }
}
