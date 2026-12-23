//! Controls shared by the action bar and the portal window.
use gpui::{
    App, ClickEvent, Div, ElementId, Hsla, MouseButton, SharedString, Stateful, Window, black, div,
    hsla, linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba, white,
};
use gpui_component::{Icon, tooltip::Tooltip};
use gpui_kit_assets::IconName;

#[derive(Clone, Copy)]
pub struct Palette {
    pub bar: Hsla,
    pub bar_border: Hsla,
    pub text: Hsla,
    pub icon: Hsla,
    pub icon_active: Hsla,
    pub hover: Hsla,
    pub field: Hsla,
    pub field_border: Hsla,
}

impl Palette {
    pub fn of(window: &Window) -> Self {
        use gpui::WindowAppearance::{Dark, VibrantDark};
        if matches!(window.appearance(), Dark | VibrantDark) {
            Self {
                bar: rgb(0x222222).into(),
                bar_border: rgba(0xffffff1f).into(),
                text: white(),
                icon: rgba(0xffffff99).into(),
                icon_active: white(),
                hover: rgba(0xffffff14).into(),
                field: rgba(0xffffff14).into(),
                field_border: rgba(0xffffff14).into(),
            }
        } else {
            Self {
                bar: white(),
                bar_border: rgba(0x0000001a).into(),
                text: black(),
                icon: rgba(0x00000099).into(),
                icon_active: rgb(0x007aff).into(),
                hover: rgba(0x0000000d).into(),
                field: white(),
                field_border: rgb(0xdbdbdb).into(),
            }
        }
    }
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<SharedString>,
    active: bool,
    palette: Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .flex_none()
        .size(px(36.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(palette.hover))
        .child(Icon::new(icon).size(px(20.)).text_color(if active {
            palette.icon_active
        } else {
            palette.icon
        }))
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        // The bar below would start moving.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

/// The red button. `ready` is false while there is nothing to record yet.
pub fn record_button(
    ready: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let red = linear_gradient(
        180.,
        linear_color_stop(rgb(0xff6159), 0.),
        linear_color_stop(rgb(0xff3a30), 1.),
    );
    div()
        .id("record")
        .flex_none()
        .size(px(48.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(red)
        .border_2()
        .border_color(rgb(0xff3b30))
        .child(
            div()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(white())
                .when(!ready, |inner| {
                    inner.child(div().size(px(20.)).rounded_full().bg(red))
                }),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(ready, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.opacity(0.9))
                .active(|style| style.opacity(0.75))
                .on_click(on_click)
        })
        .tooltip(move |window, cx| {
            Tooltip::new(if ready {
                "Record"
            } else {
                "Drag over the screen to select an area"
            })
            .build(window, cx)
        })
}

pub fn shadow() -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: hsla(0., 0., 0., 0.35),
        offset: gpui::point(px(0.), px(12.)),
        blur_radius: px(32.),
        spread_radius: px(0.),
        inset: false,
    }]
}
