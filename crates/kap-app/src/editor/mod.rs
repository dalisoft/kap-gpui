pub mod dimensions;

use gpui::App;
use std::path::PathBuf;

/// Opens an editor for a video. `name` is the recording's display name.
pub fn open(_file: PathBuf, _name: Option<String>, _cx: &mut App) {}
