//! What the tray, the cropper's menus and the macOS menu bar can do, described once.
use crate::{
    cropper, dialog, editor, exports, links, preferences,
    recorder::{self, Phase, Recorder},
    services::{self, RecordService},
    state::{self, AppState},
};
use gpui::{App, AppContext as _, Entity, Global, PathPromptOptions};
use gpui_component::native_menu::NativeMenu;
use kap_capture::AudioInput;
use kap_core::{history::PastRecording, settings::Settings};
use std::{path::PathBuf, time::Duration};

const MAX_RECORDINGS: usize = 10;

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    NewRecording,
    OpenVideo,
    OpenRecording {
        file: PathBuf,
        name: String,
    },
    ShowExports,
    ShowPreferences,
    /// `None` is the system default microphone.
    UseMicrophone(Option<String>),
    NoMicrophone,
    ToggleCursor,
    ToggleClicks,
    Toggle60Fps,
    /// Turns a plugin's recording service on or off.
    ToggleService(RecordService),
    Stop,
    Pause,
    Resume,
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// Disabled text that changes every second, so menus update it in place.
    Status(String),
    Item {
        label: String,
        command: Command,
        checked: Option<bool>,
    },
    Submenu {
        label: String,
        entries: Vec<Entry>,
    },
    Separator,
}

impl Entry {
    fn item(label: impl Into<String>, command: Command) -> Self {
        Self::Item {
            label: label.into(),
            command,
            checked: None,
        }
    }

    fn check(label: impl Into<String>, checked: bool, command: Command) -> Self {
        Self::Item {
            label: label.into(),
            command,
            checked: Some(checked),
        }
    }

    fn submenu(label: &str, entries: Vec<Entry>) -> Self {
        Self::Submenu {
            label: label.into(),
            entries,
        }
    }
}

/// Runs a [`Command`] from a GPUI menu.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = kap, no_json)]
pub struct Run(pub Command);

/// Microphones, listed in the background because the OS can take a while.
struct Microphones(Entity<Vec<AudioInput>>);
impl Global for Microphones {}

pub fn init(cx: &mut App) {
    let microphones = cx.new(|_| Vec::new());
    cx.set_global(Microphones(microphones));
    cx.on_action(|Run(command), cx| run(command.clone(), cx));
    refresh_microphones(cx);
    services::init(cx);
}

/// Looks for changes outside of Kap before a menu is used.
pub fn refresh(cx: &mut App) {
    refresh_microphones(cx);
    services::refresh(cx);
}

pub fn microphones(cx: &App) -> Entity<Vec<AudioInput>> {
    cx.global::<Microphones>().0.clone()
}

fn refresh_microphones(cx: &mut App) {
    let list = cx.background_spawn(async { kap_capture::audio_inputs() });
    let microphones = microphones(cx);
    cx.spawn(async move |cx| match list.await {
        Ok(inputs) => microphones.update(cx, |current, cx| {
            if *current != inputs {
                *current = inputs;
                cx.notify();
            }
        }),
        Err(error) => log::error!("Could not list microphones: {error}"),
    })
    .detach();
}

pub fn run(command: Command, cx: &mut App) {
    log::debug!("Command: {command:?}");
    match command {
        Command::NewRecording => cropper::open(cx),
        Command::OpenVideo => open_video(cx),
        Command::OpenRecording { file, name } => {
            cropper::close(cx);
            editor::open(file, Some(name), cx);
        }
        Command::ShowExports => {
            cropper::close(cx);
            exports::open(cx);
        }
        Command::ShowPreferences => {
            cropper::close(cx);
            preferences::open(cx);
        }
        Command::UseMicrophone(id) => state::update_settings(cx, |settings| {
            settings.record_audio = true;
            settings.audio_input_device_id = id;
        }),
        Command::NoMicrophone => {
            state::update_settings(cx, |settings| settings.record_audio = false);
        }
        Command::ToggleCursor => {
            state::update_settings(cx, |settings| settings.show_cursor ^= true);
        }
        Command::ToggleClicks => {
            state::update_settings(cx, |settings| settings.highlight_clicks ^= true);
        }
        Command::Toggle60Fps => {
            state::update_settings(cx, |settings| settings.record60fps ^= true);
        }
        Command::ToggleService(service) => services::toggle(service, cx),
        Command::Stop => recorder::stop(cx),
        Command::Pause => recorder::pause(cx),
        Command::Resume => recorder::resume(cx),
        Command::Quit => recorder::quit(cx),
    }
}

fn open_video(cx: &mut App) {
    cropper::close(cx);
    cx.activate(true);
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Open".into()),
    });
    cx.spawn(async move |cx| {
        let paths = match chosen.await {
            Ok(Ok(Some(paths))) => paths,
            Ok(Err(error)) => {
                return cx.update(|cx| {
                    dialog::error("Could not show the file picker.", error.to_string(), cx);
                });
            }
            _ => return,
        };
        cx.update(|cx| {
            // The picker has no filter for file types.
            let (videos, others): (Vec<_>, Vec<_>) =
                paths.into_iter().partition(|path| links::is_video(path));
            for video in videos {
                editor::open(video, None, cx);
            }
            if let Some(other) = others.first() {
                dialog::error(
                    "Kap can't open this file.",
                    format!(
                        "{} is not an MP4, MOV or M4V video.",
                        other.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    cx,
                );
            }
        });
    })
    .detach();
}

/// Menu of the tray icon.
pub fn tray_menu(cx: &App) -> Vec<Entry> {
    let recorder = Recorder::global(cx).read(cx);
    if recorder.phase() != Phase::Idle {
        return recording_menu(
            recorder.phase(),
            recorder.elapsed(),
            kap_capture::capabilities().pause,
        );
    }
    let mut menu = vec![Entry::item("New Recording", Command::NewRecording)];
    menu.extend(library(&history(cx)));
    menu.push(Entry::Separator);
    menu.extend(services_menu(cx));
    menu.push(Entry::submenu("Microphone", microphone_menu(cx)));
    menu.push(Entry::item("Preferences…", Command::ShowPreferences));
    menu.push(Entry::Separator);
    menu.push(Entry::item("Quit Kap", Command::Quit));
    menu
}

/// Menu of the cropper's settings button.
pub fn cropper_menu(cx: &App) -> Vec<Entry> {
    let settings = state::settings(cx);
    let mut menu = vec![Entry::check(
        "Show Cursor",
        settings.show_cursor,
        Command::ToggleCursor,
    )];
    if kap_capture::capabilities().highlight_clicks {
        menu.push(Entry::check(
            "Highlight Clicks",
            settings.highlight_clicks,
            Command::ToggleClicks,
        ));
    }
    menu.push(Entry::check(
        "Record at 60 FPS",
        settings.record60fps,
        Command::Toggle60Fps,
    ));
    menu.extend(services_menu(cx));
    menu.push(Entry::Separator);
    menu.extend(library(&history(cx)));
    menu.push(Entry::Separator);
    menu.push(Entry::item("Preferences…", Command::ShowPreferences));
    menu.push(Entry::item("Quit Kap", Command::Quit));
    menu
}

pub fn microphone_menu(cx: &App) -> Vec<Entry> {
    microphone_entries(state::settings(cx), microphones(cx).read(cx))
}

/// Toggles for what plugins do while recording, when any plugin does.
fn services_menu(cx: &App) -> Option<Entry> {
    let enabled = &state::settings(cx).enabled_record_services;
    service_entries(services::known(cx).read(cx), enabled)
}

fn service_entries(services: &[RecordService], enabled: &[String]) -> Option<Entry> {
    let entries: Vec<_> = services
        .iter()
        .map(|service| {
            Entry::check(
                &service.title,
                enabled.contains(&service.id()),
                Command::ToggleService(service.clone()),
            )
        })
        .collect();
    (!entries.is_empty()).then(|| Entry::submenu("Plugins", entries))
}

fn history(cx: &App) -> Vec<PastRecording> {
    AppState::global(cx).history.read(cx).recordings()
}

fn library(recordings: &[PastRecording]) -> Vec<Entry> {
    let recent: Vec<_> = recordings
        .iter()
        .take(MAX_RECORDINGS)
        .map(|recording| {
            Entry::item(
                &recording.name,
                Command::OpenRecording {
                    file: recording.file.clone(),
                    name: recording.name.clone(),
                },
            )
        })
        .collect();
    vec![
        Entry::item("Open Video…", Command::OpenVideo),
        if recent.is_empty() {
            Entry::Status("No Recordings".into())
        } else {
            Entry::submenu("Recordings", recent)
        },
        Entry::item("Exports", Command::ShowExports),
    ]
}

fn microphone_entries(settings: &Settings, inputs: &[AudioInput]) -> Vec<Entry> {
    // An unplugged microphone falls back to the default one, also when recording.
    let chosen = inputs
        .iter()
        .find(|input| Some(&input.id) == settings.audio_input_device_id.as_ref());
    let default = inputs.iter().find(|input| input.is_default);
    let mut entries = vec![
        Entry::check("None", !settings.record_audio, Command::NoMicrophone),
        Entry::check(
            match default {
                Some(input) => format!("System Default ({})", input.name),
                None => "System Default".into(),
            },
            settings.record_audio && chosen.is_none(),
            Command::UseMicrophone(None),
        ),
    ];
    entries.extend(inputs.iter().map(|input| {
        Entry::check(
            &input.name,
            settings.record_audio && chosen == Some(input),
            Command::UseMicrophone(Some(input.id.clone())),
        )
    }));
    entries
}

fn recording_menu(phase: Phase, elapsed: Duration, can_pause: bool) -> Vec<Entry> {
    let time = format_time(elapsed);
    let mut menu = vec![
        Entry::Status(match phase {
            Phase::Paused => format!("{time} (paused)"),
            Phase::Starting => "Starting…".into(),
            Phase::Stopping => "Finishing…".into(),
            _ => time,
        }),
        Entry::Separator,
    ];
    if phase != Phase::Stopping {
        menu.push(Entry::item("Stop", Command::Stop));
    }
    match phase {
        Phase::Recording if can_pause => menu.push(Entry::item("Pause", Command::Pause)),
        Phase::Paused => menu.push(Entry::item("Resume", Command::Resume)),
        _ => {}
    }
    menu.push(Entry::Separator);
    menu.push(Entry::item("Quit Kap", Command::Quit));
    menu
}

pub fn format_time(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// The entries as a menu that opens inside a window.
pub fn native_menu(entries: Vec<Entry>) -> NativeMenu {
    entries
        .into_iter()
        .fold(NativeMenu::new(), |menu, entry| match entry {
            Entry::Status(label) => menu.menu_with_disabled(label, true, Box::new(gpui::NoAction)),
            Entry::Item {
                label,
                command,
                checked: Some(checked),
            } => menu.menu_with_check(label, checked, Box::new(Run(command))),
            Entry::Item { label, command, .. } => menu.menu(label, Box::new(Run(command))),
            Entry::Submenu { label, entries } => menu.submenu(label, native_menu(entries)),
            Entry::Separator => menu.separator(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(menu: &[Entry]) -> Vec<&Command> {
        menu.iter()
            .filter_map(|entry| match entry {
                Entry::Item { command, .. } => Some(command),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn recording_menu_follows_the_phase() {
        let menu = |phase| recording_menu(phase, Duration::from_secs(65), true);
        assert_eq!(
            commands(&menu(Phase::Recording)),
            [&Command::Stop, &Command::Pause, &Command::Quit]
        );
        assert_eq!(menu(Phase::Recording)[0], Entry::Status("01:05".into()));
        assert_eq!(
            commands(&menu(Phase::Paused)),
            [&Command::Stop, &Command::Resume, &Command::Quit]
        );
        assert_eq!(commands(&menu(Phase::Stopping)), [&Command::Quit]);
        assert!(
            !commands(&recording_menu(Phase::Recording, Duration::ZERO, false))
                .contains(&&Command::Pause)
        );
    }

    #[test]
    fn unplugged_microphone_falls_back_to_the_default() {
        let input = |id: &str, is_default| AudioInput {
            id: id.into(),
            name: id.to_uppercase(),
            is_default,
        };
        let inputs = [input("a", true), input("b", false)];
        let checked = |settings: &Settings| {
            microphone_entries(settings, &inputs)
                .iter()
                .position(|entry| {
                    matches!(
                        entry,
                        Entry::Item {
                            checked: Some(true),
                            ..
                        }
                    )
                })
        };
        let mut settings = Settings::default();
        assert_eq!(checked(&settings), Some(0));
        settings.record_audio = true;
        assert_eq!(checked(&settings), Some(1));
        settings.audio_input_device_id = Some("b".into());
        assert_eq!(checked(&settings), Some(3));
        settings.audio_input_device_id = Some("gone".into());
        assert_eq!(checked(&settings), Some(1));
    }

    #[test]
    fn plugins_have_toggles_only_when_they_record() {
        assert_eq!(service_entries(&[], &["a/b".into()]), None);
        let service = |plugin: &str, title: &str| RecordService {
            plugin: plugin.into(),
            title: title.into(),
        };
        let services = [service("kap-dnd", "Silence"), service("@me/x", "Hide/Show")];
        let menu = service_entries(&services, &["@me/x/Hide/Show".into()]);
        let expected = vec![
            Entry::check(
                "Silence",
                false,
                Command::ToggleService(services[0].clone()),
            ),
            Entry::check(
                "Hide/Show",
                true,
                Command::ToggleService(services[1].clone()),
            ),
        ];
        assert_eq!(menu, Some(Entry::submenu("Plugins", expected)));
    }

    #[test]
    fn formats_time() {
        assert_eq!(format_time(Duration::from_millis(59_900)), "00:59");
        assert_eq!(format_time(Duration::from_secs(3725)), "1:02:05");
    }
}
