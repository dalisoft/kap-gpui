//! The General tab.

use crate::{
    state,
    ui::{
        shortcut_input::{ShortcutChanged, ShortcutInput},
        window::{background, observe_settings},
    },
};
use gpui::{Context, Entity, PathPromptOptions, Render, SharedString, Window, div, prelude::*};
use gpui_component::{
    ActiveTheme, Disableable, Sizable, WindowExt,
    button::Button,
    h_flex,
    menu::{DropdownMenu, PopupMenuItem},
    notification::Notification,
    switch::Switch,
    v_flex,
};
use kap_capture::AudioInput;
use kap_core::{
    hw::{Backend, Hardware},
    settings::Settings,
};
use std::path::Path;

pub struct General {
    capabilities: kap_capture::Capabilities,
    /// `None` until detection ends.
    hardware: Option<Hardware>,
    microphones: Option<Vec<AudioInput>>,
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

/// `~/Movies/Kaptures` instead of the full path.
fn tildify(path: &Path) -> String {
    std::env::home_dir()
        .and_then(|home| {
            let rest = path.strip_prefix(&home).ok()?;
            Some(Path::new("~").join(rest).display().to_string())
        })
        .unwrap_or_else(|| path.display().to_string())
}

pub fn row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &gpui::App,
) -> gpui::Div {
    h_flex()
        .w_full()
        .px_4()
        .py_2p5()
        .gap_4()
        .justify_between()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().child(title.into()))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(description.into()),
                ),
        )
        .child(control)
}

fn toggle(
    id: &'static str,
    label: &'static str,
    checked: bool,
    set: fn(&mut Settings, bool),
) -> Switch {
    Switch::new(id)
        .checked(checked)
        .accessibility_label(label)
        .on_change(move |on, _, cx| {
            let on = *on;
            state::update_settings(cx, |settings| set(settings, on));
        })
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
        Self {
            capabilities: kap_capture::capabilities(),
            hardware: None,
            microphones: None,
            shortcut,
        }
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

    fn microphone_menu(&self, selected: Option<String>) -> impl IntoElement + use<> {
        let inputs = self.microphones.clone();
        let label = match (&inputs, &selected) {
            (None, _) => "Looking…".to_owned(),
            (Some(_), None) => "System default".to_owned(),
            (Some(inputs), Some(id)) => inputs
                .iter()
                .find(|input| input.id == *id)
                .map_or("Not connected".to_owned(), |input| input.name.clone()),
        };
        Button::new("microphone")
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(inputs.is_none())
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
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
                inputs.iter().flatten().fold(
                    menu.item(item("System default".into(), None)),
                    |menu, input| {
                        let name = if input.is_default {
                            format!("{} (default)", input.name)
                        } else {
                            input.name.clone()
                        };
                        menu.item(item(name, Some(input.id.clone())))
                    },
                )
            })
    }
}

impl Render for General {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = state::settings(cx).clone();
        let checking = || "Checking this device…".to_owned();
        let encoding = self.hardware.as_ref().map_or_else(checking, encoding_text);
        let decoding = self.hardware.as_ref().map_or_else(checking, decoding_text);
        let folder = tildify(&settings.kaptures_dir);
        v_flex()
            .w_full()
            .child(row(
                "Save to",
                folder,
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("open-folder").small().label("Open").on_click(
                            cx.listener(|this, _, window, cx| this.open_folder(window, cx)),
                        ),
                    )
                    .child(
                        Button::new("choose-folder")
                            .small()
                            .label("Choose…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            ),
                    ),
                cx,
            ))
            .child(row(
                "Show cursor",
                "Display the mouse cursor in your Kaptures",
                toggle("cursor", "Show cursor", settings.show_cursor, |s, on| {
                    s.show_cursor = on;
                    s.highlight_clicks &= on;
                }),
                cx,
            ))
            .when(self.capabilities.highlight_clicks, |list| {
                list.child(row(
                    "Highlight clicks",
                    "Mark where you click",
                    toggle(
                        "clicks",
                        "Highlight clicks",
                        settings.highlight_clicks,
                        |s, on| s.highlight_clicks = on,
                    )
                    .disabled(!settings.show_cursor),
                    cx,
                ))
            })
            .child(row(
                "Record at 60 FPS",
                "Smoother, but larger files and more work for this device",
                toggle(
                    "60fps",
                    "Record at 60 FPS",
                    settings.record60fps,
                    |s, on| s.record60fps = on,
                ),
                cx,
            ))
            .child(row(
                "Record microphone",
                "Record audio from an input device",
                toggle(
                    "audio",
                    "Record microphone",
                    settings.record_audio,
                    |s, on| s.record_audio = on,
                ),
                cx,
            ))
            .when(settings.record_audio, |list| {
                list.child(row(
                    "Microphone",
                    "Input device to record",
                    self.microphone_menu(settings.audio_input_device_id.clone()),
                    cx,
                ))
            })
            .child(row(
                "Keyboard shortcuts",
                "Use shortcuts from any application",
                toggle(
                    "shortcuts",
                    "Keyboard shortcuts",
                    settings.enable_shortcuts,
                    |s, on| s.enable_shortcuts = on,
                ),
                cx,
            ))
            .when(settings.enable_shortcuts, |list| {
                list.child(row(
                    "Trigger Kap",
                    "Click the field, then press the keys",
                    self.shortcut.clone(),
                    cx,
                ))
            })
            .child(row(
                "Loop exports",
                "Repeat GIF and APNG exports forever",
                toggle("loop", "Loop exports", settings.loop_exports, |s, on| {
                    s.loop_exports = on
                }),
                cx,
            ))
            .child(row(
                "Lossy GIF compression",
                "Smaller GIFs with slightly lower quality",
                toggle(
                    "lossy",
                    "Lossy GIF compression",
                    settings.lossy_compression,
                    |s, on| s.lossy_compression = on,
                ),
                cx,
            ))
            .child(row(
                "Hardware video encoding",
                encoding,
                toggle(
                    "encode",
                    "Hardware video encoding",
                    settings.hardware_encode,
                    |s, on| s.hardware_encode = on,
                ),
                cx,
            ))
            .child(row(
                "Hardware video decoding",
                decoding,
                toggle(
                    "decode",
                    "Hardware video decoding",
                    settings.hardware_decode,
                    |s, on| s.hardware_decode = on,
                ),
                cx,
            ))
            .child(
                div()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Hardware is faster. Software encoding makes smaller files."),
            )
            .child(row(
                "Start at login",
                "Launch Kap when you sign in",
                toggle(
                    "login",
                    "Start at login",
                    settings.start_at_login,
                    |settings, on| settings.start_at_login = on,
                ),
                cx,
            ))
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
