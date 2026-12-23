//! What plugins can do while recording. Each such service is turned on and off by the user.
use crate::{
    cropper, dialog, preferences,
    state::{self, AppState},
};
use gpui::{App, AppContext as _, Entity, Global};
use kap_core::{CaptureOptions, Result};
use kap_plugins::{PluginInfo, RecordHook, RecordOutcome, ServiceKind};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordService {
    pub plugin: String,
    pub title: String,
}

impl RecordService {
    pub fn id(&self) -> String {
        id(&self.plugin, &self.title)
    }
}

/// How the settings name a service. Both parts may contain slashes, so compare whole ids instead
/// of splitting them.
pub fn id(plugin: &str, title: &str) -> String {
    format!("{plugin}/{title}")
}

struct Services {
    /// Read in the background, because it loads every plugin.
    known: Entity<Vec<RecordService>>,
    /// Being turned on, which may take as long as the plugin wants.
    enabling: HashSet<String>,
}
impl Global for Services {}

pub fn init(cx: &mut App) {
    let known = cx.new(|_| Vec::new());
    cx.set_global(Services {
        known,
        enabling: HashSet::new(),
    });
    refresh(cx);
}

/// Services of the installed plugins, whether turned on or not.
pub fn known(cx: &App) -> Entity<Vec<RecordService>> {
    cx.global::<Services>().known.clone()
}

pub fn refresh(cx: &mut App) {
    let plugins = AppState::global(cx).plugins.clone();
    let listed = cx.background_spawn(async move { list(plugins.installed()) });
    let known = known(cx);
    cx.spawn(async move |cx| {
        let listed = listed.await;
        known.update(cx, |known, cx| {
            if *known != listed {
                *known = listed;
                cx.notify();
            }
        });
    })
    .detach();
}

/// The recording services of all plugins that work here.
pub fn list(plugins: Vec<PluginInfo>) -> Vec<RecordService> {
    let mut services = Vec::new();
    for plugin in plugins {
        if plugin.problem.is_some() {
            continue;
        }
        for service in plugin.services {
            if service.kind == ServiceKind::Record {
                services.push(RecordService {
                    plugin: plugin.name.clone(),
                    title: service.title,
                });
            }
        }
    }
    services
}

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Enable,
    /// The plugin said no, and is expected to tell the user why.
    Refused,
    /// Required values are missing.
    Configure,
}

/// Decides whether a service may be turned on, asking its `willEnable` hook last.
fn ask(
    is_configured: impl FnOnce() -> bool,
    will_enable: impl FnOnce() -> Result<RecordOutcome>,
) -> Result<Answer> {
    if !is_configured() {
        return Ok(Answer::Configure);
    }
    Ok(if will_enable()?.enabled {
        Answer::Enable
    } else {
        Answer::Refused
    })
}

pub fn toggle(service: RecordService, cx: &mut App) {
    let id = service.id();
    if state::settings(cx).enabled_record_services.contains(&id) {
        return state::update_settings(cx, |settings| {
            settings
                .enabled_record_services
                .retain(|known| *known != id);
        });
    }
    if !cx.global_mut::<Services>().enabling.insert(id.clone()) {
        return;
    }
    let plugins = AppState::global(cx).plugins.clone();
    let settings = state::settings(cx);
    // Nothing is being recorded, so this only tells what a recording would look like.
    let options = CaptureOptions {
        display_id: 0,
        crop: None,
        fps: if settings.record60fps { 60 } else { 30 },
        show_cursor: settings.show_cursor,
        highlight_clicks: settings.highlight_clicks,
        audio_input: None,
        output: Default::default(),
    };
    let answer = cx.background_spawn({
        let RecordService { plugin, title } = service.clone();
        async move {
            ask(
                || plugins.is_configured(&plugin, &title),
                || {
                    let state = serde_json::json!({});
                    plugins.record_hook(&plugin, &title, RecordHook::WillEnable, &options, state)
                },
            )
        }
    });
    cx.spawn(async move |cx| {
        let answer = answer.await;
        cx.update(|cx| {
            cx.global_mut::<Services>().enabling.remove(&id);
            match answer {
                Ok(Answer::Enable) => state::update_settings(cx, |settings| {
                    if !settings.enabled_record_services.contains(&id) {
                        settings.enabled_record_services.push(id);
                    }
                }),
                Ok(Answer::Refused) => log::info!("The plugin declined to turn on {id}"),
                Ok(Answer::Configure) => {
                    log::info!("{id} has to be configured first");
                    cropper::close(cx);
                    preferences::open(cx);
                }
                Err(error) => dialog::error(
                    format!("Something went wrong while enabling “{}”.", service.title),
                    error.to_string(),
                    cx,
                ),
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use kap_core::Error;
    use kap_plugins::ServiceInfo;

    #[test]
    fn lists_only_usable_recording_services() {
        let service = |kind, title: &str| ServiceInfo {
            kind,
            title: title.into(),
            formats: Vec::new(),
            config_description: None,
            config: Vec::new(),
        };
        let plugin = |name: &str, problem: Option<&str>| PluginInfo {
            name: name.into(),
            pretty_name: name.into(),
            version: "1.0.0".into(),
            description: String::new(),
            homepage: None,
            installed: true,
            latest_version: None,
            services: vec![
                service(ServiceKind::Share, "Upload"),
                service(ServiceKind::Record, "Silence"),
            ],
            problem: problem.map(Into::into),
        };
        let listed = list(vec![plugin("a", None), plugin("b", Some("too old"))]);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id(), "a/Silence");
    }

    #[test]
    fn plugins_decide_whether_they_are_turned_on() {
        let hook = |enabled| {
            Ok(RecordOutcome {
                enabled,
                ..Default::default()
            })
        };
        assert_eq!(ask(|| true, || hook(true)).unwrap(), Answer::Enable);
        assert_eq!(ask(|| true, || hook(false)).unwrap(), Answer::Refused);
        assert!(ask(|| true, || Err(Error::other("broken"))).is_err());
        let unconfigured = ask(|| false, || panic!("the hook needs its configuration"));
        assert_eq!(unconfigured.unwrap(), Answer::Configure);
    }

    #[gpui::test]
    fn turning_off_needs_no_plugin(cx: &mut gpui::TestAppContext) {
        // Asking for the missing configuration opens Preferences.
        cx.update(gpui_component::init);
        cx.update(state::init_for_test);
        let service = RecordService {
            plugin: "gone".into(),
            title: "Silence".into(),
        };
        cx.update(|cx| {
            state::update_settings(cx, |settings| {
                settings.enabled_record_services = vec!["other/x".into(), service.id()];
            });
            toggle(service.clone(), cx);
            assert_eq!(state::settings(cx).enabled_record_services, ["other/x"]);
            // Without its configuration it stays off, and can be tried again.
            toggle(service.clone(), cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(state::settings(cx).enabled_record_services, ["other/x"]);
            assert!(cx.global::<Services>().enabling.is_empty());
        });
    }
}
