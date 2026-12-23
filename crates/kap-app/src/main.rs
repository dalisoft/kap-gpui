#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cropper;
mod editor;
mod exports;
mod host;
mod hotkeys;
mod preferences;
mod recorder;
mod state;
mod tray;

fn main() {
    env_logger::init_from_env(env_logger::Env::default().default_filter_or("warn,kap=info"));

    gpui_platform::application().run(|cx| {
        gpui_component::init(cx);
        state::init(cx);
        exports::init(cx);
        recorder::init(cx);
        tray::init(cx);
        hotkeys::init(cx);
        for path in std::env::args_os().skip(1).map(std::path::PathBuf::from) {
            if path.is_file() {
                editor::open(path, None, cx);
            }
        }
    });
}
