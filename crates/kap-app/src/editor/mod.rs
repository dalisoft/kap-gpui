//! The editor window, one per video.

pub mod audio;
mod conversion;
pub mod dimensions;
mod flags;
mod keys;
mod options;
mod player;
mod resize;
mod share;
mod timeline;
mod view;
pub mod widgets;

pub use view::{discard_all, is_asking};

use crate::ui::{
    frame::Source,
    window::{self, Options},
};
use gpui::{App, Global, SharedString, Size, prelude::*, px, size};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

const WIDTH: f32 = 900.;
/// 16:9 whatever the video's shape, as in Kap 3.
const HEIGHT: f32 = WIDTH * 9. / 16. + options::HEIGHT;
/// Has to fit the conversion view too, so it is less than the options bar needs.
const MIN_WIDTH: f32 = 360.;
const MIN_HEIGHT: f32 = 392.;

/// Window content size inside the given screen area.
fn content_size(screen: Size<gpui::Pixels>) -> Size<gpui::Pixels> {
    size(
        px(WIDTH.min(f32::from(screen.width)).max(MIN_WIDTH)),
        px(HEIGHT.round().min(f32::from(screen.height)).max(MIN_HEIGHT)),
    )
}

/// Files recorded since Kap started. As in Kap 3, closing their editor asks first, also after it was
/// opened again from the history.
#[derive(Default)]
struct NewRecordings(HashSet<PathBuf>);

impl Global for NewRecordings {}

fn is_new_recording(file: &Path, cx: &App) -> bool {
    cx.try_global::<NewRecordings>()
        .is_some_and(|new| new.0.contains(file))
}

/// Opens an editor for a recording that was just made.
pub fn open_recording(file: PathBuf, name: Option<String>, cx: &mut App) {
    // The editor knows its file by this path.
    let file = file.canonicalize().unwrap_or(file);
    cx.default_global::<NewRecordings>().0.insert(file.clone());
    open(file, name, cx);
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
                let captions = kap_core::keys::captions(&kap_core::keys::load(&file));
                Ok((info, Source::new(file.clone(), hardware), captions))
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
                Ok((info, source, captions)) => {
                    let screen = cx
                        .primary_display()
                        .map_or(size(px(1440.), px(900.)), |display| display.bounds().size);
                    let content = content_size(screen);
                    let options = options(content, size(px(MIN_WIDTH), px(MIN_HEIGHT)), true);
                    window::open_or_focus(key, options, cx, move |window, cx| {
                        cx.new(|cx| {
                            view::Editor::new(file, title, info, source, captions, window, cx)
                        })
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
