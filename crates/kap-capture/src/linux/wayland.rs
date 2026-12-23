//! Wayland: the desktop portal asks the user for a screen and hands out a PipeWire connection,
//! which `gst-launch-1.0` records. That avoids linking to libpipewire.

use crate::{
    CaptureOptions, Recording,
    child::{self, CaptureChild, SegmentedRecording, Source, Spec, Stop},
};
use ashpd::desktop::{
    PersistMode, ResponseError, Session,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use kap_core::{Error, Result};
use std::{
    ffi::OsString,
    os::{
        fd::{AsRawFd, OwnedFd, RawFd},
        unix::ffi::{OsStrExt, OsStringExt},
    },
    path::{Path, PathBuf},
};

/// GStreamer elements beyond the core, and the packages that have them.
const VIDEO_ELEMENTS: [(&str, &str); 7] = [
    (
        "pipewiresrc",
        "gstreamer1.0-pipewire (Debian, Ubuntu), pipewire-gstreamer (Fedora) or \
         gst-plugin-pipewire (Arch)",
    ),
    ("videoconvert", BASE),
    ("videorate", BASE),
    ("videocrop", GOOD),
    (
        "x264enc",
        "gstreamer1.0-plugins-ugly (Debian, Ubuntu), gstreamer1-plugins-ugly (Fedora) or \
         gst-plugins-ugly (Arch)",
    ),
    ("h264parse", BAD),
    ("mp4mux", GOOD),
];
const AUDIO_ELEMENTS: [(&str, &str); 4] = [
    (
        "pulsesrc",
        "gstreamer1.0-pulseaudio (Debian, Ubuntu), gstreamer1-plugins-good (Fedora) or \
         gst-plugins-good (Arch)",
    ),
    ("audioresample", BASE),
    ("opusenc", BASE),
    ("opusparse", BAD),
];
const BASE: &str = "gstreamer1.0-plugins-base (Debian, Ubuntu), gstreamer1-plugins-base (Fedora) \
                    or gst-plugins-base (Arch)";
const GOOD: &str = "gstreamer1.0-plugins-good (Debian, Ubuntu), gstreamer1-plugins-good (Fedora) \
                    or gst-plugins-good (Arch)";
const BAD: &str = "gstreamer1.0-plugins-bad (Debian, Ubuntu), gstreamer1-plugins-bad-free \
                   (Fedora) or gst-plugins-bad (Arch)";

fn portal_error(error: ashpd::Error) -> Error {
    match error {
        ashpd::Error::Response(ResponseError::Cancelled) => Error::Canceled,
        error => Error::other(format!(
            "the desktop portal could not share the screen: {error}. Check that \
             xdg-desktop-portal and the backend for your desktop are installed, for example \
             xdg-desktop-portal-gnome, -kde or -wlr"
        )),
    }
}

/// The user's permission to record one screen. It ends when this is dropped.
struct Portal {
    proxy: Screencast,
    session: Session<Screencast>,
    node: u32,
}

impl Portal {
    /// Shows the desktop's screen picker and waits for the user.
    async fn open(show_cursor: bool) -> ashpd::Result<Self> {
        let proxy = Screencast::new().await?;
        let wanted = if show_cursor {
            CursorMode::EMBEDDED
        } else {
            CursorMode::HIDDEN
        };
        // Asking for a mode that the desktop lacks is an error; without one it hides the cursor.
        let cursor = proxy
            .available_cursor_modes()
            .await
            .ok()
            .filter(|modes| modes.contains(wanted))
            .map(|_| wanted);
        let session = proxy.create_session(Default::default()).await?;
        match Self::choose(&proxy, &session, cursor).await {
            Ok(node) => Ok(Self {
                proxy,
                session,
                node,
            }),
            Err(error) => {
                let _ = session.close().await;
                Err(error)
            }
        }
    }

    async fn choose(
        proxy: &Screencast,
        session: &Session<Screencast>,
        cursor: Option<CursorMode>,
    ) -> ashpd::Result<u32> {
        proxy
            .select_sources(
                session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(cursor)
                    // Desktops send windows as a crop rectangle inside a larger frame, which
                    // the GStreamer elements used here ignore.
                    .set_sources(SourceType::MONITOR)
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::DoNot),
            )
            .await?
            .response()?;
        let streams = proxy
            .start(session, None, Default::default())
            .await?
            .response()?;
        streams
            .streams()
            .first()
            .map(|stream| stream.pipe_wire_node_id())
            .ok_or(ashpd::Error::NoResponse)
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        if let Err(error) = pollster::block_on(self.session.close()) {
            log::debug!("could not close the portal session: {error}");
        }
    }
}

/// Something that can start a new stream of frames for every pipeline.
trait Remote: Send {
    /// The GStreamer source element with its properties, and the descriptor it uses.
    fn connect(&self) -> Result<(Vec<OsString>, OwnedFd)>;
}

impl Remote for Portal {
    fn connect(&self) -> Result<(Vec<OsString>, OwnedFd)> {
        let fd = pollster::block_on(
            self.proxy
                .open_pipe_wire_remote(&self.session, Default::default()),
        )
        .map_err(portal_error)?;
        Ok((source_args(fd.as_raw_fd(), self.node), fd))
    }
}

struct PipeWireSource {
    remote: Box<dyn Remote>,
    /// As the screen reports it. The same for every segment, or they could not be joined.
    size: (u32, u32),
    fps: u32,
    audio_input: Option<String>,
}

impl Source for PipeWireSource {
    fn start_segment(&mut self, output: &Path) -> Result<CaptureChild> {
        let (source, fd) = self.remote.connect()?;
        CaptureChild::start(Spec {
            program: "gst-launch-1.0".into(),
            args: record_args(
                source,
                self.size,
                self.fps,
                self.audio_input.as_deref(),
                output,
            ),
            stop: Stop::Interrupt,
            is_ready: is_encoded_buffer,
            fd: Some(fd),
        })
    }
}

pub fn start(options: CaptureOptions, ffmpeg: &Path) -> Result<Box<dyn Recording>> {
    if options.crop.is_some() {
        return Err(Error::Unsupported(
            "recording a part of the screen on Wayland".into(),
        ));
    }
    // Before the portal, so that nobody picks a screen only to see an error.
    check_gstreamer(options.audio_input.is_some())?;
    let portal = pollster::block_on(Portal::open(options.show_cursor)).map_err(portal_error)?;
    record(Box::new(portal), options, ffmpeg)
}

fn record(
    remote: Box<dyn Remote>,
    options: CaptureOptions,
    ffmpeg: &Path,
) -> Result<Box<dyn Recording>> {
    let size = stream_size(remote.as_ref())?;
    let source = PipeWireSource {
        remote,
        size,
        fps: options.fps,
        audio_input: options.audio_input,
    };
    Ok(Box::new(SegmentedRecording::start(
        Box::new(source),
        PathBuf::from(ffmpeg),
        options.output,
    )?))
}

fn check_gstreamer(audio: bool) -> Result<()> {
    let on_path = |tool: &str| {
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()))
    };
    if !on_path("gst-launch-1.0") || !on_path("gst-inspect-1.0") {
        return Err(Error::other(
            "recording on Wayland needs GStreamer. Install gstreamer1.0-tools (Debian, Ubuntu), \
             gstreamer1 (Fedora) or gstreamer (Arch)",
        ));
    }
    let audio_elements: &[_] = if audio { &AUDIO_ELEMENTS } else { &[] };
    let exists = |element: &str| {
        let args = child::args(["--exists", element]);
        child::run(Path::new("gst-inspect-1.0"), &args).is_ok()
    };
    let wanted: Vec<_> = VIDEO_ELEMENTS.iter().chain(audio_elements).collect();
    let missing: Vec<_> = std::thread::scope(|scope| {
        // Alone, because it rebuilds GStreamer's plugin cache when that is out of date, which
        // the others would otherwise all do at once.
        let first = exists(wanted[0].0);
        let others: Vec<_> = wanted[1..]
            .iter()
            .map(|(element, _)| scope.spawn(|| exists(element)))
            .collect();
        let found =
            std::iter::once(first).chain(others.into_iter().map(|check| check.join().unwrap()));
        wanted
            .iter()
            .zip(found)
            .filter(|(_, found)| !found)
            .map(|(element, _)| *element)
            .collect()
    });
    missing_message(&missing).map_or(Ok(()), |message| Err(Error::Other(message)))
}

fn missing_message(missing: &[&(&str, &str)]) -> Option<String> {
    let mut packages: Vec<&str> = Vec::new();
    for (_, package) in missing {
        if !packages.contains(package) {
            packages.push(package);
        }
    }
    let elements: Vec<_> = missing.iter().map(|(element, _)| *element).collect();
    (!missing.is_empty()).then(|| {
        format!(
            "recording on Wayland needs more GStreamer plugins ({}). Install {}",
            elements.join(", "),
            packages.join("; ")
        )
    })
}

/// Reads one frame to learn the size in pixels; the portal only tells the logical size.
fn stream_size(remote: &dyn Remote) -> Result<(u32, u32)> {
    let (source, fd) = remote.connect()?;
    let args = size_args(source);
    let output = child::run_with_fd(Path::new("gst-launch-1.0"), &args, fd)?;
    String::from_utf8_lossy(&output)
        .lines()
        .find_map(caps_size)
        .filter(|(width, height)| *width > 1 && *height > 1)
        .ok_or_else(|| Error::other("the shared screen did not report its size"))
}

/// Finds the size in a caps line of `gst-launch-1.0 -v`.
fn caps_size(line: &str) -> Option<(u32, u32)> {
    let field = |name: &str| {
        let digits = line.split_once(name)?.1;
        let end = digits
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(digits.len());
        digits[..end].parse().ok()
    };
    line.contains("caps = video/x-raw")
        .then(|| Some((field("width=(int)")?, field("height=(int)")?)))?
}

fn source_args(fd: RawFd, node: u32) -> Vec<OsString> {
    child::args([
        "pipewiresrc",
        &format!("fd={fd}"),
        // Deprecated in favor of `target-object`, but that takes a serial number, which
        // portals before version 6 don't tell.
        &format!("path={node}"),
        "do-timestamp=true",
        // Desktops send frames only when something changes. Repeating the last one keeps a
        // still screen recording; `videorate` fills in the frames between.
        "keepalive-time=100",
    ])
}

fn size_args(source: Vec<OsString>) -> Vec<OsString> {
    let mut args = child::args(["-v"]);
    args.extend(source);
    args.extend(child::args([
        "!",
        "videoconvert",
        "!",
        "fakesink",
        "num-buffers=1",
    ]));
    args
}

/// The `identity` element reports every encoded buffer, which is how we learn that recording
/// began.
fn is_encoded_buffer(line: &str) -> bool {
    line.contains("GstIdentity:recorded") && line.contains("last-message = chain")
}

fn record_args(
    source: Vec<OsString>,
    (screen_width, screen_height): (u32, u32),
    fps: u32,
    audio_input: Option<&str>,
    output: &Path,
) -> Vec<OsString> {
    // H.264 in I420 needs even sizes. An odd one loses a column or row, which is cheaper than
    // scaling the whole screen by a pixel and doesn't blur it.
    let (width, height) = (screen_width & !1, screen_height & !1);
    let mut args = child::args(["-e", "-v"]);
    args.extend(source);
    args.extend(child::args([
        "!",
        "queue",
        "!",
        "videorate",
        "!",
        &format!("video/x-raw,framerate={fps}/1"),
        "!",
        "videocrop",
        &format!("right={}", screen_width - width),
        &format!("bottom={}", screen_height - height),
        "!",
        "videoconvert",
        "!",
        "videoscale",
        "!",
        &format!(
            "video/x-raw,format=I420,width={width},height={height},\
             pixel-aspect-ratio=1/1,colorimetry=bt709"
        ),
        "!",
        // Lets the encoder work on one frame while the next is converted.
        "queue",
        "!",
        "x264enc",
        "speed-preset=ultrafast",
        "tune=zerolatency",
        // Constant quality, without the limit that the default bitrate would add.
        "pass=qual",
        "quantizer=12",
        "vbv-buf-capacity=0",
        "!",
        "h264parse",
        "!",
        "identity",
        "name=recorded",
        "silent=false",
        "!",
        "queue",
        "!",
        "mp4mux",
        "name=mux",
        // As for ffmpeg: a playable piece every second, and a normal MP4 at the end.
        "fragment-duration=1000",
        "fragment-mode=first-moov-then-finalise",
        "!",
        "filesink",
        "buffer-mode=unbuffered",
    ]));
    args.push(location_property(output));
    if let Some(device) = audio_input {
        args.extend(child::args([
            "pulsesrc",
            &format!("device={device}"),
            // Video time must not follow the clock of a microphone that starts slowly.
            "provide-clock=false",
            "!",
            "queue",
            "!",
            "audioconvert",
            "!",
            "audioresample",
            "!",
            "audio/x-raw,rate=48000,channels=2",
            "!",
            "opusenc",
            "bitrate=192000",
            "!",
            "opusparse",
            "!",
            "queue",
            "!",
            "mux.",
        ]));
    }
    args
}

/// `location=` for `filesink`. gst-launch parses its arguments as one pipeline description, in
/// which a backslash escapes the next character. Inside double quotes everything else, spaces
/// included, is taken as it is.
fn location_property(path: &Path) -> OsString {
    let mut property = b"location=\"".to_vec();
    for &byte in path.as_os_str().as_bytes() {
        if matches!(byte, b'\\' | b'"') {
            property.push(b'\\');
        }
        property.push(byte);
    }
    property.push(b'"');
    OsString::from_vec(property)
}

#[cfg(test)]
#[path = "wayland_tests.rs"]
mod tests;
