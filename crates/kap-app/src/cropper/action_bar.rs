//! The floating bar with the record button, and the list of windows above it.
use super::{
    close,
    geometry::{Area, Pos, RATIOS, pos},
    overlay::{Overlay, SetRatio, show_menu},
    pick, start_picking,
    widgets::{Palette, icon_button, record_button, shadow},
};
use crate::{commands, state};
use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, MouseButton, MouseDownEvent, SharedString,
    Window, div, prelude::*, px,
};
use gpui_component::{
    Icon, Sizable as _,
    input::{Input, InputState},
    native_menu::NativeMenu,
};
use gpui_kit_assets::IconName;
use kap_capture::WindowInfo;

pub const SIZE: Area = Area {
    width: 464.,
    height: 64.,
};
const LIST: Area = Area {
    width: 320.,
    height: 280.,
};

pub fn default_position(screen: Area) -> Pos {
    pos(
        ((screen.width - SIZE.width) / 2.).max(0.).round(),
        (screen.height * 0.8)
            .min(screen.height - SIZE.height)
            .max(0.)
            .round(),
    )
}

pub fn render(this: &Overlay, window: &mut Window, cx: &mut Context<Overlay>) -> impl IntoElement {
    let palette = Palette::of(window);
    let side = || {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_around()
            .px(px(12.))
    };
    let (left, right) = if this.advanced {
        size_controls(this, palette, cx)
    } else {
        main_controls(this, palette, cx)
    };
    let bar = div()
        .id("action-bar")
        .absolute()
        .left(px(this.bar.x as f32))
        .top(px(this.bar.y as f32))
        .w(px(SIZE.width as f32))
        .h(px(SIZE.height as f32))
        .flex()
        .items_center()
        .rounded(px(10.))
        .bg(palette.bar)
        .border_1()
        .border_color(palette.bar_border)
        .shadow(shadow())
        .text_color(palette.text)
        .text_size(px(12.))
        // Keeps the overlay below from starting a selection.
        .occlude()
        .cursor_default()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.grab_bar(event);
                cx.stop_propagation();
            }),
        )
        .child(side().children(left))
        .child(record_button(
            this.selection.rect.is_some(),
            cx.listener(|this, _, _, cx| this.record(cx)),
        ))
        .child(side().children(right));
    div().children(window_list(this, palette, cx)).child(bar)
}

fn main_controls(
    this: &Overlay,
    palette: Palette,
    cx: &mut Context<Overlay>,
) -> (Vec<AnyElement>, Vec<AnyElement>) {
    let picking = this.session.read(cx).picking.is_some();
    let fullscreen = this.selection.is_fullscreen();
    let microphone = state::settings(cx).record_audio;
    let left = vec![
        icon_button(
            "size",
            IconName::Crop,
            "Size and aspect ratio",
            false,
            palette,
            cx.listener(|this, _, window, cx| this.toggle_advanced(window, cx)),
        )
        .into_any_element(),
        icon_button(
            "window",
            IconName::AppWindow,
            "Select a window",
            picking,
            palette,
            cx.listener(move |this, _, _, cx| {
                if picking {
                    this.session.update(cx, |session, cx| {
                        session.picking = None;
                        cx.notify();
                    });
                } else {
                    start_picking(cx);
                }
            }),
        )
        .into_any_element(),
        icon_button(
            "fullscreen",
            if fullscreen {
                IconName::Minimize
            } else {
                IconName::Maximize
            },
            if fullscreen {
                "Leave full screen"
            } else {
                "Full screen"
            },
            fullscreen,
            palette,
            cx.listener(|this, _, window, cx| {
                this.edit(window, cx, |selection| selection.toggle_fullscreen());
            }),
        )
        .into_any_element(),
    ];
    let right = vec![
        microphone_button(microphone, palette).into_any_element(),
        settings_button(palette).into_any_element(),
        icon_button("close", IconName::X, "Close", false, palette, |_, _, cx| {
            close(cx)
        })
        .into_any_element(),
    ];
    (left, right)
}

pub fn microphone_button(on: bool, palette: Palette) -> impl IntoElement {
    icon_button(
        "microphone",
        if on { IconName::Mic } else { IconName::MicOff },
        "Microphone",
        on,
        palette,
        |event: &ClickEvent, window, cx| {
            show_menu(commands::microphone_menu(cx), event.position(), window, cx);
        },
    )
}

pub fn settings_button(palette: Palette) -> impl IntoElement {
    icon_button(
        "settings",
        IconName::Settings,
        "Settings",
        false,
        palette,
        |event: &ClickEvent, window, cx| {
            show_menu(commands::cropper_menu(cx), event.position(), window, cx);
        },
    )
}

fn size_controls(
    this: &Overlay,
    palette: Palette,
    cx: &mut Context<Overlay>,
) -> (Vec<AnyElement>, Vec<AnyElement>) {
    let ratio = this.selection.ratio;
    let locked = this.selection.locked;
    let left = vec![
        icon_button(
            "back",
            IconName::ChevronLeft,
            "Back",
            false,
            palette,
            cx.listener(|this, _, _, cx| {
                this.advanced = false;
                cx.notify();
            }),
        )
        .into_any_element(),
        div()
            .id("ratio")
            .w(px(78.))
            .h(px(32.))
            .px(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .rounded(px(6.))
            .bg(palette.field)
            .border_1()
            .border_color(palette.field_border)
            .cursor_pointer()
            .child(SharedString::from(ratio.to_string()))
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(px(14.))
                    .text_color(palette.icon),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |event, window, cx| {
                let presets = RATIOS.into_iter().fold(NativeMenu::new(), |menu, preset| {
                    menu.menu_with_check(
                        preset.to_string(),
                        preset == ratio,
                        Box::new(SetRatio(preset.0, preset.1)),
                    )
                });
                presets.show(event.position(), window, cx);
            })
            .into_any_element(),
        icon_button(
            "lock",
            if locked {
                IconName::Lock
            } else {
                IconName::LockOpen
            },
            if locked {
                "Unlock the aspect ratio"
            } else {
                "Lock the aspect ratio"
            },
            locked,
            palette,
            cx.listener(|this, _, window, cx| {
                this.edit(window, cx, |selection| selection.toggle_lock());
            }),
        )
        .into_any_element(),
    ];
    let field = |input: &Entity<InputState>, id: &'static str| {
        div()
            .id(id)
            .w(px(62.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Input::new(input)
                    .small()
                    .text_color(palette.text)
                    .bg(palette.field),
            )
            .into_any_element()
    };
    let right = vec![
        field(&this.width, "width"),
        icon_button(
            "swap",
            IconName::ArrowLeftRight,
            "Swap width and height",
            false,
            palette,
            cx.listener(|this, _, window, cx| {
                this.edit(window, cx, |selection| selection.swap());
            }),
        )
        .into_any_element(),
        field(&this.height, "height"),
    ];
    (left, right)
}

fn window_list(this: &Overlay, palette: Palette, cx: &mut Context<Overlay>) -> Option<Div> {
    let picking = this.session.read(cx).picking.as_ref()?;
    let hovered = picking.hovered;
    let content = match (&picking.windows, &picking.problem) {
        (None, _) => message("Looking for windows…", palette).into_any_element(),
        (_, Some(problem)) => message(problem.clone(), palette).into_any_element(),
        (Some(windows), _) if windows.is_empty() => {
            message("There are no windows to record.", palette).into_any_element()
        }
        (Some(windows), _) => div()
            .id("windows")
            .size_full()
            .p(px(6.))
            .overflow_y_scroll()
            .children(
                windows
                    .clone()
                    .into_iter()
                    .map(|window| window_row(window, hovered, palette, cx)),
            )
            .into_any_element(),
    };
    // Above the bar, or below it when it is near the top.
    let gap = 10.;
    let top = if this.bar.y >= LIST.height + gap {
        this.bar.y - LIST.height - gap
    } else {
        this.bar.y + SIZE.height + gap
    };
    Some(
        div()
            .absolute()
            .left(px((this.bar.x + (SIZE.width - LIST.width) / 2.) as f32))
            .top(px(top as f32))
            .w(px(LIST.width as f32))
            .h(px(LIST.height as f32))
            .rounded(px(10.))
            .overflow_hidden()
            .bg(palette.bar)
            .border_1()
            .border_color(palette.bar_border)
            .shadow(shadow())
            .text_color(palette.text)
            .text_size(px(13.))
            .occlude()
            .cursor_default()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(content),
    )
}

fn message(text: impl Into<SharedString>, palette: Palette) -> Div {
    div()
        .size_full()
        .p(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .text_center()
        .text_color(palette.icon)
        .child(text.into())
}

fn window_row(
    window: WindowInfo,
    hovered: Option<u64>,
    palette: Palette,
    cx: &mut Context<Overlay>,
) -> impl IntoElement + use<> {
    let id = window.id;
    let (app, title) = (window.app_name.clone(), window.title.clone());
    div()
        .id(("window", id))
        .flex()
        .gap(px(8.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(hovered == Some(id), |row| row.bg(palette.hover))
        .child(div().flex_none().child(SharedString::from(app)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(palette.icon)
                .child(SharedString::from(title)),
        )
        .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
            if !inside {
                return;
            }
            this.session.update(cx, |session, cx| {
                if let Some(picking) = &mut session.picking {
                    picking.hovered = Some(id);
                    cx.notify();
                }
            });
        }))
        .on_click(move |_, _, cx| pick(&window, cx))
}
