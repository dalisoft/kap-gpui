//! The recorder's view of `kap_capture`, so tests can replace it.
use kap_capture::{Display, Permission, Recording};
use kap_core::{CaptureOptions, Result};
use std::sync::Arc;

/// Every call may block, so the recorder makes them on the background executor.
pub trait Backend: Send + Sync {
    fn permission(&self) -> Permission;
    fn request_permission(&self) -> Permission;
    fn open_permission_settings(&self) -> Result<()>;
    fn keys_permission(&self) -> Permission;
    fn displays(&self) -> Result<Vec<Display>>;
    fn start(&self, options: CaptureOptions) -> Result<Box<dyn Recording>>;
}

struct System;

impl Backend for System {
    fn permission(&self) -> Permission {
        kap_capture::permission()
    }
    fn request_permission(&self) -> Permission {
        kap_capture::request_permission()
    }
    fn open_permission_settings(&self) -> Result<()> {
        kap_capture::open_permission_settings()
    }
    fn keys_permission(&self) -> Permission {
        kap_capture::keys_permission()
    }
    fn displays(&self) -> Result<Vec<Display>> {
        kap_capture::displays()
    }
    fn start(&self, options: CaptureOptions) -> Result<Box<dyn Recording>> {
        kap_capture::start(options)
    }
}

pub fn system() -> Arc<dyn Backend> {
    #[cfg(debug_assertions)]
    if std::env::var_os("KAP_FAKE_CAPTURE").is_some() {
        log::warn!("KAP_FAKE_CAPTURE is set: recordings are empty files");
        return Arc::new(fake::Fake::default());
    }
    Arc::new(System)
}

/// Pretends to record. Debug builds use it with `KAP_FAKE_CAPTURE=1`.
#[cfg(debug_assertions)]
pub mod fake {
    use super::*;
    use kap_core::Error;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    #[derive(Default)]
    pub struct Fake {
        pub denied: AtomicBool,
        pub keys_denied: AtomicBool,
        pub fail_start: AtomicBool,
        pub fail_recording: Arc<AtomicBool>,
        pub started: AtomicUsize,
        pub asked: AtomicUsize,
        pub paused: Arc<AtomicBool>,
        pub stopped: Arc<AtomicUsize>,
    }

    impl Backend for Fake {
        fn permission(&self) -> Permission {
            if self.denied.load(Ordering::SeqCst) {
                Permission::Denied
            } else {
                Permission::Granted
            }
        }
        fn request_permission(&self) -> Permission {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.permission()
        }
        fn open_permission_settings(&self) -> Result<()> {
            Ok(())
        }
        fn keys_permission(&self) -> Permission {
            if self.keys_denied.load(Ordering::SeqCst) {
                Permission::Denied
            } else {
                Permission::Granted
            }
        }
        fn displays(&self) -> Result<Vec<Display>> {
            Ok(Vec::new())
        }
        fn start(&self, options: CaptureOptions) -> Result<Box<dyn Recording>> {
            self.started.fetch_add(1, Ordering::SeqCst);
            if self.fail_start.load(Ordering::SeqCst) {
                return Err(Error::other("no camera"));
            }
            std::fs::write(&options.output, "fake")?;
            Ok(Box::new(FakeRecording {
                output: options.output,
                fail: self.fail_recording.clone(),
                paused: self.paused.clone(),
                stopped: self.stopped.clone(),
            }))
        }
    }

    struct FakeRecording {
        output: PathBuf,
        fail: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
        stopped: Arc<AtomicUsize>,
    }

    impl Recording for FakeRecording {
        fn pause(&mut self) -> Result<()> {
            self.paused.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn resume(&mut self) -> Result<()> {
            self.paused.store(false, Ordering::SeqCst);
            Ok(())
        }
        fn is_paused(&self) -> bool {
            self.paused.load(Ordering::SeqCst)
        }
        fn take_failure(&mut self) -> Option<Error> {
            self.fail
                .swap(false, Ordering::SeqCst)
                .then(|| Error::other("the display went away"))
        }
        fn stop(self: Box<Self>) -> Result<PathBuf> {
            self.stopped.fetch_add(1, Ordering::SeqCst);
            Ok(self.output)
        }
    }
}
