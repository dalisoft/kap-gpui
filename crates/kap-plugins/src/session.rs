//! Record services keep one runtime from the first hook of a recording to `didStopRecording`, since
//! plugins keep child processes and other live values between hooks.

use crate::runtime::{Engine, Environment, Event, THREAD_STACK};
use kap_core::{CancelToken, Error, Result};
use serde_json::Value;
use std::{sync::mpsc, thread, time::Duration};

/// Record hooks have no cancel button, so they need an end.
pub const HOOK_LIMIT: Duration = Duration::from_secs(120);
/// How long unfinished work may continue after the last hook.
pub const LINGER: Duration = Duration::from_secs(30);

pub struct Command {
    pub request: Value,
    pub last: bool,
    pub reply: mpsc::Sender<Result<Value>>,
}

pub struct Session {
    sender: mpsc::Sender<Event>,
    stop: CancelToken,
}

impl Session {
    pub fn start(environment: Environment) -> Self {
        let (sender, events) = mpsc::channel();
        let stop = environment.cancel.clone();
        let session = Self {
            sender: sender.clone(),
            stop: stop.clone(),
        };
        spawn(move || {
            let engine = match Engine::with_channel(environment, sender, events) {
                Ok(engine) => engine,
                Err(error) => return log::error!("{error}"),
            };
            // Marks the end for `Session::ended`, however this thread gets there.
            struct End(CancelToken);
            impl Drop for End {
                fn drop(&mut self) {
                    self.0.cancel();
                }
            }
            let _end = End(stop.clone());
            while let Some(command) = engine.next_command(&stop) {
                let result = engine.run(&command.request, Some(HOOK_LIMIT));
                let _ = command.reply.send(result);
                if command.last {
                    return engine.linger(LINGER);
                }
            }
        });
        session
    }

    pub fn call(&self, request: Value, last: bool) -> Result<Value> {
        let (reply, result) = mpsc::channel();
        let command = Command {
            request,
            last,
            reply,
        };
        let ended = || Error::other("the plugin runtime ended");
        self.sender
            .send(Event::Command(command))
            .map_err(|_| ended())?;
        result.recv().map_err(|_| ended())?
    }

    pub fn ended(&self) -> bool {
        self.stop.is_canceled()
    }

    /// The only way to end a session from outside: canceling its token alone wouldn't wake it.
    pub fn stop(&self) {
        self.stop.cancel();
        // Fails when it already ended.
        let _ = self.sender.send(Event::Wake);
    }
}

/// QuickJS and oxc recurse deeply, so plugins get their own threads.
pub fn spawn(run: impl FnOnce() + Send + 'static) {
    let thread = thread::Builder::new()
        .name("kap-plugin".into())
        .stack_size(THREAD_STACK)
        .spawn(run);
    if let Err(error) = thread {
        log::error!("could not start a plugin thread: {error}");
    }
}

/// Runs one request in its own runtime. Work that is still going afterwards continues for a while.
pub fn run(environment: Environment, request: Value, limit: Option<Duration>) -> Result<Value> {
    let (sender, result) = mpsc::channel();
    spawn(move || {
        let engine = match Engine::new(environment) {
            Ok(engine) => engine,
            Err(error) => return drop(sender.send(Err(error))),
        };
        let _ = sender.send(engine.run(&request, limit));
        engine.linger(LINGER);
    });
    result
        .recv()
        .map_err(|_| Error::other("the plugin runtime ended"))?
}
