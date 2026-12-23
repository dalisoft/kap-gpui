//! The editor window, one per video.

pub mod audio;
pub mod dimensions;
mod options;
mod player;
mod share;
mod timeline;
mod view;
pub mod widgets;

use crate::ui::{
    frame::Source,
    window::{self, Options},
};
use dimensions::Dimensions;
use gpui::{App, SharedString, Size, prelude::*, px, size};
use std::path::PathBuf;

/// Room the options bar needs.
const MIN_WIDTH: f32 = 760.;
const WIDTH: f32 = 900.;
const MAX_VIDEO_HEIGHT: f32 = 640.;

/// Window content size for a video, inside the given screen area.
fn content_size(video: Dimensions, screen: Size<gpui::Pixels>) -> Size<gpui::Pixels> {
    let chrome = options::HEIGHT
        + if cfg!(target_os = "macos") {
            f32::from(window::TITLE_HEIGHT)
        } else {
            0.
        };
    let ratio = video.ratio() as f32;
    let max_width = (f32::from(screen.width) * 0.9).clamp(MIN_WIDTH, WIDTH.max(MIN_WIDTH));
    let max_height = (f32::from(screen.height) * 0.8 - chrome).clamp(280., MAX_VIDEO_HEIGHT);
    let height = (max_width / ratio).min(max_height);
    let width = (height * ratio).clamp(MIN_WIDTH, max_width);
    size(px(width.round()), px((height + chrome).round()))
}

/// Opens an editor for a video. `name` is the recording's display name.
pub fn open(file: PathBuf, name: Option<String>, cx: &mut App) {
    let title: SharedString = name
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            file.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "Kapture".into())
        .into();
    let hardware = crate::state::settings(cx).hardware_decode;
    let work = cx.background_spawn(async move {
        // One key per file, however it was named.
        let file = file.canonicalize().unwrap_or(file);
        let video = kap_core::ffmpeg::probe(&file).and_then(|info| {
            if info.width == 0 || info.height == 0 {
                Err(kap_core::Error::other("The file has no video"))
            } else {
                Ok((info, Source::new(file.clone(), hardware)))
            }
        });
        (file, video)
    });
    cx.spawn(async move |cx| {
        let (file, video) = work.await;
        cx.update(|cx| {
            let key: SharedString = format!("editor:{}", file.display()).into();
            let options = |size, min_size, resizable| Options {
                title: title.clone(),
                size,
                min_size,
                resizable,
            };
            match video {
                Ok((info, source)) => {
                    let screen = cx
                        .primary_display()
                        .map_or(size(px(1440.), px(900.)), |display| display.bounds().size);
                    let content = content_size(
                        Dimensions {
                            width: info.width,
                            height: info.height,
                        },
                        screen,
                    );
                    let options = options(content, size(px(MIN_WIDTH), px(360.)), true);
                    window::open_or_focus(key, options, cx, move |window, cx| {
                        cx.new(|cx| view::Editor::new(file, title, info, source, window, cx))
                    });
                }
                Err(error) => {
                    log::error!("Could not open {}: {error}", file.display());
                    let content = size(px(460.), px(240.));
                    window::open_or_focus(
                        key,
                        options(content, content, false),
                        cx,
                        move |_, cx| {
                            cx.new(|cx| view::Failed {
                                message: error.to_string().into(),
                                file: file.display().to_string().into(),
                                focus: cx.focus_handle(),
                            })
                        },
                    );
                }
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests;
