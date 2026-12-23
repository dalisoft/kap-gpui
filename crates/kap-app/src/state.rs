use gpui::{App, Entity, Global, prelude::*};
use kap_core::{
    history::History,
    paths,
    settings::{Settings, SettingsStore},
};
use kap_plugins::PluginManager;
use std::sync::Arc;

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
    let plugins = PluginManager::new(
        paths::plugins_dir(),
        Arc::new(crate::host::AppHost::new(cx)),
    );
    cx.set_global(AppState {
        settings,
        history,
        plugins,
    });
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
