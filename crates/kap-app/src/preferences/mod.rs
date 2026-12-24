//! The Preferences window.

mod config_form;
mod config_window;
mod general;
mod plugins;
mod schema;

use crate::ui::{
    controls,
    icons::icon,
    style::{TITLE_ROW, palette},
    window,
};
use general::General;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, Global, KeyDownEvent, Render, Role,
    SharedString, WeakEntity, Window, div, prelude::*, px, size,
};
use plugins::{Plugins, View};

const WINDOW: &str = "preferences";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    General,
    Plugins,
}

struct Preferences {
    page: Page,
    general: Entity<General>,
    plugins: Option<Entity<Plugins>>,
    focus: FocusHandle,
}

/// The open window's view, so it can be sent to another page.
struct Current(WeakEntity<Preferences>);
impl Global for Current {}

/// Shows Preferences, creating the window if needed.
pub fn open(cx: &mut App) {
    open_page(None, cx);
}

pub fn close(cx: &mut App) {
    window::close(&WINDOW.into(), cx);
}

/// Shows Preferences with the list of available plugins.
pub fn open_plugins(cx: &mut App) {
    open_page(Some(Page::Plugins), cx);
}

fn open_page(page: Option<Page>, cx: &mut App) {
    if let Some(page) = page
        && let Some(view) = cx
            .try_global::<Current>()
            .and_then(|current| current.0.upgrade())
    {
        view.update(cx, |view, cx| {
            view.page = page;
            cx.notify();
        });
    }
    // The original is 480 × 480 including its own title row, which only macOS has here.
    let height = if cfg!(target_os = "macos") {
        px(480.)
    } else {
        px(480.) - TITLE_ROW
    };
    let options = window::Options {
        title: "Preferences".into(),
        size: size(px(480.), height),
        min_size: size(px(480.), height),
        resizable: false,
    };
    window::open_or_focus(WINDOW.into(), options, cx, move |window, cx| {
        let view = cx.new(|cx| Preferences::new(page.unwrap_or_default(), window, cx));
        cx.set_global(Current(view.downgrade()));
        view
    });
}

impl Preferences {
    fn new(page: Page, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Dimmed while a plugin's settings are open.
        cx.observe_global::<config_window::Open>(|_, cx| cx.notify())
            .detach();
        cx.on_release(|_, cx| config_window::close_all(cx)).detach();
        Self {
            page,
            general: cx.new(|cx| General::new(window, cx)),
            plugins: None,
            focus,
        }
    }

    fn navigation_item(&self, page: Page, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = palette(cx);
        let (name, label) = match page {
            Page::General => ("settings", "General"),
            Page::Plugins => ("plugins", "Plugins"),
        };
        let active = self.page == page;
        let group = SharedString::from(label);
        let glyph = icon(name, px(24.))
            .text_color(if active { colors.kap } else { colors.icon })
            .when(!active, |glyph| {
                glyph.group_hover(group.clone(), move |style| {
                    style.text_color(colors.icon_hover)
                })
            });
        div()
            .id(label)
            .group(group)
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(active)
            .tab_index(0)
            .flex()
            .items_center()
            .h(px(24.))
            .mr(px(24.))
            .pr(px(8.))
            .rounded(px(4.))
            .border_1()
            .border_color(gpui::transparent_black())
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if active {
                colors.title
            } else {
                colors.subtitle
            })
            .when(active, |item| {
                let item = item
                    .border_color(colors.nav_border)
                    .bg(colors.nav_bg)
                    .shadow(colors.soft_shadow());
                if colors.dark {
                    // The outline of dark mode.
                    item.shadow(vec![gpui::BoxShadow {
                        color: gpui::black().opacity(0.1),
                        offset: gpui::point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(1.),
                        inset: false,
                    }])
                } else {
                    item
                }
            })
            .when(!active, |item| {
                item.hover(move |style| style.text_color(colors.nav_hover))
                    .focus(move |style| style.border_color(colors.nav_border).bg(colors.nav_bg))
            })
            .child(glyph)
            .child(div().ml(px(8.)).child(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.page = page;
                cx.notify();
            }))
    }
}

impl Render for Preferences {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = palette(cx);
        let general = div()
            .id("general")
            .size_full()
            .overflow_y_scroll()
            .child(self.general.clone())
            .into_any_element();
        // Created on first use, as it asks the npm registry.
        if self.page == Page::Plugins && self.plugins.is_none() {
            self.plugins = Some(cx.new(|cx| Plugins::new(View::Discover, window, cx)));
        }
        let plugins: AnyElement = match &self.plugins {
            Some(plugins) => plugins.clone().into_any_element(),
            None => div().into_any_element(),
        };
        let selected = usize::from(self.page == Page::Plugins);
        let pages = controls::slider("pages", selected, vec![general, plugins], window, cx);
        let header = colors
            .header()
            .when(cfg!(target_os = "macos"), |header| {
                header.child(
                    div()
                        .h(TITLE_ROW)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(colors.subtitle)
                        .child("Preferences"),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(48.))
                    .px(px(16.))
                    .child(self.navigation_item(Page::General, cx))
                    .child(self.navigation_item(Page::Plugins, cx)),
            );
        let dimmed = config_window::is_open(cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .bg(colors.background)
            .text_color(colors.title)
            .text_size(px(14.))
            .line_height(px(21.))
            .child(header)
            .child(colors.header_edge())
            .child(pages)
            .when(dimmed, |root| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(gpui::black().opacity(0.2)),
                )
            })
    }
}

#[cfg(test)]
mod tests;
