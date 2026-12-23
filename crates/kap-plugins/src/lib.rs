//! JavaScript plugin host: installs Kap plugins from npm, parses and lowers them with oxc, and
//! runs them in an embedded QuickJS runtime. All calls block.

mod compile;
mod config;
mod http;
mod js;
mod manager;
mod native;
mod npm;
mod platform;
mod process;
mod resolve;
mod runtime;
mod session;

use kap_core::{CancelToken, Format, Progress, Result};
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

/// Installs, lists and runs plugins below one directory. Clones share their state.
#[derive(Clone)]
pub struct PluginManager {
    dir: PathBuf,
    shared: Arc<manager::Shared>,
}

impl PluginManager {
    pub fn new(dir: PathBuf, host: Arc<dyn Host>) -> Self {
        Self::with_registry(dir, host, npm::REGISTRY)
    }
    /// Uses another npm registry.
    pub fn with_registry(dir: PathBuf, host: Arc<dyn Host>, registry: &str) -> Self {
        let shared = Arc::new(manager::Shared::new(dir.clone(), host, registry));
        Self { dir, shared }
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// Reads from disk; no network. Runs each plugin's module code once to learn its services.
    pub fn installed(&self) -> Vec<PluginInfo> {
        self.shared.installed()
    }
    /// npm packages with the `kap-plugin` keyword. Installed ones are included with their installed
    /// version; `latest_version` is the one on npm.
    pub fn search(&self) -> Result<Vec<PluginInfo>> {
        self.shared.search()
    }
    /// Installs the latest version. On failure an installed version stays as it was.
    pub fn install(&self, name: &str) -> Result<PluginInfo> {
        self.shared.install(name)
    }
    /// Also removes the plugin's settings.
    pub fn uninstall(&self, name: &str) -> Result<()> {
        self.shared.uninstall(name)
    }
    /// Saved values, with defaults for the rest.
    pub fn config(&self, plugin: &str) -> Result<serde_json::Map<String, serde_json::Value>> {
        self.shared.config(plugin)
    }
    /// Validates against the service schema before saving. `null` resets to the default.
    pub fn set_config(&self, plugin: &str, key: &str, value: serde_json::Value) -> Result<()> {
        self.shared.set_config(plugin, key, value)
    }
    /// Whether the plugin can be used and has this record service. Loads only this plugin.
    pub fn has_record_service(&self, plugin: &str, service: &str) -> bool {
        self.shared.has_record_service(plugin, service)
    }
    /// Whether every required value of the service is present and valid.
    pub fn is_configured(&self, plugin: &str, service: &str) -> bool {
        self.shared.is_configured(plugin, service)
    }
    pub fn config_file(&self, plugin: &str) -> PathBuf {
        self.dir.join("config").join(format!("{plugin}.json"))
    }
    pub fn share(&self, plugin: &str, service: &str, request: ShareRequest) -> Result<()> {
        self.shared.share(plugin, service, request)
    }
    pub fn edit(&self, plugin: &str, service: &str, request: EditRequest) -> Result<()> {
        self.shared.edit(plugin, service, request)
    }
    /// The plugin keeps running between the hooks of one recording, until `DidStop`.
    pub fn record_hook(
        &self,
        plugin: &str,
        service: &str,
        hook: RecordHook,
        options: &kap_core::CaptureOptions,
        state: serde_json::Value,
    ) -> Result<RecordOutcome> {
        self.shared
            .record_hook(plugin, service, hook, options, state)
    }
    /// Delivers `kap://plugins/<name>/<rest>` to a waiting `waitForDeepLink`.
    pub fn deep_link(&self, plugin: &str, path: &str) {
        self.shared.deep_link(plugin, path);
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}
