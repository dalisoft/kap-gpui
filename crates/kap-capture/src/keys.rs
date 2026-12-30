//! Records which keys are pressed, for the captions that the editor shows.
//!
//! The keys stay in memory until the recording ends, and nothing listens at other times.

use crate::Recording;
use kap_core::{
    Error, Result,
    keys::{KeyPress, save},
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
#[path = "keys/macos.rs"]
pub mod platform;

/// Not supported yet, as `Capabilities::record_keys` says.
#[cfg(not(target_os = "macos"))]
pub mod platform {
    use super::*;
    use crate::Permission;

    pub struct Listener;

    impl Listener {
        pub fn start(_: Log) -> Result<Self> {
            Err(Error::other("Kap can't record keys on this system"))
        }
        pub fn stop(self) {}
    }

    pub fn permission() -> Permission {
        Permission::Denied
    }
    pub fn request_permission() -> Permission {
        Permission::Denied
    }
    pub fn open_settings() -> Result<()> {
        Ok(())
    }
}

/// Collects presses with their time in the video, leaving pauses out.
#[derive(Clone)]
pub struct Log(Arc<Mutex<State>>);

struct State {
    presses: Vec<KeyPress>,
    /// Recorded before the last pause.
    banked: Duration,
    /// `None` while the recording is paused.
    since: Option<Instant>,
}

impl Log {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            presses: Vec::new(),
            banked: Duration::ZERO,
            since: Some(Instant::now()),
        })))
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn push(&self, label: String, typed: bool) {
        self.change(|state| {
            if let Some(since) = state.since {
                state.presses.push(KeyPress {
                    time: (state.banked + since.elapsed()).as_secs_f64(),
                    label,
                    typed,
                });
            }
        });
    }

    fn pause(&self) {
        self.change(|state| {
            if let Some(since) = state.since.take() {
                state.banked += since.elapsed();
            }
        });
    }

    fn resume(&self) {
        self.change(|state| {
            state.since.get_or_insert_with(Instant::now);
        });
    }

    fn take(&self) -> Vec<KeyPress> {
        self.change(|state| std::mem::take(&mut state.presses))
    }
}

struct WithKeys {
    recording: Box<dyn Recording>,
    log: Log,
    listener: platform::Listener,
}

pub fn record(recording: Box<dyn Recording>) -> Box<dyn Recording> {
    let log = Log::new();
    match platform::Listener::start(log.clone()) {
        Ok(listener) => Box::new(WithKeys {
            recording,
            log,
            listener,
        }),
        Err(error) => {
            log::warn!("Recording without keys: {error}");
            recording
        }
    }
}

impl Recording for WithKeys {
    fn pause(&mut self) -> Result<()> {
        self.log.pause();
        self.recording.pause()
    }

    fn resume(&mut self) -> Result<()> {
        self.recording.resume()?;
        self.log.resume();
        Ok(())
    }

    fn is_paused(&self) -> bool {
        self.recording.is_paused()
    }

    fn take_failure(&mut self) -> Option<Error> {
        self.recording.take_failure()
    }

    fn stop(self: Box<Self>) -> Result<PathBuf> {
        let Self {
            recording,
            log,
            listener,
        } = *self;
        listener.stop();
        let presses = log.take();
        let file = recording.stop()?;
        if !presses.is_empty()
            && let Err(error) = save(&file, &presses)
        {
            // The video matters more.
            log::error!("Could not save the keys of the recording: {error}");
        }
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;

    #[test]
    fn times_leave_pauses_out() {
        let log = Log::new();
        log.push("a".into(), true);
        log.pause();
        log.push("secret".into(), true);
        sleep(Duration::from_millis(300));
        log.resume();
        // Resuming twice changes nothing.
        log.resume();
        log.push("b".into(), true);
        let presses = log.take();
        assert_eq!(presses.len(), 2);
        assert_eq!(presses[1].label, "b");
        assert!(presses[0].time <= presses[1].time);
        assert!(presses[1].time < 0.25, "{presses:?}");
    }
}
