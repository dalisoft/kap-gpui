//! Screen, window and audio discovery plus recording, one backend per OS.

use kap_core::{CaptureOptions, Rect, Result};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    /// macOS: `CGDirectDisplayID`. Elsewhere: stable for the session.
    pub id: u64,
    pub name: String,
    /// Global logical coordinates, origin top-left.
    pub bounds: Rect,
    pub scale: f64,
    pub is_primary: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub id: u64,
    pub app_name: String,
    pub title: String,
    /// Global logical coordinates, origin top-left.
    pub bounds: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioInput {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Granted,
    Denied,
}

/// What the current session can do, so the UI hides controls that can't work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// False on Wayland, where the desktop portal picks the source and Kap can't draw a cropper
    /// over a chosen display.
    pub region_selection: bool,
    pub window_list: bool,
    pub highlight_clicks: bool,
    /// See [`with_keys`].
    pub record_keys: bool,
    pub pause: bool,
}

pub trait Recording: Send {
    fn pause(&mut self) -> Result<()>;
    fn resume(&mut self) -> Result<()>;
    fn is_paused(&self) -> bool;
    /// Returns the error once if recording ended on its own.
    fn take_failure(&mut self) -> Option<kap_core::Error>;
    /// Finalizes the file and returns its path.
    fn stop(self: Box<Self>) -> Result<PathBuf>;
}

/// For the callbacks of AppKit in the app.
#[cfg(target_os = "macos")]
pub use block2;

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod child;

mod keys;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;

pub fn capabilities() -> Capabilities {
    platform::capabilities()
}
pub fn permission() -> Permission {
    platform::permission()
}
/// Shows the OS prompt when the OS allows it.
pub fn request_permission() -> Permission {
    platform::request_permission()
}
pub fn open_permission_settings() -> Result<()> {
    platform::open_permission_settings()
}
pub fn displays() -> Result<Vec<Display>> {
    platform::displays()
}
/// Front to back, without Kap's own windows.
pub fn windows() -> Result<Vec<WindowInfo>> {
    platform::windows()
}
pub fn audio_inputs() -> Result<Vec<AudioInput>> {
    platform::audio_inputs()
}
/// Saves what a recording left behind when Kap or the computer crashed, given the `output` it was
/// started with. Returns whether `output` was made; `false` means that there was nothing to do.
///
/// Call it at launch, before anything is recorded. It blocks while it copies the video. Nothing
/// is encoded again, and at most about the last second is missing. macOS records into `output`
/// directly, so there is never anything to do.
pub fn recover(output: &std::path::Path) -> Result<bool> {
    #[cfg(target_os = "macos")]
    let recovered = {
        let _ = output;
        Ok(false)
    };
    #[cfg(not(target_os = "macos"))]
    let recovered = child::recover(output, &kap_core::ffmpeg::ffmpeg_path()?);
    recovered
}
/// Blocks until the first frame is being recorded.
pub fn start(options: CaptureOptions) -> Result<Box<dyn Recording>> {
    platform::start(options)
}

/// Whether Kap may see key presses in other apps.
pub fn keys_permission() -> Permission {
    keys::platform::permission()
}
/// Shows the OS prompt when the OS allows it.
pub fn request_keys_permission() -> Permission {
    keys::platform::request_permission()
}
pub fn open_keys_settings() -> Result<()> {
    keys::platform::open_settings()
}
/// Also keeps the keys that are pressed from now on in a file next to the recording, see
/// `kap_core::keys`. Call it with a recording that just started. When Kap may not see the keys,
/// the recording goes on without them.
pub fn with_keys(recording: Box<dyn Recording>) -> Box<dyn Recording> {
    keys::record(recording)
}
