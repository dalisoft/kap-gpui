//! A field that records a keyboard shortcut.

use super::{
    accelerator,
    controls::MenuTrigger,
    icons::icon,
    style::{Palette, palette},
};
use gpui::{
    Animation, AnimationExt as _, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyDownEvent, Modifiers, ModifiersChangedEvent, MouseButton, Render, Role, Window,
    div, prelude::*, px,
};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use std::time::Duration;

/// Offered by the field's arrow.
const PRESETS: [&str; 4] = [
    "Command+Shift+3",
    "Command+Shift+4",
    "Command+Shift+5",
    "Command+Shift+6",
];

/// The new accelerator, empty when cleared.
pub struct ShortcutChanged(pub String);

pub struct ShortcutInput {
    value: String,
    focus: FocusHandle,
    /// Modifiers held while nothing else was pressed yet.
    held: Vec<String>,
    /// A key was pressed, so letting go of the modifiers means nothing.
    pressed: bool,
    /// Refused input so far; each one shakes the field.
    refused: usize,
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
            this.held.clear();
            this.pressed = false;
            cx.notify();
        })
        .detach();
        Self {
            value: value.into(),
            focus,
            held: Vec::new(),
            pressed: false,
            refused: 0,
        }
    }

    fn set(&mut self, value: String, cx: &mut Context<Self>) {
        if value != self.value {
            self.value = value.clone();
            cx.emit(ShortcutChanged(value));
        }
        cx.notify();
    }

    fn modifiers_changed(&mut self, event: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        let names = modifier_names(&event.modifiers);
        if names.is_empty() {
            if !self.held.is_empty() {
                self.fail(cx);
            }
            self.pressed = false;
            self.held.clear();
        } else if !self.pressed {
            self.held = names;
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
        self.held.clear();
        self.pressed = keystroke.modifiers.modified();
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
        self.refused += 1;
        cx.notify();
    }

    fn key(key: String, colors: &Palette) -> impl IntoElement + use<> {
        div()
            .flex()
            .items_center()
            .justify_center()
            .h(px(20.))
            .px(px(5.))
            .mr(px(2.))
            .rounded(px(4.))
            .border_1()
            .border_color(colors.key_border)
            .bg(colors.key_bg)
            .shadow(colors.input_shadow())
            .text_size(px(12.))
            .line_height(px(18.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(colors.title)
            .child(key)
    }
}

fn modifier_names(modifiers: &Modifiers) -> Vec<String> {
    [
        (modifiers.platform, "Command"),
        (modifiers.alt, "Alt"),
        (modifiers.control, "Control"),
        (modifiers.shift, "Shift"),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .map(|(_, name)| name.to_owned())
    .collect()
}

/// The original's `shake` keyframes.
fn shake(t: f32) -> f32 {
    const STOPS: [(f32, f32); 11] = [
        (0., 0.),
        (0.1, -1.),
        (0.2, 2.),
        (0.3, -4.),
        (0.4, 4.),
        (0.5, -4.),
        (0.6, 4.),
        (0.7, -4.),
        (0.8, 2.),
        (0.9, -1.),
        (1., 0.),
    ];
    STOPS
        .windows(2)
        .find(|pair| t <= pair[1].0)
        .map_or(0., |pair| {
            let ((from, x), (to, y)) = (pair[0], pair[1]);
            x + (y - x) * (t - from) / (to - from)
        })
}

impl Render for ShortcutInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let colors = palette(cx);
        let keys = if self.held.is_empty() {
            accelerator::display_keys(&self.value)
        } else {
            accelerator::display_keys(&self.held.join("+"))
        };
        let weak = cx.weak_entity();
        let presets =
            MenuTrigger::new("presets")
                .accessible(Role::Button, "Shortcut presets")
                .cursor_default()
                .flex_shrink_0()
                .child(icon("dropdown-arrow", px(24.)).text_color(colors.icon))
                .dropdown_menu(move |menu, _, _| {
                    PRESETS.iter().fold(menu, |menu, preset| {
                        let weak = weak.clone();
                        menu.item(
                            PopupMenuItem::new(
                                accelerator::display_keys(preset)
                                    .join(if cfg!(target_os = "macos") { "" } else { "+" }),
                            )
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |this, cx| this.set((*preset).into(), cx));
                            }),
                        )
                    })
                });
        let field = div()
            .id("shortcut")
            .role(Role::TextInput)
            .aria_label("Shortcut")
            .track_focus(&self.focus)
            .key_context("ShortcutInput")
            .on_key_down(cx.listener(Self::key_down))
            .on_modifiers_changed(cx.listener(|this, event, window, cx| {
                if this.focus.is_focused(window) {
                    this.modifiers_changed(event, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .h(px(24.))
            .min_w(px(96.))
            .p(px(1.))
            .rounded(px(3.))
            .border_1()
            .border_color(if focused {
                colors.focus_border
            } else {
                colors.input_border
            })
            .bg(colors.input_bg)
            .cursor_text()
            .child(
                div()
                    .flex()
                    .children(keys.into_iter().map(|key| Self::key(key, &colors))),
            )
            .child(presets);
        let field = if self.refused == 0 {
            field.into_any_element()
        } else {
            field
                .with_animation(
                    ("shake", self.refused),
                    Animation::new(Duration::from_millis(820)),
                    |field, t| field.left(px(shake(t))),
                )
                .into_any_element()
        };
        let (color, hover) = (colors.icon, colors.nav_hover);
        let clear = div()
            .id("clear")
            .group("clear")
            .role(Role::Button)
            .aria_label("Clear shortcut")
            .tab_index(0)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(24.))
            .ml(px(8.))
            .rounded(px(3.))
            .border_1()
            .border_color(colors.input_border)
            .bg(colors.input_bg)
            .focus(move |style| style.border_color(colors.kap))
            .child(
                icon("cancel", px(20.))
                    .text_color(color)
                    .group_hover("clear", move |style| style.text_color(hover)),
            )
            .on_click(cx.listener(|this, _, _, cx| this.set(String::new(), cx)));
        div().flex().child(field).child(clear)
    }
}
