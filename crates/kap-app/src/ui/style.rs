//! The original Kap's colours, for both appearances. Sizes are its CSS pixels (1rem = 10px).

use gpui::{
    App, BoxShadow, Div, Hsla, Pixels, Rgba, div, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgb, rgba,
};
use gpui_component::ActiveTheme as _;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    /// The accent, `--kap`: blue in light mode, white in dark mode.
    pub kap: Rgba,
    /// `--link-color` stays blue in both.
    pub link: Rgba,
    pub title: Rgba,
    pub subtitle: Rgba,
    pub divider: Rgba,
    pub input_bg: Rgba,
    pub input_border: Rgba,
    pub input_hover: Rgba,
    pub focus_border: Rgba,
    pub icon: Rgba,
    pub icon_hover: Rgba,
    pub switch_disabled: Rgba,
    pub switch_off: Rgba,
    pub key_bg: Rgba,
    pub key_border: Rgba,
    /// Behind the Preferences pages.
    pub background: Rgba,
    /// Behind a plugin's settings.
    pub config_background: Rgba,
    pub dialog_background: Rgba,
    /// The "Done" button.
    pub button: Rgba,
    pub header_top: Rgba,
    pub header_bottom: Rgba,
    pub header_line: Rgba,
    pub nav_border: Rgba,
    pub nav_bg: Rgba,
    pub nav_hover: Rgba,
    pub error: Rgba,
}

pub fn palette(cx: &App) -> Palette {
    let common = Palette {
        dark: false,
        kap: rgb(0x007aff),
        link: rgb(0x007aff),
        title: rgb(0x000000),
        subtitle: rgb(0x606060),
        divider: rgb(0xf1f1f1),
        input_bg: rgb(0xffffff),
        input_border: rgb(0xdddddd),
        input_hover: rgb(0xcccccc),
        focus_border: rgb(0xcccccc),
        icon: rgb(0x808080),
        icon_hover: rgb(0x606060),
        switch_disabled: rgb(0xcccccc),
        switch_off: rgb(0x808080),
        key_bg: rgb(0xffffff),
        key_border: rgb(0xdddddd),
        background: rgb(0xffffff),
        config_background: rgb(0xffffff),
        dialog_background: rgb(0xececec),
        button: rgb(0x007aff),
        header_top: rgb(0xf9f9f9),
        header_bottom: rgb(0xf1f1f1),
        header_line: rgb(0xdddddd),
        nav_border: rgba(0x0000001a),
        nav_bg: rgba(0x00000000),
        nav_hover: rgba(0x000000cc),
        error: rgb(0xff6059),
    };
    if !cx.theme().is_dark() {
        return common;
    }
    Palette {
        dark: true,
        kap: rgb(0xffffff),
        title: rgb(0xffffff),
        subtitle: rgba(0xffffff99),
        divider: rgba(0x00000033),
        input_bg: rgba(0xffffff1a),
        input_border: rgba(0x00000000),
        input_hover: rgb(0x666666),
        focus_border: rgba(0xffffff33),
        icon_hover: rgb(0xdddddd),
        switch_disabled: rgb(0x666666),
        key_bg: rgb(0x606060),
        key_border: rgba(0x00000000),
        background: rgb(0x222222),
        config_background: rgb(0x313234),
        dialog_background: rgb(0x323232),
        button: rgb(0x2182f0),
        // The original's translucent header over its darkened window material.
        header_top: rgb(0x3d3d3d),
        header_bottom: rgb(0x303030),
        header_line: rgb(0x000000),
        nav_border: rgba(0x00000000),
        nav_bg: rgba(0xffffff1a),
        nav_hover: rgba(0xffffffcc),
        ..common
    }
}

fn shadow(color: Rgba, y: f32, blur: f32, inset: bool) -> BoxShadow {
    BoxShadow {
        color: Hsla::from(color),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset,
    }
}

impl Palette {
    /// `--input-shadow`, only drawn in dark mode.
    pub fn input_shadow(&self) -> Vec<BoxShadow> {
        if !self.dark {
            return Vec::new();
        }
        vec![
            shadow(rgba(0x00000066), 0., 1., false),
            shadow(rgba(0x0000001a), 1., 1., false),
            shadow(rgba(0xffffff1a), 1., 0., true),
        ]
    }

    /// `--switch-box-shadow`.
    pub fn switch_shadow(&self) -> Vec<BoxShadow> {
        if !self.dark {
            return Vec::new();
        }
        vec![
            shadow(rgba(0xffffff0a), 1., 0., true),
            shadow(rgba(0x00000033), 1., 2., false),
            shadow(rgba(0x0000001a), 1., 0., false),
        ]
    }

    pub fn soft_shadow(&self) -> Vec<BoxShadow> {
        vec![shadow(rgba(0x00000008), 1., 2., false)]
    }

    /// A window header: gradient with a line of light on top. Draw [`Self::header_edge`] under it.
    pub fn header(&self) -> Div {
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .bg(linear_gradient(
                180.,
                linear_color_stop(self.header_top, 0.),
                linear_color_stop(self.header_bottom, 1.),
            ))
            .when(!self.dark, |header| {
                header.child(line(rgb(0xffffff)).absolute().top_0())
            })
    }

    /// The header's shadow, which lies over the first pixel of what follows.
    pub fn header_edge(&self) -> Div {
        let edge = div()
            .relative()
            .h(px(0.))
            .flex_shrink_0()
            .child(line(self.header_line).absolute().top_0());
        if self.dark {
            edge.child(line(rgba(0x60606033)).absolute().top(px(-1.)))
        } else {
            edge
        }
    }
}

pub fn line(color: impl Into<Hsla>) -> Div {
    div().left_0().w_full().h(px(1.)).bg(color.into())
}

/// The header's title row.
pub const TITLE_ROW: Pixels = px(36.);
