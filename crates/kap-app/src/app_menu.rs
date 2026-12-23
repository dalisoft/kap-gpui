//! The macOS menu bar and the shortcuts every window has. Kap is an accessory app, so the bar is
//! mostly invisible, but its shortcuts are what makes copy and paste work.
use crate::{
    commands::{Command, Run},
    dialog, native,
};
use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, actions};
use gpui_component::input;

actions!(kap, [About, CloseWindow]);

pub fn init(cx: &mut App) {
    cx.on_action(|_: &About, cx| {
        let version = concat!(
            "Version ",
            env!("CARGO_PKG_VERSION"),
            "\nCopyright © Wulkano"
        );
        dialog::ask("Kap", version, &["OK"], cx).detach();
    });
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
    cx.bind_keys([KeyBinding::new("cmd-w", CloseWindow, None)]);
    cx.set_menus([
        Menu::new("Kap").items([
            MenuItem::action("About Kap", About),
            MenuItem::separator(),
            MenuItem::action("Preferences…", Run(Command::ShowPreferences)),
            MenuItem::separator(),
            MenuItem::action("Quit Kap", Run(Command::Quit)),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Recording", Run(Command::NewRecording)),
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
        Menu::new("Window").items([MenuItem::action("Exports", Run(Command::ShowExports))]),
    ]);
}

#[cfg(test)]
mod tests {
    #[gpui::test]
    fn shortcuts_are_valid(cx: &mut gpui::TestAppContext) {
        cx.update(super::init);
    }
}
