//! Window behaviour GPUI has no API for. Call these outside of GPUI updates: the OS may answer
//! with events that GPUI handles right away.
#[cfg(target_os = "macos")]
use crate::commands::{Command, Entry};
#[cfg(target_os = "macos")]
use async_channel::Receiver;
use kap_core::Rect;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
#[cfg(target_os = "macos")]
use std::path::{Path, PathBuf};

/// What the user chose in a file dialog, `None` after Cancel. An error if it could not be shown.
#[cfg(target_os = "macos")]
pub type Chosen = Result<Option<PathBuf>, ()>;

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

    /// Shows a floating window in front of everything, also above an app in full screen and while
    /// another app is active. By default, macOS opens it on the desktop behind the first and hides
    /// it for the second.
    #[cfg(target_os = "macos")]
    pub fn keep_visible(&self) {
        self.0.keep_visible();
    }

    /// Asks for a new file in a sheet of the window.
    #[cfg(target_os = "macos")]
    pub fn save_file(&self, dir: &Path, name: &str) -> Option<Receiver<Chosen>> {
        self.0.save_file(dir, name)
    }

    /// Asks for a folder in a sheet of the window. `button` is what confirms it.
    #[cfg(target_os = "macos")]
    pub fn choose_folder(&self, button: &str) -> Option<Receiver<Chosen>> {
        self.0.choose_folder(button)
    }

    /// Gives keyboard input to windows the window manager doesn't manage.
    pub fn take_keyboard(&self) {
        self.0.take_keyboard();
    }

    /// Lets clicks reach whatever is below. Returns false where that isn't possible, or where the
    /// window would still hide what is below.
    pub fn ignore_mouse(&self) -> bool {
        self.0.ignore_mouse()
    }

    /// Opens a menu and returns the chosen command once it is closed. `selected` is the entry to
    /// put at the point instead of the menu's top.
    #[cfg(target_os = "macos")]
    pub fn show_menu(
        &self,
        entries: &[Entry],
        selected: Option<usize>,
        at: (f64, f64),
    ) -> Option<Command> {
        self.0.show_menu(entries, selected, at)
    }
}

/// The standard panel with the app's icon and version.
#[cfg(target_os = "macos")]
pub use imp::show_about_panel;

/// Shows the Dock icon, and with it the menu bar while Kap is in front.
#[cfg(target_os = "macos")]
pub use imp::show_in_dock;

/// Whether the Option key is down, for clicks that don't report it.
#[cfg(target_os = "macos")]
pub use imp::option_pressed;

/// Brings another app's windows to the front.
pub fn activate_app(name: &str) {
    imp::activate_app(name);
}

/// The monitors within one of GPUI's displays, where GPUI doesn't tell them apart: an X11 display
/// spans all of them. Their ids work like GPUI's in this module.
pub fn monitors(display: Rect) -> Vec<(u64, Rect)> {
    #[cfg(target_os = "linux")]
    if !cfg!(test) {
        return imp::monitors(display);
    }
    let _ = display;
    Vec::new()
}

/// What a display shows, where windows can't be transparent. The pixels are BGRA.
pub fn backdrop(display_id: u64) -> Option<image::RgbaImage> {
    #[cfg(target_os = "linux")]
    if !cfg!(test) {
        return imp::backdrop(display_id);
    }
    let _ = display_id;
    None
}

/// Id of the display with the pointer, if the OS tells.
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
    use super::{Chosen, Command, Entry, Path, RawWindowHandle, Receiver};
    use kap_capture::block2::RcBlock;
    use objc2::{
        DefinedClass as _, MainThreadMarker, MainThreadOnly, class, define_class, msg_send,
        rc::Retained, runtime::AnyObject, sel,
    };
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy,
        NSControlStateValueOn, NSEvent, NSEventModifierFlags, NSImage, NSMenu, NSMenuItem,
        NSModalResponse, NSModalResponseCancel, NSModalResponseOK, NSOpenPanel,
        NSRunningApplication, NSSavePanel, NSScreen, NSScreenSaverWindowLevel, NSView, NSWindow,
        NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowSharingType,
        NSWindowStyleMask, NSWorkspace,
    };
    use objc2_foundation::{
        NSCopying as _, NSDictionary, NSNumber, NSObject, NSPoint, NSPointInRect, NSSize, NSString,
        NSURL, ns_string,
    };
    use std::cell::Cell;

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

        pub fn keep_visible(&self) {
            let window = &self.0;
            window.setHidesOnDeactivate(false);
            // Without this style, macOS leaves the window on the desktop behind another app's full
            // screen, whatever the behavior says.
            window.setStyleMask(window.styleMask() | NSWindowStyleMask::NonactivatingPanel);
            window.setCollectionBehavior(
                NSWindowCollectionBehavior::MoveToActiveSpace
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            self.show_inactive();
        }

        pub fn save_file(&self, dir: &Path, name: &str) -> Option<Receiver<Chosen>> {
            // SAFETY: we are on the main thread. AppKit may answer nil, whatever the bindings say.
            let panel: Option<Retained<NSSavePanel>> =
                unsafe { msg_send![class!(NSSavePanel), savePanel] };
            let panel = panel?;
            panel.setDirectoryURL(NSURL::from_directory_path(dir).as_deref());
            panel.setNameFieldStringValue(&NSString::from_str(name));
            Some(self.show_sheet(panel))
        }

        pub fn choose_folder(&self, button: &str) -> Option<Receiver<Chosen>> {
            // SAFETY: as above.
            let panel: Option<Retained<NSOpenPanel>> =
                unsafe { msg_send![class!(NSOpenPanel), openPanel] };
            let panel = panel?;
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setCanCreateDirectories(true);
            panel.setPrompt(Some(&NSString::from_str(button)));
            Some(self.show_sheet(panel.into_super()))
        }

        /// A sheet is always where its window is. As a window of its own, macOS may never show the
        /// panel while another app is in full screen.
        fn show_sheet(&self, panel: Retained<NSSavePanel>) -> Receiver<Chosen> {
            let (answer, answered) = async_channel::bounded(1);
            let handler = RcBlock::new({
                let panel = panel.clone();
                move |response: NSModalResponse| {
                    let chosen = if response == NSModalResponseOK {
                        Ok(panel.URL().and_then(|url| url.to_file_path()))
                    } else if response == NSModalResponseCancel {
                        Ok(None)
                    } else {
                        Err(())
                    };
                    let _ = answer.try_send(chosen);
                }
            });
            panel.beginSheetModalForWindow_completionHandler(&self.0, &handler);
            answered
        }

        pub fn take_keyboard(&self) {}

        pub fn ignore_mouse(&self) -> bool {
            self.0.setIgnoresMouseEvents(true);
            true
        }

        pub fn show_menu(
            &self,
            entries: &[Entry],
            selected: Option<usize>,
            (x, y): (f64, f64),
        ) -> Option<Command> {
            let main_thread = MainThreadMarker::new()?;
            let view = self.0.contentView()?;
            let target = MenuTarget::new(main_thread);
            let mut commands = Vec::new();
            let menu = build_menu(entries, &target, &mut commands, main_thread);
            let item = selected.and_then(|index| menu.itemAtIndex(index as isize));
            // AppKit measures from the bottom.
            let at = NSPoint::new(x, view.bounds().size.height - y);
            menu.popUpMenuPositioningItem_atLocation_inView(item.as_deref(), at, Some(&view));
            let chosen = target.ivars().get()?;
            commands.get(chosen).cloned()
        }
    }

    define_class!(
        /// Remembers which item was chosen, as an index into the menu's commands.
        // SAFETY: NSObject has no subclassing requirements, and there is no `Drop`.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KapMenuTarget"]
        #[ivars = Cell<Option<usize>>]
        struct MenuTarget;

        impl MenuTarget {
            #[unsafe(method(choose:))]
            fn choose(&self, item: &NSMenuItem) {
                self.ivars().set(usize::try_from(item.tag()).ok());
            }
        }
    );

    impl MenuTarget {
        fn new(main_thread: MainThreadMarker) -> Retained<Self> {
            let this = main_thread.alloc().set_ivars(Cell::new(None));
            // SAFETY: plain NSObject initialization.
            unsafe { msg_send![super(this), init] }
        }
    }

    fn build_menu(
        entries: &[Entry],
        target: &MenuTarget,
        commands: &mut Vec<Command>,
        main_thread: MainThreadMarker,
    ) -> Retained<NSMenu> {
        let menu = NSMenu::new(main_thread);
        menu.setAutoenablesItems(false);
        for entry in entries {
            let item = NSMenuItem::new(main_thread);
            match entry {
                Entry::Separator => {
                    menu.addItem(&NSMenuItem::separatorItem(main_thread));
                    continue;
                }
                Entry::Status(label) => {
                    item.setTitle(&NSString::from_str(label));
                    item.setEnabled(false);
                }
                Entry::Submenu { label, entries } => {
                    item.setTitle(&NSString::from_str(label));
                    let submenu = build_menu(entries, target, commands, main_thread);
                    item.setSubmenu(Some(&submenu));
                }
                Entry::Item {
                    label,
                    command,
                    checked,
                    enabled,
                    key,
                    app,
                } => {
                    item.setTitle(&NSString::from_str(label));
                    item.setEnabled(*enabled);
                    if *checked == Some(true) {
                        item.setState(NSControlStateValueOn);
                    }
                    if let Some(key) = key {
                        // Together with Command, which is the default.
                        item.setKeyEquivalent(&NSString::from_str(&key.to_string()));
                    }
                    if let Some(icon) = app.as_deref().and_then(app_icon) {
                        item.setImage(Some(&icon));
                    }
                    item.setTag(commands.len() as isize);
                    commands.push(command.clone());
                    // SAFETY: the target outlives the menu and `choose:` takes the item.
                    unsafe {
                        item.setTarget(Some(target));
                        item.setAction(Some(sel!(choose:)));
                    }
                }
            }
            menu.addItem(&item);
        }
        menu
    }

    fn running_app(name: &str) -> Option<Retained<NSRunningApplication>> {
        let apps = NSWorkspace::sharedWorkspace().runningApplications();
        apps.iter().find(|app| {
            app.localizedName()
                .is_some_and(|app| app.to_string() == name)
        })
    }

    /// The app's icon in the size of menus.
    fn app_icon(name: &str) -> Option<Retained<NSImage>> {
        let icon = running_app(name)?.icon()?.copy();
        icon.setSize(NSSize::new(16., 16.));
        Some(icon)
    }

    pub fn show_about_panel() {
        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let copyright = NSString::from_str("Copyright © Wulkano, Davlatjon Shavkatov");
        let key = ns_string!("Copyright");
        let options = NSDictionary::from_slices(&[key], &[&*copyright as &AnyObject]);
        let app = NSApplication::sharedApplication(main_thread);
        // SAFETY: "Copyright" is a documented option and takes a string.
        unsafe { app.orderFrontStandardAboutPanelWithOptions(&options) };
    }

    pub fn show_in_dock(show: bool) {
        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(main_thread);
        let policy = if show {
            NSApplicationActivationPolicy::Regular
        } else {
            NSApplicationActivationPolicy::Accessory
        };
        if app.activationPolicy() != policy {
            app.setActivationPolicy(policy);
        }
    }

    pub fn option_pressed() -> bool {
        NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Option)
    }

    pub fn activate_app(name: &str) {
        if let Some(app) = running_app(name) {
            app.activateWithOptions(NSApplicationActivationOptions::empty());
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
        Foundation::{COLORREF, HWND, POINT},
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
        UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetCursorPos, GetWindowLongPtrW, LWA_ALPHA, SW_SHOWNOACTIVATE,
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
        let mut pointer = POINT::default();
        // SAFETY: both only read or write plain values.
        let monitor = unsafe {
            GetCursorPos(&mut pointer).ok()?;
            MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST)
        };
        // GPUI uses the monitor's handle as the id, too.
        Some(monitor.0 as u64)
    }

    pub fn close_key_window() {}
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{RawWindowHandle, Rect};
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    use x11rb::{
        CURRENT_TIME, NONE,
        connection::Connection as _,
        protocol::{
            randr::ConnectionExt as _,
            shape::{ConnectionExt as _, SK, SO},
            xproto::{
                ClipOrdering, ConfigureWindowAux, ConnectionExt as _, ImageFormat, InputFocus,
                Screen, StackMode,
            },
        },
        rust_connection::RustConnection,
    };

    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

    /// An X11 window. Wayland has none of these features, so there it is never created.
    pub struct Window(u32);

    /// Runs requests on a connection of their own, because GPUI doesn't share its one.
    fn with_screen<T>(action: impl FnOnce(&RustConnection, usize) -> Result<T>) -> Option<T> {
        let result = RustConnection::connect(None)
            .map_err(Box::<dyn std::error::Error>::from)
            .and_then(|(connection, screen)| {
                let value = action(&connection, screen)?;
                connection.flush()?;
                Ok(value)
            });
        result
            .inspect_err(|error| log::warn!("An X11 request failed: {error}"))
            .ok()
    }

    fn root(connection: &RustConnection, screen: usize) -> &Screen {
        &connection.setup().roots[screen]
    }

    struct Monitor {
        /// Made from the output's name, so it is the same after a restart.
        id: u64,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    }

    fn list_monitors(connection: &RustConnection, screen: usize) -> Result<Vec<Monitor>> {
        let root = root(connection, screen).root;
        let reply = connection.randr_get_monitors(root, true)?.reply()?;
        let mut monitors: Vec<Monitor> = Vec::new();
        for info in reply.monitors {
            // Mirrored monitors show the same area, which needs one overlay only.
            if monitors.iter().any(|known| {
                (known.x, known.y, known.width, known.height)
                    == (info.x, info.y, info.width, info.height)
            }) {
                continue;
            }
            let name = connection.get_atom_name(info.name)?.reply()?.name;
            let mut hasher = DefaultHasher::new();
            name.hash(&mut hasher);
            monitors.push(Monitor {
                id: hasher.finish(),
                x: info.x,
                y: info.y,
                width: info.width,
                height: info.height,
            });
        }
        Ok(monitors)
    }

    fn find_monitor(connection: &RustConnection, screen: usize, id: u64) -> Result<Monitor> {
        list_monitors(connection, screen)?
            .into_iter()
            .find(|monitor| monitor.id == id)
            .ok_or_else(|| "the monitor is gone".into())
    }

    pub fn monitors(display: Rect) -> Vec<(u64, Rect)> {
        with_screen(|connection, screen| {
            // GPUI applies one scale to everything.
            let pixels = root(connection, screen).width_in_pixels;
            let scale = f64::from(pixels) / display.width;
            let monitors = list_monitors(connection, screen)?;
            let logical = monitors.into_iter().map(|monitor| {
                let bounds = Rect {
                    x: f64::from(monitor.x) / scale,
                    y: f64::from(monitor.y) / scale,
                    width: f64::from(monitor.width) / scale,
                    height: f64::from(monitor.height) / scale,
                };
                (monitor.id, bounds)
            });
            Ok(logical.collect())
        })
        .unwrap_or_default()
    }

    /// Without a compositing manager, transparent windows are drawn on black.
    fn is_composited(connection: &RustConnection, screen: usize) -> Result<bool> {
        let name = format!("_NET_WM_CM_S{screen}");
        let selection = connection.intern_atom(false, name.as_bytes())?.reply()?;
        let owner = connection.get_selection_owner(selection.atom)?.reply()?;
        Ok(owner.owner != NONE)
    }

    pub fn backdrop(display_id: u64) -> Option<image::RgbaImage> {
        with_screen(|connection, screen| {
            if is_composited(connection, screen)? {
                return Ok(None);
            }
            let monitor = find_monitor(connection, screen, display_id)?;
            let root = root(connection, screen).root;
            let mut pixels = connection
                .get_image(
                    ImageFormat::Z_PIXMAP,
                    root,
                    monitor.x,
                    monitor.y,
                    monitor.width,
                    monitor.height,
                    !0,
                )?
                .reply()?
                .data;
            // The fourth byte is padding.
            pixels.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
            // `None` for the rare screens without 32 bits per pixel.
            Ok(image::RgbaImage::from_raw(
                monitor.width.into(),
                monitor.height.into(),
                pixels,
            ))
        })
        .flatten()
    }

    impl Window {
        pub fn from_raw(handle: RawWindowHandle) -> Option<Self> {
            match handle {
                RawWindowHandle::Xcb(handle) => Some(Self(handle.window.get())),
                RawWindowHandle::Xlib(handle) => Some(Self(handle.window as u32)),
                _ => None,
            }
        }

        pub fn make_overlay(&self, display_id: u64) {
            with_screen(|connection, screen| {
                // GPUI places windows two pixels off, for the sake of some window managers.
                let monitor = find_monitor(connection, screen, display_id)?;
                let place = ConfigureWindowAux::new()
                    .x(i32::from(monitor.x))
                    .y(i32::from(monitor.y))
                    .width(u32::from(monitor.width))
                    .height(u32::from(monitor.height))
                    .stack_mode(StackMode::ABOVE);
                Ok(connection.configure_window(self.0, &place)?.check()?)
            });
        }

        pub fn show_inactive(&self) {
            with_screen(|connection, _| Ok(connection.map_window(self.0)?.check()?));
        }

        pub fn take_keyboard(&self) {
            with_screen(|connection, _| {
                Ok(connection
                    .set_input_focus(InputFocus::PARENT, self.0, CURRENT_TIME)?
                    .check()?)
            });
        }

        pub fn ignore_mouse(&self) -> bool {
            with_screen(|connection, screen| {
                if !is_composited(connection, screen)? {
                    return Ok(false);
                }
                let nothing = &[];
                connection
                    .shape_rectangles(
                        SO::SET,
                        SK::INPUT,
                        ClipOrdering::UNSORTED,
                        self.0,
                        0,
                        0,
                        nothing,
                    )?
                    .check()?;
                Ok(true)
            })
            .unwrap_or(false)
        }
    }

    pub fn activate_app(_: &str) {}

    pub fn pointer_display() -> Option<u64> {
        with_screen(|connection, screen| {
            let root = root(connection, screen).root;
            let pointer = connection.query_pointer(root)?.reply()?;
            let (x, y) = (i32::from(pointer.root_x), i32::from(pointer.root_y));
            let monitor = list_monitors(connection, screen)?
                .into_iter()
                .find(|monitor| {
                    let (left, top) = (i32::from(monitor.x), i32::from(monitor.y));
                    (left..left + i32::from(monitor.width)).contains(&x)
                        && (top..top + i32::from(monitor.height)).contains(&y)
                });
            Ok(monitor.map(|monitor| monitor.id))
        })
        .flatten()
    }

    pub fn close_key_window() {}
}
