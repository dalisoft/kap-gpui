//! The global shortcut that opens the cropper, or stops the recording in progress.
use crate::{
    accelerator::Accelerator,
    cropper,
    recorder::{self, Phase},
    state::{self, AppState},
};
use anyhow::{Context as _, Result, anyhow};
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{HotKey, Modifiers},
};
use gpui::App;

struct Hotkeys {
    manager: GlobalHotKeyManager,
    /// The shortcut from the settings, and its registration when that worked.
    current: (String, Option<HotKey>),
}

/// Registers shortcuts and re-registers them when settings change.
pub fn init(cx: &mut App) {
    if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        log::warn!(
            "Global shortcuts don't work on Wayland. Bind a key to run `kap` in the system's \
             keyboard settings instead."
        );
        return;
    }
    let manager = match GlobalHotKeyManager::new() {
        Ok(manager) => manager,
        Err(error) => return log::error!("Global shortcuts are unavailable: {error}"),
    };
    let (sender, presses) = async_channel::unbounded();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state == HotKeyState::Pressed {
            let _ = sender.try_send(());
        }
    }));
    cx.spawn(async move |cx| {
        while presses.recv().await.is_ok() {
            cx.update(pressed);
        }
    })
    .detach();

    let mut hotkeys = Hotkeys {
        manager,
        current: Default::default(),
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
        if self.current.0 == wanted {
            return;
        }
        if let Some(old) = self.current.1.take()
            && let Err(error) = self.manager.unregister(old)
        {
            log::error!("Could not release the old shortcut: {error}");
        }
        self.current.0 = wanted.into();
        if !wanted.is_empty() {
            match self.register(wanted) {
                Ok(hotkey) => {
                    log::info!("Registered the shortcut {wanted}");
                    self.current.1 = Some(hotkey);
                }
                Err(error) => log::error!("Could not register the shortcut {wanted}: {error:#}"),
            }
        }
    }

    fn register(&self, shortcut: &str) -> Result<HotKey> {
        let accelerator: Accelerator = shortcut.parse().map_err(|error: String| anyhow!(error))?;
        let hotkey = hotkey(&accelerator)?;
        self.manager.register(hotkey)?;
        Ok(hotkey)
    }
}

fn hotkey(accelerator: &Accelerator) -> Result<HotKey> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_accelerators() {
        let converted = hotkey(&"Command+Shift+5".parse().unwrap()).unwrap();
        assert_eq!(converted, "shift+meta+Digit5".parse().unwrap());
    }
}
