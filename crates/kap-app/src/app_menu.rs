//! The macOS menu bar and the shortcuts every window has. The bar is only visible
//! while a window is open, but its shortcuts are what makes copy and paste work.
use crate::{
    commands::{Command, Run},
    native,
};
use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, actions};
use gpui_component::input;

actions!(
    kap,
    [
        CloseWindow,
        Minimize,
        Zoom,
        BringAllToFront,
        HideKap,
        HideOthers,
        ShowAll
    ]
);

pub fn show_about(cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        cx.activate(true);
        // AppKit may ask GPUI's windows right away, so GPUI must be done with this event.
        cx.spawn(async |_| native::show_about_panel()).detach();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let version = concat!(
            "Version ",
            env!("CARGO_PKG_VERSION"),
            "\nCopyright © Wulkano, Davlatjon Shavkatov"
        );
        crate::dialog::ask("Kap", version, &["OK"], cx).detach();
    }
}

/// Kap has a Dock icon while it has windows, as in Kap 3. The area selection doesn't count.
#[cfg(target_os = "macos")]
fn follow_windows(cx: &mut App) {
    fn update(cx: &mut App) {
        // The window that caused this may still be in use.
        cx.defer(|cx| {
            let mut windows = cx.windows().into_iter();
            let show = windows.any(|window| !crate::cropper::is_overlay(window, cx));
            cx.spawn(async move |_| native::show_in_dock(show)).detach();
        });
    }
    cx.observe_new(|_: &mut gpui_component::Root, _, cx| update(cx))
        .detach();
    cx.on_window_closed(|cx, _| update(cx)).detach();
}

fn with_window(cx: &mut App, act: impl FnOnce(&mut gpui::Window) + 'static) {
    if let Some(window) = cx.active_window() {
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, _| act(window));
        });
    }
}

pub fn init(cx: &mut App) {
    // AppKit asks the window right away, so GPUI must be done with this event.
    cx.on_action(|_: &CloseWindow, cx| {
        cx.spawn(async |_| native::close_key_window()).detach();
    });
    let [preferences, open, quit] = if cfg!(target_os = "macos") {
        ["cmd-,", "cmd-o", "cmd-q"]
    } else {
        ["ctrl-,", "ctrl-o", "ctrl-q"]
    };
    cx.bind_keys([
        KeyBinding::new(preferences, Run(Command::ShowPreferences), None),
        KeyBinding::new(open, Run(Command::OpenVideo), None),
        KeyBinding::new(quit, Run(Command::Quit), None),
    ]);
    if !cfg!(target_os = "macos") {
        return;
    }
    #[cfg(target_os = "macos")]
    follow_windows(cx);
    cx.on_action(|_: &Minimize, cx| with_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| with_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &BringAllToFront, cx| cx.activate(true));
    cx.on_action(|_: &HideKap, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.bind_keys([
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-h", HideKap, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
    ]);
    cx.set_menus([
        Menu::new("Kap").items([
            MenuItem::action("About Kap", Run(Command::ShowAbout)),
            MenuItem::separator(),
            MenuItem::action("Preferences…", Run(Command::ShowPreferences)),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Kap", HideKap),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Kap", Run(Command::Quit)),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open Video…", Run(Command::OpenVideo)),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
            MenuItem::separator(),
            MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            MenuItem::action("Export History", Run(Command::ShowExports)),
            MenuItem::separator(),
            MenuItem::action("Bring All to Front", BringAllToFront),
        ]),
        Menu::new("Help").items([MenuItem::action(
            "Send Feedback…",
            Run(Command::SendFeedback),
        )]),
    ]);
}

#[cfg(test)]
mod tests {
    #[gpui::test]
    fn shortcuts_are_valid(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
    }
}
