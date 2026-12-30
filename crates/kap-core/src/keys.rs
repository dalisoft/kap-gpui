//! Key presses shown on top of a video.
//!
//! They are kept in a file next to the recording instead of its picture, so the editor can move
//! or hide them. Exports draw them with the pictures that the editor shows.

use crate::{Result, settings::write_json};
use resvg::{tiny_skia, usvg};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, hash_map::Entry},
    ffi::OsString,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

/// Presses further apart than this don't share a caption.
const PAUSE: f64 = 1.0;
/// How long a caption stays after its last key.
const HOLD: f64 = 1.5;
/// Typed text continues in a new caption after this many characters.
const LINE: usize = 32;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyPress {
    /// Seconds in the video.
    pub time: f64,
    /// `a`, `⌘⇧S` or `Return`.
    pub label: String,
    /// A character of a text rather than a shortcut or a special key.
    pub typed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Caption {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// What to draw on a video, and where.
#[derive(Clone, Debug, PartialEq)]
pub struct Overlay {
    /// In order and without overlaps.
    pub captions: Arc<Vec<Caption>>,
    /// Size of the video that they are drawn on.
    pub frame: (u32, u32),
    /// The middle of a caption as fractions of the frame.
    pub center: (f64, f64),
}

/// Where the key presses of a recording are.
pub fn file_for(recording: &Path) -> PathBuf {
    recording.with_extension("keys.json")
}

/// Only the user can read the file.
pub fn save(recording: &Path, presses: &[KeyPress]) -> Result<()> {
    write_json(&file_for(recording), &presses)
}

/// Empty for videos without recorded keys.
pub fn load(recording: &Path) -> Vec<KeyPress> {
    let file = file_for(recording);
    let Ok(json) = fs::read(&file) else {
        return Vec::new();
    };
    serde_json::from_slice(&json).unwrap_or_else(|error| {
        log::warn!("Ignoring {}: {error}", file.display());
        Vec::new()
    })
}

/// Joins typed characters into words and counts repeated shortcuts. Every change is a caption of
/// its own.
pub fn captions(presses: &[KeyPress]) -> Vec<Caption> {
    let mut captions: Vec<Caption> = Vec::new();
    // The press that began the last caption, and how many it has.
    let mut first: Option<(&KeyPress, usize)> = None;
    for press in presses {
        let previous = captions
            .last_mut()
            .filter(|last| press.time - last.start <= PAUSE);
        let (text, start) = match (previous, first) {
            (Some(last), Some((begin, count))) if begin.typed && press.typed && count < LINE => {
                (last.text.clone() + &press.label, Some((begin, count + 1)))
            }
            (Some(_), Some((begin, count)))
                if !begin.typed && !press.typed && begin.label == press.label =>
            {
                let count = count + 1;
                (format!("{} ×{count}", press.label), Some((begin, count)))
            }
            _ => (press.label.clone(), Some((press, 1))),
        };
        first = start;
        if let Some(last) = captions.last_mut() {
            last.end = last.end.min(press.time);
        }
        captions.push(Caption {
            start: press.time,
            end: press.time + HOLD,
            text,
        });
    }
    captions.retain(|caption| caption.end > caption.start);
    captions
}

/// The caption at a time of the video.
pub fn caption_at(captions: &[Caption], time: f64) -> Option<&Caption> {
    let next = captions.partition_point(|caption| caption.start <= time);
    captions[..next].last().filter(|caption| time < caption.end)
}

/// Pixels with premultiplied alpha.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The font of each system first. It also has the symbols of macOS's keys.
const FONTS: &str =
    "'System Font', 'Segoe UI', 'Noto Sans', 'DejaVu Sans', 'Liberation Sans', sans-serif";

fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        Arc::new(fonts)
    });
    FONTS.clone()
}

fn svg(width: f32, height: f32, content: &str) -> Option<usvg::Tree> {
    let options = usvg::Options {
        fontdb: fonts(),
        ..Default::default()
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{content}</svg>"#
    );
    usvg::Tree::from_str(&svg, &options)
        .inspect_err(|error| log::warn!("Could not draw keys: {error}"))
        .ok()
}

fn escape(text: &str) -> String {
    let mut escaped = String::new();
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            // Some characters aren't allowed in XML at all.
            character if character.is_control() => {}
            '\u{fffe}' | '\u{ffff}' => {}
            character => escaped.push(character),
        }
    }
    escaped
}

/// A caption that is measured but not drawn.
struct Layout {
    svg: String,
    width: f32,
    height: f32,
}

impl Layout {
    /// `None` if there is nothing to see.
    fn new(text: &str, frame: (u32, u32)) -> Option<Self> {
        // A space alone has no shape.
        let text = if text.trim().is_empty() {
            "Space"
        } else {
            text
        };
        let text = escape(text);
        let element = |x: f32, y: f32, size: f32| {
            format!(
                r##"<text x="{x}" y="{y}" font-size="{size}" font-weight="500" fill="#fff" xml:space="preserve" font-family="{FONTS}">{text}</text>"##
            )
        };
        let shorter = frame.0.min(frame.1) as f32;
        let size = (shorter / 24.0).max(14.0);
        // Measured with the shape of the letters, which knows about fallback fonts.
        let measured = svg(1.0, 1.0, &element(0.0, 0.0, size))?;
        let bounds = measured.root().bounding_box();
        if bounds.width() <= 0.0 {
            return None;
        }
        // Long texts become smaller instead of leaving the video.
        let limit = frame.0 as f32 * 0.9;
        let shrink = (limit / (bounds.width() + 1.4 * size)).min(1.0);
        let size = size * shrink;
        let height = (1.8 * size).ceil();
        let width = (bounds.width() * shrink + 1.4 * size).ceil().max(height);
        let x = (width - bounds.width() * shrink) / 2.0 - bounds.left() * shrink;
        // The middle between the baseline and the top of capital letters.
        let y = height / 2.0 + 0.36 * size;
        let radius = 0.4 * size;
        let svg = format!(
            r##"<rect width="{width}" height="{height}" rx="{radius}" fill="#000" fill-opacity="0.75"/>{}"##,
            element(x, y, size)
        );
        Some(Self { svg, width, height })
    }

    fn size(&self) -> (f64, f64) {
        (f64::from(self.width), f64::from(self.height))
    }

    fn draw(&self, pixels: &mut tiny_skia::Pixmap, transform: tiny_skia::Transform) -> Option<()> {
        let tree = svg(self.width, self.height, &self.svg)?;
        resvg::render(&tree, transform, &mut pixels.as_mut());
        Some(())
    }
}

/// Draws a caption for a video of this size, with `scale` pixels for each of the video's. `None` if
/// there is nothing to see. The first call looks for the system's fonts, so make it in the
/// background.
pub fn draw(text: &str, frame: (u32, u32), scale: f32) -> Option<Picture> {
    let layout = Layout::new(text, frame)?;
    let pixels = |length: f32| (length * scale).ceil() as u32;
    let mut pixels = tiny_skia::Pixmap::new(pixels(layout.width), pixels(layout.height))?;
    layout.draw(&mut pixels, tiny_skia::Transform::from_scale(scale, scale))?;
    Some(Picture {
        width: pixels.width(),
        height: pixels.height(),
        rgba: pixels.take(),
    })
}

/// Where a caption of this size begins. It never leaves the frame.
pub fn place(size: (f64, f64), frame: (f64, f64), center: (f64, f64)) -> (f64, f64) {
    let axis = |size: f64, frame: f64, center: f64| {
        (frame * center - size / 2.0).clamp(0.0, (frame - size).max(0.0))
    };
    (
        axis(size.0, frame.0, center.0),
        axis(size.1, frame.1, center.1),
    )
}

/// The captions as a second video for FFmpeg.
pub(crate) struct Track {
    dir: tempfile::TempDir,
    pub left: u32,
    top: u32,
}

const LIST: &str = "keys.txt";

impl Track {
    /// Draws the captions between `start` and `end`. `origin` is the video's time at which
    /// FFmpeg's begins. `None` if nothing is shown then.
    pub fn new(overlay: &Overlay, start: f64, end: f64, origin: f64) -> Result<Option<Self>> {
        let frame = (f64::from(overlay.frame.0), f64::from(overlay.frame.1));
        let mut layouts = HashMap::new();
        for caption in overlay.captions.iter() {
            if caption.end > start
                && caption.start < end
                && !layouts.contains_key(caption.text.as_str())
                && let Some(layout) = Layout::new(&caption.text, overlay.frame)
            {
                let at = place(layout.size(), frame, overlay.center);
                layouts.insert(caption.text.as_str(), (layout, at));
            }
        }
        if layouts.is_empty() {
            return Ok(None);
        }
        // Every picture covers the same area, because FFmpeg starts its filters again for another
        // size.
        let area = layouts.values().fold(
            (f64::MAX, f64::MAX, 0.0_f64, 0.0_f64),
            |(left, top, right, bottom), (layout, at)| {
                let size = layout.size();
                (
                    left.min(at.0.floor()),
                    top.min(at.1.floor()),
                    right.max((at.0 + size.0).ceil()),
                    bottom.max((at.1 + size.1).ceil()),
                )
            },
        );
        let (left, top, right, bottom) = area;
        let picture = |layout: Option<&(Layout, (f64, f64))>| {
            let mut pixels = tiny_skia::Pixmap::new((right - left) as u32, (bottom - top) as u32)
                .ok_or_else(|| crate::Error::other("the video has no size"))?;
            if let Some((layout, at)) = layout {
                let (x, y) = ((at.0 - left).round(), (at.1 - top).round());
                let transform = tiny_skia::Transform::from_translate(x as f32, y as f32);
                layout.draw(&mut pixels, transform);
            }
            pixels
                .encode_png()
                .map_err(|error| crate::Error::other(format!("could not draw keys: {error}")))
        };
        let dir = tempfile::Builder::new().prefix("kap-keys-").tempdir()?;
        fs::write(dir.path().join("none.png"), picture(None)?)?;
        let mut list = "ffconcat version 1.0\n".to_owned();
        let mut show = |name: &str, seconds: f64| {
            // Otherwise times are rounded to 1/25 s.
            let _ = write!(
                list,
                "file {name}\noption framerate 1000\nduration {seconds:.3}\n"
            );
        };
        // FFmpeg would show the video's last frame for as long as pictures come, so none may begin
        // after it.
        let last = end - origin - 0.1;
        let mut now = 0.0;
        let mut drawn = HashMap::new();
        for caption in overlay.captions.iter() {
            let Some(layout) = layouts.get(caption.text.as_str()) else {
                continue;
            };
            let from = (caption.start - origin).max(now);
            let to = caption.end - origin;
            // Shorter than the list can tell.
            if to - from < 0.001 || from > last {
                continue;
            }
            if from - now >= 0.001 {
                show("none.png", from - now);
            }
            // Texts repeat, above all shortcuts.
            let count = drawn.len();
            let name = match drawn.entry(caption.text.as_str()) {
                Entry::Occupied(name) => name.into_mut(),
                Entry::Vacant(place) => {
                    let name = format!("{count}.png");
                    fs::write(dir.path().join(&name), picture(Some(layout))?)?;
                    place.insert(name)
                }
            };
            show(name, to - from);
            now = to;
        }
        // The last picture stays until the end.
        if now <= last {
            show("none.png", 0.1);
        }
        fs::write(dir.path().join(LIST), list)?;
        Ok(Some(Self {
            dir,
            left: left as u32,
            top: top as u32,
        }))
    }

    /// Adds the captions to the arguments of an export, before all of its other filters.
    pub fn add_to(&self, mut args: Vec<OsString>) -> Vec<OsString> {
        let inputs: Vec<_> = (0..args.len()).filter(|&at| args[at] == "-i").collect();
        let (Some(&last), count) = (inputs.last(), inputs.len()) else {
            return args;
        };
        let draw = format!("[0:v][{count}:v]overlay={}:{}", self.left, self.top);
        let filter = args
            .iter()
            .position(|arg| arg == "-vf" || arg == "-filter_complex");
        if let Some(at) = filter {
            let rest = args[at + 1].to_string_lossy();
            let rest = rest.strip_prefix("[0:v]").unwrap_or(&rest);
            let all = format!("{draw}[keys];[keys]{rest}");
            args[at] = "-filter_complex".into();
            args[at + 1] = all.into();
        } else {
            let output = args.len() - 1;
            args.splice(output..output, ["-filter_complex".into(), draw.into()]);
        }
        let list = self.dir.path().join(LIST);
        let input = ["-f", "concat", "-safe", "0", "-i"].map(OsString::from);
        args.splice(last + 2..last + 2, input.into_iter().chain([list.into()]));
        args
    }
}

#[cfg(test)]
mod tests;
