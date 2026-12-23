//! The Plugins tab: find, install, set up and remove plugins.

use super::config_form::ConfigForm;
use crate::{
    services::{self, RecordService},
    state::{self, AppState},
    ui::{
        catalog::{Catalog, service_id},
        window::{background, observe_settings},
    },
};
use gpui::{Context, Entity, Render, SharedString, Window, div, prelude::*};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    notification::Notification,
    spinner::Spinner,
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex,
};
use kap_plugins::{PluginInfo, ServiceKind};
use std::collections::HashMap;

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
    /// Open config forms by plugin name.
    forms: HashMap<String, Entity<ConfigForm>>,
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
            forms: HashMap::new(),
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
        self.forms.remove(&name);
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

    fn toggle_form(&mut self, plugin: &PluginInfo, window: &mut Window, cx: &mut Context<Self>) {
        if self.forms.remove(&plugin.name).is_none() {
            let form = cx.new(|cx| ConfigForm::new(plugin, window, cx));
            self.forms.insert(plugin.name.clone(), form);
        }
        cx.notify();
    }

    fn plugin(&self, plugin: PluginInfo, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let name = plugin.name.clone();
        let id = |part: &str| SharedString::from(format!("{part}:{name}"));
        let busy = self.busy.as_ref() == Some(&name);
        let blocked = self.busy.is_some();
        let configurable = plugin.installed
            && plugin.problem.is_none()
            && plugin
                .services
                .iter()
                .any(|service| !service.config.is_empty());
        let needs_config = configurable
            && plugin.services.iter().any(|service| {
                !service.config.is_empty()
                    && !self
                        .catalog
                        .read(cx)
                        .is_configured(&plugin.name, &service.title)
            });
        let record: Vec<_> = plugin
            .services
            .iter()
            .filter(|service| {
                service.kind == ServiceKind::Record && plugin.installed && plugin.problem.is_none()
            })
            .map(|service| self.record_switch(&plugin.name, &service.title, cx))
            .collect();
        let problem = plugin
            .problem
            .clone()
            .or_else(|| needs_config.then(|| "Needs to be set up before use".to_owned()));
        let form = self.forms.get(&name).cloned();
        let mut version = plugin.version.clone();
        if has_update(&plugin)
            && let Some(latest) = &plugin.latest_version
        {
            version = format!("{version} → {latest}");
        }
        let actions = h_flex()
            .gap_1p5()
            .flex_shrink_0()
            .when(busy, |actions| actions.child(Spinner::new().small()))
            .when(configurable, |actions| {
                let plugin = plugin.clone();
                actions.child(
                    Button::new(id("configure"))
                        .small()
                        .label(if form.is_some() { "Close" } else { "Configure" })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_form(&plugin, window, cx);
                        })),
                )
            })
            .when(has_update(&plugin), |actions| {
                let name = name.clone();
                actions.child(
                    Button::new(id("update"))
                        .small()
                        .primary()
                        .label("Update")
                        .disabled(blocked)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.install(name.clone(), window, cx);
                        })),
                )
            })
            .child({
                let (name, installed) = (name.clone(), plugin.installed);
                Button::new(id("change"))
                    .small()
                    .label(if installed { "Uninstall" } else { "Install" })
                    // Something that can't work here can still be removed.
                    .disabled(blocked || (!installed && plugin.problem.is_some()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if installed {
                            this.uninstall(name.clone(), window, cx);
                        } else {
                            this.install(name.clone(), window, cx);
                        }
                    }))
            });
        let title = match plugin.homepage.clone() {
            Some(url) if url.starts_with("https://") || url.starts_with("http://") => {
                Button::new(id("home"))
                    .link()
                    .compact()
                    .label(plugin.pretty_name.clone())
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element()
            }
            _ => div()
                .text_sm()
                .child(plugin.pretty_name.clone())
                .into_any_element(),
        };
        v_flex()
            .px_4()
            .py_2p5()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex().gap_2().child(title).child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(version),
                                ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(plugin.description.clone()),
                            )
                            .children(problem.map(|problem| {
                                div().text_xs().text_color(cx.theme().danger).child(problem)
                            })),
                    )
                    .child(actions),
            )
            .children(record)
            .children(form)
    }

    fn record_switch(
        &self,
        plugin: &str,
        service: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let ready = self.catalog.read(cx).is_configured(plugin, service);
        let service = RecordService {
            plugin: plugin.into(),
            title: service.into(),
        };
        let id = service.id();
        let enabled = state::settings(cx).enabled_record_services.contains(&id);
        h_flex()
            .justify_between()
            .text_sm()
            .child(service.title.clone())
            .child(
                Switch::new(SharedString::from(format!("record:{id}")))
                    .checked(enabled)
                    .disabled(!ready && !enabled)
                    .accessibility_label(format!("Use {} while recording", service.title))
                    // Asks the plugin first, which may refuse.
                    .on_change(move |_, _, cx| services::toggle(service.clone(), cx)),
            )
    }

    fn message(
        text: impl Into<SharedString>,
        action: Option<Button>,
        cx: &Context<Self>,
    ) -> gpui::Div {
        v_flex()
            .w_full()
            .p_8()
            .gap_3()
            .items_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(text.into())
            .children(action)
    }
}

impl Render for Plugins {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let installed = &self.catalog.read(cx).installed;
        let found: &[PluginInfo] = match &self.discovered {
            Discovered::Ready(found) => found,
            _ => &[],
        };
        let mut plugins = merge(installed, found);
        if self.view == View::Installed {
            plugins.retain(|plugin| plugin.installed);
        }
        let retry = || {
            Button::new("retry")
                .small()
                .label("Try Again")
                .on_click(cx.listener(|this, _, window, cx| this.search(window, cx)))
        };
        let notice = match (&self.discovered, self.view) {
            (Discovered::Loading, View::Discover) => {
                Some(Self::message("Looking for plugins…", None, cx).child(Spinner::new()))
            }
            (Discovered::Failed(error), View::Discover) => Some(Self::message(
                format!("Could not load the plugin list. {error}"),
                Some(retry()),
                cx,
            )),
            (Discovered::Ready(_), View::Discover) if plugins.is_empty() => {
                Some(Self::message("No plugins found", Some(retry()), cx))
            }
            (_, View::Installed) if plugins.is_empty() => Some(Self::message(
                "No plugins yet. They add places to share to, edits and recording extras.",
                Some(
                    Button::new("browse")
                        .small()
                        .label("Browse Plugins")
                        .on_click(cx.listener(|this, _, _, cx| this.show(View::Discover, cx))),
                ),
                cx,
            )),
            _ => None,
        };
        let rows: Vec<_> = plugins
            .into_iter()
            .map(|plugin| self.plugin(plugin, cx))
            .collect();
        v_flex()
            .w_full()
            .child(
                h_flex().px_4().py_2().child(
                    TabBar::new("plugin-view")
                        .segmented()
                        .selected_index(match self.view {
                            View::Discover => 0,
                            View::Installed => 1,
                        })
                        .child(Tab::new().label("Discover"))
                        .child(Tab::new().label("Installed"))
                        .on_click(cx.listener(|this, index: &usize, _, cx| {
                            let view = if *index == 0 {
                                View::Discover
                            } else {
                                View::Installed
                            };
                            this.show(view, cx);
                        })),
                ),
            )
            .children(notice)
            .children(rows)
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
