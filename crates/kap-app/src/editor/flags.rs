//! Hints that are shown once, remembered beside the settings like Kap 3's `flags.json`.

use crate::state::AppState;
use gpui::App;
use serde_json::{Map, Value};
use std::path::PathBuf;

/// Closing a window doesn't stop its export.
pub const BACKGROUND_CONVERSION: &str = "backgroundEditorConversion";
/// The finished file can be dragged out of the window.
pub const DRAG_TOOLTIP: &str = "editorDragTooltip";

fn file(cx: &App) -> PathBuf {
    let history = AppState::global(cx).history.read(cx);
    history.path().with_file_name("flags.json")
}

fn load(cx: &App) -> Map<String, Value> {
    std::fs::read(file(cx))
        .ok()
        .and_then(|json| serde_json::from_slice(&json).ok())
        .unwrap_or_default()
}

pub fn is_set(flag: &str, cx: &App) -> bool {
    load(cx).get(flag) == Some(&Value::Bool(true))
}

pub fn set(flag: &str, cx: &App) {
    let mut flags = load(cx);
    flags.insert(flag.into(), true.into());
    if let Err(error) = kap_core::settings::write_json(&file(cx), &flags) {
        log::error!("Could not remember a hint: {error}");
    }
}
