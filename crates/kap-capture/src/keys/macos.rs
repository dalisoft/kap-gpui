//! A listen-only event tap. macOS asks the user for "Input Monitoring" first, and hides what is
//! typed into password fields, but not a password for `sudo` in a terminal.

use super::Log;
use crate::Permission;
use kap_core::{Error, Result};
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::*;
use std::{
    ffi::c_void,
    ptr::{NonNull, null_mut},
    sync::mpsc,
    thread::JoinHandle,
};

fn granted(access: bool) -> Permission {
    if access {
        Permission::Granted
    } else {
        Permission::Denied
    }
}

pub fn permission() -> Permission {
    granted(CGPreflightListenEventAccess())
}

pub fn request_permission() -> Permission {
    granted(CGRequestListenEventAccess())
}

pub fn open_settings() -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent")
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::other("could not open System Settings"))
    }
}

/// Listens until it is dropped.
pub struct Listener {
    run_loop: SendRunLoop,
    thread: Option<JoinHandle<()>>,
}

struct SendRunLoop(CFRetained<CFRunLoop>);
// SAFETY: a run loop may be stopped from any thread.
unsafe impl Send for SendRunLoop {}

/// What the callback needs. It lives on the thread's stack while the tap exists.
struct Context {
    log: Log,
    tap: Option<CFRetained<CFMachPort>>,
}

impl Listener {
    pub fn start(log: Log) -> Result<Self> {
        if permission() == Permission::Denied {
            return Err(Error::PermissionDenied);
        }
        let (ready, on_ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("kap-keys".into())
            .spawn(move || listen(log, &ready))?;
        match on_ready.recv() {
            Ok(run_loop) => Ok(Self {
                run_loop,
                thread: Some(thread),
            }),
            Err(_) => Err(Error::other("macOS refused to report key presses")),
        }
    }
}

impl Listener {
    /// Dropping it does the same.
    pub fn stop(self) {}
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Has no effect on a run loop that doesn't run yet, so repeat it.
        while let Some(thread) = &self.thread {
            if thread.is_finished() {
                let _ = self.thread.take().map(JoinHandle::join);
            } else {
                self.run_loop.0.stop();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
}

/// Dropping `ready` without an answer tells that it failed.
fn listen(log: Log, ready: &mpsc::Sender<SendRunLoop>) {
    let mut context = Box::new(Context { log, tap: None });
    let info: *mut Context = &mut *context;
    // SAFETY: the callback only runs on this thread's run loop, and `context` outlives the tap,
    // which is invalidated below.
    let tap = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            1 << CGEventType::KeyDown.0,
            Some(pressed),
            info.cast(),
        )
    };
    let Some(tap) = tap else { return };
    let source = CFMachPort::new_run_loop_source(None, Some(&tap), 0);
    let (Some(source), Some(run_loop)) = (source, CFRunLoop::current()) else {
        return tap.invalidate();
    };
    context.tap = Some(tap.clone());
    // SAFETY: a constant of the system.
    run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    let _ = ready.send(SendRunLoop(run_loop));
    CFRunLoop::run();
    tap.invalidate();
}

unsafe extern "C-unwind" fn pressed(
    _: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: see `listen`.
    let context = unsafe { &*info.cast::<Context>() };
    if kind == CGEventType::KeyDown {
        // SAFETY: the event is valid during the callback.
        let event = unsafe { event.as_ref() };
        let field = |field| CGEvent::integer_value_field(Some(event), field);
        // Holding a key down is one press.
        if field(CGEventField::KeyboardEventAutorepeat) == 0 {
            let code = field(CGEventField::KeyboardEventKeycode) as u16;
            if let Some((label, typed)) = label(code, CGEvent::flags(Some(event)), &text(event)) {
                context.log.push(label, typed);
            }
        }
    } else if let Some(tap) = &context.tap {
        // macOS turned it off, for example because the computer was busy.
        CGEvent::tap_enable(tap, true);
    }
    // Ignored for a tap that only listens.
    null_mut()
}

/// What the key types with the current keyboard layout.
fn text(event: &CGEvent) -> String {
    let mut buffer = [0_u16; 8];
    let mut length = 0;
    // SAFETY: the buffer has the given length.
    unsafe {
        CGEvent::keyboard_get_unicode_string(
            Some(event),
            buffer.len() as _,
            &mut length,
            buffer.as_mut_ptr(),
        );
    }
    String::from_utf16_lossy(&buffer[..(length as usize).min(buffer.len())])
}

/// Keys without a character of their own, as macOS writes them in menus.
fn special(code: u16) -> Option<&'static str> {
    Some(match code {
        36 => "↩",
        76 => "⌤",
        48 => "⇥",
        51 => "⌫",
        117 => "⌦",
        53 => "esc",
        115 => "↖",
        119 => "↘",
        116 => "⇞",
        121 => "⇟",
        123 => "←",
        124 => "→",
        125 => "↓",
        126 => "↑",
        122 => "F1",
        120 => "F2",
        99 => "F3",
        118 => "F4",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        100 => "F8",
        101 => "F9",
        109 => "F10",
        103 => "F11",
        111 => "F12",
        _ => return None,
    })
}

/// Option changes the character, so shortcuts with it are named after the key on a US keyboard.
fn us_key(code: u16) -> Option<char> {
    const KEYS: &[u8] = b"asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.";
    KEYS.get(usize::from(code))
        .filter(|&&key| key != 0)
        .map(|&key| key.into())
}

/// The caption for a key and whether it is typed text. `None` for keys that show nothing.
fn label(code: u16, flags: CGEventFlags, text: &str) -> Option<(String, bool)> {
    let has = |mask| flags.contains(mask);
    let (control, option, shift, command) = (
        has(CGEventFlags::MaskControl),
        has(CGEventFlags::MaskAlternate),
        has(CGEventFlags::MaskShift),
        has(CGEventFlags::MaskCommand),
    );
    let shortcut = control || command;
    let special = special(code);
    let is_space = code == 49;
    if special.is_none() && !shortcut {
        // Option alone types characters like "é" or "–".
        let typed: String = text.chars().filter(|c| !c.is_control()).collect();
        // Apple's private characters stand for function keys.
        let is_text =
            !typed.is_empty() && !typed.contains(|c| ('\u{f700}'..='\u{f8fe}').contains(&c));
        if is_text && !(is_space && (option || shift)) {
            return Some((typed, true));
        }
        if !is_space {
            return None;
        }
    }
    let key = match special {
        Some(key) => key.to_owned(),
        None if is_space => "Space".to_owned(),
        None => {
            let own = text
                .chars()
                .next()
                .filter(|c| !option && !control && !c.is_control());
            own.or_else(|| us_key(code))?.to_uppercase().collect()
        }
    };
    let mut label = String::new();
    // Apple's order.
    for (pressed, symbol) in [(control, '⌃'), (option, '⌥'), (shift, '⇧'), (command, '⌘')] {
        if pressed {
            label.push(symbol);
        }
    }
    Some((label + &key, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_named_as_in_menus() {
        let none = CGEventFlags::empty();
        let command = CGEventFlags::MaskCommand;
        let shift = CGEventFlags::MaskShift;
        let option = CGEventFlags::MaskAlternate;
        let control = CGEventFlags::MaskControl;
        for (code, flags, text, expected) in [
            (0, none, "a", Some(("a", true))),
            (0, shift, "A", Some(("A", true))),
            (0, none, "ф", Some(("ф", true))),
            (27, option, "–", Some(("–", true))),
            (49, none, " ", Some((" ", true))),
            (49, command, " ", Some(("⌘Space", false))),
            (1, command, "s", Some(("⌘S", false))),
            (1, command | shift, "s", Some(("⇧⌘S", false))),
            (8, control, "\u{3}", Some(("⌃C", false))),
            (1, command | option, "ß", Some(("⌥⌘S", false))),
            (36, none, "\r", Some(("↩", false))),
            (123, shift, "\u{f702}", Some(("⇧←", false))),
            (47, command, ".", Some(("⌘.", false))),
            // A dead key and an unknown function key.
            (14, option, "", None),
            (105, none, "\u{f710}", None),
        ] {
            let label = label(code, flags, text);
            let label = label
                .as_ref()
                .map(|(label, typed)| (label.as_str(), *typed));
            assert_eq!(label, expected, "{code} {text:?}");
        }
        for (code, key) in [
            (0, 'a'),
            (6, 'z'),
            (12, 'q'),
            (18, '1'),
            (29, '0'),
            (35, 'p'),
            (37, 'l'),
            (43, ','),
            (45, 'n'),
            (47, '.'),
        ] {
            assert_eq!(us_key(code), Some(key), "{code}");
        }
        assert_eq!(us_key(36), None);
        assert_eq!(us_key(200), None);
    }

    /// The event is only read and never posted.
    #[test]
    fn events_know_their_character() {
        let event = CGEvent::new_keyboard_event(None, 123, true).unwrap();
        // It begins with the modifiers that are held down right now.
        CGEvent::set_flags(Some(&event), CGEventFlags::empty());
        let label = label(123, CGEvent::flags(Some(&event)), &text(&event));
        assert_eq!(label, Some(("←".to_owned(), false)));
    }
}
