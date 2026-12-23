//! Clipboard, notifications and file manager access for plugins and exports.
use gpui::App;
use std::path::Path;

pub struct AppHost {}

impl AppHost {
    pub fn new(_cx: &mut App) -> Self {
        Self {}
    }
}

impl kap_plugins::Host for AppHost {
    fn copy_to_clipboard(&self, _text: &str) {}
    fn notify(&self, _title: &str, _body: &str) {}
    fn open_url(&self, _url: &str) {}
    fn reveal(&self, _path: &Path) {}
}
