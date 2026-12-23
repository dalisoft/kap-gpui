//! JavaScript plugin host: installs Kap plugins from npm, parses and lowers them with oxc, and
//! runs them in an embedded QuickJS runtime. All calls block.

use kap_core::{CancelToken, Error, Format, Progress, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// Services the app gives to plugins. Called from plugin threads.
pub trait Host: Send + Sync {
    fn copy_to_clipboard(&self, text: &str);
    fn notify(&self, title: &str, body: &str);
    fn open_url(&self, url: &str);
    /// Shows a file in the system file manager.
    fn reveal(&self, path: &Path);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceKind {
    Share,
    Edit,
    Record,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInfo {
    pub kind: ServiceKind,
    pub title: String,
    /// Share services only.
    pub formats: Vec<Format>,
    pub config_description: Option<String>,
    /// JSON Schema properties in declaration order.
    pub config: Vec<(String, serde_json::Value)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub name: String,
    pub pretty_name: String,
    pub version: String,
    pub description: String,
    pub homepage: Option<String>,
    pub installed: bool,
    pub latest_version: Option<String>,
    pub services: Vec<ServiceInfo>,
    /// Why the plugin can't be used here, e.g. an incompatible version or unsupported module.
    pub problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordHook {
    WillStart,
    DidStart,
    DidStop,
    WillEnable,
    CleanUp,
}

/// Lazily converts, so a plugin asking for another `fileType` triggers another export.
pub type FilePath = Arc<dyn Fn(Option<Format>) -> Result<PathBuf> + Send + Sync>;
pub type ProgressFn = Arc<dyn Fn(Progress) + Send + Sync>;
pub type ConvertFn = Arc<dyn Fn(Vec<String>, String) -> Result<()> + Send + Sync>;

pub struct ShareRequest {
    pub format: Format,
    /// Without extension.
    pub default_file_name: String,
    pub file_path: FilePath,
    pub progress: ProgressFn,
    pub cancel: CancelToken,
}

pub struct EditRequest {
    pub input: PathBuf,
    pub output: PathBuf,
    pub width: u32,
    pub height: u32,
    pub format: Format,
    pub fps: u32,
    pub duration: f64,
    pub is_muted: bool,
    pub loops: bool,
    pub convert: ConvertFn,
    pub progress: ProgressFn,
    pub cancel: CancelToken,
}

#[derive(Clone, Debug, Default)]
pub struct RecordOutcome {
    /// Set when the plugin called `setRecordingName`.
    pub recording_name: Option<String>,
    pub state: serde_json::Value,
    /// `willEnable` result; true for the other hooks.
    pub enabled: bool,
}

#[derive(Clone)]
pub struct PluginManager {
    dir: PathBuf,
    #[allow(dead_code)]
    host: Arc<dyn Host>,
}

impl PluginManager {
    pub fn new(dir: PathBuf, host: Arc<dyn Host>) -> Self {
        Self { dir, host }
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// Reads from disk; no network.
    pub fn installed(&self) -> Vec<PluginInfo> {
        Vec::new()
    }
    /// npm packages with the `kap-plugin` keyword.
    pub fn search(&self) -> Result<Vec<PluginInfo>> {
        Ok(Vec::new())
    }
    pub fn install(&self, _name: &str) -> Result<PluginInfo> {
        Err(Error::Unsupported("plugins".into()))
    }
    pub fn uninstall(&self, _name: &str) -> Result<()> {
        Err(Error::Unsupported("plugins".into()))
    }
    pub fn config(&self, _plugin: &str) -> Result<serde_json::Map<String, serde_json::Value>> {
        Ok(Default::default())
    }
    /// Validates against the service schema before saving.
    pub fn set_config(&self, _plugin: &str, _key: &str, _value: serde_json::Value) -> Result<()> {
        Err(Error::Unsupported("plugins".into()))
    }
    /// Whether every required value of the service is present and valid.
    pub fn is_configured(&self, _plugin: &str, _service: &str) -> bool {
        false
    }
    pub fn config_file(&self, plugin: &str) -> PathBuf {
        self.dir.join("config").join(format!("{plugin}.json"))
    }
    pub fn share(&self, _plugin: &str, _service: &str, _request: ShareRequest) -> Result<()> {
        Err(Error::Unsupported("plugins".into()))
    }
    pub fn edit(&self, _plugin: &str, _service: &str, _request: EditRequest) -> Result<()> {
        Err(Error::Unsupported("plugins".into()))
    }
    pub fn record_hook(
        &self,
        _plugin: &str,
        _service: &str,
        _hook: RecordHook,
        _options: &kap_core::CaptureOptions,
        _state: serde_json::Value,
    ) -> Result<RecordOutcome> {
        Err(Error::Unsupported("plugins".into()))
    }
    /// Delivers `kap://plugins/<name>/<rest>` to a waiting `waitForDeepLink`.
    pub fn deep_link(&self, _plugin: &str, _path: &str) {}
}
