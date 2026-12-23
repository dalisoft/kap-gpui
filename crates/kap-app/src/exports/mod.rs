//! Exports run on their own, whichever windows are open.

pub(crate) mod manager;
mod pipeline;
pub(crate) mod queue;
pub mod save;
pub(crate) mod view;

use crate::ui::{platform::OpenApp, window};
use gpui::{App, Entity, Global, prelude::*, px, size};
use kap_core::ConversionOptions;
use manager::ExportManager;
use std::{path::PathBuf, sync::Arc};

pub use queue::ExportId;

/// What happens with a converted file.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Into the Kaptures folder under a free name.
    SaveToDisk,
    /// To a path the user picked, replacing what is there.
    SaveAs(PathBuf),
    /// `None` leaves the choice of the application to the system.
    OpenWith(Option<OpenApp>),
    Copy,
    Plugin {
        plugin: String,
        service: String,
    },
}

#[derive(Clone, Debug)]
pub struct ExportRequest {
    /// Name of the result, without extension.
    pub title: String,
    /// `options.input` is the recording.
    pub options: ConversionOptions,
    pub target: Target,
}

struct Exports(Entity<ExportManager>);
impl Global for Exports {}

const WINDOW: &str = "exports";

pub fn init(cx: &mut App) {
    let plugins = crate::state::AppState::global(cx).plugins.clone();
    set_engine(Arc::new(pipeline::RealEngine(plugins)), cx);
}

fn set_engine(engine: Arc<dyn pipeline::Engine>, cx: &mut App) {
    let manager = cx.new(|cx| ExportManager::new(engine, cx));
    cx.set_global(Exports(manager));
}

pub(crate) fn manager(cx: &App) -> Option<Entity<ExportManager>> {
    cx.try_global::<Exports>().map(|exports| exports.0.clone())
}

/// Queues an export and returns at once. `None` before `init`.
pub fn add(request: ExportRequest, cx: &mut App) -> Option<ExportId> {
    let manager = manager(cx)?;
    Some(manager.update(cx, |manager, cx| manager.add(request, cx)))
}

/// Shows the exports window, creating it if needed.
pub fn open(cx: &mut App) {
    let Some(manager) = manager(cx) else { return };
    let options = window::Options {
        title: "Exports".into(),
        size: size(px(320.), px(360.)),
        min_size: size(px(320.), px(360.)),
        resizable: false,
    };
    window::open_or_focus(WINDOW.into(), options, cx, |window, cx| {
        cx.new(|cx| view::Exports::new(manager, window, cx))
    });
}

fn is_window_active(cx: &mut App) -> bool {
    window::is_active(&WINDOW.into(), cx)
}

/// Whether the exports window has something to show.
pub fn has_any(cx: &App) -> bool {
    manager(cx).is_some_and(|manager| !manager.read(cx).exports().is_empty())
}

/// Calls back whenever an export is added or changes.
pub fn observe(cx: &mut App, mut changed: impl FnMut(&mut App) + 'static) {
    if let Some(manager) = manager(cx) {
        cx.observe(&manager, move |_, cx| changed(cx)).detach();
    }
}

pub fn has_running(cx: &App) -> bool {
    manager(cx).is_some_and(|manager| manager.read(cx).has_active())
}

#[cfg(test)]
mod tests;
