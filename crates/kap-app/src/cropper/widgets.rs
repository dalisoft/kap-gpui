//! Controls shared by the action bar and the portal window, with the sizes and colors of Kap 3.
use gpui::{
    App, ClickEvent, Div, ElementId, Hsla, MouseButton, Stateful, Window, black, div, hsla,
    prelude::*, px, rgb, rgba, svg, white,
};

/// The icons of Kap 3.
pub mod icons {
    pub const APPLICATIONS: &[u8] = include_bytes!("../../assets/icons/applications.svg");
    pub const BACK: &[u8] = include_bytes!("../../assets/icons/back.svg");
    pub const CROP: &[u8] = include_bytes!("../../assets/icons/crop.svg");
    pub const DROPDOWN: &[u8] = include_bytes!("../../assets/icons/dropdown-arrow.svg");
    pub const EXIT_FULLSCREEN: &[u8] = include_bytes!("../../assets/icons/exit-fullscreen.svg");
    pub const FULLSCREEN: &[u8] = include_bytes!("../../assets/icons/fullscreen.svg");
    pub const LINK: &[u8] = include_bytes!("../../assets/icons/link.svg");
    pub const MORE: &[u8] = include_bytes!("../../assets/icons/more.svg");
    pub const SWAP: &[u8] = include_bytes!("../../assets/icons/swap.svg");
}

pub const ICON_SIZE: f32 = 24.;

#[derive(Clone, Copy)]
pub struct Palette {
    pub bar: Hsla,
    /// Only the dark bar has a border.
    pub bar_border: Option<Hsla>,
    shadow: f32,
    pub text: Hsla,
    pub icon: Hsla,
    icon_hover: Hsla,
    icon_active: Hsla,
    pub field: Hsla,
    pub field_border: Hsla,
    pub field_border_hover: Hsla,
    pub field_border_focus: Hsla,
    /// Behind the icons between the size fields.
    pub button: Hsla,
    pub button_active: Hsla,
}

impl Palette {
    pub fn of(window: &Window) -> Self {
        use gpui::WindowAppearance::{Dark, VibrantDark};
        if matches!(window.appearance(), Dark | VibrantDark) {
            let field = rgba(0xffffff1a).into();
            Self {
                bar: rgb(0x222222).into(),
                bar_border: Some(rgba(0x000000cc).into()),
                shadow: 0.4,
                text: white(),
                icon: rgba(0xffffff99).into(),
                icon_hover: rgb(0xdddddd).into(),
                icon_active: white(),
                field,
                field_border: gpui::transparent_black(),
                field_border_hover: gpui::transparent_black(),
                field_border_focus: rgba(0xffffff33).into(),
                button: field,
                button_active: field,
            }
        } else {
            Self {
                bar: white(),
                bar_border: None,
                shadow: 0.2,
                text: black(),
                icon: rgb(0x808080).into(),
                icon_hover: rgb(0x606060).into(),
                icon_active: rgb(0x007aff).into(),
                field: white(),
                field_border: rgb(0xdbdbdb).into(),
                field_border_hover: rgb(0xcccccc).into(),
                field_border_focus: rgb(0xcccccc).into(),
                button: gpui::transparent_black(),
                button_active: rgb(0xf7f7f7).into(),
            }
        }
    }

    pub fn shadow(self) -> Vec<gpui::BoxShadow> {
        vec![gpui::BoxShadow {
            color: hsla(0., 0., 0., self.shadow),
            offset: gpui::point(px(0.), px(20.)),
            blur_radius: px(40.),
            spread_radius: px(0.),
            inset: false,
        }]
    }
}

pub fn icon_button(
    id: impl Into<ElementId>,
    icon: &'static [u8],
    active: bool,
    palette: Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let group = gpui::SharedString::from(format!("{id}"));
    let color = if active {
        palette.icon_active
    } else {
        palette.icon
    };
    div()
        .id(id)
        .group(group.clone())
        .flex_none()
        .size(px(ICON_SIZE))
        .child(
            svg()
                .data(icon)
                .size(px(ICON_SIZE))
                .text_color(color)
                .when(!active, |svg| {
                    svg.group_hover(group, |style| style.text_color(palette.icon_hover))
                }),
        )
        // The bar below would start moving.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

/// The red button. `ready` is false while there is nothing to record yet.
pub fn record_button(
    ready: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let red = rgb(0xff3a30);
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
        .when(ready, |button| button.on_click(on_click))
}
