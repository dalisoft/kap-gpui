//! The window of one plugin's settings, over Preferences.

use super::config_form::ConfigForm;
use crate::ui::{
    style::{TITLE_ROW, palette},
    window,
};
use gpui::{
    AnyWindowHandle, App, BorrowAppContext as _, Context, Entity, FocusHandle, Global,
    KeyDownEvent, Render, Role, SharedString, Window, div, linear_color_stop, linear_gradient,
    prelude::*, px, size,
};
use kap_plugins::PluginInfo;

/// The open settings windows.
#[derive(Default)]
pub struct Open(Vec<AnyWindowHandle>);
impl Global for Open {}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<Open>()
        .is_some_and(|open| !open.0.is_empty())
}

/// They belong to Preferences and go with it.
pub fn close_all(cx: &mut App) {
    for handle in std::mem::take(&mut cx.default_global::<Open>().0) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

struct ConfigWindow {
    title: SharedString,
    form: Entity<ConfigForm>,
    focus: FocusHandle,
}

pub fn open(plugin: &PluginInfo, cx: &mut App) {
    let height = if cfg!(target_os = "macos") {
        px(436.)
    } else {
        px(436.) - TITLE_ROW
    };
    let title: SharedString = plugin
        .name
        .strip_prefix("kap-")
        .unwrap_or(&plugin.name)
        .to_owned()
        .into();
    let options = window::Options {
        title: title.clone(),
        size: size(px(320.), height),
        min_size: size(px(320.), height),
        resizable: false,
    };
    let key = SharedString::from(format!("config:{}", plugin.name));
    let plugin = plugin.clone();
    window::open_modal(key, options, cx, move |window, cx| {
        let handle = window.window_handle();
        cx.default_global::<Open>();
        cx.update_global(|open: &mut Open, _| open.0.push(handle));
        cx.new(|cx| {
            cx.on_release(move |_, cx| {
                cx.update_global(|open: &mut Open, _| open.0.retain(|other| *other != handle));
            })
            .detach();
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            ConfigWindow {
                title,
                form: cx.new(|cx| ConfigForm::new(&plugin, window, cx)),
                focus,
            }
        })
    });
}

impl Render for ConfigWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let background = colors.config_background;
        let clear = gpui::Rgba {
            a: 0.,
            ..background
        };
        let footer = div()
            .relative()
            .flex()
            .flex_shrink_0()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-16.))
                    .h(px(16.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(clear, 0.),
                        linear_color_stop(background, 1.),
                    )),
            )
            .child(
                div()
                    .id("done")
                    .role(Role::Button)
                    .aria_label("Done")
                    .tab_index(0)
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .h(px(32.))
                    .mx(px(16.))
                    .mb(px(16.))
                    .rounded(px(3.))
                    .bg(colors.button)
                    .text_size(px(13.))
                    .text_color(gpui::white())
                    .child("Done")
                    .on_click(|_, window, _| window.remove_window()),
            );
        div()
            .flex()
            .flex_col()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .bg(background)
            .text_color(colors.title)
            .text_size(px(14.))
            .line_height(px(21.))
            .when(cfg!(target_os = "macos"), |root| {
                root.child(
                    colors.header().child(
                        div()
                            .h(TITLE_ROW)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(colors.subtitle)
                            .child(self.title.clone()),
                    ),
                )
                .child(colors.header_edge())
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.form.clone()),
            )
            .child(footer)
    }
}
