use gpui::App;

pub fn init(_cx: &mut App) {}

/// Shows the exports window, creating it if needed.
pub fn open(_cx: &mut App) {}

pub fn has_running(_cx: &App) -> bool {
    false
}
