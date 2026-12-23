//! Everything behind `PluginManager`.
//!
//! Below the plugin directory:
//! - `installed/<name>/node_modules/…`: one complete tree per plugin (`@scope/x` is `@scope+x`)
//! - `dev/<name>`: a folder, or a link to one, with a plugin under development
//! - `config/<name>.json`: settings

use crate::{
    EditRequest, Host, PluginInfo, RecordHook, RecordOutcome, ServiceInfo, ServiceKind,
    ShareRequest, config, npm, platform,
    resolve::Resolver,
    runtime::{DeepLinks, Environment},
    session::{self, HOOK_LIMIT, Session},
};
use kap_core::{CancelToken, Error, Format, Result};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, SystemTime},
};

/// Time for a plugin's module code to run.
const LOAD_LIMIT: Duration = Duration::from_secs(20);
/// Time past a limit for the runtime to stop by itself, before it gets canceled.
const OVERDUE: Duration = Duration::from_secs(1);

pub struct Shared {
    dir: PathBuf,
    host: Arc<dyn Host>,
    registry: String,
    deep_links: Arc<DeepLinks>,
    loaded: Mutex<HashMap<String, (Stamp, Arc<Plugin>)>>,
    sessions: Mutex<HashMap<(String, String), Recording>>,
    /// One installation or removal at a time.
    changing: Mutex<()>,
    load_limit: Duration,
    hook_limit: Duration,
}

/// The runtime looks at its time limit only while JavaScript runs, so a plugin waiting for a child
/// process, e.g. `execSync`, would not stop. Canceling also ends that.
struct Watchdog {
    cancel: CancelToken,
    /// Dropped to stop the thread.
    done: mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<bool>>,
}

impl Watchdog {
    fn start(cancel: CancelToken, limit: Duration) -> Self {
        let (done, wait) = mpsc::channel::<()>();
        let token = cancel.clone();
        let thread = thread::Builder::new().spawn(move || {
            let overdue =
                wait.recv_timeout(limit + OVERDUE) == Err(mpsc::RecvTimeoutError::Timeout);
            if overdue {
                token.cancel();
            }
            overdue
        });
        if let Err(error) = &thread {
            log::error!("could not watch a plugin: {error}");
        }
        Self {
            cancel,
            done,
            thread: thread.ok(),
        }
    }

    /// Says that the plugin was too slow, instead of that someone canceled it.
    fn check<T>(self, result: Result<T>, plugin: &str) -> Result<T> {
        let Self {
            cancel,
            done,
            thread,
        } = self;
        drop(done);
        let overdue = thread.is_some_and(|thread| thread.join().unwrap_or(false));
        if overdue && cancel.is_canceled() && result.is_err() {
            Err(Error::other(format!(
                "The plugin “{plugin}” did not finish in time"
            )))
        } else {
            result
        }
    }
}

/// A record service's runtime and the token that ends it.
type Recording = (Arc<Session>, CancelToken);

/// Changes whenever a plugin's files are replaced.
type Stamp = (PathBuf, Option<SystemTime>);

struct Plugin {
    name: String,
    manifest: Value,
    resolver: Arc<Resolver>,
    entry: PathBuf,
    services: Vec<Service>,
    hooks: Vec<String>,
    problem: Option<String>,
}

struct Service {
    info: ServiceInfo,
    hooks: Vec<String>,
}

#[derive(Default, Deserialize)]
struct Description {
    services: Vec<DescribedService>,
    hooks: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DescribedService {
    kind: ServiceKind,
    title: String,
    formats: Vec<String>,
    config_description: Option<String>,
    config: Vec<(String, Value)>,
    hooks: Vec<String>,
}

impl Plugin {
    fn infos(&self) -> Vec<ServiceInfo> {
        self.services.iter().map(|s| s.info.clone()).collect()
    }

    fn service(&self, kind: ServiceKind, title: &str) -> Result<&Service> {
        self.usable()?;
        self.services
            .iter()
            .find(|service| service.info.kind == kind && service.info.title == title)
            .ok_or_else(|| {
                Error::other(format!("“{}” has no service “{title}”", pretty(&self.name)))
            })
    }

    fn usable(&self) -> Result<()> {
        match &self.problem {
            Some(problem) => Err(Error::Unsupported(format!(
                "{}: {problem}",
                pretty(&self.name)
            ))),
            None => Ok(()),
        }
    }

    fn info(&self) -> PluginInfo {
        PluginInfo {
            installed: true,
            services: self.infos(),
            problem: self.problem.clone(),
            ..info(&self.manifest, &self.name)
        }
    }
}

fn pretty(name: &str) -> &str {
    name.strip_prefix("kap-").unwrap_or(name)
}

/// What a manifest alone tells.
fn info(manifest: &Value, name: &str) -> PluginInfo {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    PluginInfo {
        name: name.to_owned(),
        pretty_name: pretty(name).to_owned(),
        version: text(&manifest["version"]).unwrap_or_default(),
        description: text(&manifest["description"]).unwrap_or_default(),
        homepage: text(&manifest["homepage"]).or_else(|| text(&manifest["links"]["homepage"])),
        installed: false,
        latest_version: None,
        services: Vec::new(),
        problem: platform::incompatibility(manifest),
    }
}

fn valid(name: &str) -> Result<()> {
    if npm::is_valid_name(name) {
        Ok(())
    } else {
        Err(Error::other(format!("invalid plugin name “{name}”")))
    }
}

impl Shared {
    pub fn new(dir: PathBuf, host: Arc<dyn Host>, registry: &str) -> Self {
        let shared = Self {
            dir,
            host,
            registry: registry.to_owned(),
            deep_links: Arc::default(),
            loaded: Mutex::default(),
            sessions: Mutex::default(),
            changing: Mutex::default(),
            load_limit: LOAD_LIMIT,
            hook_limit: HOOK_LIMIT,
        };
        shared.recover();
        shared
    }

    fn install_root(&self, name: &str) -> PathBuf {
        self.dir.join("installed").join(name.replace('/', "+"))
    }

    /// Where the previous version waits while the new one moves in.
    fn backup_root(&self, name: &str) -> PathBuf {
        self.dir.join("previous").join(name.replace('/', "+"))
    }

    fn config_path(&self, name: &str) -> PathBuf {
        self.dir.join("config").join(format!("{name}.json"))
    }

    /// Finishes or undoes a replacement that a crash interrupted.
    fn recover(&self) {
        for name in folders(&self.dir.join("previous")) {
            let (current, previous) = (self.install_root(&name), self.backup_root(&name));
            let result = if current.exists() {
                fs::remove_dir_all(&previous)
            } else {
                fs::rename(&previous, &current)
            };
            if let Err(error) = result {
                log::warn!("could not clean up {}: {error}", previous.display());
            }
        }
    }

    fn names(&self) -> BTreeSet<String> {
        let mut names = folders(&self.dir.join("installed"));
        names.extend(folders(&self.dir.join("dev")));
        names
            .into_iter()
            .map(|name| name.replace('+', "/"))
            .filter(|name| npm::is_valid_name(name))
            .collect()
    }

    /// The confined tree and the plugin's folder in it.
    fn locate(&self, name: &str) -> Result<(PathBuf, PathBuf)> {
        valid(name)?;
        let dev = self.dir.join("dev").join(name.replace('/', "+"));
        if dev.join("package.json").is_file() {
            return Ok((dev.clone(), dev));
        }
        let root = self.install_root(name);
        let package = root.join("node_modules").join(name);
        if package.join("package.json").is_file() {
            Ok((root, package))
        } else {
            Err(Error::other(format!("“{name}” is not installed")))
        }
    }

    fn plugin(&self, name: &str) -> Result<Arc<Plugin>> {
        let (root, package) = self.locate(name)?;
        let manifest = package.join("package.json");
        let modified = fs::metadata(&manifest)
            .and_then(|data| data.modified())
            .ok();
        let stamp = (package.clone(), modified);
        if let Some((known, plugin)) = self.loaded.lock().unwrap().get(name)
            && *known == stamp
        {
            return Ok(plugin.clone());
        }
        let plugin = Arc::new(self.load(name, &root, &package)?);
        // Development folders change without a new package.json.
        if !root.starts_with(self.dir.join("dev")) {
            let entry = (stamp, plugin.clone());
            self.loaded.lock().unwrap().insert(name.to_owned(), entry);
        }
        Ok(plugin)
    }

    fn load(&self, name: &str, root: &Path, package: &Path) -> Result<Plugin> {
        let file = |path: PathBuf| move |source| Error::File { path, source };
        let resolver = Resolver::new(root).map_err(file(root.to_owned()))?;
        let package = crate::resolve::canonicalize(package).map_err(file(package.to_owned()))?;
        let manifest_path = package.join("package.json");
        let manifest = fs::read(&manifest_path).map_err(file(manifest_path))?;
        let mut plugin = Plugin {
            name: name.to_owned(),
            manifest: serde_json::from_slice(&manifest)?,
            entry: PathBuf::new(),
            resolver: Arc::new(resolver),
            services: Vec::new(),
            hooks: Vec::new(),
            problem: None,
        };
        plugin.problem = platform::incompatibility(&plugin.manifest);
        if plugin.problem.is_some() {
            return Ok(plugin);
        }
        match plugin.resolver.entry(&package) {
            Some(entry) => plugin.entry = entry,
            None => {
                plugin.problem = Some("Has no code to run".into());
                return Ok(plugin);
            }
        }
        let problems = plugin.resolver.problems(&plugin.entry);
        if !problems.is_empty() {
            plugin.problem = Some(problems.join("; "));
            return Ok(plugin);
        }
        match self.describe(&plugin) {
            Ok(description) if description.services.is_empty() => {
                plugin.problem = Some("Has no share, edit or record services".into());
            }
            Ok(description) => {
                plugin.hooks = description.hooks;
                plugin.services = description.services.into_iter().map(service).collect();
            }
            Err(error) => {
                log::warn!("could not load {name}: {error}");
                let text = error.to_string();
                let line = text.lines().next().unwrap_or_default();
                plugin.problem = Some(format!("Failed to load: {line}"));
            }
        }
        Ok(plugin)
    }

    fn describe(&self, plugin: &Plugin) -> Result<Description> {
        let request = json!({"action": "describe", "entry": plugin.entry});
        let environment = self.environment(plugin, CancelToken::new());
        let result = run_limited(environment, request, self.load_limit)?;
        Ok(serde_json::from_value(result)?)
    }

    fn environment(&self, plugin: &Plugin, cancel: CancelToken) -> Environment {
        Environment {
            name: plugin.name.clone(),
            pretty_name: pretty(&plugin.name).to_owned(),
            data_dir: self.dir.clone(),
            config_path: self.config_path(&plugin.name),
            resolver: plugin.resolver.clone(),
            host: self.host.clone(),
            deep_links: self.deep_links.clone(),
            cancel,
            file_path: None,
            convert: None,
            progress: None,
        }
    }

    fn request(&self, plugin: &Plugin, action: &str, fields: Value) -> Value {
        let mut request = json!({
            "action": action,
            "entry": plugin.entry,
            "defaults": config::defaults(&plugin.infos()),
        });
        if let (Some(request), Value::Object(fields)) = (request.as_object_mut(), fields) {
            request.extend(fields);
        }
        request
    }

    pub fn installed(&self) -> Vec<PluginInfo> {
        let names: Vec<String> = self.names().into_iter().collect();
        let plugins = npm::parallel(&names, |name| self.plugin(name));
        names
            .iter()
            .zip(plugins)
            .filter_map(|(name, plugin)| match plugin {
                Ok(plugin) => Some(plugin.info()),
                Err(error) => {
                    log::warn!("skipping {name}: {error}");
                    None
                }
            })
            .collect()
    }

    pub fn search(&self) -> Result<Vec<PluginInfo>> {
        let installed: HashMap<String, PluginInfo> = self
            .installed()
            .into_iter()
            .map(|plugin| (plugin.name.clone(), plugin))
            .collect();
        let found = npm::Registry::new(&self.registry).search()?;
        Ok(found
            .iter()
            .map(|manifest| {
                let name = manifest["name"].as_str().unwrap_or_default();
                let found = info(manifest, name);
                let latest_version = Some(found.version.clone());
                PluginInfo {
                    latest_version,
                    ..installed.get(name).cloned().unwrap_or(found)
                }
            })
            .collect())
    }

    pub fn install(&self, name: &str) -> Result<PluginInfo> {
        valid(name)?;
        let _changing = self.changing.lock().unwrap();
        let registry = npm::Registry::new(&self.registry);
        let manifest = registry.latest(name)?;
        if manifest["name"].as_str() != Some(name) {
            return Err(Error::other(format!("npm has no package “{name}”")));
        }
        // Before downloading anything.
        if let Some(problem) = platform::incompatibility(&manifest) {
            return Err(Error::Unsupported(format!("{}: {problem}", pretty(name))));
        }
        let version = manifest["version"].as_str().map(str::to_owned);

        fs::create_dir_all(&self.dir)?;
        let staging = tempfile::Builder::new()
            .prefix(".installing-")
            .tempdir_in(&self.dir)?;
        registry.install(manifest, staging.path())?;
        // Loads it once from here, so a broken version never replaces a working one.
        let package = staging.path().join("node_modules").join(name);
        self.load(name, staging.path(), &package)?.usable()?;

        let first = !self.install_root(name).exists();
        self.stop_sessions(name);
        self.swap(name, staging)?;
        self.loaded.lock().unwrap().remove(name);
        let plugin = self.plugin(name)?;
        if first {
            self.migrate_config(name);
            if plugin.hooks.iter().any(|hook| hook == "didInstall") {
                let request = self.request(&plugin, "didInstall", json!({}));
                let environment = self.environment(&plugin, CancelToken::new());
                // As in the old app, a failing hook doesn't undo the installation.
                if let Err(error) = run_limited(environment, request, self.hook_limit) {
                    log::warn!("{name}: didInstall failed: {error}");
                }
            }
        }
        Ok(PluginInfo {
            latest_version: version,
            ..plugin.info()
        })
    }

    /// Replaces the installed tree, or puts the previous one back.
    fn swap(&self, name: &str, staging: tempfile::TempDir) -> Result<()> {
        let (current, previous) = (self.install_root(name), self.backup_root(name));
        for path in [&current, &previous] {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
        }
        if previous.exists() {
            fs::remove_dir_all(&previous)?;
        }
        let replaces = current.exists();
        if replaces {
            fs::rename(&current, &previous)?;
        }
        if let Err(error) = fs::rename(staging.path(), &current) {
            if replaces {
                fs::rename(&previous, &current)?;
            }
            return Err(error.into());
        }
        // The folder moved away, so there is nothing left to delete.
        let _ = staging.keep();
        if replaces && let Err(error) = fs::remove_dir_all(&previous) {
            log::warn!("could not remove the previous version of {name}: {error}");
        }
        Ok(())
    }

    /// The Electron app kept settings next to its plugins.
    fn migrate_config(&self, name: &str) {
        let old = self.dir.join(format!("{name}.json"));
        let new = self.config_path(name);
        if new.exists() || !old.is_file() {
            return;
        }
        if let Err(error) = config::write(&new, &config::read(&old)) {
            log::warn!("could not move the settings of {name}: {error}");
        }
    }

    pub fn uninstall(&self, name: &str) -> Result<()> {
        valid(name)?;
        let _changing = self.changing.lock().unwrap();
        let root = self.install_root(name);
        if !root.exists() {
            return Err(Error::other(format!("“{name}” is not installed")));
        }
        self.stop_sessions(name);
        match self.plugin(name) {
            Ok(plugin) if plugin.hooks.iter().any(|hook| hook == "willUninstall") => {
                let request = self.request(&plugin, "willUninstall", json!({}));
                let environment = self.environment(&plugin, CancelToken::new());
                if let Err(error) = run_limited(environment, request, self.hook_limit) {
                    log::warn!("{name}: willUninstall failed: {error}");
                }
            }
            Ok(_) => {}
            Err(error) => log::warn!("removing {name} without its hook: {error}"),
        }
        self.loaded.lock().unwrap().remove(name);
        fs::remove_dir_all(&root).map_err(|source| Error::File { path: root, source })?;
        let path = self.config_path(name);
        match fs::remove_file(&path) {
            Err(source) if source.kind() != std::io::ErrorKind::NotFound => {
                Err(Error::File { path, source })
            }
            _ => Ok(()),
        }
    }

    fn stop_sessions(&self, name: &str) {
        self.sessions
            .lock()
            .unwrap()
            .retain(|(plugin, _), (session, _)| {
                if plugin == name {
                    session.stop();
                }
                plugin != name
            });
    }

    fn values(&self, plugin: &Plugin) -> Map<String, Value> {
        let mut values = config::defaults(&plugin.infos());
        values.extend(config::read(&self.config_path(&plugin.name)));
        values
    }

    pub fn config(&self, name: &str) -> Result<Map<String, Value>> {
        Ok(self.values(&*self.plugin(name)?))
    }

    pub fn set_config(&self, name: &str, key: &str, value: Value) -> Result<()> {
        let plugin = self.plugin(name)?;
        let services = plugin.infos();
        let checked = config::check_value(&services, key, &value);
        let path = self.config_path(name);
        let before = self.values(&plugin);
        let mut stored = config::read(&path);
        if value.is_null() && checked.is_err() {
            if !services
                .iter()
                .any(|s| s.config.iter().any(|(k, _)| k == key))
            {
                return checked;
            }
            stored.remove(key);
        } else {
            checked?;
            stored.insert(key.to_owned(), value);
        }
        config::write(&path, &stored)?;

        let after = self.values(&plugin);
        if before != after && plugin.hooks.iter().any(|hook| hook == "didConfigChange") {
            let fields = json!({"before": before, "after": after});
            let request = self.request(&plugin, "didConfigChange", fields);
            let environment = self.environment(&plugin, CancelToken::new());
            // May download things, so the settings window doesn't wait for it.
            let limit = self.hook_limit;
            session::spawn(move || {
                let name = environment.name.clone();
                if let Err(error) = run_limited(environment, request, limit) {
                    log::warn!("{name}: didConfigChange failed: {error}");
                }
            });
        }
        Ok(())
    }

    pub fn has_record_service(&self, name: &str, service: &str) -> bool {
        self.plugin(name)
            .is_ok_and(|plugin| plugin.service(ServiceKind::Record, service).is_ok())
    }

    pub fn is_configured(&self, name: &str, service: &str) -> bool {
        self.plugin(name).is_ok_and(|plugin| {
            let values = self.values(&plugin);
            plugin.problem.is_none()
                && plugin
                    .services
                    .iter()
                    .filter(|s| s.info.title == service)
                    .map(|service| config::is_valid(&service.info, &values))
                    .reduce(|all, next| all && next)
                    .unwrap_or(false)
        })
    }

    pub fn share(&self, name: &str, service: &str, request: ShareRequest) -> Result<()> {
        let plugin = self.plugin(name)?;
        plugin.service(ServiceKind::Share, service)?;
        request.cancel.check()?;
        let format = request.format;
        let fields = json!({
            "service": service,
            "format": format.id(),
            "prettyFormat": format.label(),
            "defaultFileName": format!("{}.{}", request.default_file_name, format.extension()),
        });
        let environment = Environment {
            file_path: Some(request.file_path),
            progress: Some(request.progress),
            ..self.environment(&plugin, request.cancel)
        };
        session::run(environment, self.request(&plugin, "share", fields), None)?;
        Ok(())
    }

    pub fn edit(&self, name: &str, service: &str, request: EditRequest) -> Result<()> {
        let plugin = self.plugin(name)?;
        plugin.service(ServiceKind::Edit, service)?;
        request.cancel.check()?;
        let fields = json!({
            "service": service,
            "inputPath": request.input,
            "outputPath": request.output,
            "exportOptions": {
                "width": request.width,
                "height": request.height,
                "format": request.format.id(),
                "fps": request.fps,
                "duration": request.duration,
                "isMuted": request.is_muted,
                "loop": request.loops,
            },
        });
        let environment = Environment {
            convert: Some(request.convert),
            progress: Some(request.progress),
            ..self.environment(&plugin, request.cancel)
        };
        session::run(environment, self.request(&plugin, "edit", fields), None)?;
        if request.output.is_file() {
            Ok(())
        } else {
            Err(Error::other(format!(
                "“{}” did not create the edited video",
                pretty(name)
            )))
        }
    }

    pub fn record_hook(
        &self,
        name: &str,
        service: &str,
        hook: RecordHook,
        options: &kap_core::CaptureOptions,
        state: Value,
    ) -> Result<RecordOutcome> {
        let plugin = self.plugin(name)?;
        let found = plugin.service(ServiceKind::Record, service)?;
        let function = match hook {
            RecordHook::WillStart => "willStartRecording",
            RecordHook::DidStart => "didStartRecording",
            RecordHook::DidStop => "didStopRecording",
            RecordHook::WillEnable => "willEnable",
            RecordHook::CleanUp => "cleanUp",
        };
        let key = (name.to_owned(), service.to_owned());
        let last = hook == RecordHook::DidStop;
        let recording = last || matches!(hook, RecordHook::WillStart | RecordHook::DidStart);
        let mut session = None;
        if recording {
            let mut sessions = self.sessions.lock().unwrap();
            if hook == RecordHook::WillStart || last {
                session = sessions.remove(&key);
            } else {
                session = sessions.get(&key).cloned();
            }
            // Left over from a recording that never stopped.
            if hook == RecordHook::WillStart
                && let Some((stale, _)) = session.take()
            {
                stale.stop();
            }
        }
        if !found.hooks.iter().any(|name| name == function) {
            if last && let Some((session, _)) = session {
                session.stop();
            }
            return Ok(RecordOutcome {
                recording_name: None,
                state,
                enabled: true,
            });
        }

        let mut aperture = json!({
            "fps": options.fps,
            "showCursor": options.show_cursor,
            "highlightClicks": options.highlight_clicks,
            "screenId": options.display_id,
        });
        if let Some(crop) = options.crop {
            aperture["cropArea"] = json!(crop);
        }
        if let Some(audio) = &options.audio_input {
            aperture["audioDeviceId"] = json!(audio);
        }
        let fields = json!({
            "service": service,
            "hook": function,
            "state": state,
            "apertureOptions": aperture,
        });
        let request = self.request(&plugin, "record", fields);
        let result = if recording {
            let (session, cancel) = session.unwrap_or_else(|| {
                let cancel = CancelToken::new();
                let environment = self.environment(&plugin, cancel.clone());
                (Arc::new(Session::start(environment)), cancel)
            });
            if !last {
                let mut sessions = self.sessions.lock().unwrap();
                sessions.insert(key.clone(), (session.clone(), cancel.clone()));
            }
            let watchdog = Watchdog::start(cancel, self.hook_limit);
            let result = watchdog.check(session.call(request, last), pretty(name));
            if result.is_err() {
                // A timed out runtime is gone, so the next hook starts a new one.
                self.sessions
                    .lock()
                    .unwrap()
                    .retain(|_, (other, _)| !Arc::ptr_eq(other, &session) || !session.ended());
            }
            result?
        } else {
            let environment = self.environment(&plugin, CancelToken::new());
            run_limited(environment, request, self.hook_limit)?
        };
        Ok(RecordOutcome {
            recording_name: result["recordingName"].as_str().map(str::to_owned),
            state: result["state"].clone(),
            enabled: result["enabled"].as_bool().unwrap_or(true),
        })
    }

    pub fn deep_link(&self, name: &str, path: &str) {
        if !self.deep_links.deliver(name, path) {
            log::warn!("got a link for the plugin “{name}”, which didn't wait for one");
        }
    }
}

/// `session::run` with a limit that also holds while the plugin waits for a child process.
fn run_limited(environment: Environment, request: Value, limit: Duration) -> Result<Value> {
    let name = environment.pretty_name.clone();
    let watchdog = Watchdog::start(environment.cancel.clone(), limit);
    watchdog.check(session::run(environment, request, Some(limit)), &name)
}

fn service(described: DescribedService) -> Service {
    Service {
        hooks: described.hooks,
        info: ServiceInfo {
            kind: described.kind,
            title: described.title,
            formats: described
                .formats
                .iter()
                .filter_map(|format| Format::from_id(format))
                .collect(),
            config_description: described.config_description,
            config: described.config,
        },
    }
}

fn folders(path: &Path) -> Vec<String> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            // Follows links, which `dev` may have.
            entry.path().is_dir().then_some(entry.file_name())
        })
        .filter_map(|name| name.into_string().ok())
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Instant;

    struct Nothing;

    impl Host for Nothing {
        fn copy_to_clipboard(&self, _: &str) {}
        fn notify(&self, _: &str, _: &str) {}
        fn open_url(&self, _: &str) {}
        fn reveal(&self, _: &Path) {}
    }

    fn plugin(dir: &Path, code: &str) -> Shared {
        let root = dir.join("dev/kap-slow");
        fs::create_dir_all(&root).unwrap();
        let manifest = r#"{"name": "kap-slow", "version": "1.0.0"}"#;
        fs::write(root.join("package.json"), manifest).unwrap();
        fs::write(root.join("index.js"), code).unwrap();
        let mut shared = Shared::new(dir.to_owned(), Arc::new(Nothing), "");
        shared.load_limit = Duration::from_secs(1);
        shared.hook_limit = Duration::from_secs(1);
        shared
    }

    #[test]
    fn limits_end_waiting_for_a_child_process() {
        let dir = tempfile::tempdir().unwrap();
        let wait = "require('child_process').execSync('sleep 30')";
        let started = Instant::now();
        let loading = plugin(dir.path(), wait).installed();
        let problem = loading[0].problem.clone().unwrap();
        assert!(problem.contains("did not finish in time"), "{problem}");

        let code = format!(
            "exports.recordServices = [{{title: 'R', willStartRecording: () => {{ {wait} }}, willEnable: () => {{ {wait} }}}}];"
        );
        let shared = plugin(dir.path(), &code);
        let options = kap_core::CaptureOptions {
            display_id: 0,
            crop: None,
            fps: 30,
            show_cursor: false,
            highlight_clicks: false,
            audio_input: None,
            output: "out.mp4".into(),
        };
        for hook in [RecordHook::WillStart, RecordHook::WillEnable] {
            let error = shared
                .record_hook("kap-slow", "R", hook, &options, json!({}))
                .unwrap_err();
            assert!(
                error.to_string().contains("did not finish in time"),
                "{error}"
            );
        }
        assert!(shared.sessions.lock().unwrap().is_empty());
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
