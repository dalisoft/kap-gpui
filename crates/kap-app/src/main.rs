//! Kap lives in the tray: it keeps running without windows until it is quit from a menu.
//!
//! Environment variables for development:
//! - `KAP_DATA_DIR`: folder for settings and history, which also separates instances.
//! - `KAP_OPEN=cropper|preferences|exports|nothing`: what to show at launch.
//! - `KAP_FAKE_CAPTURE=1`: record empty files instead of the screen. Debug builds only.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accelerator;
mod app_menu;
mod assets;
mod capture_backend;
mod commands;
mod cropper;
mod dialog;
mod editor;
mod exports;
mod host;
mod hotkeys;
#[cfg(target_os = "linux")]
mod hotkeys_x11;
mod instance;
mod links;
mod login;
mod native;
mod preferences;
mod recorder;
mod recovery;
mod services;
mod state;
mod tray;
mod ui;

use gpui::{App, AppContext as _, QuitMode};
use gpui_component::Theme;
use instance::{Former, Instance};
use std::time::Duration;

fn main() {
    env_logger::init_from_env(env_logger::Env::default().default_filter_or("warn,kap=info"));

    let arguments = links::launch_arguments();
    let mut dir = kap_core::paths::data_dir();
    if let Some(former) = kap_core::paths::former_data_dir() {
        match instance::move_former(&former, &dir) {
            Ok(Former::Nothing) => {}
            Ok(Former::Moved) => {
                if let Err(error) = login::replace_former() {
                    log::warn!("Could not replace the former login item: {error}");
                }
            }
            // It gets the request, like from any later launch.
            Ok(Former::Running) => dir = former,
            Err(error) => log::warn!("Could not move the data of version 4.0.0: {error}"),
        }
    }
    let (requests, sender, lock) = match instance::acquire(&dir, &arguments) {
        Ok(Instance::First {
            requests,
            sender,
            lock,
        }) => (requests, sender, lock),
        Ok(Instance::Forwarded) => return,
        Err(error) => {
            eprintln!("Kap could not start or reach the Kap that is already running: {error}");
            std::process::exit(1);
        }
    };

    let app = gpui_platform::application()
        .with_assets(assets::Assets)
        .with_quit_mode(QuitMode::Explicit);
    // An accessory app: no Dock icon, not even for a moment.
    #[cfg(target_os = "macos")]
    let app = app.with_windowing(gpui::WindowingRequest::Headless);
    app.on_open_urls(move |urls| {
        let _ = sender.try_send(urls);
    });
    // Opening Kap again shows nothing either: its icon in the menu bar opens the cropper.
    app.on_reopen(|cx| {
        if !tray::is_available(cx) && cx.windows().is_empty() {
            cropper::open(cx);
        }
    });
    app.run(move |cx| {
        // Held until the process ends.
        let _lock = Box::leak(Box::new(lock));
        start(arguments, cx);
        cx.spawn(async move |cx| {
            while let Ok(request) = requests.recv().await {
                cx.update(|cx| links::open(&request, cx));
            }
        })
        .detach();
    });
}

fn start(arguments: Vec<String>, cx: &mut App) {
    cx.set_app_identity(kap_core::paths::APP_ID, "Kap");
    gpui_component::init(cx);
    Theme::sync_system_appearance(None, cx);
    state::init(cx);
    exports::init(cx);
    recorder::init(cx);
    commands::init(cx);
    app_menu::init(cx);
    tray::init(cx);
    hotkeys::init(cx);
    cropper::controls::init(cx);
    // Development builds must not take links away from an installed Kap.
    if !cfg!(debug_assertions) {
        let registered = cx.register_url_scheme("kap");
        cx.spawn(async move |_| {
            if let Err(error) = registered.await {
                log::warn!("Links to plugins won't open Kap: {error}");
            }
        })
        .detach();
    }

    detect_hardware(cx);

    let recovered = recovery::check(cx);
    match std::env::var("KAP_OPEN").as_deref() {
        Ok("cropper") => cropper::open(cx),
        Ok("preferences") => preferences::open(cx),
        Ok("exports") => exports::open(cx),
        Ok(_) => {}
        Err(_) if !arguments.is_empty() => links::open(&arguments, cx),
        Err(_) if !recovered => show_without_tray(cx),
        Err(_) => {}
    }
}

/// Test encodes take about half a second, which the first editor or export would wait for.
fn detect_hardware(cx: &mut App) {
    let settings = state::settings(cx);
    if !settings.hardware_encode && !settings.hardware_decode {
        return;
    }
    // After whatever opens at launch has been drawn.
    let wait = cx.background_executor().timer(Duration::from_secs(2));
    cx.background_spawn(async move {
        wait.await;
        kap_core::hw::detect();
    })
    .detach();
}

/// Kap starts in the tray and shows nothing. Without a tray there would be no way to use it, so then
/// the cropper opens. At login Kap may be faster than the panel, which has the tray.
fn show_without_tray(cx: &mut App) {
    let wait = Duration::from_secs(if launched_hidden() { 10 } else { 2 });
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| {
            if !tray::is_available(cx) && cx.windows().is_empty() {
                cropper::open(cx);
            }
        });
    })
    .detach();
}

fn launched_hidden() -> bool {
    std::env::args_os().any(|argument| argument == login::HIDDEN_FLAG)
}
