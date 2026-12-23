//! One QuickJS runtime with its event loop. It stays on the thread that created it; everything slow
//! runs elsewhere and reports back through a channel.

use crate::{
    ConvertFn, FilePath, Host, ProgressFn, http, js, native,
    process::Children,
    resolve::{self, Resolver},
};
use kap_core::{CancelToken, Error, Format, Progress, Result};
use rquickjs::{
    CatchResultExt, Context, Ctx, Function, Object, Persistent, Runtime, TypedArray, Value,
};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Condvar, Mutex, mpsc},
    time::{Duration, Instant},
};

/// Stack for the threads that run plugins.
pub const THREAD_STACK: usize = 16 * 1024 * 1024;
const JS_STACK: usize = 4 * 1024 * 1024;
/// How long a canceled plugin may run its own cleanup.
const GRACE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(20);
/// Far above what a plugin with many dependencies needs, but keeps a runaway one from taking all
/// memory. Counts the JavaScript heap, not file and network data still owned by Rust.
const MEMORY_LIMIT: usize = 2048 * 1024 * 1024;
/// Output of one stream of a child process that may wait for the plugin.
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

pub enum Payload {
    None,
    Text(String),
    Bytes(Vec<u8>),
}

pub enum Event {
    /// For the JavaScript side of operation `id`.
    Js {
        id: u32,
        kind: &'static str,
        payload: Payload,
    },
    /// Wakes a record session: a hook to run.
    Command(crate::session::Command),
    /// Wakes a record session to look at its cancel token.
    Wake,
}

/// Output of child processes that the plugin has not taken yet. A full stream blocks the thread that
/// reads it, and through the pipe the child, as in Node.
#[derive(Default)]
struct Outputs {
    waiting: Mutex<Waiting>,
    taken: Condvar,
}

#[derive(Default)]
struct Waiting {
    /// Bytes by operation and stream.
    bytes: HashMap<(u32, &'static str), usize>,
    ended: bool,
}

/// The event kinds of child output.
fn output_stream(kind: &str) -> Option<&'static str> {
    ["stdout", "stderr"].into_iter().find(|name| *name == kind)
}

impl Outputs {
    /// Waits for room. One part always fits, so a large one can't wait forever.
    fn add(&self, id: u32, stream: &'static str, size: usize) {
        let key = (id, stream);
        let mut waiting = self
            .taken
            .wait_while(self.waiting.lock().unwrap(), |waiting| {
                !waiting.ended && waiting.bytes.get(&key).is_some_and(|b| *b >= OUTPUT_LIMIT)
            })
            .unwrap();
        if !waiting.ended {
            *waiting.bytes.entry(key).or_default() += size;
        }
    }

    fn take(&self, id: u32, stream: &'static str, size: usize) {
        let mut waiting = self.waiting.lock().unwrap();
        if let Some(bytes) = waiting.bytes.get_mut(&(id, stream)) {
            *bytes = bytes.saturating_sub(size);
            if *bytes == 0 {
                waiting.bytes.remove(&(id, stream));
            }
            self.taken.notify_all();
        }
    }

    /// Nobody takes anything anymore: lets children that are still running go on.
    fn end(&self) {
        let mut waiting = self.waiting.lock().unwrap();
        waiting.ended = true;
        waiting.bytes.clear();
        self.taken.notify_all();
    }
}

/// Sends events of one operation from any thread.
#[derive(Clone)]
pub struct Emitter {
    pub id: u32,
    sender: mpsc::Sender<Event>,
    outputs: Arc<Outputs>,
}

impl Emitter {
    /// Blocks for output of a child process while the plugin is far behind.
    pub fn send(&self, kind: &'static str, payload: Payload) {
        if let (Some(stream), Payload::Bytes(bytes)) = (output_stream(kind), &payload) {
            self.outputs.add(self.id, stream, bytes.len());
        }
        // Fails when the plugin already ended, which needs no handling.
        let _ = self.sender.send(Event::Js {
            id: self.id,
            kind,
            payload,
        });
    }

    pub fn error(&self, message: &str, code: Option<&str>) {
        self.send("error", Payload::Text(error_json(message, code)));
    }

    /// Reports a finished host call.
    fn result(&self, result: Result<String>) {
        match result {
            Ok(text) => self.send("done", Payload::Text(text)),
            Err(Error::Canceled) => self.send(
                "error",
                Payload::Text(
                    json!({"message": "Promise was canceled", "name": "CancelError", "isCanceled": true})
                        .to_string(),
                ),
            ),
            Err(error) => self.error(&error.to_string(), None),
        }
    }
}

pub fn error_json(message: &str, code: Option<&str>) -> String {
    match code {
        Some(code) => json!({"message": message, "code": code}),
        None => json!({"message": message}),
    }
    .to_string()
}

/// Plugins waiting for `kap://plugins/<name>/…`.
#[derive(Default)]
pub struct DeepLinks(Mutex<HashMap<String, Vec<Emitter>>>);

impl DeepLinks {
    fn wait(&self, plugin: &str, emitter: Emitter) {
        let mut waiting = self.0.lock().unwrap();
        waiting.entry(plugin.to_owned()).or_default().push(emitter);
    }

    /// False when nobody waited.
    pub fn deliver(&self, plugin: &str, path: &str) -> bool {
        let waiting = self.0.lock().unwrap().remove(plugin).unwrap_or_default();
        for emitter in &waiting {
            emitter.send("done", Payload::Text(path.to_owned()));
        }
        !waiting.is_empty()
    }
}

/// What a runtime needs to know about its plugin and the app.
#[derive(Clone)]
pub struct Environment {
    pub name: String,
    pub pretty_name: String,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub resolver: Arc<Resolver>,
    pub host: Arc<dyn Host>,
    pub deep_links: Arc<DeepLinks>,
    pub cancel: CancelToken,
    pub file_path: Option<FilePath>,
    pub convert: Option<ConvertFn>,
    pub progress: Option<ProgressFn>,
}

struct Outcome {
    ok: bool,
    canceled: bool,
    text: String,
}

/// State behind the native functions.
pub struct State {
    pub environment: Environment,
    sender: mpsc::Sender<Event>,
    outputs: Arc<Outputs>,
    next_id: Cell<u32>,
    pub started: Instant,
    outcome: RefCell<Option<Outcome>>,
    /// The plugin itself called `cancel()`.
    canceled: Cell<bool>,
    pub hashes: RefCell<HashMap<u32, native::Hasher>>,
    pub files: RefCell<HashMap<u32, std::fs::File>>,
    pub requests: RefCell<HashMap<u32, http::Request>>,
    pub children: Children,
}

impl State {
    pub fn next_id(&self) -> u32 {
        self.next_id.set(self.next_id.get() + 1);
        self.next_id.get()
    }

    pub fn emitter(&self) -> Emitter {
        Emitter {
            id: self.next_id(),
            sender: self.sender.clone(),
            outputs: self.outputs.clone(),
        }
    }

    pub fn is_canceled(&self) -> bool {
        self.environment.cancel.is_canceled()
    }

    pub fn settle(&self, ok: bool, text: String, canceled: bool) {
        // The first result counts: an uncaught error may come before the action's own end.
        self.outcome
            .borrow_mut()
            .get_or_insert(Outcome { ok, canceled, text });
    }

    pub fn host_call(&self, name: &str, first: &str, second: &str) {
        let environment = &self.environment;
        match name {
            "copy" => environment.host.copy_to_clipboard(first),
            "notify" => environment.host.notify(first, second),
            "open" => environment.host.open_url(first),
            "reveal" => environment.host.reveal(&PathBuf::from(first)),
            "openConfig" => {
                let path = &environment.config_path;
                if !path.exists()
                    && let Err(error) = crate::config::write(path, &serde_json::Map::new())
                {
                    log::warn!("{}: {error}", environment.name);
                }
                environment.host.reveal(path);
            }
            "cancel" => {
                self.canceled.set(true);
                environment.cancel.cancel();
            }
            _ => log::warn!("unknown host call {name}"),
        }
    }

    pub fn progress(&self, label: String, fraction: f64) {
        if let Some(progress) = &self.environment.progress {
            progress(Progress {
                label,
                fraction: (fraction >= 0.0).then_some(fraction.min(1.0) as f32),
                eta: None,
            });
        }
    }

    pub fn host_async(&self, name: &str, argument: &str) -> u32 {
        let emitter = self.emitter();
        let id = emitter.id;
        let environment = &self.environment;
        let unavailable = |emitter: &Emitter| {
            emitter.error(&format!("{name} is not available in this service"), None);
        };
        match name {
            "deepLink" => environment.deep_links.wait(&environment.name, emitter),
            "filePath" => {
                let format = Format::from_id(argument);
                if format.is_none() && !argument.is_empty() {
                    emitter.error(&format!("Unknown fileType “{argument}”"), None);
                } else if let Some(file_path) = environment.file_path.clone() {
                    std::thread::spawn(move || {
                        let path = file_path(format);
                        emitter.result(path.map(|path| path.to_string_lossy().into_owned()));
                    });
                } else {
                    unavailable(&emitter);
                }
            }
            "convert" => {
                #[derive(serde::Deserialize)]
                struct Convert {
                    args: Vec<String>,
                    text: String,
                }
                match (
                    environment.convert.clone(),
                    serde_json::from_str::<Convert>(argument),
                ) {
                    (Some(convert), Ok(call)) => {
                        std::thread::spawn(move || {
                            emitter.result(convert(call.args, call.text).map(|()| String::new()));
                        });
                    }
                    _ => unavailable(&emitter),
                }
            }
            _ => unavailable(&emitter),
        }
        id
    }
}

/// Decides when running JavaScript has to stop.
struct Watch {
    cancel: CancelToken,
    canceled_at: Cell<Option<Instant>>,
    deadline: Cell<Option<Instant>>,
}

impl Watch {
    fn canceled(&self) -> bool {
        if self.canceled_at.get().is_none() && self.cancel.is_canceled() {
            self.canceled_at.set(Some(Instant::now()));
        }
        self.canceled_at.get().is_some()
    }

    fn expired(&self) -> bool {
        self.deadline.get().is_some_and(|at| Instant::now() >= at)
    }

    fn must_stop(&self) -> bool {
        self.canceled()
            && self
                .canceled_at
                .get()
                .is_some_and(|at| at.elapsed() >= GRACE)
            || self.expired()
    }
}

struct Entry {
    dispatch: Persistent<Function<'static>>,
    tick: Persistent<Function<'static>>,
    run_ticks: Persistent<Function<'static>>,
    busy: Persistent<Function<'static>>,
    invoke: Persistent<Function<'static>>,
    settled: Persistent<Function<'static>>,
    cancel: Persistent<Function<'static>>,
}

pub struct Engine {
    // Dropped in this order: values, context, runtime.
    entry: Entry,
    context: Context,
    runtime: Runtime,
    state: Rc<State>,
    events: mpsc::Receiver<Event>,
    watch: Rc<Watch>,
    cancel_sent: Cell<bool>,
    dead: Cell<bool>,
}

fn js_error(error: impl std::fmt::Display) -> Error {
    Error::other(format!("could not start the plugin runtime: {error}"))
}

/// Native functions that belong to the runtime itself.
fn add_natives<'js>(ctx: &Ctx<'js>, natives: &Object<'js>, state: &State) -> rquickjs::Result<()> {
    let outputs = state.outputs.clone();
    let taken = move |id: u32, stream: String, size: f64| {
        if let Some(stream) = output_stream(&stream) {
            outputs.take(id, stream, size as usize);
        }
    };
    natives.set("childTaken", Function::new(ctx.clone(), taken)?)?;
    // The low byte of every code unit.
    let latin1 = |ctx: Ctx<'js>, text: String| {
        let bytes: Vec<u8> = text.encode_utf16().map(|unit| unit as u8).collect();
        TypedArray::new(ctx, bytes)
    };
    natives.set("latin1Encode", Function::new(ctx.clone(), latin1)?)
}

impl Engine {
    pub fn new(environment: Environment) -> Result<Self> {
        let (sender, events) = mpsc::channel();
        Self::with_channel(environment, sender, events)
    }

    pub fn with_channel(
        environment: Environment,
        sender: mpsc::Sender<Event>,
        events: mpsc::Receiver<Event>,
    ) -> Result<Self> {
        let runtime = Runtime::new().map_err(js_error)?;
        runtime.set_max_stack_size(JS_STACK);
        runtime.set_memory_limit(MEMORY_LIMIT);
        let watch = Rc::new(Watch {
            cancel: environment.cancel.clone(),
            canceled_at: Cell::new(None),
            deadline: Cell::new(None),
        });
        let interrupt = watch.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || interrupt.must_stop())));
        let context = Context::full(&runtime).map_err(js_error)?;
        let state = Rc::new(State {
            environment,
            sender,
            outputs: Arc::default(),
            next_id: Cell::new(0),
            started: Instant::now(),
            outcome: RefCell::default(),
            canceled: Cell::new(false),
            hashes: RefCell::default(),
            files: RefCell::default(),
            requests: RefCell::default(),
            children: Children::default(),
        });
        let entry = context
            .with(
                |ctx| -> rquickjs::Result<std::result::Result<Entry, String>> {
                    let natives = native::create(&ctx, &state)?;
                    add_natives(&ctx, &natives, &state)?;
                    let start = || -> rquickjs::Result<Entry> {
                        let bootstrap: Function =
                            native::evaluate(&ctx, js::BOOTSTRAP, "kap:bootstrap")?;
                        let object: Object = bootstrap.call((natives,))?;
                        let get = |name: &str| -> rquickjs::Result<Persistent<Function<'static>>> {
                            Ok(Persistent::save(&ctx, object.get::<_, Function>(name)?))
                        };
                        Ok(Entry {
                            dispatch: get("dispatch")?,
                            tick: get("tick")?,
                            run_ticks: get("runTicks")?,
                            busy: get("busy")?,
                            invoke: get("invoke")?,
                            settled: get("settled")?,
                            cancel: get("cancel")?,
                        })
                    };
                    Ok(start().catch(&ctx).map_err(|error| error.to_string()))
                },
            )
            .map_err(js_error)?
            .map_err(js_error)?;
        Ok(Self {
            entry,
            context,
            runtime,
            state,
            events,
            watch,
            cancel_sent: Cell::new(false),
            dead: Cell::new(false),
        })
    }

    /// Runs one request to its end. Without a `timeout` only the cancel token limits it.
    pub fn run(
        &self,
        request: &serde_json::Value,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value> {
        self.state.outcome.replace(None);
        self.watch
            .deadline
            .set(timeout.map(|timeout| Instant::now() + timeout));
        let text = request.to_string();
        self.call(&self.entry.invoke, |function| {
            function.call((text.as_str(),))
        });
        let finished = self.pump(|| self.state.outcome.borrow().is_some());
        let outcome = self.state.outcome.replace(None);
        self.watch.deadline.set(None);
        if self.watch.canceled() || self.state.canceled.get() {
            self.stop();
            return Err(Error::Canceled);
        }
        match (finished, outcome) {
            (_, Some(outcome)) => {
                self.call(&self.entry.settled, |function| function.call(()));
                if outcome.ok {
                    Ok(serde_json::from_str(&outcome.text)?)
                } else if outcome.canceled {
                    Err(Error::Canceled)
                } else if is_out_of_memory(&outcome.text) || self.memory_is_full() {
                    log::warn!("{}: {}", self.state.environment.name, outcome.text);
                    Err(self.too_much_memory())
                } else {
                    Err(Error::other(outcome.text))
                }
            }
            // Without memory it can't even report that.
            (_, None) if self.memory_is_full() => {
                self.stop();
                Err(self.too_much_memory())
            }
            (Pumped::Expired, None) => {
                self.stop();
                Err(Error::other(format!(
                    "The plugin “{}” did not finish in time",
                    self.state.environment.pretty_name
                )))
            }
            (_, None) => {
                self.stop();
                Err(Error::other(format!(
                    "The plugin “{}” stopped without finishing: it waits for something that can't happen",
                    self.state.environment.pretty_name
                )))
            }
        }
    }

    fn memory_is_full(&self) -> bool {
        let usage = self.runtime.memory_usage();
        usage.malloc_limit > 0 && usage.malloc_size >= usage.malloc_limit / 10 * 9
    }

    fn too_much_memory(&self) -> Error {
        Error::other(format!(
            "The plugin “{}” used too much memory",
            self.state.environment.pretty_name
        ))
    }

    /// Lets work the plugin left behind finish, such as a detached request.
    pub fn linger(&self, limit: Duration) {
        if self.dead.get() {
            return;
        }
        self.watch.deadline.set(Some(Instant::now() + limit));
        self.pump(|| false);
        self.watch.deadline.set(None);
    }

    /// Runs events until the next command arrives or `stop` is canceled. Sleeps in between: a
    /// recording may take hours, so whoever cancels `stop` has to send `Event::Wake`.
    pub fn next_command(&self, stop: &CancelToken) -> Option<crate::session::Command> {
        loop {
            if stop.is_canceled() || self.dead.get() {
                return None;
            }
            // Between hooks each turn of leftover work gets a limit, not the wait.
            let limit = || {
                let deadline = Instant::now() + Duration::from_secs(10);
                self.watch.deadline.set(Some(deadline));
            };
            limit();
            let event = match self.turn() {
                // The plugin may have canceled itself.
                _ if stop.is_canceled() => return None,
                Some(wait) => self.events.recv_timeout(wait),
                None => self.events.recv().map_err(Into::into),
            };
            limit();
            match event {
                Ok(Event::Command(command)) => return Some(command),
                Ok(event) => self.dispatch(event),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    fn pump(&self, done: impl Fn() -> bool) -> Pumped {
        loop {
            let wait = self.turn();
            if done() {
                return Pumped::Done;
            }
            if self.watch.canceled() && !self.cancel_sent.replace(true) {
                self.call(&self.entry.cancel, |function| function.call(()));
                continue;
            }
            if self.watch.must_stop() || self.dead.get() {
                return Pumped::Expired;
            }
            if wait.is_none() && !self.is_busy() {
                return Pumped::Idle;
            }
            match self.next_event(wait) {
                Ok(event) => {
                    self.dispatch(event);
                    // Handle bursts, e.g. output of a child, without a timer check for each.
                    while let Ok(event) = self.events.try_recv() {
                        self.flush();
                        self.dispatch(event);
                        if self.watch.must_stop() {
                            break;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Pumped::Idle,
            }
        }
    }

    /// Waits for an event, the next timer or a reason to stop.
    fn next_event(
        &self,
        timer: Option<Duration>,
    ) -> std::result::Result<Event, mpsc::RecvTimeoutError> {
        let until = timer.map(|wait| Instant::now() + wait);
        loop {
            // The token has no waker, so look at it regularly. JavaScript has nothing to do then.
            let left = until.map(|at| at.saturating_duration_since(Instant::now()));
            let result = self.events.recv_timeout(left.unwrap_or(POLL).min(POLL));
            if !matches!(result, Err(mpsc::RecvTimeoutError::Timeout))
                || until.is_some_and(|at| Instant::now() >= at)
                || self.watch.must_stop()
                || self.watch.canceled() && !self.cancel_sent.get()
            {
                return result;
            }
        }
    }

    /// Runs everything that is due. Returns the time until the next timer, if any.
    fn turn(&self) -> Option<Duration> {
        self.flush();
        for _ in 0..1000 {
            let mut wait = -1.0;
            self.call(&self.entry.tick, |function| {
                wait = function.call::<_, f64>(())?;
                Ok(())
            });
            self.flush();
            if wait != 0.0 {
                return (wait > 0.0).then(|| Duration::from_secs_f64(wait / 1000.0));
            }
            if self.watch.must_stop() {
                break;
            }
        }
        Some(Duration::ZERO)
    }

    /// Runs `process.nextTick` callbacks and promise jobs until none are left. The loops above sleep
    /// afterwards, so a callback that a job added may not stay behind.
    fn flush(&self) {
        let mut first = true;
        loop {
            let mut ran = false;
            self.call(&self.entry.run_ticks, |function| {
                ran = function.call::<_, bool>(())?;
                Ok(())
            });
            if !ran && !first {
                return;
            }
            first = false;
            self.context.with(|ctx| {
                while let Err(error) = ctx.drain_jobs() {
                    if self.watch.must_stop() {
                        return;
                    }
                    if let Ok(value) = error.into_value(&ctx) {
                        let text = describe(&ctx, value);
                        log::warn!("{}: {text}", self.state.environment.name);
                        // JavaScript can't catch it, so no promise reports it either.
                        if is_out_of_memory(&text) {
                            self.state.settle(false, text, false);
                        }
                    }
                }
            });
            if self.watch.must_stop() {
                return;
            }
        }
    }

    fn is_busy(&self) -> bool {
        let mut busy = false;
        self.call(&self.entry.busy, |function| {
            busy = function.call::<_, bool>(())?;
            Ok(())
        });
        busy
    }

    fn dispatch(&self, event: Event) {
        let (id, kind, payload) = match event {
            Event::Js { id, kind, payload } => (id, kind, payload),
            Event::Command(_) => {
                return log::warn!("{}: dropped a hook", self.state.environment.name);
            }
            Event::Wake => return,
        };
        self.call(&self.entry.dispatch, |function| {
            let ctx = function.ctx().clone();
            let payload = match payload {
                Payload::None => Value::new_undefined(ctx),
                Payload::Text(text) => rquickjs::String::from_str(ctx, &text)?.into_value(),
                Payload::Bytes(bytes) => TypedArray::new(ctx, bytes)?.into_value(),
            };
            function.call::<_, ()>((id, kind, payload))
        });
    }

    fn call(
        &self,
        function: &Persistent<Function<'static>>,
        run: impl for<'js> FnOnce(Function<'js>) -> rquickjs::Result<()>,
    ) {
        if self.dead.get() {
            return;
        }
        self.context.with(|ctx| {
            let result = function.clone().restore(&ctx).and_then(run);
            if let Err(error) = result.catch(&ctx)
                && !self.watch.must_stop()
            {
                log::warn!("{}: {error}", self.state.environment.name);
                self.state.settle(false, error.to_string(), false);
            }
        });
    }

    /// Ends everything the plugin started.
    fn stop(&self) {
        self.dead.set(true);
        self.state.requests.borrow_mut().clear();
        self.state.children.kill_all();
        self.state.outputs.end();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Children outlive a plugin that ended normally, like `open` did in the old app.
        self.state.requests.borrow_mut().clear();
        self.state.files.borrow_mut().clear();
        self.state.outputs.end();
    }
}

#[derive(PartialEq)]
enum Pumped {
    Done,
    /// Out of time, or canceled and out of grace.
    Expired,
    /// Nothing left that could make progress.
    Idle,
}

/// QuickJS's own error for a failed allocation. It throws `null` when even that doesn't fit.
fn is_out_of_memory(text: &str) -> bool {
    let title = text.lines().next().unwrap_or_default();
    title.trim_end().ends_with("out of memory")
}

fn describe<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> String {
    match rquickjs::Exception::from_object(value.as_object().cloned().unwrap_or_else(|| {
        // Not an object: thrown primitives have no details worth keeping.
        ctx.globals()
    })) {
        Some(error) => format!(
            "{}\n{}",
            error.message().unwrap_or_default(),
            error.stack().unwrap_or_default()
        ),
        None => format!("{value:?}"),
    }
}

/// Facts about the machine that `process`, `os` and `electron` expose.
pub fn info(environment: &Environment) -> String {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    };
    const ALLOWED: &[&str] = &[
        "HOME",
        "PATH",
        "TMPDIR",
        "TMP",
        "TEMP",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "SHELL",
        "USER",
        "LOGNAME",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "USERPROFILE",
        "USERNAME",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PATHEXT",
        "COMSPEC",
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
    ];
    let mut env = serde_json::Map::new();
    for (name, value) in std::env::vars_os() {
        if let (Some(name), Some(value)) = (name.to_str(), value.to_str())
            && ALLOWED.contains(&name.to_ascii_uppercase().as_str())
        {
            env.insert(name.to_owned(), value.into());
        }
    }
    env.insert("NODE_ENV".into(), "production".into());
    let var = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| env.get(*name)?.as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    let temp = std::env::temp_dir();
    let temp = temp.to_string_lossy();
    #[cfg(unix)]
    // SAFETY: these calls only read the process credentials.
    let (uid, gid) = unsafe { (libc::getuid() as i64, libc::getgid() as i64) };
    #[cfg(not(unix))]
    let (uid, gid) = (-1i64, -1i64);
    json!({
        "platform": platform,
        "arch": arch,
        "pid": std::process::id(),
        "home": var(&["HOME", "USERPROFILE"]),
        "user": var(&["USER", "LOGNAME", "USERNAME"]),
        "tmp": if temp.len() > 1 { temp.trim_end_matches(['/', '\\']) } else { &temp },
        "env": env,
        "uid": uid,
        "gid": gid,
        "cpus": std::thread::available_parallelism().map_or(1, usize::from),
        "release": crate::platform::os_version(),
        "cwd": environment.resolver.root(),
        "execPath": std::env::current_exe().unwrap_or_default(),
        "appVersion": crate::platform::APP_VERSION,
        "dataDir": environment.data_dir,
        "configPath": environment.config_path,
        "prettyName": environment.pretty_name,
        "builtinModules": resolve::SUPPORTED,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoHost;
    impl Host for NoHost {
        fn copy_to_clipboard(&self, _: &str) {}
        fn notify(&self, _: &str, _: &str) {}
        fn open_url(&self, _: &str) {}
        fn reveal(&self, _: &std::path::Path) {}
    }

    /// Runs `code` as a share action with little memory.
    fn run(code: &str) -> Result<serde_json::Value> {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("index.js");
        let service =
            format!("exports.shareServices = [{{title: 'T', action: async () => {{ {code} }}}}];");
        std::fs::write(&entry, service).unwrap();
        let resolver = Resolver::new(dir.path()).unwrap();
        let entry = resolve::canonicalize(&entry).unwrap();
        let environment = Environment {
            name: "kap-test".into(),
            pretty_name: "test".into(),
            data_dir: dir.path().into(),
            config_path: dir.path().join("config.json"),
            resolver: Arc::new(resolver),
            host: Arc::new(NoHost),
            deep_links: Arc::default(),
            cancel: CancelToken::new(),
            file_path: None,
            convert: None,
            progress: None,
        };
        let request = json!({"action": "share", "service": "T", "entry": entry});
        let (sender, result) = mpsc::channel();
        crate::session::spawn(move || {
            let engine = Engine::new(environment).unwrap();
            engine.runtime.set_memory_limit(32 * 1024 * 1024);
            let _ = sender.send(engine.run(&request, Some(Duration::from_secs(60))));
        });
        result.recv().unwrap()
    }

    #[test]
    fn too_much_memory_is_a_plugin_error() {
        let expected = "The plugin “test” used too much memory";
        for code in [
            // One large allocation, many small ones that stay reachable, and outside any `try`.
            "new Uint8Array(64 * 1024 * 1024);",
            "await null; new Uint8Array(64 * 1024 * 1024);",
            "await new Promise(() => setTimeout(() => new Uint8Array(64 * 1024 * 1024), 1));",
            "globalThis.kept = []; for (;;) kept.push({a: [kept.length]});",
            "globalThis.kept = []; await new Promise(() => setTimeout(() => { for (;;) kept.push('x' + kept.length); }, 1));",
            "const parts = []; for (;;) parts.push('é'.repeat(1024 * 1024));",
        ] {
            assert_eq!(run(code).unwrap_err().to_string(), expected, "{code}");
        }
        // Freed memory is usable again.
        run("for (let i = 0; i < 100; i++) new Uint8Array(8 * 1024 * 1024);").unwrap();
    }

    #[test]
    fn output_waits_for_room() {
        let outputs = Arc::new(Outputs::default());
        outputs.add(1, "stdout", OUTPUT_LIMIT + 1);
        // Other streams have their own room.
        outputs.add(1, "stderr", 1);
        outputs.add(2, "stdout", 1);
        let (sender, added) = mpsc::channel();
        let writer = outputs.clone();
        let thread = std::thread::spawn(move || {
            writer.add(1, "stdout", OUTPUT_LIMIT);
            sender.send(()).unwrap();
            writer.add(1, "stdout", 1);
            sender.send(()).unwrap();
        });
        let short = Duration::from_millis(50);
        assert!(added.recv_timeout(short).is_err());
        outputs.take(1, "stdout", 2);
        added.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(added.recv_timeout(short).is_err());
        outputs.end();
        added.recv_timeout(Duration::from_secs(10)).unwrap();
        thread.join().unwrap();
    }
}
