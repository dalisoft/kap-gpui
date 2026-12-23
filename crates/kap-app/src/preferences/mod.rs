//! The Preferences window.

mod config_form;
mod general;
mod plugins;
mod schema;

use crate::ui::window::{self, TITLE_HEIGHT};
use general::General;
use gpui::{
    App, Context, Entity, FocusHandle, Global, KeyDownEvent, Render, WeakEntity, Window, div,
    prelude::*, px, size,
};
use gpui_component::{
    ActiveTheme, h_flex,
    tab::{Tab, TabBar},
    v_flex,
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
    let options = window::Options {
        title: "Preferences".into(),
        size: size(px(560.), px(640.)),
        min_size: size(px(480.), px(360.)),
        resizable: true,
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
        Self {
            page,
            general: cx.new(|cx| General::new(window, cx)),
            plugins: None,
            focus,
        }
    }
}

impl Render for Preferences {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.page {
            Page::General => self.general.clone().into_any_element(),
            // Created on first use, as it asks the npm registry.
            Page::Plugins => self
                .plugins
                .get_or_insert_with(|| cx.new(|cx| Plugins::new(View::Discover, window, cx)))
                .clone()
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .when(cfg!(target_os = "macos"), |root| {
                root.child(
                    h_flex()
                        .h(TITLE_HEIGHT)
                        .flex_shrink_0()
                        .justify_center()
                        .text_sm()
                        .child("Preferences"),
                )
            })
            .child(
                h_flex()
                    .flex_shrink_0()
                    .justify_center()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        TabBar::new("pages")
                            .segmented()
                            .selected_index(match self.page {
                                Page::General => 0,
                                Page::Plugins => 1,
                            })
                            .child(Tab::new().label("General"))
                            .child(Tab::new().label("Plugins"))
                            .on_click(cx.listener(|this, index: &usize, _, cx| {
                                this.page = if *index == 0 {
                                    Page::General
                                } else {
                                    Page::Plugins
                                };
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("page")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(page),
            )
    }
}

#[cfg(test)]
mod tests;
