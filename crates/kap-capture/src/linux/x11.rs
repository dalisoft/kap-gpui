//! X11: discovery through RandR and EWMH, recording with ffmpeg's x11grab.

use crate::{
    CaptureOptions, Display, Recording, WindowInfo,
    child::{self, CaptureChild, Region, SegmentedRecording, Source, Spec},
};
use kap_core::{Error, Rect, Result};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};
use x11rb::{
    connection::Connection,
    cookie::Cookie,
    protocol::{
        randr::ConnectionExt as _,
        xproto::{
            Atom, AtomEnum, ConnectionExt as _, GetGeometryReply, GetPropertyReply,
            GetWindowAttributesReply, MapState, TranslateCoordinatesReply, Window,
        },
    },
    rust_connection::{ConnectionError, ReplyError, RustConnection},
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST_STACKING,
        _NET_CLIENT_LIST,
        _NET_FRAME_EXTENTS,
        _GTK_FRAME_EXTENTS,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DESKTOP,
        _NET_WM_WINDOW_TYPE_DOCK,
        UTF8_STRING,
    }
}

struct Monitor {
    /// The atom of its name, which lives as long as the X server.
    id: u64,
    name: String,
    area: Region,
    is_primary: bool,
    millimeters: (u32, u32),
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::other(format!("the X server request failed: {error}"))
}

fn connect() -> Result<(RustConnection, Window)> {
    let (connection, screen) = x11rb::connect(None)
        .map_err(|error| Error::other(format!("could not connect to the X server: {error}")))?;
    let root = connection.setup().roots[screen].root;
    Ok((connection, root))
}

fn monitors(connection: &RustConnection, root: Window) -> Result<Vec<Monitor>> {
    let query = || -> std::result::Result<Vec<Monitor>, ReplyError> {
        let version = connection.randr_query_version(1, 5)?.reply()?;
        if (version.major_version, version.minor_version) < (1, 5) {
            return Ok(Vec::new());
        }
        let reply = connection.randr_get_monitors(root, true)?.reply()?;
        reply
            .monitors
            .iter()
            .map(|monitor| {
                let name = connection.get_atom_name(monitor.name)?.reply()?.name;
                Ok(Monitor {
                    id: u64::from(monitor.name),
                    name: String::from_utf8_lossy(&name).into_owned(),
                    area: Region {
                        x: i32::from(monitor.x),
                        y: i32::from(monitor.y),
                        width: u32::from(monitor.width),
                        height: u32::from(monitor.height),
                    },
                    is_primary: monitor.primary,
                    millimeters: (monitor.width_in_millimeters, monitor.height_in_millimeters),
                })
            })
            .collect()
    };
    let mut monitors = query().unwrap_or_else(|error| {
        log::warn!("RandR monitors are unavailable: {error}");
        Vec::new()
    });
    if monitors.is_empty() {
        // Some remote X servers lack RandR 1.5. The whole screen is one display there.
        let geometry = connection
            .get_geometry(root)
            .map_err(failed)?
            .reply()
            .map_err(failed)?;
        monitors.push(Monitor {
            id: 0,
            name: "Screen".into(),
            area: Region {
                x: 0,
                y: 0,
                width: u32::from(geometry.width),
                height: u32::from(geometry.height),
            },
            is_primary: true,
            millimeters: (0, 0),
        });
    }
    if !monitors.iter().any(|monitor| monitor.is_primary) {
        monitors[0].is_primary = true;
    }
    Ok(monitors)
}

/// GPUI's rules, because crops arrive in GPUI's logical units: one factor for the whole screen
/// from `GPUI_X11_SCALE_FACTOR`, `Xft.dpi` or the physical size of the primary monitor.
fn scale_factor(connection: &RustConnection, monitors: &[Monitor]) -> f64 {
    let is_valid = |scale: &f64| scale.is_normal() && *scale > 0.0;
    let from_env = std::env::var("GPUI_X11_SCALE_FACTOR").unwrap_or_default();
    if let Some(scale) = from_env.parse().ok().filter(is_valid) {
        return scale;
    }
    if !from_env.eq_ignore_ascii_case("randr")
        && let Ok(resources) = x11rb::resource_manager::new_from_default(connection)
        && let Ok(Some(dpi)) = resources.get_value::<f64>("Xft.dpi", "Xft.dpi")
        && is_valid(&dpi)
    {
        return dpi / 96.0;
    }
    let measured = |monitor: &&Monitor| monitor.millimeters.0 > 0 && monitor.millimeters.1 > 0;
    monitors
        .iter()
        .filter(measured)
        .find(|monitor| monitor.is_primary)
        .or_else(|| monitors.iter().find(measured))
        .map_or(1.0, |monitor| {
            scale_from_size(
                (monitor.area.width, monitor.area.height),
                monitor.millimeters,
            )
        })
}

/// Pixel density relative to 96 DPI in steps of 1/12, so 1.25, 1.5 and so on come out exact.
fn scale_from_size(pixels: (u32, u32), millimeters: (u32, u32)) -> f64 {
    let area = |(width, height): (u32, u32)| f64::from(width) * f64::from(height);
    let per_millimeter = (area(pixels) / area(millimeters)).sqrt();
    let scale = (per_millimeter * 12.0 * 25.4 / 96.0).round() / 12.0;
    if (1.0..=20.0).contains(&scale) {
        scale
    } else {
        1.0
    }
}

fn logical(area: Region, scale: f64) -> Rect {
    Rect {
        x: f64::from(area.x) / scale,
        y: f64::from(area.y) / scale,
        width: f64::from(area.width) / scale,
        height: f64::from(area.height) / scale,
    }
}

pub fn displays() -> Result<Vec<Display>> {
    let (connection, root) = connect()?;
    let monitors = monitors(&connection, root)?;
    let scale = scale_factor(&connection, &monitors);
    Ok(monitors
        .into_iter()
        .map(|monitor| Display {
            id: monitor.id,
            name: monitor.name,
            bounds: logical(monitor.area, scale),
            scale,
            is_primary: monitor.is_primary,
        })
        .collect())
}

pub fn windows() -> Result<Vec<WindowInfo>> {
    let (connection, root) = connect()?;
    let atoms = Atoms::new(&connection)
        .map_err(failed)?
        .reply()
        .map_err(failed)?;
    let scale = scale_factor(&connection, &monitors(&connection, root)?);
    let properties = Properties {
        connection: &connection,
        atoms: &atoms,
    };
    let mut windows = properties
        .numbers(root, atoms._NET_CLIENT_LIST_STACKING, AtomEnum::WINDOW)
        .map_err(failed)?;
    if windows.is_empty() {
        windows = properties
            .numbers(root, atoms._NET_CLIENT_LIST, AtomEnum::WINDOW)
            .map_err(failed)?;
    }
    // Everything is asked before the first answer is read, so it takes one round trip to the
    // server instead of ten for each window. The list is bottom to top.
    let questions: Vec<_> = windows
        .into_iter()
        .rev()
        .map(|window| Ok((window, properties.ask(window, root)?)))
        .collect::<std::result::Result<_, ConnectionError>>()
        .map_err(failed)?;
    Ok(questions
        .into_iter()
        .filter_map(|(window, questions)| {
            // A window may close while we ask about it.
            questions.describe(window, &atoms, scale).unwrap_or(None)
        })
        .collect())
}

struct Properties<'a> {
    connection: &'a RustConnection,
    atoms: &'a Atoms,
}

impl Properties<'_> {
    fn property(
        &self,
        window: Window,
        property: Atom,
        kind: impl Into<Atom>,
    ) -> std::result::Result<Answer<'_, GetPropertyReply>, ConnectionError> {
        self.connection
            .get_property(false, window, property, kind, 0, 4096)
    }

    fn numbers(
        &self,
        window: Window,
        property: Atom,
        kind: AtomEnum,
    ) -> std::result::Result<Vec<u32>, ReplyError> {
        numbers(self.property(window, property, kind)?)
    }

    fn ask(
        &self,
        window: Window,
        root: Window,
    ) -> std::result::Result<Questions<'_>, ConnectionError> {
        let atoms = self.atoms;
        let connection = self.connection;
        Ok(Questions {
            pid: self.property(window, atoms._NET_WM_PID, AtomEnum::CARDINAL)?,
            attributes: connection.get_window_attributes(window)?,
            states: self.property(window, atoms._NET_WM_STATE, AtomEnum::ATOM)?,
            types: self.property(window, atoms._NET_WM_WINDOW_TYPE, AtomEnum::ATOM)?,
            title: self.property(window, atoms._NET_WM_NAME, atoms.UTF8_STRING)?,
            old_title: self.property(window, AtomEnum::WM_NAME.into(), AtomEnum::ANY)?,
            class: self.property(window, AtomEnum::WM_CLASS.into(), AtomEnum::STRING)?,
            geometry: connection.get_geometry(window)?,
            origin: connection.translate_coordinates(window, root, 0, 0)?,
            frame: self.property(window, atoms._NET_FRAME_EXTENTS, AtomEnum::CARDINAL)?,
            shadow: self.property(window, atoms._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL)?,
        })
    }
}

type Answer<'a, Reply> = Cookie<'a, RustConnection, Reply>;

fn numbers(answer: Answer<GetPropertyReply>) -> std::result::Result<Vec<u32>, ReplyError> {
    let reply = answer.reply()?;
    Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
}

/// Requests about one window whose answers are on their way.
struct Questions<'a> {
    pid: Answer<'a, GetPropertyReply>,
    attributes: Answer<'a, GetWindowAttributesReply>,
    states: Answer<'a, GetPropertyReply>,
    types: Answer<'a, GetPropertyReply>,
    title: Answer<'a, GetPropertyReply>,
    old_title: Answer<'a, GetPropertyReply>,
    class: Answer<'a, GetPropertyReply>,
    geometry: Answer<'a, GetGeometryReply>,
    origin: Answer<'a, TranslateCoordinatesReply>,
    frame: Answer<'a, GetPropertyReply>,
    shadow: Answer<'a, GetPropertyReply>,
}

impl Questions<'_> {
    fn describe(
        self,
        window: Window,
        atoms: &Atoms,
        scale: f64,
    ) -> std::result::Result<Option<WindowInfo>, ReplyError> {
        if numbers(self.pid)?.first() == Some(&std::process::id()) {
            return Ok(None);
        }
        let states = numbers(self.states)?;
        let types = numbers(self.types)?;
        if self.attributes.reply()?.map_state != MapState::VIEWABLE
            || states.contains(&atoms._NET_WM_STATE_HIDDEN)
            || types.contains(&atoms._NET_WM_WINDOW_TYPE_DESKTOP)
            || types.contains(&atoms._NET_WM_WINDOW_TYPE_DOCK)
        {
            return Ok(None);
        }

        let mut title = self.title.reply()?.value;
        if title.is_empty() {
            title = self.old_title.reply()?.value;
        }
        let class = self.class.reply()?.value;

        let geometry = self.geometry.reply()?;
        let origin = self.origin.reply()?;
        let content = Region {
            x: i32::from(origin.dst_x),
            y: i32::from(origin.dst_y),
            width: u32::from(geometry.width),
            height: u32::from(geometry.height),
        };
        let frame = numbers(self.frame)?;
        let shadow = numbers(self.shadow)?;
        Ok(Some(WindowInfo {
            id: u64::from(window),
            app_name: app_name(&class),
            title: String::from_utf8_lossy(&title).into_owned(),
            bounds: logical(visible_area(content, &frame, &shadow), scale),
        }))
    }
}

/// Adds the title bar and borders drawn by the window manager, and removes the shadow that
/// applications with their own title bar draw inside the window. Both are left, right, top,
/// bottom.
fn visible_area(content: Region, frame: &[u32], shadow: &[u32]) -> Region {
    let side = |extents: &[u32], index: usize| {
        i32::try_from(extents.get(index).copied().unwrap_or(0)).unwrap_or(0)
    };
    let grow = |index| side(frame, index) - side(shadow, index);
    let size = |size: u32, before, after| {
        u32::try_from(size as i32 + grow(before) + grow(after)).unwrap_or(0)
    };
    Region {
        x: content.x - grow(0),
        y: content.y - grow(2),
        width: size(content.width, 0, 1),
        height: size(content.height, 2, 3),
    }
}

/// `WM_CLASS` holds the instance and the class name, each ending with a zero byte.
fn app_name(class: &[u8]) -> String {
    let mut names = class
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty());
    let instance = names.next().unwrap_or_default();
    String::from_utf8_lossy(names.next().unwrap_or(instance)).into_owned()
}

struct X11Source {
    ffmpeg: PathBuf,
    /// `$DISPLAY`, as ffmpeg takes it.
    server: String,
    region: Region,
    options: CaptureOptions,
}

impl Source for X11Source {
    fn start_segment(&mut self, output: &Path) -> Result<CaptureChild> {
        CaptureChild::start(Spec::ffmpeg(
            &self.ffmpeg,
            x11grab_args(&self.server, self.region, &self.options, output),
        ))
    }
}

pub fn start(options: CaptureOptions, ffmpeg: &Path) -> Result<Box<dyn Recording>> {
    let (connection, root) = connect()?;
    let monitors = monitors(&connection, root)?;
    let scale = scale_factor(&connection, &monitors);
    let monitor = monitors
        .iter()
        .find(|monitor| monitor.id == options.display_id)
        .ok_or_else(|| Error::other("the selected display is no longer connected"))?;
    let output = options.output.clone();
    let source = X11Source {
        ffmpeg: ffmpeg.to_owned(),
        server: std::env::var("DISPLAY").unwrap_or_default(),
        region: child::physical_region(monitor.area, scale, options.crop)?,
        options,
    };
    Ok(Box::new(SegmentedRecording::start(
        Box::new(source),
        ffmpeg.to_owned(),
        output,
    )?))
}

fn x11grab_args(
    server: &str,
    region: Region,
    options: &CaptureOptions,
    output: &Path,
) -> Vec<OsString> {
    let mut args = child::ffmpeg_global_args();
    args.extend(child::args([
        "-f",
        "x11grab",
        "-draw_mouse",
        if options.show_cursor { "1" } else { "0" },
        "-framerate",
        &options.fps.to_string(),
        "-video_size",
        &format!("{}x{}", region.width, region.height),
        "-grab_x",
        &region.x.to_string(),
        "-grab_y",
        &region.y.to_string(),
        "-i",
        server,
    ]));
    if let Some(audio) = &options.audio_input {
        args.extend(child::args([
            // Both devices stamp with the wall clock, so ffmpeg can line up their start times.
            "-isync",
            "0",
            "-f",
            "pulse",
            // 40 ms of the default 48 kHz stereo. The server's default can be seconds, which
            // would be missing at the end of the recording.
            "-fragment_size",
            "7680",
            "-i",
            audio,
        ]));
    }
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    args.extend(child::args([
        "-threads",
        &encoder_threads(region, options.fps, cpus).to_string(),
    ]));
    args.extend(child::ffmpeg_output_args(
        options.fps,
        options.audio_input.is_some(),
        output,
    ));
    args
}

/// `zerolatency` cuts every frame into one slice for each thread. By default that is one for each
/// CPU, which costs more in waking threads up than it gains. Four keep up with 1080p60 several
/// times over; larger pictures get more.
fn encoder_threads(region: Region, fps: u32, cpus: usize) -> usize {
    const PIXELS_PER_SECOND: u64 = 1920 * 1080 * 15;
    let pixels = u64::from(region.width) * u64::from(region.height) * u64::from(fps);
    let wanted = pixels.div_ceil(PIXELS_PER_SECOND).clamp(4, 16) as usize;
    wanted.min(cpus)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(args: &[OsString], pair: [&str; 2]) -> bool {
        args.windows(2).any(|args| args == pair)
    }

    #[test]
    fn x11grab_gets_region_cursor_and_audio() {
        let region = Region {
            x: 1920,
            y: 10,
            width: 640,
            height: 480,
        };
        let mut options = CaptureOptions {
            display_id: 1,
            crop: None,
            fps: 60,
            show_cursor: false,
            highlight_clicks: false,
            audio_input: None,
            output: "out.mp4".into(),
        };
        let args = x11grab_args(":0.0", region, &options, Path::new("a.mp4"));
        for pair in [
            ["-f", "x11grab"],
            ["-draw_mouse", "0"],
            ["-framerate", "60"],
            ["-video_size", "640x480"],
            ["-grab_x", "1920"],
            ["-grab_y", "10"],
            ["-i", ":0.0"],
        ] {
            assert!(has(&args, pair), "{pair:?}");
        }
        assert!(!has(&args, ["-f", "pulse"]));

        options.show_cursor = true;
        options.audio_input = Some("mic".into());
        let args = x11grab_args(":0.0", region, &options, Path::new("a.mp4"));
        assert!(has(&args, ["-draw_mouse", "1"]));
        assert!(has(&args, ["-f", "pulse"]) && has(&args, ["-i", "mic"]));
    }

    #[test]
    fn encoder_threads_follow_the_load() {
        let threads = |width, height, fps, cpus| {
            let region = Region {
                x: 0,
                y: 0,
                width,
                height,
            };
            encoder_threads(region, fps, cpus)
        };
        assert_eq!(threads(1920, 1080, 60, 36), 4);
        assert_eq!(threads(3840, 2160, 30, 36), 8);
        assert_eq!(threads(3840, 2160, 60, 36), 16);
        assert_eq!(threads(7680, 4320, 60, 36), 16);
        assert_eq!(threads(3840, 2160, 60, 8), 8);
        assert_eq!(threads(100, 100, 30, 2), 2);
    }

    #[test]
    fn scale_follows_the_pixel_density() {
        assert_eq!(scale_from_size((1920, 1080), (527, 296)), 1.0);
        assert_eq!(scale_from_size((3840, 2160), (508, 286)), 2.0);
        // Projectors and virtual displays report nonsense.
        assert_eq!(scale_from_size((1920, 1080), (16, 9)), 1.0);
        assert_eq!(scale_from_size((800, 600), (2000, 1500)), 1.0);
    }

    #[test]
    fn window_area_includes_the_frame_and_excludes_the_shadow() {
        let content = Region {
            x: 100,
            y: 100,
            width: 400,
            height: 300,
        };
        assert_eq!(visible_area(content, &[], &[]), content);
        assert_eq!(
            visible_area(content, &[1, 2, 30, 4], &[]),
            Region {
                x: 99,
                y: 70,
                width: 403,
                height: 334
            }
        );
        assert_eq!(
            visible_area(content, &[], &[10, 10, 5, 15]),
            Region {
                x: 110,
                y: 105,
                width: 380,
                height: 280
            }
        );
    }

    #[test]
    fn app_name_prefers_the_class() {
        assert_eq!(app_name(b"xterm\0XTerm\0"), "XTerm");
        assert_eq!(app_name(b"only\0"), "only");
        assert_eq!(app_name(b""), "");
    }
}
