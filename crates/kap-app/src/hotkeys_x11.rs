//! The global shortcut on X11. `global-hotkey` looks for key presses every 50 ms there, which
//! wakes an idle Kap 20 times a second, so this blocks until the X server sends something.
use crate::accelerator::Accelerator;
use anyhow::{Context as _, Result, bail};
use async_channel::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use x11rb::{
    connection::Connection as _,
    protocol::{
        Event, xkb, xkb::ConnectionExt as _, xproto::ConnectionExt as _, xproto::GrabMode,
        xproto::Keycode, xproto::ModMask,
    },
    rust_connection::RustConnection,
};

type Grabbed = Arc<Mutex<Option<(Keycode, ModMask)>>>;

pub struct Grabber {
    connection: Arc<RustConnection>,
    root: u32,
    grabbed: Grabbed,
}

/// Num Lock and Caps Lock count as modifiers, so every combination with them is grabbed too.
fn locks() -> [ModMask; 4] {
    [
        ModMask::default(),
        ModMask::M2,
        ModMask::LOCK,
        ModMask::M2 | ModMask::LOCK,
    ]
}

impl Grabber {
    pub fn new(presses: Sender<()>) -> Result<Self> {
        let (connection, screen) = RustConnection::connect(None)?;
        // A held key then repeats presses without releases in between, which `listen` ignores.
        connection.xkb_use_extension(1, 0)?.reply()?;
        connection
            .xkb_per_client_flags(
                xkb::ID::USE_CORE_KBD.into(),
                xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT,
                xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT,
                Default::default(),
                Default::default(),
                Default::default(),
            )?
            .reply()?;
        let root = connection.setup().roots[screen].root;
        let connection = Arc::new(connection);
        let grabbed = Grabbed::default();
        std::thread::Builder::new().name("hotkey".into()).spawn({
            let (connection, grabbed) = (connection.clone(), grabbed.clone());
            move || listen(&connection, &grabbed, &presses)
        })?;
        Ok(Self {
            connection,
            root,
            grabbed,
        })
    }

    pub fn grab(&mut self, accelerator: &Accelerator) -> Result<()> {
        let keysym = keysym(&accelerator.code)
            .with_context(|| format!("unknown key {}", accelerator.code))?;
        let keycode = self
            .keycode(keysym)?
            .with_context(|| format!("the keyboard has no {} key", accelerator.code))?;
        let mut modifiers = ModMask::default();
        for (pressed, modifier) in [
            (accelerator.control, ModMask::CONTROL),
            (accelerator.alt, ModMask::M1),
            (accelerator.shift, ModMask::SHIFT),
            (accelerator.meta, ModMask::M4),
        ] {
            if pressed {
                modifiers |= modifier;
            }
        }
        *lock(&self.grabbed) = Some((keycode, modifiers));
        for locked in locks() {
            let result = self
                .connection
                .grab_key(
                    false,
                    self.root,
                    modifiers | locked,
                    keycode,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?
                .check();
            if let Err(error) = result {
                self.release();
                bail!("another program may be using it: {error}");
            }
        }
        Ok(())
    }

    pub fn release(&mut self) {
        let Some((keycode, modifiers)) = lock(&self.grabbed).take() else {
            return;
        };
        for locked in locks() {
            let result = self
                .connection
                .ungrab_key(keycode, self.root, modifiers | locked);
            match result {
                Ok(cookie) => cookie.ignore_error(),
                Err(error) => log::error!("Could not release the old shortcut: {error}"),
            }
        }
        let _ = self.connection.flush();
    }

    fn keycode(&self, keysym: u32) -> Result<Option<Keycode>> {
        let setup = self.connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let mapping = self
            .connection
            .get_keyboard_mapping(first, last - first + 1)?
            .reply()?;
        Ok(mapping
            .keysyms
            .chunks(usize::from(mapping.keysyms_per_keycode).max(1))
            .position(|keysyms| keysyms.contains(&keysym))
            .map(|index| first + index as u8))
    }
}

fn lock(grabbed: &Grabbed) -> std::sync::MutexGuard<'_, Option<(Keycode, ModMask)>> {
    grabbed.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends when the X server goes away.
fn listen(connection: &RustConnection, grabbed: &Grabbed, presses: &Sender<()>) {
    // Lock keys also show up in the state, and only these four tell shortcuts apart.
    let relevant: u16 = u16::from(ModMask::CONTROL | ModMask::SHIFT | ModMask::M1 | ModMask::M4);
    let mut held = None;
    while let Ok(event) = connection.wait_for_event() {
        match event {
            Event::KeyPress(event) if held != Some(event.detail) => {
                let pressed = (
                    event.detail,
                    ModMask::from(u16::from(event.state) & relevant),
                );
                if *lock(grabbed) == Some(pressed) {
                    held = Some(event.detail);
                    let _ = presses.try_send(());
                }
            }
            Event::KeyRelease(event) if held == Some(event.detail) => held = None,
            _ => {}
        }
    }
}

/// The X11 symbol for a W3C key code, as produced by [`Accelerator`].
fn keysym(code: &str) -> Option<u32> {
    let ascii = |prefix: &str| match code.strip_prefix(prefix)?.as_bytes() {
        &[byte] => Some(u32::from(byte.to_ascii_lowercase())),
        _ => None,
    };
    if let Some(symbol) = ascii("Key").or_else(|| ascii("Digit")) {
        return Some(symbol);
    }
    if let Some(digit) = ascii("Numpad") {
        return Some(0xffb0 + digit - u32::from(b'0'));
    }
    if let Some(number @ 1..=24) = code.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return Some(0xffbd + number);
    }
    Some(match code {
        "Minus" => 0x2d,
        "Equal" => 0x3d,
        "BracketLeft" => 0x5b,
        "BracketRight" => 0x5d,
        "Backslash" => 0x5c,
        "Semicolon" => 0x3b,
        "Quote" => 0x27,
        "Backquote" => 0x60,
        "Comma" => 0x2c,
        "Period" => 0x2e,
        "Slash" => 0x2f,
        "Space" => 0x20,
        "Tab" => 0xff09,
        "CapsLock" => 0xffe5,
        "NumLock" => 0xff7f,
        "ScrollLock" => 0xff14,
        "Backspace" => 0xff08,
        "Delete" => 0xffff,
        "Insert" => 0xff63,
        "Enter" => 0xff0d,
        "ArrowLeft" => 0xff51,
        "ArrowUp" => 0xff52,
        "ArrowRight" => 0xff53,
        "ArrowDown" => 0xff54,
        "Home" => 0xff50,
        "End" => 0xff57,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "Escape" => 0xff1b,
        "PrintScreen" => 0xff61,
        "NumpadDecimal" => 0xffae,
        "NumpadAdd" => 0xffab,
        "NumpadSubtract" => 0xffad,
        "NumpadMultiply" => 0xffaa,
        "NumpadDivide" => 0xffaf,
        "AudioVolumeDown" => 0x1008_ff11,
        "AudioVolumeMute" => 0x1008_ff12,
        "AudioVolumeUp" => 0x1008_ff13,
        "MediaPlayPause" => 0x1008_ff14,
        "MediaStop" => 0x1008_ff15,
        "MediaTrackPrevious" => 0x1008_ff16,
        "MediaTrackNext" => 0x1008_ff17,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_a_keysym() {
        for key in "a,5,f1,f24,num0,-,=,[,],\\,;,',`,.,/,space,tab,capslock,numlock,scrolllock,\
                    backspace,delete,insert,enter,up,down,left,right,home,end,pageup,pagedown,esc,\
                    printscreen,volumeup,volumedown,volumemute,medianexttrack,mediaprevioustrack,\
                    mediastop,mediaplaypause,numdec,numadd,numsub,nummult,numdiv"
            .split(',')
        {
            let accelerator: Accelerator = format!("Ctrl+{key}").parse().unwrap();
            assert!(keysym(&accelerator.code).is_some(), "{key}");
        }
    }

    #[test]
    fn maps_accelerators_to_keysyms() {
        for (text, expected) in [
            ("Ctrl+K", 0x6b),
            ("Ctrl+5", 0x35),
            ("Ctrl+F1", 0xffbe),
            ("Ctrl+F24", 0xffd5),
            ("Ctrl+num7", 0xffb7),
        ] {
            let accelerator: Accelerator = text.parse().unwrap();
            assert_eq!(keysym(&accelerator.code), Some(expected), "{text}");
        }
    }
}
