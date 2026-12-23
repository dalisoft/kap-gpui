//! The global shortcut that opens the cropper, or stops the recording in progress.
#[cfg(target_os = "linux")]
use crate::hotkeys_x11::Grabber;
use crate::{
    accelerator::Accelerator,
    cropper,
    recorder::{self, Phase},
    state::{self, AppState},
};
use anyhow::{Result, anyhow};
use async_channel::Sender;
use gpui::App;

struct Hotkeys {
    /// Created for the first shortcut, so that Kap without one has nothing listening.
    grabber: Option<Grabber>,
    presses: Sender<()>,
    /// The shortcut from the settings.
    current: String,
}

/// Registers shortcuts and re-registers them when settings change.
pub fn init(cx: &mut App) {
    if cx.compositor_name() == "Wayland" {
        log::warn!(
            "Global shortcuts don't work on Wayland. Bind a key to run `kap` in the system's \
             keyboard settings instead."
        );
        return;
    }
    let (sender, presses) = async_channel::unbounded();
    cx.spawn(async move |cx| {
        while presses.recv().await.is_ok() {
            cx.update(pressed);
        }
    })
    .detach();

    let mut hotkeys = Hotkeys {
        grabber: None,
        presses: sender,
        current: String::new(),
    };
    hotkeys.sync(cx);
    let settings = AppState::global(cx).settings.clone();
    cx.observe(&settings, move |_, cx| hotkeys.sync(cx))
        .detach();
}

fn pressed(cx: &mut App) {
    match recorder::phase(cx) {
        Phase::Idle => cropper::toggle(cx),
        _ => recorder::stop(cx),
    }
}

impl Hotkeys {
    fn sync(&mut self, cx: &App) {
        let settings = state::settings(cx);
        let wanted = if settings.enable_shortcuts {
            settings.cropper_shortcut.trim()
        } else {
            ""
        };
        if self.current == wanted {
            return;
        }
        self.current = wanted.into();
        if let Err(error) = self.register(wanted) {
            log::error!("Could not register the shortcut {wanted}: {error:#}");
        } else if !wanted.is_empty() {
            log::info!("Registered the shortcut {wanted}");
        }
    }

    /// Releases the old shortcut and registers this one, unless it is empty.
    fn register(&mut self, shortcut: &str) -> Result<()> {
        if let Some(grabber) = &mut self.grabber {
            grabber.release();
        }
        if shortcut.is_empty() {
            return Ok(());
        }
        let accelerator: Accelerator = shortcut.parse().map_err(|error: String| anyhow!(error))?;
        let grabber = match &mut self.grabber {
            Some(grabber) => grabber,
            none => none.insert(Grabber::new(self.presses.clone())?),
        };
        grabber.grab(&accelerator)
    }
}

/// macOS and Windows deliver shortcuts through the event loop.
#[cfg(not(target_os = "linux"))]
struct Grabber {
    manager: global_hotkey::GlobalHotKeyManager,
    grabbed: Option<global_hotkey::hotkey::HotKey>,
}

#[cfg(not(target_os = "linux"))]
impl Grabber {
    fn new(presses: Sender<()>) -> Result<Self> {
        use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
        let manager = global_hotkey::GlobalHotKeyManager::new()?;
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                let _ = presses.try_send(());
            }
        }));
        Ok(Self {
            manager,
            grabbed: None,
        })
    }

    fn release(&mut self) {
        if let Some(old) = self.grabbed.take()
            && let Err(error) = self.manager.unregister(old)
        {
            log::error!("Could not release the old shortcut: {error}");
        }
    }

    fn grab(&mut self, accelerator: &Accelerator) -> Result<()> {
        let hotkey = hotkey(accelerator)?;
        self.manager.register(hotkey)?;
        self.grabbed = Some(hotkey);
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
fn hotkey(accelerator: &Accelerator) -> Result<global_hotkey::hotkey::HotKey> {
    use anyhow::Context as _;
    use global_hotkey::hotkey::{HotKey, Modifiers};
    let mut modifiers = Modifiers::empty();
    for (pressed, modifier) in [
        (accelerator.control, Modifiers::CONTROL),
        (accelerator.alt, Modifiers::ALT),
        (accelerator.shift, Modifiers::SHIFT),
        (accelerator.meta, Modifiers::META),
    ] {
        modifiers.set(modifier, pressed);
    }
    let code = accelerator
        .code
        .parse()
        .ok()
        .with_context(|| format!("unknown key {}", accelerator.code))?;
    Ok(HotKey::new(Some(modifiers), code))
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn converts_accelerators() {
        let converted = hotkey(&"Command+Shift+5".parse().unwrap()).unwrap();
        assert_eq!(converted, "shift+meta+Digit5".parse().unwrap());
    }
}
