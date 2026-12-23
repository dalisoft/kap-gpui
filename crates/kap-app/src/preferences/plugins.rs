//! The Plugins tab: find, install, set up and remove plugins.

use super::config_window;
use crate::{
    services::{self, RecordService},
    state::{self, AppState},
    ui::{
        catalog::{Catalog, service_id},
        controls::{self, Button, Item, Switch},
        icons::icon,
        style::{Palette, palette},
        window::{background, observe_settings},
    },
};
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, Render, Role, SharedString, Window, div,
    prelude::*, px,
};
use gpui_component::{WindowExt, notification::Notification, spinner::Spinner};
use kap_plugins::{PluginInfo, ServiceKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Discover,
    Installed,
}

enum Discovered {
    Loading,
    Ready(Vec<PluginInfo>),
    Failed(SharedString),
}

pub struct Plugins {
    view: View,
    catalog: Entity<Catalog>,
    discovered: Discovered,
    /// Name of the plugin being changed. One at a time, as npm folders are shared.
    busy: Option<String>,
}

/// Installed plugins with the registry's newest version, then the rest by name.
fn merge(installed: &[PluginInfo], found: &[PluginInfo]) -> Vec<PluginInfo> {
    let mut all: Vec<PluginInfo> = installed
        .iter()
        .map(|plugin| {
            let mut plugin = plugin.clone();
            plugin.installed = true;
            if plugin.latest_version.is_none() {
                plugin.latest_version =
                    found
                        .iter()
                        .find(|other| other.name == plugin.name)
                        .map(|other| {
                            other
                                .latest_version
                                .clone()
                                .unwrap_or_else(|| other.version.clone())
                        });
            }
            plugin
        })
        .collect();
    all.extend(
        found
            .iter()
            .filter(|plugin| !installed.iter().any(|other| other.name == plugin.name))
            .cloned()
            .map(|mut plugin| {
                plugin.installed = false;
                plugin
            }),
    );
    all.sort_by_key(|plugin| (plugin.problem.is_some(), plugin.pretty_name.to_lowercase()));
    all
}

fn has_update(plugin: &PluginInfo) -> bool {
    let parse = |version: &str| -> Option<Vec<u64>> {
        // A pre-release or build suffix doesn't make an update.
        version
            .trim_start_matches('v')
            .split(['-', '+'])
            .next()?
            .split('.')
            .map(|part| part.parse().ok())
            .collect()
    };
    plugin.installed
        && plugin
            .latest_version
            .as_deref()
            .and_then(parse)
            .zip(parse(&plugin.version))
            .is_some_and(|(latest, current)| latest > current)
}

impl Plugins {
    pub fn new(view: View, window: &mut Window, cx: &mut Context<Self>) -> Self {
        observe_settings(cx).detach();
        let catalog = Catalog::global(cx);
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
        catalog.update(cx, |catalog, cx| catalog.refresh(cx));
        let mut this = Self {
            view,
            catalog,
            discovered: Discovered::Loading,
            busy: None,
        };
        this.search(window, cx);
        this
    }

    pub fn show(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
    }

    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discovered = Discovered::Loading;
        cx.notify();
        let plugins = AppState::global(cx).plugins.clone();
        background(
            window,
            cx,
            move || plugins.search(),
            |this, result, _, cx| {
                this.discovered = match result {
                    Ok(found) => Discovered::Ready(found),
                    Err(error) => Discovered::Failed(error.to_string().into()),
                };
                cx.notify();
            },
        )
        .detach();
    }

    /// Installs or updates; both fetch the newest version.
    fn install(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.change(name, window, cx, |plugins, name| {
            plugins.install(name).map(|plugin| {
                plugin
                    .problem
                    .map(|problem| format!("{}: {problem}", plugin.pretty_name))
            })
        });
    }

    fn uninstall(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let prefix = service_id(&name, "");
        state::update_settings(cx, |settings| {
            settings
                .enabled_record_services
                .retain(|id| !id.starts_with(&prefix));
            settings
                .share_history
                .retain(|_, id| !id.starts_with(&prefix));
        });
        self.change(name, window, cx, |plugins, name| {
            plugins.uninstall(name).map(|()| None)
        });
    }

    fn change(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&kap_plugins::PluginManager, &str) -> kap_core::Result<Option<String>>
        + Send
        + 'static,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(name.clone());
        cx.notify();
        let plugins = AppState::global(cx).plugins.clone();
        let task = cx.background_spawn(async move { work(&plugins, &name) });
        let catalog = self.catalog.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            // The editor needs the new list even if Preferences was closed meanwhile.
            let _ = cx.update(|_, cx| catalog.update(cx, |catalog, cx| catalog.refresh(cx)));
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(None) => {}
                    Ok(Some(warning)) => {
                        window.push_notification(Notification::warning(warning), cx)
                    }
                    Err(error) => {
                        window.push_notification(Notification::error(error.to_string()), cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn configurable(plugin: &PluginInfo) -> bool {
        plugin.installed
            && plugin.problem.is_none()
            && plugin
                .services
                .iter()
                .any(|service| !service.config.is_empty())
    }

    /// The plugin's row, and one for each recording service it has.
    fn plugin(&self, plugin: &PluginInfo, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = palette(cx);
        let name = plugin.name.clone();
        let id = |part: &str| SharedString::from(format!("{part}:{name}"));
        let busy = self.busy.as_ref() == Some(&name);
        let blocked = self.busy.is_some();
        let configurable = Self::configurable(plugin);
        let needs_config = configurable
            && plugin.services.iter().any(|service| {
                !service.config.is_empty()
                    && !self
                        .catalog
                        .read(cx)
                        .is_configured(&plugin.name, &service.title)
            });
        let open_config = {
            let plugin = plugin.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                config_window::open(&plugin, cx)
            }
        };
        let mut version = plugin.version.clone();
        if has_update(plugin)
            && let Some(latest) = &plugin.latest_version
        {
            version = format!("{version} → {latest}");
        }
        let records: Vec<_> = plugin
            .services
            .iter()
            .filter(|service| {
                service.kind == ServiceKind::Record && plugin.installed && plugin.problem.is_none()
            })
            .map(|service| self.record_switch(&plugin.name, &service.title, cx))
            .collect();

        let warning = plugin
            .problem
            .as_ref()
            .map(|problem| format!("This plugin is not supported. {problem}"))
            .or_else(|| needs_config.then(|| "This plugin requires configuration".to_owned()))
            .map(|text| {
                let glyph = div()
                    .id(id("warning"))
                    .child(icon("error", px(24.)).text_color(colors.error))
                    .when(configurable, |glyph| {
                        glyph.cursor_pointer().on_click(open_config.clone())
                    });
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .self_center()
                    .h(px(36.))
                    .pr(px(16.))
                    .mr(px(16.))
                    .border_r_1()
                    .border_color(colors.divider)
                    .child(controls::tooltip(glyph, text))
            });

        let homepage = plugin
            .homepage
            .clone()
            .filter(|url| url.starts_with("https://") || url.starts_with("http://"));
        let title = div()
            .flex()
            .flex_wrap()
            .child(
                div()
                    .id(id("home"))
                    .text_color(colors.kap)
                    .child(plugin.pretty_name.clone())
                    .when_some(homepage, |title, url| {
                        title
                            .role(Role::Link)
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .on_click(move |_, _, cx| cx.open_url(&url))
                    }),
            )
            .child(
                div()
                    .pl(px(8.))
                    .text_color(gpui::rgb(0x808080))
                    .child(version),
            );

        let installed = plugin.installed;
        let switch = {
            let name = name.clone();
            // While it changes, the switch already shows where it is going.
            Switch::new(id("change"), format!("Install {}", plugin.pretty_name))
                .checked(installed != busy)
                .loading(busy)
                // Something that can't work here can still be removed.
                .disabled(blocked || (!installed && plugin.problem.is_some()))
                .on_change(cx.listener(move |this, _: &bool, window, cx| {
                    if installed {
                        this.uninstall(name.clone(), window, cx);
                    } else {
                        this.install(name.clone(), window, cx);
                    }
                }))
        };
        let controls_row = div()
            .flex()
            .items_center()
            .when(configurable, |row| {
                row.child(Self::edit_button(id("configure"), &colors, open_config))
            })
            .when(has_update(plugin), |row| {
                let name = name.clone();
                row.child(
                    div().mr(px(16.)).child(
                        Button::new(id("update"), "Update")
                            .disabled(blocked)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.install(name.clone(), window, cx);
                            })),
                    ),
                )
            })
            .child(switch);

        let item = Item::new()
            .title(title)
            .subtitle(plugin.description.clone())
            .map(|item| match &plugin.problem {
                Some(problem) => item.subtitle(problem.clone()),
                None => item,
            })
            .map(|item| match warning {
                Some(warning) => item.warning(warning),
                None => item,
            })
            .map(|item| {
                if records.is_empty() {
                    item
                } else {
                    item.parent()
                }
            })
            .control(controls_row);
        std::iter::once(item.into_any_element())
            .chain(records)
            .collect()
    }

    fn edit_button(
        id: SharedString,
        colors: &Palette,
        open: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let (color, hover) = (colors.icon, colors.icon_hover);
        div()
            .id(id)
            .group("edit")
            .role(Role::Button)
            .aria_label("Configure")
            .tab_index(0)
            .mr(px(16.))
            .cursor_pointer()
            .child(
                icon("edit", px(18.))
                    .text_color(color)
                    .group_hover("edit", move |style| style.text_color(hover)),
            )
            .on_click(open)
    }

    fn record_switch(&self, plugin: &str, service: &str, cx: &mut Context<Self>) -> AnyElement {
        let ready = self.catalog.read(cx).is_configured(plugin, service);
        let service = RecordService {
            plugin: plugin.into(),
            title: service.into(),
        };
        let id = service.id();
        let enabled = state::settings(cx).enabled_record_services.contains(&id);
        Item::new()
            .subtitle(service.title.clone())
            .control(
                Switch::new(
                    SharedString::from(format!("record:{id}")),
                    format!("Use {} while recording", service.title),
                )
                .checked(enabled)
                .disabled(!ready && !enabled)
                // Asks the plugin first, which may refuse.
                .on_change(move |_, _, cx| services::toggle(service.clone(), cx)),
            )
            .into_any_element()
    }

    /// What an empty tab shows: a parcel, a title, a sentence and a link.
    fn empty(
        title: &'static str,
        subtitle: impl Into<SharedString>,
        link: &'static str,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = palette(cx);
        div()
            .flex()
            .flex_col()
            .items_center()
            .px(px(16.))
            .child(
                div()
                    .h(px(200.))
                    .mb(px(-32.))
                    .text_size(px(126.))
                    .line_height(px(200.))
                    .child("📦"),
            )
            .child(
                div()
                    .mt(px(36.))
                    .h(px(24.))
                    .text_size(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                div()
                    .mb(px(16.))
                    .text_color(gpui::rgb(0x808080))
                    .text_center()
                    .child(subtitle.into()),
            )
            .child(
                div()
                    .id(link)
                    .role(Role::Link)
                    .tab_index(0)
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colors.kap)
                    .child(link)
                    .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx))),
            )
            .into_any_element()
    }
}

impl Render for Plugins {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let installed = &self.catalog.read(cx).installed;
        let found: &[PluginInfo] = match &self.discovered {
            Discovered::Ready(found) => found,
            _ => &[],
        };
        let all = merge(installed, found);
        let installed_rows: Vec<_> = all
            .iter()
            .filter(|plugin| plugin.installed)
            .flat_map(|plugin| self.plugin(plugin, cx))
            .collect();
        let discover: Vec<AnyElement> = match &self.discovered {
            Discovered::Failed(error) => {
                let error = error.clone();
                vec![
                    controls::tooltip(
                        div().id("npm-error").child(Self::empty(
                            "Oops!",
                            "Something went wrong…",
                            "Refresh",
                            |this, window, cx| this.search(window, cx),
                            cx,
                        )),
                        error,
                    )
                    .into_any_element(),
                ]
            }
            Discovered::Loading if all.is_empty() => vec![
                div()
                    .flex()
                    .justify_center()
                    .p(px(32.))
                    .child(Spinner::new())
                    .into_any_element(),
            ],
            Discovered::Ready(_) if all.is_empty() => vec![Self::empty(
                "No plugins found",
                "The list of plugins is empty.",
                "Refresh",
                |this, window, cx| this.search(window, cx),
                cx,
            )],
            _ => all
                .iter()
                .flat_map(|plugin| self.plugin(plugin, cx))
                .collect(),
        };
        let installed = if installed_rows.is_empty() {
            vec![Self::empty(
                "No plugins yet",
                "Customize Kap to your liking with plugins.",
                "Browse",
                |this, _, cx| this.show(View::Discover, cx),
                cx,
            )]
        } else {
            installed_rows
        };
        let list = |id: &'static str, rows: Vec<AnyElement>| {
            div()
                .id(id)
                .size_full()
                .overflow_y_scroll()
                .children(rows)
                .into_any_element()
        };
        let selected = usize::from(self.view == View::Installed);
        let lists = vec![list("discover", discover), list("installed", installed)];
        let pages = controls::slider("plugin-views", selected, lists, window, cx);
        let colors = palette(cx);
        let this = cx.weak_entity();
        let nav = controls::tabs(
            "plugin-view",
            &["Discover".into(), "Installed".into()],
            selected,
            48.,
            move |index, _, cx| {
                let view = if index == 0 {
                    View::Discover
                } else {
                    View::Installed
                };
                let _ = this.update(cx, |this, cx| this.show(view, cx));
            },
            cx,
        )
        // The original's inset line of light, in both appearances.
        .child(
            crate::ui::style::line(gpui::rgb(0xffffff))
                .absolute()
                .top_0(),
        );
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(nav)
            .child(controls::tabs_edge(&colors))
            .child(pages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn plugin(name: &str, version: &str) -> PluginInfo {
        PluginInfo {
            name: name.into(),
            pretty_name: name.trim_start_matches("kap-").into(),
            version: version.into(),
            description: String::new(),
            homepage: None,
            installed: false,
            latest_version: None,
            services: Vec::new(),
            problem: None,
        }
    }

    #[test]
    fn merges_and_finds_updates() {
        let installed = [plugin("kap-b", "1.9.0"), plugin("kap-local", "1.0.0")];
        let mut broken = plugin("kap-a", "1.0.0");
        broken.problem = Some("no".into());
        let found = [plugin("kap-c", "1.0.0"), broken, plugin("kap-b", "1.10.0")];
        let all = merge(&installed, &found);
        let names: Vec<_> = all.iter().map(|plugin| plugin.name.as_str()).collect();
        assert_eq!(names, ["kap-b", "kap-c", "kap-local", "kap-a"]);
        assert!(has_update(&all[0]));
        assert!(!has_update(&all[1]));
        assert!(!has_update(&all[2]));
    }

    #[test]
    fn odd_versions_are_no_update() {
        let mut info = plugin("kap-b", "2.0.0");
        info.installed = true;
        for latest in ["2.0.0", "1.0.0", "2.0.0-beta.1", "next", ""] {
            info.latest_version = Some(latest.into());
            assert!(!has_update(&info), "{latest}");
        }
        info.latest_version = Some("v2.0.1".into());
        assert!(has_update(&info));
    }
}
