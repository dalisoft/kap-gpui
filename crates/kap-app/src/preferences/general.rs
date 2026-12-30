//! The General tab.

use crate::{
    state,
    ui::{
        controls::{self, Button, Item, Switch},
        icons::icon,
        shortcut_input::{ShortcutChanged, ShortcutInput},
        style::palette,
        window::{background, observe_settings},
    },
};
use gpui::{Context, Entity, PathPromptOptions, Render, Window, div, prelude::*, px};
use gpui_component::{
    WindowExt,
    menu::{DropdownMenu, PopupMenuItem},
    notification::Notification,
};
use kap_capture::{AudioInput, Permission};
use kap_core::{
    hw::{Backend, Hardware},
    settings::Settings,
};
use std::path::Path;

fn toggle(
    id: &'static str,
    label: &'static str,
    checked: bool,
    set: fn(&mut Settings, bool),
) -> Switch {
    Switch::new(id, label)
        .checked(checked)
        .on_change(move |on, _, cx| {
            let on = *on;
            state::update_settings(cx, |settings| set(settings, on));
        })
}

pub struct General {
    capabilities: kap_capture::Capabilities,
    /// `None` until detection ends.
    hardware: Option<Hardware>,
    microphones: Option<Vec<AudioInput>>,
    /// Kap records keys but may not see them.
    keys_denied: bool,
    shortcut: Entity<ShortcutInput>,
}

/// "NVIDIA NVENC · H.264, H.265", grouped when several backends share the work.
pub fn encoding_text(hardware: &Hardware) -> String {
    let mut groups: Vec<(Backend, Vec<&str>)> = Vec::new();
    for (backend, codec) in [
        (hardware.h264, "H.264"),
        (hardware.hevc, "H.265"),
        (hardware.av1, "AV1"),
    ] {
        let Some(backend) = backend else { continue };
        match groups.iter_mut().find(|(known, _)| *known == backend) {
            Some((_, codecs)) => codecs.push(codec),
            None => groups.push((backend, vec![codec])),
        }
    }
    if groups.is_empty() {
        return UNAVAILABLE.into();
    }
    groups
        .into_iter()
        .map(|(backend, codecs)| format!("{} · {}", backend.label(), codecs.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn decoding_text(hardware: &Hardware) -> String {
    hardware
        .decode
        .map_or(UNAVAILABLE.into(), |backend| backend.label().into())
}

const UNAVAILABLE: &str = "Not available on this device, using software";

/// On macOS the original's description already names the hardware.
fn hardware_line(text: String) -> Option<String> {
    (text == UNAVAILABLE || cfg!(not(target_os = "macos"))).then_some(text)
}

/// `~/Movies/Kaptures` instead of the full path.
fn tildify(path: &Path) -> String {
    std::env::home_dir()
        .and_then(|home| {
            let rest = path.strip_prefix(&home).ok()?;
            Some(Path::new("~").join(rest).display().to_string())
        })
        .unwrap_or_else(|| path.display().to_string())
}

impl General {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        observe_settings(cx).detach();
        let shortcut = state::settings(cx).cropper_shortcut.clone();
        let shortcut = cx.new(|cx| ShortcutInput::new(shortcut, window, cx));
        cx.subscribe(&shortcut, |_, _, ShortcutChanged(value), cx| {
            let value = value.clone();
            state::update_settings(cx, |settings| settings.cropper_shortcut = value);
        })
        .detach();
        background(
            window,
            cx,
            || kap_core::hw::detect().clone(),
            |this: &mut Self, hardware, _, cx| {
                this.hardware = Some(hardware);
                cx.notify();
            },
        )
        .detach();
        background(
            window,
            cx,
            kap_capture::audio_inputs,
            |this: &mut Self, inputs, _, cx| {
                this.microphones = Some(inputs.unwrap_or_else(|error| {
                    log::warn!("Could not list microphones: {error}");
                    Vec::new()
                }));
                cx.notify();
            },
        )
        .detach();
        // Coming back from System Settings.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.check_keys(false, window, cx);
            }
        })
        .detach();
        let mut this = Self {
            capabilities: kap_capture::capabilities(),
            hardware: None,
            microphones: None,
            keys_denied: false,
            shortcut,
        };
        this.check_keys(false, window, cx);
        this
    }

    /// Looks whether Kap may see key presses, and asks the system for it when `ask` is set.
    fn check_keys(&mut self, ask: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.capabilities.record_keys || !state::settings(cx).record_keys {
            return;
        }
        background(
            window,
            cx,
            move || {
                if ask {
                    kap_capture::request_keys_permission()
                } else {
                    kap_capture::keys_permission()
                }
            },
            move |this, permission, window, cx| {
                this.keys_denied = permission == Permission::Denied;
                if ask && this.keys_denied {
                    // The system asks only once, and its question leads to the same place.
                    Self::open_keys_settings(window, cx);
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn open_keys_settings(window: &mut Window, cx: &mut Context<Self>) {
        background(
            window,
            cx,
            kap_capture::open_keys_settings,
            |_, result, window, cx| {
                if let Err(error) = result {
                    window.push_notification(Notification::error(error.to_string()), cx);
                }
            },
        )
        .detach();
    }

    /// Leads to the system's settings while Kap can't see the keys.
    fn keys_link(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("keys-settings")
            .cursor_pointer()
            .text_color(palette(cx).kap)
            .child("Allow Kap in System Settings › Input Monitoring, then restart Kap")
            .on_click(cx.listener(|_, _, window, cx| Self::open_keys_settings(window, cx)))
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Save Kaptures here".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |_, window, cx| match answer {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        state::update_settings(cx, |settings| settings.kaptures_dir = path);
                    }
                }
                Ok(Err(error)) => window.push_notification(
                    Notification::error(format!("Could not open the folder dialog: {error}")),
                    cx,
                ),
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// What the hardware offers, shown where it isn't what the description promises.
    fn encoder_line(&self) -> Option<String> {
        hardware_line(encoding_text(self.hardware.as_ref()?))
    }

    fn decoder_line(&self) -> Option<String> {
        hardware_line(decoding_text(self.hardware.as_ref()?))
    }

    fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = state::settings(cx).kaptures_dir.clone();
        background(
            window,
            cx,
            move || std::fs::create_dir_all(&dir).map(|()| dir),
            |_, result, window, cx| match result {
                Ok(dir) => cx.reveal_path(&dir),
                Err(error) => window.push_notification(Notification::error(error.to_string()), cx),
            },
        )
        .detach();
    }

    fn microphone_select(&self, selected: Option<String>, cx: &gpui::App) -> impl IntoElement {
        let inputs = self.microphones.clone();
        let default = inputs
            .iter()
            .flatten()
            .find(|input| input.is_default)
            .map_or("System Default".to_owned(), |input| {
                format!("System Default ({})", input.name)
            });
        let label = match (&inputs, &selected) {
            (None, _) => "Looking…".to_owned(),
            (Some(inputs), None) if inputs.is_empty() => "No input devices".to_owned(),
            (Some(_), None) => default.clone(),
            (Some(inputs), Some(id)) => inputs
                .iter()
                .find(|input| input.id == *id)
                .map_or("Select Device".to_owned(), |input| input.name.clone()),
        };
        controls::select("microphone", label, false, cx).dropdown_menu(move |menu, _, _| {
            let item = |label: String, id: Option<String>| {
                PopupMenuItem::new(label)
                    .checked(id == selected)
                    .on_click(move |_, _, cx| {
                        let id = id.clone();
                        state::update_settings(cx, |settings| {
                            settings.audio_input_device_id = id;
                        });
                    })
            };
            // Also without devices, to get back from one that is unplugged.
            inputs
                .iter()
                .flatten()
                .fold(menu.item(item(default.clone(), None)), |menu, input| {
                    menu.item(item(input.name.clone(), Some(input.id.clone())))
                })
        })
    }

    fn frame_rate_select(record60fps: bool, cx: &gpui::App) -> impl IntoElement {
        let label = if record60fps { "60 FPS" } else { "30 FPS" };
        controls::select("frame-rate", label, false, cx).dropdown_menu(move |menu, _, _| {
            [("30 FPS", false), ("60 FPS", true)]
                .into_iter()
                .fold(menu, |menu, (label, value)| {
                    menu.item(
                        PopupMenuItem::new(label)
                            .checked(value == record60fps)
                            .on_click(move |_, _, cx| {
                                state::update_settings(cx, |settings| settings.record60fps = value);
                            }),
                    )
                })
        })
    }

    /// The path that opens the folder, in the accent colour.
    fn folder_link(&self, folder: &Path, cx: &mut Context<Self>) -> impl IntoElement {
        let full = folder.display().to_string();
        let link = div()
            .id("open-folder")
            .cursor_pointer()
            .text_color(palette(cx).kap)
            .child(tildify(folder))
            .on_click(cx.listener(|this, _, window, cx| this.open_folder(window, cx)));
        controls::tooltip(link, full)
    }
}

impl Render for General {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = state::settings(cx).clone();
        let colors = palette(cx);
        let help = div()
            .id("shortcuts-help")
            .ml(px(8.))
            .child(icon("help", px(16.)).text_color(colors.icon));
        let help = controls::tooltip(
            help,
            "You can paste any valid Electron accelerator string like Command+Shift+5",
        );
        let encoding = self.encoder_line();
        let decoding = self.decoder_line();
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(
                Item::new()
                    .parent()
                    .title("Show cursor")
                    .subtitle("Display the mouse cursor in your Kaptures")
                    .control(toggle("cursor", "Show cursor", settings.show_cursor, |s, on| {
                        s.show_cursor = on;
                        s.highlight_clicks &= on;
                    })),
            )
            .when(self.capabilities.highlight_clicks, |list| {
                list.child(
                    Item::new().subtitle("Highlight clicks").control(
                        toggle(
                            "clicks",
                            "Highlight clicks",
                            settings.highlight_clicks,
                            |s, on| s.highlight_clicks = on,
                        )
                        .disabled(!settings.show_cursor),
                    ),
                )
            })
            .when(self.capabilities.record_keys, |list| {
                let denied = settings.record_keys && self.keys_denied;
                list.child(
                    Item::new()
                        .title("Show key presses")
                        .subtitle("Show what you type in new Kaptures")
                        .subtitle("Hides password fields, but not passwords typed in a terminal")
                        .when(denied, |item| item.subtitle(Self::keys_link(cx)))
                        .control(
                            Switch::new("keys", "Show key presses")
                                .checked(settings.record_keys)
                                .on_change(cx.listener(|this, on: &bool, window, cx| {
                                    let on = *on;
                                    state::update_settings(cx, |s| s.record_keys = on);
                                    this.keys_denied = false;
                                    this.check_keys(true, window, cx);
                                })),
                        ),
                )
            })
            .child(
                Item::new()
                    .parent()
                    .title(div().flex().child("Keyboard shortcuts").child(help))
                    .subtitle("Toggle and customise keyboard shortcuts")
                    .control(toggle(
                        "shortcuts",
                        "Keyboard shortcuts",
                        settings.enable_shortcuts,
                        |s, on| s.enable_shortcuts = on,
                    )),
            )
            .when(settings.enable_shortcuts, |list| {
                list.child(
                    Item::new()
                        .subtitle("Toggle Kap")
                        .control(self.shortcut.clone()),
                )
            })
            .child(
                Item::new()
                    .title("Loop exports")
                    .subtitle("Infinitely loop exports when supported")
                    .control(toggle(
                        "loop",
                        "Loop exports",
                        settings.loop_exports,
                        |s, on| s.loop_exports = on,
                    )),
            )
            .child(
                Item::new()
                    .parent()
                    .title("Audio recording")
                    .subtitle("Record audio from input device")
                    .control(toggle(
                        "audio",
                        "Audio recording",
                        settings.record_audio,
                        |s, on| s.record_audio = on,
                    )),
            )
            .when(settings.record_audio, |list| {
                list.child(
                    Item::new().subtitle("Select input device").control(
                        self.microphone_select(settings.audio_input_device_id.clone(), cx),
                    ),
                )
            })
            .child(
                Item::new()
                    .title("Capture frame rate")
                    .subtitle("Increased FPS impacts performance and file size")
                    .control(Self::frame_rate_select(settings.record60fps, cx)),
            )
            .child(
                Item::new()
                    .title("Start automatically")
                    .subtitle("Launch Kap on system startup")
                    .control(toggle(
                        "login",
                        "Start automatically",
                        settings.start_at_login,
                        |s, on| s.start_at_login = on,
                    )),
            )
            .child(
                Item::new()
                    .title("Save to…")
                    .subtitle(self.folder_link(&settings.kaptures_dir, cx))
                    .control(Button::new("choose-folder", "Choose").on_click(
                        cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                    )),
            )
            .child(
                Item::new()
                    .title("Hardware video encoding")
                    .subtitle("Speed up H.264 and HEVC exports. Leave off for smaller files.")
                    .map(|item| match encoding {
                        Some(line) => item.subtitle(line),
                        None => item,
                    })
                    .control(toggle(
                        "encode",
                        "Hardware video encoding",
                        settings.hardware_encode,
                        |s, on| s.hardware_encode = on,
                    )),
            )
            .child(
                Item::new()
                    .title("Hardware video decoding")
                    .subtitle(if cfg!(target_os = "macos") {
                        "Use Apple Silicon to read video for H.264 and HEVC exports and cropping. This can reduce CPU use."
                    } else {
                        "Use the graphics card to read video for H.264 and HEVC exports and cropping. This can reduce CPU use."
                    })
                    .map(|item| match decoding {
                        Some(line) => item.subtitle(line),
                        None => item,
                    })
                    .control(toggle(
                        "decode",
                        "Hardware video decoding",
                        settings.hardware_decode,
                        |s, on| s.hardware_decode = on,
                    )),
            )
            .child(
                Item::new()
                    .parent()
                    .title("Lossy GIF compression")
                    .subtitle("Smaller file size for a minor quality degradation.")
                    .control(toggle(
                        "lossy",
                        "Lossy GIF compression",
                        settings.lossy_compression,
                        |s, on| s.lossy_compression = on,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_descriptions() {
        assert_eq!(encoding_text(&Hardware::default()), UNAVAILABLE);
        assert_eq!(decoding_text(&Hardware::default()), UNAVAILABLE);
        let mut hardware = Hardware {
            h264: Some(Backend::Nvenc),
            hevc: Some(Backend::Nvenc),
            av1: None,
            decode: Some(Backend::Vaapi),
        };
        assert_eq!(encoding_text(&hardware), "NVIDIA NVENC · H.264, H.265");
        assert_eq!(decoding_text(&hardware), "VA-API");
        hardware.av1 = Some(Backend::Vaapi);
        assert_eq!(
            encoding_text(&hardware),
            "NVIDIA NVENC · H.264, H.265; VA-API · AV1"
        );
    }
}
