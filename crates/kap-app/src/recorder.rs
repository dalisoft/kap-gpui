//! The one recording Kap can make at a time. Observe [`Recorder::global`] to follow it.
use crate::{
    capture_backend::{self, Backend},
    cropper::{self, geometry},
    dialog, editor, exports, host, preferences,
    state::{self, AppState},
};
use gpui::{App, AppContext as _, AsyncApp, Entity, FutureExt as _, Global, Task};
use kap_capture::{Permission, Recording};
use kap_core::{CaptureOptions, Error, Rect, Result, history::ActiveRecording};
use kap_plugins::{PluginManager, RecordHook};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Starting,
    Recording,
    Paused,
    Stopping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Start,
    Started,
    Pause,
    Resume,
    Stop,
    /// The file is final, or there is none.
    Finished,
}

impl Phase {
    /// `None` when the event makes no sense now, which makes repeated commands harmless.
    fn after(self, event: Event) -> Option<Self> {
        match (self, event) {
            (Self::Idle, Event::Start) => Some(Self::Starting),
            (Self::Starting, Event::Started) | (Self::Paused, Event::Resume) => {
                Some(Self::Recording)
            }
            (Self::Recording, Event::Pause) => Some(Self::Paused),
            // Stopping while starting ends the recording as soon as it has begun.
            (Self::Starting | Self::Recording | Self::Paused, Event::Stop) => Some(Self::Stopping),
            (Self::Starting | Self::Stopping, Event::Finished) => Some(Self::Idle),
            _ => None,
        }
    }
}

/// Recorded time without pauses.
#[derive(Debug, Default)]
struct Clock {
    banked: Duration,
    running_since: Option<Instant>,
}

impl Clock {
    fn follow(&mut self, phase: Phase, now: Instant) {
        if phase == Phase::Recording {
            self.running_since.get_or_insert(now);
        } else {
            self.banked = self.elapsed(now);
            self.running_since = None;
        }
        if matches!(phase, Phase::Idle | Phase::Starting) {
            self.banked = Duration::ZERO;
        }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        self.banked
            + self
                .running_since
                .map_or(Duration::ZERO, |since| now.duration_since(since))
    }
}

/// What to record.
#[derive(Clone, Copy, Debug, Default)]
pub struct Target {
    /// GPUI's display id, which equals the capture id on macOS only.
    pub display_id: u64,
    /// The display in global coordinates, to find it elsewhere.
    pub display: Rect,
    /// Relative to the display; `None` records all of it.
    pub crop: Option<Rect>,
}

/// An enabled plugin service and the state it carries between hooks.
#[derive(Clone)]
struct Service {
    plugin: String,
    title: String,
    state: serde_json::Value,
}

/// Holds the running capture. Whoever takes it out is responsible for finishing the file.
type Slot = Arc<Mutex<Option<Box<dyn Recording>>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Recorder {
    phase: Phase,
    clock: Clock,
    backend: Arc<dyn Backend>,
    slot: Slot,
    /// The wanted pause state, so quick toggles settle on the last one.
    pause_wanted: Arc<AtomicBool>,
    /// What plugins are told, see [`for_plugins`].
    options: Option<CaptureOptions>,
    name: Option<String>,
    /// Only used on the UI thread: a lock would freeze it while a hook runs.
    services: Vec<Service>,
    /// `didStartRecording` hooks, which `didStopRecording` must not overtake.
    start_hooks: Option<Task<()>>,
    watcher: Option<Task<()>>,
    permission_wait: Option<Task<()>>,
    quitting: bool,
    /// Repairing rewrites the history, so nothing may be recorded meanwhile.
    repairing: bool,
}

struct GlobalRecorder(Entity<Recorder>);
impl Global for GlobalRecorder {}

impl Recorder {
    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalRecorder>().0.clone()
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn elapsed(&self) -> Duration {
        self.clock.elapsed(Instant::now())
    }

    fn advance(&mut self, event: Event) -> bool {
        let Some(next) = self.phase.after(event) else {
            return false;
        };
        log::info!("Recorder: {:?} → {next:?}", self.phase);
        self.phase = next;
        self.clock.follow(next, Instant::now());
        true
    }
}

pub fn init(cx: &mut App) {
    init_with(capture_backend::system(), cx);
}

pub fn init_with(backend: Arc<dyn Backend>, cx: &mut App) {
    let recorder = cx.new(|_| Recorder {
        phase: Phase::Idle,
        clock: Clock::default(),
        backend,
        slot: Slot::default(),
        pause_wanted: Arc::default(),
        options: None,
        name: None,
        services: Vec::new(),
        start_hooks: None,
        watcher: None,
        permission_wait: None,
        quitting: false,
        repairing: false,
    });
    cx.set_global(GlobalRecorder(recorder));
    // Logging out or quitting from the Dock skips `quit`, and GPUI only waits 200ms for futures.
    cx.on_app_quit(|cx| {
        finish_now(cx);
        async {}
    })
    .detach();
}

pub fn phase(cx: &App) -> Phase {
    Recorder::global(cx).read(cx).phase
}

fn advance(event: Event, cx: &mut App) -> bool {
    Recorder::global(cx).update(cx, |recorder, cx| {
        let changed = recorder.advance(event);
        if changed {
            cx.notify();
        }
        changed
    })
}

/// Starts recording, asking for permission first when it is missing.
pub fn start(target: Target, cx: &mut App) {
    if Recorder::global(cx).read(cx).repairing {
        dialog::error(
            "Kap is still repairing your last recording.",
            "Try again in a moment.",
            cx,
        );
        return;
    }
    if !advance(Event::Start, cx) {
        return;
    }
    cancel_permission_wait(cx);
    preferences::close(cx);
    let recorder = Recorder::global(cx);
    recorder.update(cx, |recorder, _| {
        recorder.pause_wanted.store(false, Ordering::Release);
        recorder.name = None;
        recorder.options = None;
    });
    cx.spawn(async move |cx| {
        let (backend, record_keys) = recorder.read_with(cx, |recorder, cx| {
            // Settings of a Mac may also be used where Kap can't record keys.
            let keys = state::settings(cx).record_keys && kap_capture::capabilities().record_keys;
            (recorder.backend.clone(), keys)
        });
        let keys_backend = backend.clone();
        let permission = cx
            .background_spawn(async move { backend.permission() })
            .await;
        if permission == Permission::Denied {
            cx.update(|cx| {
                settle(cx);
                wait_for_permission(cx);
            });
            return;
        }
        if record_keys
            && cx
                .background_spawn(async move { keys_backend.keys_permission() })
                .await
                == Permission::Denied
        {
            cx.update(|cx| {
                settle(cx);
                explain_missing_keys(cx);
            });
            return;
        }
        match launch(target, cx).await {
            Ok(()) => {
                if cx.update(|cx| advance(Event::Started, cx)) {
                    cx.update(recording_started);
                } else {
                    // Stopped while it was starting.
                    finish(cx).await;
                }
            }
            Err(error) => {
                cx.update(|cx| {
                    if let Err(error) = AppState::global(cx)
                        .history
                        .clone()
                        .update(cx, |history, _| history.discard_active())
                    {
                        log::error!("Could not update the history: {error}");
                    }
                });
                run_hooks(RecordHook::DidStop, cx).await;
                cx.update(|cx| {
                    settle(cx);
                    // Closing the portal's picker is a decision, not a failure.
                    if !error.is_canceled() {
                        dialog::error("Could not start recording.", error.to_string(), cx);
                    }
                });
            }
        }
    })
    .detach();
}

/// Collects options, runs plugin hooks and starts the capture.
async fn launch(target: Target, cx: &mut AsyncApp) -> Result<()> {
    let (settings, plugins, backend, slot, folder) = cx.update(|cx| {
        let recorder = Recorder::global(cx).read(cx);
        (
            state::settings(cx).clone(),
            AppState::global(cx).plugins.clone(),
            recorder.backend.clone(),
            recorder.slot.clone(),
            output_folder(cx),
        )
    });
    let (options, services) = cx
        .background_spawn({
            let backend = backend.clone();
            let settings = settings.clone();
            async move {
                let services = enabled_services(&plugins, &settings.enabled_record_services);
                let options = CaptureOptions {
                    display_id: display_id(target, backend.as_ref())?,
                    crop: target.crop,
                    fps: if settings.record60fps { 60 } else { 30 },
                    show_cursor: settings.show_cursor,
                    highlight_clicks: settings.highlight_clicks,
                    audio_input: settings
                        .record_audio
                        .then(|| audio_input(settings.audio_input_device_id))
                        .flatten(),
                    output: new_output(folder)?,
                };
                Ok::<_, Error>((options, services))
            }
        })
        .await?;
    cx.update(|cx| {
        Recorder::global(cx).update(cx, |recorder, _| {
            recorder.options = Some(for_plugins(&options, target.display));
            recorder.services = services;
        })
    });
    run_hooks(RecordHook::WillStart, cx).await;
    cx.update(|cx| {
        let name = Recorder::global(cx).read(cx).name.clone();
        let active = ActiveRecording {
            options: options.clone(),
            name,
            date: SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_secs(),
        };
        // Without the entry a crash can't be recovered, which is no reason not to record.
        if let Err(error) = AppState::global(cx)
            .history
            .clone()
            .update(cx, |history, _| history.set_active(active))
        {
            log::error!("Could not remember the active recording: {error}");
        }
    });
    let record_keys = settings.record_keys;
    cx.background_spawn(async move {
        // Held while starting, so quitting waits for the capture and can finish it.
        let mut slot = lock(&slot);
        let recording = backend.start(options)?;
        *slot = Some(if record_keys {
            kap_capture::with_keys(recording)
        } else {
            recording
        });
        Ok(())
    })
    .await
}

/// Plugins expect the area as Kap 3 gave it to its recorder: `y` is the distance between the
/// bottom edges of the area and the display.
fn for_plugins(options: &CaptureOptions, display: Rect) -> CaptureOptions {
    let mut options = options.clone();
    if let Some(crop) = &mut options.crop {
        crop.y = display.height - (crop.y + crop.height);
    }
    options
}

fn display_id(target: Target, backend: &dyn Backend) -> Result<u64> {
    let displays = backend.displays()?;
    if cfg!(target_os = "macos") || displays.is_empty() {
        return Ok(target.display_id);
    }
    // The portal's window doesn't choose a display; the desktop asks for one.
    if target.display == Rect::default() {
        let primary = displays.iter().find(|display| display.is_primary);
        return Ok(primary.unwrap_or(&displays[0]).id);
    }
    geometry::best_overlap(
        target.display,
        displays.iter().map(|display| display.bounds),
    )
    .map(|index| displays[index].id)
    .ok_or_else(|| Error::other("The selected display is no longer connected."))
}

/// The chosen microphone, or the default one when it was unplugged or never chosen.
fn audio_input(wanted: Option<String>) -> Option<String> {
    let inputs = kap_capture::audio_inputs().unwrap_or_else(|error| {
        log::error!("Could not list microphones: {error}");
        Vec::new()
    });
    inputs
        .iter()
        .find(|input| Some(&input.id) == wanted.as_ref())
        .or_else(|| inputs.iter().find(|input| input.is_default))
        .or(inputs.first())
        .map(|input| input.id.clone())
}

/// A folder the OS cleans up by itself, away from the user's exports.
#[cfg(not(test))]
fn output_folder(_: &App) -> PathBuf {
    // `/tmp` is often in memory and always lost on reboot, which would defeat crash recovery.
    if cfg!(target_os = "linux") {
        PathBuf::from("/var/tmp")
    } else {
        std::env::temp_dir()
    }
}

#[cfg(test)]
fn output_folder(cx: &App) -> PathBuf {
    cx.global::<state::TestFolder>().0.path().to_path_buf()
}

fn new_output(folder: PathBuf) -> Result<PathBuf> {
    let file = tempfile::Builder::new()
        .prefix("kap-")
        .suffix(".mp4")
        .tempfile_in(folder)?;
    let path = file.path().to_path_buf();
    // Only the unique name is needed: some encoders refuse to overwrite.
    file.close()?;
    Ok(path)
}

fn recording_started(cx: &mut App) {
    let recorder = Recorder::global(cx);
    let hooks = cx.spawn(async move |cx| run_hooks(RecordHook::DidStart, cx).await);
    let watcher = cx.spawn(watch);
    recorder.update(cx, |recorder, _| {
        recorder.start_hooks = Some(hooks);
        recorder.watcher = Some(watcher);
    });
}

/// Reports captures that end on their own and keeps the elapsed time moving.
async fn watch(cx: &mut AsyncApp) {
    let recorder = cx.update(|cx| Recorder::global(cx));
    let slot = recorder.read_with(cx, |recorder, _| recorder.slot.clone());
    let mut shown = 0;
    loop {
        cx.background_executor()
            .timer(Duration::from_millis(500))
            .await;
        let slot = slot.clone();
        let failure = cx
            .background_spawn(async move { lock(&slot).as_mut().and_then(|r| r.take_failure()) })
            .await;
        if let Some(error) = failure {
            cx.update(|cx| fail(error, cx));
            return;
        }
        recorder.update(cx, |recorder, cx| {
            let elapsed = recorder.elapsed().as_secs();
            if elapsed != shown {
                shown = elapsed;
                cx.notify();
            }
        });
    }
}

/// Reports a broken recording, then keeps whatever was captured before.
fn fail(error: Error, cx: &mut App) {
    if advance(Event::Stop, cx) {
        dialog::error("The recording stopped unexpectedly.", error.to_string(), cx);
        cx.spawn(async move |cx| finish(cx).await).detach();
    }
}

pub fn stop(cx: &mut App) {
    let starting = phase(cx) == Phase::Starting;
    // `start` finishes a recording that was stopped before it began.
    if advance(Event::Stop, cx) && !starting {
        cx.spawn(async move |cx| finish(cx).await).detach();
    }
}

pub fn pause(cx: &mut App) {
    set_paused(true, cx);
}

pub fn resume(cx: &mut App) {
    set_paused(false, cx);
}

fn set_paused(paused: bool, cx: &mut App) {
    if !advance(if paused { Event::Pause } else { Event::Resume }, cx) {
        return;
    }
    let recorder = Recorder::global(cx).read(cx);
    let (slot, wanted) = (recorder.slot.clone(), recorder.pause_wanted.clone());
    wanted.store(paused, Ordering::Release);
    let result = cx.background_spawn(async move {
        let mut slot = lock(&slot);
        let Some(recording) = slot.as_mut() else {
            return Ok(());
        };
        match (wanted.load(Ordering::Acquire), recording.is_paused()) {
            (true, false) => recording.pause(),
            (false, true) => recording.resume(),
            _ => Ok(()),
        }
    });
    cx.spawn(async move |cx| {
        if let Err(error) = result.await {
            cx.update(|cx| fail(error, cx));
        }
    })
    .detach();
}

/// How long the editor waits for `didStopRecording` hooks, which may name the recording.
const NAMING_TIME: Duration = Duration::from_secs(1);

/// Finalizes the file, tells plugins and opens the editor.
async fn finish(cx: &mut AsyncApp) {
    let (slot, start_hooks) = cx.update(|cx| {
        Recorder::global(cx).update(cx, |recorder, _| {
            recorder.watcher = None;
            (recorder.slot.clone(), recorder.start_hooks.take())
        })
    });
    let result = cx
        .background_spawn(async move {
            // Held while stopping, so quitting waits until the file is complete.
            let mut slot = lock(&slot);
            slot.take().map(|recording| recording.stop())
        })
        .await;
    let mut hooks = cx.spawn(async move |cx| {
        if let Some(hooks) = start_hooks {
            hooks.await;
        }
        run_hooks(RecordHook::DidStop, cx).await;
    });
    let executor = cx.background_executor().clone();
    let hooks_done = (&mut hooks)
        .with_timeout(NAMING_TIME, &executor)
        .await
        .is_ok();
    cx.update(|cx| {
        // `None`: quitting already finished it.
        let opened = match result {
            Some(Ok(file)) => Some(remember(file, cx)),
            Some(Err(error)) => {
                // The history still lists it as active, so the next launch offers a repair.
                dialog::error("Could not finish the recording.", error.to_string(), cx);
                None
            }
            None => None,
        };
        let quitting = Recorder::global(cx).read(cx).quitting;
        if let (Some((file, name)), false) = (opened, quitting) {
            // Hooks may still run, and the overlay would cover the editor until they are done.
            cropper::close(cx);
            editor::open_recording(file, name, cx);
        }
    });
    if !hooks_done {
        hooks.await;
    }
    cx.update(settle);
}

/// Moves the active recording to the history and returns its file and name.
fn remember(file: PathBuf, cx: &mut App) -> (PathBuf, Option<String>) {
    let name = Recorder::global(cx).read(cx).name.clone();
    let history = AppState::global(cx).history.clone();
    history.update(cx, |history, cx| {
        if let Err(error) = history.finish_active(file.clone(), name.clone()) {
            log::error!("Could not add the recording to the history: {error}");
        }
        cx.notify();
        // The history names recordings no plugin named. The newest comes first.
        let named = history
            .recent(1)
            .into_iter()
            .find(|recording| recording.file == file)
            .map(|recording| recording.name);
        (file, name.or(named))
    })
}

/// Back to idle, and out of the app when it was waiting to quit.
fn settle(cx: &mut App) {
    let recorder = Recorder::global(cx);
    let quitting = recorder.update(cx, |recorder, cx| {
        recorder.advance(Event::Finished);
        recorder.services.clear();
        cx.notify();
        recorder.quitting
    });
    if quitting {
        cx.quit();
    }
}

/// The last resort when the process is about to end: finish on this thread.
fn finish_now(cx: &mut App) {
    let recorder = Recorder::global(cx).read(cx);
    if recorder.phase == Phase::Idle {
        return;
    }
    let slot = recorder.slot.clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    let recording = loop {
        match slot.try_lock() {
            Ok(mut slot) => break slot.take(),
            Err(TryLockError::Poisoned(slot)) => break slot.into_inner().take(),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => return log::error!("The recording did not stop"),
        }
    };
    match recording.map(|recording| recording.stop()) {
        Some(Ok(file)) => _ = remember(file, cx),
        Some(Err(error)) => log::error!("Could not finish the recording: {error}"),
        None => {}
    }
}

/// Quits after the questions about exports and new recordings, and after finishing the current
/// recording.
pub fn quit(cx: &mut App) {
    let exports = exports::has_running(cx).then(|| {
        exports::open(cx);
        dialog::ask(
            "Do you want to continue exporting?",
            "Kap is currently exporting files. If you quit, the export task will be canceled.",
            &["Quit", "Continue"],
            cx,
        )
    });
    cx.spawn(async move |cx| {
        if let Some(answer) = exports
            && answer.await != Some(0)
        {
            return;
        }
        if cx.update(editor::discard_all).await {
            cx.update(quit_now);
        }
    })
    .detach();
}

fn quit_now(cx: &mut App) {
    if phase(cx) == Phase::Idle {
        return cx.quit();
    }
    Recorder::global(cx).update(cx, |recorder, _| recorder.quitting = true);
    stop(cx);
}

/// The version of Kap that last asked for access. The system may take an update for another app.
const ASKED_KEY: &str = "askedForScreen";

/// Returns whether this version had asked for access before.
fn remember_asking(cx: &mut App) -> bool {
    let version = env!("CARGO_PKG_VERSION");
    let asked = state::settings(cx)
        .extra
        .get(ASKED_KEY)
        .is_some_and(|asked| asked == version);
    if !asked {
        state::update_settings(cx, |settings| {
            settings.extra.insert(ASKED_KEY.into(), version.into());
        });
    }
    asked
}

/// Dismisses the overlay, which would cover the system's dialogs, and brings it back once access
/// was granted.
fn wait_for_permission(cx: &mut App) {
    cropper::close(cx);
    let asked_before = remember_asking(cx);
    let recorder = Recorder::global(cx);
    let backend = recorder.read(cx).backend.clone();
    let wait = cx.spawn(async move |cx| {
        let asked = cx
            .background_spawn({
                let backend = backend.clone();
                async move { backend.request_permission() }
            })
            .await;
        if asked == Permission::Granted {
            return cx.update(cropper::open);
        }
        // The first time, the system asks. Its dialog leads to the settings and adds Kap there, so
        // opening them now would show a list without Kap.
        if asked_before && !open_permission_settings(backend.clone(), cx).await {
            return;
        }
        for _ in 0..120 {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let backend = backend.clone();
            let permission = cx
                .background_spawn(async move { backend.permission() })
                .await;
            if permission == Permission::Granted {
                return cx.update(cropper::open);
            }
        }
        log::info!("Stopped waiting for the screen recording permission");
    });
    recorder.update(cx, |recorder, _| recorder.permission_wait = Some(wait));
}

/// Before the recording: afterwards it would be too late to get the keys.
fn explain_missing_keys(cx: &mut App) {
    cropper::close(cx);
    let answer = dialog::ask(
        "Kap cannot see key presses.",
        "Allow Kap in System Settings › Privacy & Security › Input Monitoring, then restart Kap. \
         You can also record without key presses.",
        &["Cancel", "Turn Off Key Presses", "Open System Settings"],
        cx,
    );
    cx.spawn(async move |cx| match answer.await {
        Some(1) => cx.update(|cx| {
            state::update_settings(cx, |settings| settings.record_keys = false);
            cropper::open(cx);
        }),
        Some(2) => {
            let opened = cx
                .background_spawn(async { kap_capture::open_keys_settings() })
                .await;
            if let Err(error) = opened {
                cx.update(|cx| {
                    dialog::error("Could not open System Settings.", error.to_string(), cx)
                });
            }
        }
        _ => {}
    })
    .detach();
}

/// Offers the system's settings, as Kap 3 did. Returns whether the user wants to go there.
async fn open_permission_settings(backend: Arc<dyn Backend>, cx: &mut AsyncApp) -> bool {
    let answer = cx.update(|cx| {
        dialog::ask(
            "Kap cannot record the screen.",
            "Kap requires screen capture access to be able to record the screen. You can grant \
             this in the System Settings. If Kap isn't in the list there, add it with the + \
             button below the list.",
            &["Cancel", "Open System Settings"],
            cx,
        )
    });
    if answer.await != Some(1) {
        return false;
    }
    let opened = cx
        .background_spawn(async move { backend.open_permission_settings() })
        .await;
    if let Err(error) = opened {
        cx.update(|cx| {
            dialog::error(
                "Kap needs permission to record the screen.",
                format!("Allow it in the system's privacy settings, then try again.\n{error}"),
                cx,
            );
        });
    }
    true
}

/// The user moved on, so granting access later must not open the cropper by surprise.
pub fn cancel_permission_wait(cx: &mut App) {
    Recorder::global(cx).update(cx, |recorder, _| recorder.permission_wait = None);
}

/// Blocks new recordings while `repairing`.
pub fn set_repairing(repairing: bool, cx: &mut App) {
    Recorder::global(cx).update(cx, |recorder, _| recorder.repairing = repairing);
}

/// Loads only the plugins that are turned on: the first load runs a plugin's code, and all of
/// them would delay the recording.
fn enabled_services(plugins: &PluginManager, enabled: &[String]) -> Vec<Service> {
    let enabled: BTreeSet<_> = enabled.iter().filter_map(|id| split_service(id)).collect();
    enabled
        .into_iter()
        .filter(|(plugin, title)| plugins.has_record_service(plugin, title))
        .filter(|(plugin, title)| plugins.is_configured(plugin, title))
        .map(|(plugin, title)| Service {
            plugin: plugin.into(),
            title: title.into(),
            state: serde_json::json!({}),
        })
        .collect()
}

/// The reverse of [`crate::services::id`]. Titles may contain slashes; npm names contain one
/// exactly when they start with a scope.
fn split_service(id: &str) -> Option<(&str, &str)> {
    let index = id.match_indices('/').nth(id.starts_with('@').into())?.0;
    Some((&id[..index], &id[index + 1..]))
}

/// Runs one hook of every enabled service. A failing plugin never stops the recording.
async fn run_hooks(hook: RecordHook, cx: &mut AsyncApp) {
    let (plugins, mut services, options) = cx.update(|cx| {
        let recorder = Recorder::global(cx).read(cx);
        (
            AppState::global(cx).plugins.clone(),
            recorder.services.clone(),
            recorder.options.clone(),
        )
    });
    let Some(options) = options else { return };
    if services.is_empty() {
        return;
    }
    let executor = cx.background_executor().clone();
    let run = cx.background_spawn(async move {
        let mut name = None;
        let mut failures = Vec::new();
        for service in &mut services {
            match plugins.record_hook(
                &service.plugin,
                &service.title,
                hook,
                &options,
                service.state.clone(),
            ) {
                Ok(outcome) => {
                    service.state = outcome.state;
                    name = outcome.recording_name.or(name);
                }
                Err(error) => failures.push((service.plugin.clone(), error)),
            }
        }
        (name, services, failures)
    });
    // A plugin that never returns must not keep the recording from being saved.
    let Ok((name, services, failures)) = run.with_timeout(Duration::from_secs(60), &executor).await
    else {
        return log::error!("Gave up waiting for the {hook:?} hooks");
    };
    cx.update(|cx| {
        Recorder::global(cx).update(cx, |recorder, _| {
            recorder.services = services;
            if name.is_some() {
                recorder.name = name;
            }
        });
        for (plugin, error) in failures {
            host::notify(
                format!("Something went wrong while using the plugin “{plugin}”"),
                error.to_string(),
                cx,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_backend::fake::Fake;
    use gpui::TestAppContext;

    #[test]
    fn repeated_commands_change_nothing() {
        use Event::*;
        let run = |events: &[Event]| {
            events.iter().fold(Phase::Idle, |phase, event| {
                phase.after(*event).unwrap_or(phase)
            })
        };
        assert_eq!(run(&[Start, Start]), Phase::Starting);
        assert_eq!(run(&[Start, Started, Start]), Phase::Recording);
        assert_eq!(run(&[Start, Started, Pause, Pause]), Phase::Paused);
        assert_eq!(run(&[Start, Started, Pause, Resume]), Phase::Recording);
        assert_eq!(run(&[Start, Started, Pause, Stop, Stop]), Phase::Stopping);
        assert_eq!(run(&[Start, Started, Stop, Resume]), Phase::Stopping);
        assert_eq!(run(&[Start, Started, Stop, Finished]), Phase::Idle);
        // Stopped before the capture was running, and a start that failed.
        assert_eq!(run(&[Start, Stop, Started]), Phase::Stopping);
        assert_eq!(run(&[Start, Finished]), Phase::Idle);
        for event in [Started, Pause, Resume, Stop, Finished] {
            assert_eq!(Phase::Idle.after(event), None);
        }
    }

    #[test]
    fn clock_skips_pauses() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut clock = Clock::default();
        clock.follow(Phase::Starting, at(0));
        clock.follow(Phase::Recording, at(2));
        assert_eq!(clock.elapsed(at(5)).as_secs(), 3);
        clock.follow(Phase::Paused, at(5));
        assert_eq!(clock.elapsed(at(50)).as_secs(), 3);
        clock.follow(Phase::Recording, at(50));
        clock.follow(Phase::Stopping, at(51));
        assert_eq!(clock.elapsed(at(99)).as_secs(), 4);
        clock.follow(Phase::Idle, at(99));
        assert_eq!(clock.elapsed(at(99)).as_secs(), 0);
    }

    fn setup(cx: &mut TestAppContext) -> Arc<Fake> {
        let backend = Arc::new(Fake::default());
        cx.update(|cx| {
            gpui_component::init(cx);
            state::init_for_test(cx);
            init_with(backend.clone(), cx);
        });
        backend
    }

    /// Plugin threads may outlive a test, which GPUI doesn't allow for the app's own host.
    struct NoHost;
    impl kap_plugins::Host for NoHost {
        fn copy_to_clipboard(&self, _: &str) {}
        fn notify(&self, _: &str, _: &str) {}
        fn open_url(&self, _: &str) {}
        fn reveal(&self, _: &std::path::Path) {}
    }

    fn plugins_in(dir: &std::path::Path) -> PluginManager {
        PluginManager::new(dir.into(), Arc::new(NoHost))
    }

    /// Adds a plugin under development.
    fn add_plugin(plugins: &PluginManager, name: &str, code: &str) {
        let dir = plugins.dir().join("dev").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = serde_json::json!({"name": name, "version": "1.0.0", "main": "index.js"});
        std::fs::write(dir.join("package.json"), manifest.to_string()).unwrap();
        std::fs::write(dir.join("index.js"), code).unwrap();
    }

    fn count(counter: &std::sync::atomic::AtomicUsize) -> usize {
        counter.load(Ordering::SeqCst)
    }

    #[gpui::test]
    fn records_once_however_often_it_is_asked(cx: &mut TestAppContext) {
        let fake = setup(cx);
        cx.update(|cx| {
            start(Target::default(), cx);
            start(Target::default(), cx);
            assert_eq!(phase(cx), Phase::Starting);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            start(Target::default(), cx);
            assert_eq!(phase(cx), Phase::Recording);
            pause(cx);
            resume(cx);
            pause(cx);
        });
        cx.run_until_parked();
        assert!(fake.paused.load(Ordering::SeqCst));
        cx.update(|cx| {
            stop(cx);
            stop(cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| phase(cx)), Phase::Idle);
        assert_eq!((count(&fake.started), count(&fake.stopped)), (1, 1));
    }

    #[gpui::test]
    fn stop_while_starting_finishes_the_file(cx: &mut TestAppContext) {
        let fake = setup(cx);
        cx.update(|cx| {
            start(Target::default(), cx);
            stop(cx);
            assert_eq!(phase(cx), Phase::Stopping);
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| phase(cx)), Phase::Idle);
        assert_eq!((count(&fake.started), count(&fake.stopped)), (1, 1));
    }

    #[gpui::test]
    fn failures_reset_the_recorder(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.fail_start.store(true, Ordering::SeqCst);
        cx.update(|cx| start(Target::default(), cx));
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| phase(cx)), Phase::Idle);
        assert_eq!(cx.windows().len(), 1, "the error is shown");

        fake.fail_start.store(false, Ordering::SeqCst);
        cx.update(|cx| start(Target::default(), cx));
        cx.run_until_parked();
        fake.fail_recording.store(true, Ordering::SeqCst);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| phase(cx)), Phase::Idle);
        assert_eq!(count(&fake.stopped), 1, "what was captured is kept");
        assert_eq!(cx.windows().len(), 3, "both errors and the editor");
    }

    #[gpui::test]
    fn missing_permission_asks_and_waits(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.denied.store(true, Ordering::SeqCst);
        cx.update(|cx| start(Target::default(), cx));
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| phase(cx)), Phase::Idle);
        assert_eq!((count(&fake.asked), count(&fake.started)), (1, 0));
        assert!(!cx.update(|cx| cropper::is_open(cx)));

        fake.denied.store(false, Ordering::SeqCst);
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert!(cx.update(|cx| cropper::is_open(cx)));
        assert_eq!(count(&fake.started), 0, "recording needs another press");
    }

    #[gpui::test]
    fn offers_the_settings_when_access_is_still_missing(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.denied.store(true, Ordering::SeqCst);
        cx.update(|cx| start(Target::default(), cx));
        cx.run_until_parked();
        assert!(cx.windows().is_empty(), "the system asks");
        cx.update(|cx| start(Target::default(), cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1, "Kap asks");
        assert_eq!((count(&fake.asked), count(&fake.started)), (2, 0));
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn missing_keys_are_told_before_recording(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.keys_denied.store(true, Ordering::SeqCst);
        cx.update(|cx| {
            state::update_settings(cx, |settings| settings.record_keys = true);
            start(Target::default(), cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| phase(cx)), Phase::Idle);
        assert_eq!((cx.windows().len(), count(&fake.started)), (1, 0));

        // Without key presses, nothing stands in the way.
        cx.update(|cx| {
            state::update_settings(cx, |settings| settings.record_keys = false);
            start(Target::default(), cx);
        });
        cx.run_until_parked();
        assert_eq!(count(&fake.started), 1);
    }

    #[test]
    fn splits_services_after_the_npm_name() {
        assert_eq!(split_service("kap-a/Do/it"), Some(("kap-a", "Do/it")));
        assert_eq!(split_service("@me/kap-a/Do"), Some(("@me/kap-a", "Do")));
        assert_eq!(split_service("@me/kap-a"), None);
        assert_eq!(split_service("kap-a"), None);
    }

    #[test]
    fn loads_only_plugins_that_are_turned_on() {
        let folder = tempfile::tempdir().unwrap();
        let plugins = plugins_in(&folder.path().join("plugins"));
        let marker = |name: &str| folder.path().join(name);
        for name in ["kap-on", "kap-off"] {
            let code = format!(
                "require('fs').writeFileSync({:?}, '');
                exports.recordServices = [{{title: 'Do/it', willStartRecording() {{}}}}];",
                marker(name)
            );
            add_plugin(&plugins, name, &code);
        }
        let enabled = ["kap-on/Do/it", "kap-on/Gone", "kap-gone/Do"].map(String::from);
        let services = enabled_services(&plugins, &enabled);
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].plugin, "kap-on");
        assert_eq!(services[0].title, "Do/it");
        assert!(marker("kap-on").exists());
        assert!(!marker("kap-off").exists());
    }

    #[gpui::test]
    fn plugins_get_the_area_from_the_bottom(cx: &mut TestAppContext) {
        setup(cx);
        cx.run_until_parked();
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let crop = Some(rect(10., 100., 300., 200.));
        cx.update(|cx| {
            let code = "exports.recordServices = [{title: 'Name', willStartRecording(context) {
                const {x, y, width, height} = context.apertureOptions.cropArea;
                context.setRecordingName([x, y, width, height].join());
            }}];";
            let plugins = plugins_in(AppState::global(cx).plugins.dir());
            add_plugin(&plugins, "kap-name", code);
            cx.global_mut::<AppState>().plugins = plugins;
            state::update_settings(cx, |settings| {
                settings.enabled_record_services = vec!["kap-name/Name".into()];
            });
            let target = Target {
                // The position of the display must not matter.
                display: rect(1920., 50., 1920., 1080.),
                crop,
                ..Default::default()
            };
            start(target, cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let history = AppState::global(cx).history.read(cx);
            let active = history.active().unwrap();
            assert_eq!(active.name.as_deref(), Some("10,780,300,200"));
            assert_eq!(active.options.crop, crop, "the capture is unchanged");
        });
    }

    #[gpui::test]
    fn quitting_finishes_the_file_first(cx: &mut TestAppContext) {
        let fake = setup(cx);
        cx.update(|cx| start(Target::default(), cx));
        cx.run_until_parked();
        cx.update(quit);
        cx.run_until_parked();
        assert_eq!(count(&fake.stopped), 1);

        // Without `quit`, such as when logging out.
        cx.update(|cx| start(Target::default(), cx));
        cx.run_until_parked();
        cx.update(finish_now);
        assert_eq!(count(&fake.stopped), 2);
    }
}
