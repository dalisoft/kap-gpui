//! Window behaviour GPUI has no API for. Call these outside of GPUI updates: the OS may answer
//! with events that GPUI handles right away.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The OS window behind a GPUI window.
pub struct NativeWindow(imp::Window);

impl NativeWindow {
    pub fn of(window: &gpui::Window) -> Option<Self> {
        // Test windows have no handle and panic when asked for it.
        if cfg!(test) {
            return None;
        }
        let handle = HasWindowHandle::window_handle(window).ok()?;
        imp::Window::from_raw(handle.as_raw()).map(Self)
    }

    /// Covers a whole display, above everything else and invisible to screen capture.
    pub fn make_overlay(&self, display_id: u64) {
        self.0.make_overlay(display_id);
    }

    pub fn show_inactive(&self) {
        self.0.show_inactive();
    }

    /// Gives keyboard input to windows the window manager doesn't manage.
    pub fn take_keyboard(&self) {
        self.0.take_keyboard();
    }

    /// Lets clicks reach whatever is below. Returns false where that isn't possible.
    pub fn ignore_mouse(&self) -> bool {
        self.0.ignore_mouse()
    }
}

/// Brings another app's windows to the front.
pub fn activate_app(name: &str) {
    imp::activate_app(name);
}

/// GPUI id of the display with the pointer, if the OS tells.
pub fn pointer_display() -> Option<u64> {
    if cfg!(test) {
        None
    } else {
        imp::pointer_display()
    }
}

/// Closes the focused window like its close button does.
pub fn close_key_window() {
    imp::close_key_window();
}

#[cfg(target_os = "macos")]
mod imp {
    use super::RawWindowHandle;
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSEvent, NSScreen, NSScreenSaverWindowLevel,
        NSView, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
        NSWindowSharingType, NSWindowStyleMask, NSWorkspace,
    };
    use objc2_foundation::{NSNumber, NSPointInRect, ns_string};

    pub struct Window(Retained<NSWindow>);

    fn screens() -> Vec<(u64, Retained<NSScreen>)> {
        let Some(main_thread) = MainThreadMarker::new() else {
            return Vec::new();
        };
        NSScreen::screens(main_thread)
            .iter()
            .filter_map(|screen| {
                let number = screen
                    .deviceDescription()
                    .objectForKey(ns_string!("NSScreenNumber"))?;
                let id = number.downcast::<NSNumber>().ok()?.unsignedIntValue();
                Some((id as u64, screen))
            })
            .collect()
    }

    impl Window {
        pub fn from_raw(handle: RawWindowHandle) -> Option<Self> {
            let RawWindowHandle::AppKit(handle) = handle else {
                return None;
            };
            // SAFETY: GPUI's handle points to the live content view, and we are on its thread.
            let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
            view.window().map(Self)
        }

        pub fn make_overlay(&self, display_id: u64) {
            let window = &self.0;
            // A title bar, even a hidden one, keeps windows below the menu bar.
            window.setStyleMask(
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            );
            window.setLevel(NSScreenSaverWindowLevel + 1);
            window.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            window.setHasShadow(false);
            window.setHidesOnDeactivate(false);
            // Screenshots of the overlay are handy while developing with fake captures.
            if !cfg!(debug_assertions) || std::env::var_os("KAP_FAKE_CAPTURE").is_none() {
                window.setSharingType(NSWindowSharingType::None);
            }
            if let Some((_, screen)) = screens().into_iter().find(|(id, _)| *id == display_id) {
                window.setFrame_display(screen.frame(), true);
            }
        }

        pub fn show_inactive(&self) {
            self.0.orderFrontRegardless();
            if let Some(view) = self.0.contentView() {
                view.setNeedsDisplay(true);
            }
        }

        pub fn take_keyboard(&self) {}

        pub fn ignore_mouse(&self) -> bool {
            self.0.setIgnoresMouseEvents(true);
            true
        }
    }

    pub fn activate_app(name: &str) {
        for app in NSWorkspace::sharedWorkspace().runningApplications().iter() {
            if app
                .localizedName()
                .is_some_and(|app| app.to_string() == name)
            {
                app.activateWithOptions(NSApplicationActivationOptions::empty());
            }
        }
    }

    pub fn pointer_display() -> Option<u64> {
        let pointer = NSEvent::mouseLocation();
        screens()
            .into_iter()
            .find(|(_, screen)| NSPointInRect(pointer, screen.frame()))
            .map(|(id, _)| id)
    }

    pub fn close_key_window() {
        let window = MainThreadMarker::new()
            .and_then(|main_thread| NSApplication::sharedApplication(main_thread).keyWindow());
        if let Some(window) = window {
            window.performClose(None);
        }
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::RawWindowHandle;
    use windows::Win32::{
        Foundation::{COLORREF, HWND},
        UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SW_SHOWNOACTIVATE,
            SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongPtrW, ShowWindow,
            WDA_EXCLUDEFROMCAPTURE, WS_EX_LAYERED, WS_EX_TRANSPARENT,
        },
    };

    pub struct Window(HWND);

    impl Window {
        pub fn from_raw(handle: RawWindowHandle) -> Option<Self> {
            match handle {
                RawWindowHandle::Win32(handle) => Some(Self(HWND(handle.hwnd.get() as _))),
                _ => None,
            }
        }

        pub fn make_overlay(&self, _: u64) {
            // SAFETY: a stale window handle makes the call fail.
            if let Err(error) = unsafe { SetWindowDisplayAffinity(self.0, WDA_EXCLUDEFROMCAPTURE) }
            {
                log::warn!("The overlay may show up in recordings: {error}");
            }
        }

        pub fn show_inactive(&self) {
            // SAFETY: as above.
            let _ = unsafe { ShowWindow(self.0, SW_SHOWNOACTIVATE) };
        }

        pub fn take_keyboard(&self) {}

        pub fn ignore_mouse(&self) -> bool {
            // SAFETY: as above.
            unsafe {
                let style = GetWindowLongPtrW(self.0, GWL_EXSTYLE);
                let through = (WS_EX_LAYERED | WS_EX_TRANSPARENT).0 as isize;
                SetWindowLongPtrW(self.0, GWL_EXSTYLE, style | through);
                // Layered windows stay invisible until they have attributes.
                SetLayeredWindowAttributes(self.0, COLORREF(0), 255, LWA_ALPHA).is_ok()
            }
        }
    }

    pub fn activate_app(_: &str) {}

    pub fn pointer_display() -> Option<u64> {
        None
    }

    pub fn close_key_window() {}
}

#[cfg(target_os = "linux")]
mod imp {
    use super::RawWindowHandle;
    use x11rb::{
        CURRENT_TIME,
        connection::Connection as _,
        protocol::{
            shape::{ConnectionExt as _, SK, SO},
            xproto::{ClipOrdering, ConnectionExt as _, InputFocus},
        },
        rust_connection::RustConnection,
    };

    /// An X11 window. Wayland has none of these features, so there it is never created.
    pub struct Window(u32);

    impl Window {
        pub fn from_raw(handle: RawWindowHandle) -> Option<Self> {
            match handle {
                RawWindowHandle::Xcb(handle) => Some(Self(handle.window.get())),
                RawWindowHandle::Xlib(handle) => Some(Self(handle.window as u32)),
                _ => None,
            }
        }

        fn with_connection(
            &self,
            action: impl FnOnce(&RustConnection) -> Result<(), Box<dyn std::error::Error>>,
        ) -> bool {
            let result =
                RustConnection::connect(None)
                    .map_err(Into::into)
                    .and_then(|(connection, _)| {
                        action(&connection)?;
                        Ok(connection.flush()?)
                    });
            if let Err(error) = &result {
                log::warn!("Could not adjust the overlay: {error}");
            }
            result.is_ok()
        }

        pub fn make_overlay(&self, _: u64) {}

        pub fn show_inactive(&self) {
            self.with_connection(|connection| {
                connection.map_window(self.0)?.check()?;
                Ok(())
            });
        }

        pub fn take_keyboard(&self) {
            self.with_connection(|connection| {
                connection
                    .set_input_focus(InputFocus::PARENT, self.0, CURRENT_TIME)?
                    .check()?;
                Ok(())
            });
        }

        pub fn ignore_mouse(&self) -> bool {
            self.with_connection(|connection| {
                connection
                    .shape_rectangles(
                        SO::SET,
                        SK::INPUT,
                        ClipOrdering::UNSORTED,
                        self.0,
                        0,
                        0,
                        &[],
                    )?
                    .check()?;
                Ok(())
            })
        }
    }

    pub fn activate_app(_: &str) {}

    pub fn pointer_display() -> Option<u64> {
        None
    }

    pub fn close_key_window() {}
}
