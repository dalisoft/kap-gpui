use gpui::{App, Entity, Global, prelude::*};
use kap_core::{
    history::History,
    paths,
    settings::{Settings, SettingsStore},
};
use kap_plugins::PluginManager;
use std::{path::PathBuf, sync::Arc};

/// App-wide models. Observe the entities to react to changes.
pub struct AppState {
    pub settings: Entity<SettingsStore>,
    pub history: Entity<History>,
    pub plugins: PluginManager,
}

impl Global for AppState {}

impl AppState {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

pub fn init(cx: &mut App) {
    let settings = cx.new(|_| SettingsStore::load());
    let history = cx.new(|_| History::load(paths::history_file()));
    follow_start_at_login(&settings, cx);
    set(settings, history, paths::plugins_dir(), cx);
}

fn set(settings: Entity<SettingsStore>, history: Entity<History>, plugins: PathBuf, cx: &mut App) {
    let plugins = PluginManager::new(plugins, Arc::new(crate::host::AppHost::new(cx)));
    cx.set_global(AppState {
        settings,
        history,
        plugins,
    });
}

/// Deletes the folder together with the test's app.
#[cfg(test)]
pub struct TestFolder(pub tempfile::TempDir);
#[cfg(test)]
impl Global for TestFolder {}

/// Empty state in a temporary folder.
#[cfg(test)]
pub fn init_for_test(cx: &mut App) {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().to_path_buf();
    cx.set_global(TestFolder(folder));
    let settings = cx.new(|_| SettingsStore::load_from(dir.join("settings.json"), None));
    let history = cx.new(|_| History::load(dir.join("history.json")));
    set(settings, history, dir.join("plugins"), cx);
    crate::commands::init(cx);
}

/// Registers or removes the login item whenever the setting changes.
fn follow_start_at_login(settings: &Entity<SettingsStore>, cx: &mut App) {
    let mut current = settings.read(cx).get().start_at_login;
    cx.observe(settings, move |settings, cx| {
        let wanted = settings.read(cx).get().start_at_login;
        if wanted == current {
            return;
        }
        current = wanted;
        if let Err(error) = crate::login::set_start_at_login(wanted) {
            crate::dialog::error("Could not change starting at login.", error.to_string(), cx);
        }
    })
    .detach();
}

pub fn settings(cx: &App) -> &Settings {
    AppState::global(cx).settings.read(cx).get()
}

pub fn update_settings(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let store = AppState::global(cx).settings.clone();
    store.update(cx, |store, cx| {
        if let Err(error) = store.update(change) {
            log::error!("Could not save settings: {error}");
        }
        cx.notify();
    });
}
