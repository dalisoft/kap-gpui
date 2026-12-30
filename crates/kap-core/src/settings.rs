use crate::{Format, Result, paths};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub kaptures_dir: PathBuf,
    pub show_cursor: bool,
    pub highlight_clicks: bool,
    pub record_keys: bool,
    /// Where the editor shows them: the middle, as fractions of the video.
    pub keys_position: (f64, f64),
    pub record60fps: bool,
    pub loop_exports: bool,
    pub hardware_encode: bool,
    pub hardware_decode: bool,
    pub lossy_compression: bool,
    pub record_audio: bool,
    pub audio_input_device_id: Option<String>,
    pub enable_shortcuts: bool,
    /// Electron-style accelerator, e.g. `Command+Shift+5`. Empty disables it.
    pub cropper_shortcut: String,
    pub start_at_login: bool,
    pub last_format: Format,
    pub fps_history: BTreeMap<Format, u32>,
    /// Last share target per format, as `plugin/service`.
    pub share_history: BTreeMap<Format, String>,
    pub enabled_record_services: Vec<String>,
    /// Unknown keys are kept so a downgrade doesn't lose them.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            kaptures_dir: paths::default_kaptures_dir(),
            show_cursor: true,
            highlight_clicks: false,
            record_keys: false,
            keys_position: (0.5, 0.85),
            record60fps: false,
            loop_exports: true,
            hardware_encode: true,
            hardware_decode: true,
            lossy_compression: false,
            record_audio: false,
            audio_input_device_id: None,
            enable_shortcuts: true,
            cropper_shortcut: String::new(),
            start_at_login: false,
            last_format: Format::Hevc,
            fps_history: BTreeMap::new(),
            share_history: BTreeMap::new(),
            enabled_record_services: Vec::new(),
            extra: Default::default(),
        }
    }
}

impl Settings {
    /// Seeds from a Kap 3.x `config.json`, ignoring anything missing or malformed.
    pub fn from_legacy(value: &serde_json::Value) -> Self {
        let mut settings = Self::default();
        let flag = |key: &str, target: &mut bool| {
            if let Some(value) = value.get(key).and_then(|v| v.as_bool()) {
                *target = value;
            }
        };
        flag("showCursor", &mut settings.show_cursor);
        flag("highlightClicks", &mut settings.highlight_clicks);
        flag("record60fps", &mut settings.record60fps);
        flag("loopExports", &mut settings.loop_exports);
        flag("hardwareDecode", &mut settings.hardware_decode);
        flag("lossyCompression", &mut settings.lossy_compression);
        flag("recordAudio", &mut settings.record_audio);
        flag("enableShortcuts", &mut settings.enable_shortcuts);
        if let Some(encoder) = value.get("exportEncoder").and_then(|v| v.as_str()) {
            settings.hardware_encode = encoder == "hardware";
        }
        if let Some(dir) = value.get("kapturesDir").and_then(|v| v.as_str()) {
            settings.kaptures_dir = dir.into();
        }
        if let Some(shortcut) = value
            .pointer("/shortcuts/triggerCropper")
            .and_then(|v| v.as_str())
        {
            settings.cropper_shortcut = shortcut.into();
        }
        settings
    }
}

/// Settings plus their file. Every `update` is written atomically.
#[derive(Debug)]
pub struct SettingsStore {
    path: PathBuf,
    value: Settings,
}

impl SettingsStore {
    pub fn load() -> Self {
        Self::load_from(paths::settings_file(), paths::legacy_settings_file())
    }

    pub fn load_from(path: PathBuf, legacy: Option<PathBuf>) -> Self {
        let value = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                log::error!("Ignoring unreadable settings: {error}");
                // Keep the damaged file instead of overwriting it on the next update.
                let _ = fs::rename(&path, path.with_extension("invalid.json"));
                Settings::default()
            }),
            Err(_) => legacy
                .and_then(|file| fs::read(file).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .map(|value| Settings::from_legacy(&value))
                .unwrap_or_default(),
        };
        Self { path, value }
    }

    pub fn get(&self) -> &Settings {
        &self.value
    }

    pub fn update(&mut self, change: impl FnOnce(&mut Settings)) -> Result<()> {
        change(&mut self.value);
        write_json(&self.path, &self.value)
    }
}

/// Writes through a sibling temporary file so a crash can't truncate the original.
pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    // Serialized first: writing straight to the file costs a system call per JSON token.
    let json = serde_json::to_vec_pretty(value)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&json)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("config.json");
        fs::write(&legacy, r#"{"exportEncoder":"software","record60fps":true,"shortcuts":{"triggerCropper":"Command+Shift+5"}}"#).unwrap();
        let file = dir.path().join("settings.json");
        let mut store = SettingsStore::load_from(file.clone(), Some(legacy));
        assert!(!store.get().hardware_encode);
        assert!(store.get().record60fps);
        assert_eq!(store.get().cropper_shortcut, "Command+Shift+5");
        store.update(|s| s.record60fps = false).unwrap();
        store
            .update(|s| {
                s.fps_history.insert(Format::Gif, 15);
            })
            .unwrap();
        assert_eq!(SettingsStore::load_from(file, None).get(), store.get());
    }

    #[test]
    fn damaged_settings_are_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, "{").unwrap();
        assert_eq!(
            SettingsStore::load_from(file.clone(), None).get(),
            &Settings::default()
        );
        assert!(dir.path().join("settings.invalid.json").exists());
    }
}
