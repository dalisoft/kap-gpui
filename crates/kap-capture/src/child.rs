//! Recording through a child process (ffmpeg or gst-launch), shared by Linux and Windows.
//!
//! Every stretch between pauses is one MP4 segment made with the same encoder settings, so
//! `stop` can join them without encoding again. Segments stay playable up to about the last
//! second when their recorder or Kap is killed, and `recover` finds them by the output's name.

use crate::Recording;
use kap_core::{Error, Rect, Result};
use std::{
    collections::VecDeque,
    ffi::{OsStr, OsString},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const START_TIMEOUT: Duration = Duration::from_secs(20);
const FINISH_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(15);
const STDERR_LINES: usize = 20;
/// The folder with the segments is this plus the name of the output, next to it.
const FOLDER: &str = ".kap-recording-";

/// Area to record in physical pixels, with the even sizes that yuv420p needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Region {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// `display` is the display in physical pixels, `crop` is logical and relative to it.
pub(crate) fn physical_region(display: Region, scale: f64, crop: Option<Rect>) -> Result<Region> {
    let crop = crop.unwrap_or(Rect {
        x: 0.0,
        y: 0.0,
        width: f64::from(display.width) / scale,
        height: f64::from(display.height) / scale,
    });
    let edge = |value: f64, max: u32| (value * scale).round().clamp(0.0, f64::from(max)) as u32;
    let left = edge(crop.x, display.width);
    let top = edge(crop.y, display.height);
    let width = edge(crop.x + crop.width, display.width).saturating_sub(left) & !1;
    let height = edge(crop.y + crop.height, display.height).saturating_sub(top) & !1;
    if width == 0 || height == 0 {
        return Err(Error::other("the selected area is outside the display"));
    }
    Ok(Region {
        x: display.x + left as i32,
        y: display.y + top as i32,
        width,
        height,
    })
}

/// Turns string literals and `String`s into process arguments.
pub(crate) fn args<const N: usize>(values: [&str; N]) -> Vec<OsString> {
    values.into_iter().map(OsString::from).collect()
}

/// Options before the inputs. The progress report is how we learn that frames arrive.
pub(crate) fn ffmpeg_global_args() -> Vec<OsString> {
    args([
        "-hide_banner",
        "-loglevel",
        "warning",
        "-nostats",
        "-progress",
        "pipe:1",
        "-stats_period",
        "0.1",
        "-y",
    ])
}

/// Fast, near-lossless intermediate. `zerolatency` keeps frames from waiting in the encoder, so
/// the first one is reported right away. RGB is converted to BT.709 explicitly because swscale
/// would otherwise use BT.601, which players show with shifted colors.
pub(crate) fn ffmpeg_output_args(fps: u32, audio: bool, output: &Path) -> Vec<OsString> {
    let fps = fps.to_string();
    let mut result = args(["-map", "0:v:0"]);
    if audio {
        result.extend(args([
            "-map",
            "1:a:0",
            // Fills the time before the microphone delivers, and any gaps, with silence.
            "-af",
            "aresample=async=1:min_hard_comp=0.3:first_pts=0",
            // Also for microphones with one channel: ffmpeg 9.1's AAC encoder can loop forever on
            // mono at 192 kbit/s when a sound follows silence.
            "-ac",
            "2",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
        ]));
    }
    result.extend(args([
        "-vf",
        "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,\
         setparams=color_primaries=bt709:color_trc=bt709",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-tune",
        "zerolatency",
        "-crf",
        "12",
        // After every pause of the grabber (there is always one while it starts) several frames
        // arrive at once. By default ffmpeg keeps them until the picture is two frames late, and
        // it stays that late. This drops them as soon as it is more than half a frame.
        "-frame_drop_threshold",
        "0.4",
        "-fps_mode",
        "cfr",
        "-r",
        &fps,
        // Writes a complete piece every second, so that a crash leaves a playable file, and turns
        // it into a normal MP4 at the end. Without `delay_moov` the sound's start is not trimmed.
        "-movflags",
        "+hybrid_fragmented+delay_moov",
        "-frag_duration",
        "1000000",
        "-flush_packets",
        "1",
        "-f",
        "mp4",
    ]));
    result.push(output.into());
    result
}

fn concat_args(list: &Path, output: &Path) -> Vec<OsString> {
    let mut result = args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        // The packet that a crash cut off.
        "-fflags",
        "+discardcorrupt",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
    ]);
    result.push(list.into());
    result.extend(args(["-map", "0", "-c", "copy"]));
    result.push(output.into());
    result
}

/// Names are relative to the list file, so paths never need escaping.
fn concat_list(segments: &[usize]) -> String {
    segments
        .iter()
        .map(|index| format!("file '{}'\n", segment_name(*index)))
        .collect()
}

fn segment_name(index: usize) -> String {
    format!("segment-{index:03}.mp4")
}

/// True for a `-progress` line saying that at least one frame was written.
pub(crate) fn ffmpeg_has_frame(line: &str) -> bool {
    line.strip_prefix("frame=")
        .and_then(|count| count.trim().parse::<u64>().ok())
        .is_some_and(|count| count > 0)
}

/// How to ask the child to finalize its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// ffmpeg reads `q` from stdin.
    Quit,
    /// `gst-launch-1.0 -e` turns SIGINT into end of stream.
    #[cfg(target_os = "linux")]
    Interrupt,
}

pub(crate) struct Spec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub stop: Stop,
    /// Tells from a line on stdout that frames are being recorded.
    pub is_ready: fn(&str) -> bool,
    /// Stays open in the child under the same number.
    #[cfg(target_os = "linux")]
    pub fd: Option<std::os::fd::OwnedFd>,
}

impl Spec {
    pub fn ffmpeg(program: &Path, args: Vec<OsString>) -> Self {
        Self {
            program: program.to_owned(),
            args,
            stop: Stop::Quit,
            is_ready: ffmpeg_has_frame,
            #[cfg(target_os = "linux")]
            fd: None,
        }
    }
}

/// A running recorder. Dropping it kills the process.
pub(crate) struct CaptureChild {
    tool: String,
    child: Child,
    stdin: Option<ChildStdin>,
    stop: Stop,
    stderr: Arc<Mutex<VecDeque<String>>>,
    stderr_reader: Option<JoinHandle<()>>,
}

impl CaptureChild {
    /// Blocks until the child reports its first frame.
    pub fn start(spec: Spec) -> Result<Self> {
        let tool = tool_name(&spec.program);
        let command = command(&spec.program, &spec.args, Stdio::piped());
        #[cfg(target_os = "linux")]
        let spawned = crate::platform::spawn(command, spec.fd);
        #[cfg(target_os = "windows")]
        let spawned = crate::platform::spawn(command);
        let mut child = spawned.map_err(|source| Error::File {
            path: spec.program,
            source,
        })?;

        let (ready, on_ready) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            let is_ready = spec.is_ready;
            std::thread::spawn(move || {
                let mut ready = Some(ready);
                // Keeps reading after the first frame, or the child would block on a full pipe.
                for_each_line(stdout, |line| {
                    if ready.is_some() && is_ready(line) {
                        let _ = ready.take().map(|ready| ready.send(()));
                    }
                });
            });
        }
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_reader = child.stderr.take().map(|pipe| {
            let stderr = stderr.clone();
            std::thread::spawn(move || {
                for_each_line(pipe, |line| {
                    log::debug!("recorder: {line}");
                    let mut tail = stderr.lock().unwrap_or_else(|error| error.into_inner());
                    if tail.len() == STDERR_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(line.to_owned());
                });
            })
        });
        let mut this = Self {
            tool,
            stdin: child.stdin.take(),
            child,
            stop: spec.stop,
            stderr,
            stderr_reader,
        };

        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            match on_ready.recv_timeout(POLL) {
                Ok(()) => return Ok(this),
                // The reader ended without a frame, so the child is exiting.
                Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(POLL),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Some(status) = this.child.try_wait()? {
                return Err(this.error(status));
            }
            if Instant::now() > deadline {
                return Err(this.kill("no frame arrived in time"));
            }
        }
    }

    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.child.try_wait()?)
    }

    /// Asks the child to finalize the file and waits for it.
    pub fn finish(self) -> Result<()> {
        self.finish_within(FINISH_TIMEOUT)
    }

    fn finish_within(mut self, limit: Duration) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            match self.stop {
                Stop::Quit => {
                    // Fails when the child just exited; its status tells the rest.
                    if let Some(mut stdin) = self.stdin.take() {
                        let _ = stdin.write_all(b"q").and_then(|()| stdin.flush());
                        self.stdin = Some(stdin);
                    }
                }
                #[cfg(target_os = "linux")]
                Stop::Interrupt => {
                    // SAFETY: the child isn't reaped yet, so the pid is still ours.
                    unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGINT) };
                }
            }
        }
        let deadline = Instant::now() + limit;
        loop {
            match self.child.try_wait()? {
                Some(status) if status.success() => return Ok(()),
                Some(status) => return Err(self.error(status)),
                None if Instant::now() > deadline => {
                    return Err(self.kill("the recording could not be finalized in time"));
                }
                None => std::thread::sleep(POLL),
            }
        }
    }

    /// Call after the child exited, so that its stderr is complete.
    pub fn error(&mut self, status: ExitStatus) -> Error {
        if let Some(reader) = self.stderr_reader.take() {
            let _ = reader.join();
        }
        self.process_error(status.to_string())
    }

    fn kill(&mut self, reason: &str) -> Error {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.process_error(reason.to_owned())
    }

    fn process_error(&self, status: String) -> Error {
        let tail = self
            .stderr
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Error::Process {
            tool: self.tool.clone(),
            status,
            stderr: Vec::from(tail.clone()).join("\n"),
        }
    }
}

impl Drop for CaptureChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tool_name(program: &Path) -> String {
    let name = program.file_name().unwrap_or(program.as_os_str());
    let name = name.to_string_lossy();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// Lossy, because device names in messages may use any encoding.
fn for_each_line(pipe: impl Read, mut handle: impl FnMut(&str)) {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    while matches!(reader.read_until(b'\n', &mut line), Ok(count) if count > 0) {
        handle(String::from_utf8_lossy(&line).trim_end());
        line.clear();
    }
}

/// Runs a tool to its end and returns its stdout.
pub(crate) fn run(program: &Path, args: &[OsString]) -> Result<Vec<u8>> {
    let command = command(program, args, Stdio::null());
    #[cfg(target_os = "linux")]
    let spawned = crate::platform::spawn(command, None);
    #[cfg(target_os = "windows")]
    let spawned = crate::platform::spawn(command);
    output(program, spawned, None)
}

/// Like `run`, but kills the tool after `limit`.
#[cfg(target_os = "linux")]
pub(crate) fn run_within(program: &Path, args: &[OsString], limit: Duration) -> Result<Vec<u8>> {
    let command = command(program, args, Stdio::null());
    output(program, crate::platform::spawn(command, None), Some(limit))
}

/// Like `run`, with `fd` open in the tool under the same number. For tools that wait for a first
/// frame, so it gives up as `CaptureChild::start` does.
#[cfg(target_os = "linux")]
pub(crate) fn run_with_fd(
    program: &Path,
    args: &[OsString],
    fd: std::os::fd::OwnedFd,
) -> Result<Vec<u8>> {
    let command = command(program, args, Stdio::null());
    output(
        program,
        crate::platform::spawn(command, Some(fd)),
        Some(START_TIMEOUT),
    )
}

fn command(program: &Path, args: &[OsString], stdin: Stdio) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn output(
    program: &Path,
    spawned: std::io::Result<Child>,
    limit: Option<Duration>,
) -> Result<Vec<u8>> {
    let failed = |source| Error::File {
        path: program.to_owned(),
        source,
    };
    let child = spawned.map_err(failed)?;
    let output = match limit {
        None => child.wait_with_output().map_err(failed)?,
        Some(limit) => output_within(child, limit)
            .map_err(failed)?
            .ok_or_else(|| Error::Process {
                tool: tool_name(program),
                status: format!("no answer within {} s", limit.as_secs_f32()),
                stderr: String::new(),
            })?,
    };
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(Error::Process {
            tool: tool_name(program),
            status: output.status.to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

/// `None` when the child took longer than `limit`. It never outlives this call.
fn output_within(mut child: Child, limit: Duration) -> std::io::Result<Option<Output>> {
    // Read on threads that are left alone after a kill, because something that the tool started
    // may keep the pipes open.
    fn read(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
        let (sender, bytes) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.map(|mut pipe| pipe.read_to_end(&mut buffer));
            let _ = sender.send(buffer);
        });
        bytes
    }
    let deadline = Instant::now() + limit;
    let left = || deadline.saturating_duration_since(Instant::now());
    let stdout = read(child.stdout.take());
    let stderr = read(child.stderr.take());
    // The pipes close when the tool ends, so this doesn't poll while it works.
    let pipes = (stdout.recv_timeout(left()), stderr.recv_timeout(left()));
    if let (Ok(stdout), Ok(stderr)) = pipes {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Ok(Some(Output {
                        status,
                        stdout,
                        stderr,
                    }));
                }
                Ok(None) if !left().is_zero() => std::thread::sleep(Duration::from_millis(1)),
                _ => break,
            }
        }
    }
    let _ = child.kill();
    child.wait()?;
    Ok(None)
}

/// Starts recorders for one recording. Dropped when the recording ends, so it can hold whatever
/// must stay open meanwhile.
pub(crate) trait Source: Send {
    fn start_segment(&mut self, output: &Path) -> Result<CaptureChild>;
}

enum State {
    Recording(CaptureChild),
    Paused,
    /// The recorder exited by itself. The error waits here for `take_failure`.
    Ended(Option<Error>),
}

pub(crate) struct SegmentedRecording {
    source: Box<dyn Source>,
    state: State,
    /// Next to the output, so that moving the result there is only a rename. `None` once the
    /// segments are lost. Removed on drop.
    segments: Option<TempDir>,
    count: usize,
    ffmpeg: PathBuf,
    output: PathBuf,
}

impl SegmentedRecording {
    pub fn start(source: Box<dyn Source>, ffmpeg: PathBuf, output: PathBuf) -> Result<Self> {
        let parent = folder_of(&output);
        let create = |name: &OsStr, random: usize| {
            let mut builder = tempfile::Builder::new();
            // Folders like /var/tmp are open to every user of the computer; recordings are not.
            #[cfg(unix)]
            builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
            builder.prefix(name).rand_bytes(random).tempdir_in(parent)
        };
        // When the name is taken or too long, recording matters more than recovering it later.
        let segments = create(&segments_name(&output), 0)
            .or_else(|_| create(FOLDER.as_ref(), 6))
            .map_err(|source| Error::File {
                path: parent.to_owned(),
                source,
            })?;
        let mut this = Self {
            source,
            state: State::Paused,
            segments: Some(segments),
            count: 0,
            ffmpeg,
            output,
        };
        this.start_segment()?;
        Ok(this)
    }

    fn start_segment(&mut self) -> Result<()> {
        let path = self.segments_dir()?.join(segment_name(self.count));
        match self.source.start_segment(&path) {
            Ok(child) => {
                self.state = State::Recording(child);
                self.count += 1;
                Ok(())
            }
            Err(error) => {
                // Still paused: earlier segments can be saved, or resuming tried again.
                let _ = std::fs::remove_file(path);
                Err(error)
            }
        }
    }

    fn segments_dir(&self) -> Result<&Path> {
        self.segments
            .as_ref()
            .map(TempDir::path)
            .ok_or_else(|| Error::other("the recording ended unexpectedly"))
    }

    fn finish_segment(&mut self) -> Result<()> {
        self.check_child()?;
        if let State::Ended(error) = &mut self.state {
            return Err(error
                .take()
                .unwrap_or_else(|| Error::other("the recording ended unexpectedly")));
        }
        match std::mem::replace(&mut self.state, State::Paused) {
            State::Recording(child) => child.finish().inspect_err(|_| {
                self.state = State::Ended(None);
                self.drop_unplayable();
            }),
            _ => Ok(()),
        }
    }

    /// Notices a child that exited by itself.
    fn check_child(&mut self) -> Result<()> {
        if let State::Recording(child) = &mut self.state
            && let Some(status) = child.try_wait()?
        {
            let error = child.error(status);
            self.state = State::Ended(Some(error));
            // After a clean exit, such as the desktop ending screen sharing, the segment is
            // complete.
            if !status.success() {
                self.drop_unplayable();
            }
        }
        Ok(())
    }

    /// After the last segment broke: `stop` still saves what can be played.
    fn drop_unplayable(&mut self) {
        let Some(last) = self.count.checked_sub(1) else {
            return;
        };
        let Ok(path) = self.segments_dir().map(|dir| dir.join(segment_name(last))) else {
            return;
        };
        if !is_playable(&self.ffmpeg, &path).unwrap_or(false) {
            let _ = std::fs::remove_file(path);
            self.count = last;
        }
        if self.count == 0 {
            self.segments = None;
        }
    }

    fn save(&self) -> Result<()> {
        let dir = self.segments_dir()?;
        let is_mp4 = self
            .output
            .extension()
            .is_none_or(|extension| extension.eq_ignore_ascii_case("mp4"));
        let finished = if self.count == 1 && is_mp4 {
            dir.join(segment_name(0))
        } else {
            let segments: Vec<_> = (0..self.count).collect();
            join(&self.ffmpeg, dir, &segments, &self.output)?
        };
        publish(&finished, &self.output)
    }
}

fn folder_of(output: &Path) -> &Path {
    match output.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Names the folder with the segments of `output`.
fn segments_name(output: &Path) -> OsString {
    let mut name = OsString::from(FOLDER);
    name.push(output.file_name().unwrap_or_default());
    name
}

/// Joins segments into a file next to them, of the kind that `output` asks for.
fn join(ffmpeg: &Path, dir: &Path, segments: &[usize], output: &Path) -> Result<PathBuf> {
    let list = dir.join("segments.txt");
    std::fs::write(&list, concat_list(segments))?;
    let mut joined = dir.join("joined");
    joined.set_extension(output.extension().unwrap_or("mp4".as_ref()));
    run(ffmpeg, &concat_args(&list, &joined))?;
    Ok(joined)
}

/// Gives a complete file its final name.
fn publish(finished: &Path, output: &Path) -> Result<()> {
    #[cfg(unix)]
    std::fs::set_permissions(
        finished,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )?;
    std::fs::rename(finished, output).map_err(|source| Error::File {
        path: output.to_owned(),
        source,
    })
}

/// Whether ffmpeg finds a video frame in the file.
fn is_playable(ffmpeg: &Path, file: &Path) -> Result<bool> {
    let mut arguments = args(["-nostdin", "-v", "error", "-i"]);
    arguments.push(file.into());
    arguments.extend(args([
        "-map",
        "0:v:0",
        "-c",
        "copy",
        "-frames:v",
        "1",
        "-f",
        "framecrc",
        "-",
    ]));
    match run(ffmpeg, &arguments) {
        // One line for each frame after comments.
        Ok(frames) => Ok(frames
            .split(|byte| *byte == b'\n')
            .any(|line| !line.is_empty() && !line.starts_with(b"#"))),
        Err(Error::Process { .. }) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether only this user can have put something in the folder. Never follows a link.
fn is_own_folder(path: &Path) -> bool {
    let Ok(folder) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        // SAFETY: it has no preconditions and can't fail.
        let user = unsafe { libc::geteuid() };
        if folder.uid() != user || folder.mode() & 0o077 != 0 {
            return false;
        }
    }
    folder.is_dir()
}

/// See `kap_capture::recover`.
pub(crate) fn recover(output: &Path, ffmpeg: &Path) -> Result<bool> {
    let dir = folder_of(output).join(segments_name(output));
    // The output appears only once it is complete, so there is nothing to add to an existing one.
    if output.file_name().is_none() || output.symlink_metadata().is_ok() || !is_own_folder(&dir) {
        return Ok(false);
    }
    let is_file = |index: &usize| {
        let segment = dir.join(segment_name(*index)).symlink_metadata();
        segment.is_ok_and(|segment| segment.is_file())
    };
    let mut segments = Vec::new();
    for index in (0..).take_while(is_file) {
        if is_playable(ffmpeg, &dir.join(segment_name(index)))? {
            segments.push(index);
        }
    }
    if segments.is_empty() {
        // Kept, in case the fault is ffmpeg's.
        return Err(Error::other(format!(
            "nothing in {} can be played",
            dir.display()
        )));
    }
    publish(&join(ffmpeg, &dir, &segments, output)?, output)?;
    if let Err(error) = std::fs::remove_dir_all(&dir) {
        log::warn!("could not remove {}: {error}", dir.display());
    }
    Ok(true)
}

impl Recording for SegmentedRecording {
    fn pause(&mut self) -> Result<()> {
        self.finish_segment()
    }

    fn resume(&mut self) -> Result<()> {
        match self.state {
            State::Paused => self.start_segment(),
            State::Recording(_) => Ok(()),
            State::Ended(_) => Err(Error::other("the recording ended unexpectedly")),
        }
    }

    fn is_paused(&self) -> bool {
        matches!(self.state, State::Paused)
    }

    fn take_failure(&mut self) -> Option<Error> {
        if let Err(error) = self.check_child() {
            return Some(error);
        }
        match &mut self.state {
            State::Ended(error) => error.take(),
            _ => None,
        }
    }

    fn stop(mut self: Box<Self>) -> Result<PathBuf> {
        self.check_child()?;
        match &mut self.state {
            // Nothing is left to save, so tell why if the caller doesn't know yet.
            State::Ended(error) if self.segments.is_none() => {
                return Err(error
                    .take()
                    .unwrap_or_else(|| Error::other("the recording ended unexpectedly")));
            }
            State::Ended(_) => {}
            _ => {
                if let Err(error) = self.finish_segment() {
                    if self.segments.is_none() {
                        return Err(error);
                    }
                    log::warn!("The end of the recording may be missing: {error}");
                }
            }
        }
        if let Err(error) = self.save() {
            // For `recover`, for example after making room on a full disk.
            let _ = self.segments.take().map(TempDir::keep);
            return Err(error);
        }
        Ok(self.output.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: Region = Region {
        x: 1920,
        y: -100,
        width: 2561,
        height: 1440,
    };

    #[test]
    fn region_covers_the_display_with_even_sizes() {
        let region = physical_region(DISPLAY, 1.0, None).unwrap();
        assert_eq!(
            region,
            Region {
                width: 2560,
                ..DISPLAY
            }
        );
        // Fractional scales must not lose a pixel to rounding.
        for scale in [1.25, 1.5, 1.75, 2.0, 7.0 / 3.0] {
            assert_eq!(physical_region(DISPLAY, scale, None).unwrap(), region);
        }
    }

    #[test]
    fn region_scales_and_clamps_the_crop() {
        let crop = |x, y, width, height| {
            Some(Rect {
                x,
                y,
                width,
                height,
            })
        };
        assert_eq!(
            physical_region(DISPLAY, 1.5, crop(10.0, 20.0, 101.0, 50.0)).unwrap(),
            Region {
                x: 1935,
                y: -70,
                width: 152,
                height: 74
            }
        );
        assert_eq!(
            physical_region(DISPLAY, 1.0, crop(-10.0, 1400.0, 110.0, 500.0)).unwrap(),
            Region {
                x: 1920,
                y: 1300,
                width: 100,
                height: 40
            }
        );
        assert!(physical_region(DISPLAY, 1.0, crop(3000.0, 0.0, 10.0, 10.0)).is_err());
        assert!(physical_region(DISPLAY, 1.0, crop(0.0, 0.0, 1.0, 1.0)).is_err());
    }

    #[test]
    fn progress_reports_a_frame_only_once_there_is_one() {
        assert!(!ffmpeg_has_frame("frame=0"));
        assert!(ffmpeg_has_frame("frame=1"));
        assert!(ffmpeg_has_frame("frame=   12"));
        assert!(!ffmpeg_has_frame("fps=30.00"));
        assert!(!ffmpeg_has_frame("progress=continue"));
    }

    #[test]
    fn output_maps_audio_only_when_recorded() {
        let silent = ffmpeg_output_args(60, false, Path::new("out.mp4"));
        assert!(!silent.contains(&"-c:a".into()));
        assert!(silent.windows(2).any(|pair| pair == ["-r", "60"]));
        // The option belongs to constant frame rates.
        assert!(silent.windows(2).any(|pair| pair == ["-fps_mode", "cfr"]));
        assert!(silent.contains(&"-frame_drop_threshold".into()));
        assert_eq!(silent.last().unwrap(), "out.mp4");
        let audio = ffmpeg_output_args(60, true, Path::new("out.mp4"));
        assert!(audio.windows(2).any(|pair| pair == ["-map", "1:a:0"]));
        // Mono at this bitrate can hang ffmpeg's AAC encoder.
        assert!(audio.windows(2).any(|pair| pair == ["-ac", "2"]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stopping_ends_a_recorder_that_ignores_it() {
        // Like an encoder caught in an endless loop.
        let script = "trap '' TERM INT; echo frame=1; while :; do :; done";
        let spec = Spec::ffmpeg(Path::new("/bin/sh"), args(["-c", script]));
        let recorder = CaptureChild::start(spec).unwrap();
        let process = format!("/proc/{}", recorder.child.id());
        let error = recorder.finish_within(Duration::from_millis(200));
        let error = error.unwrap_err().to_string();
        assert!(error.contains("could not be finalized in time"), "{error}");
        assert!(!Path::new(&process).exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_tool_that_never_answers_is_killed() {
        let run = |script: &str, limit| {
            let shell = Path::new("/bin/sh");
            let command = command(shell, &args(["-c", script]), Stdio::null());
            let child = crate::platform::spawn(command, None).unwrap();
            let process = format!("/proc/{}", child.id());
            let started = Instant::now();
            let result = output(shell, Ok(child), Some(limit));
            assert!(started.elapsed() < Duration::from_secs(5));
            // Killed and reaped.
            assert!(!Path::new(&process).exists());
            result
        };
        let short = Duration::from_millis(200);
        for script in [
            // Ignoring the polite signals must not help.
            "trap '' TERM INT; while :; do sleep 30; done",
            "exec >&- 2>&-; exec sleep 30",
        ] {
            let error = run(script, short).unwrap_err().to_string();
            assert!(error.contains("no answer within 0.2 s"), "{error}");
        }
        // More than a pipe holds, on both pipes.
        let long = Duration::from_secs(5);
        let busy = "head -c 300000 /dev/zero >&2; head -c 300000 /dev/zero";
        assert_eq!(run(busy, long).unwrap().len(), 300_000);
        let error = run("echo why >&2; exit 3", long).unwrap_err().to_string();
        assert!(error.contains("why"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn recovers_only_from_a_private_folder_of_the_same_recording() {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("a.mp4");
        // Succeeds only when it is asked to join, and then takes everything as playable.
        let ffmpeg = dir.path().join("ffmpeg");
        let script = "#!/bin/sh\nfor last; do :; done\n\
                      if [ \"$last\" = - ]; then echo 0, 0; else echo joined >\"$last\"; fi\n";
        std::fs::write(&ffmpeg, script).unwrap();
        std::fs::set_permissions(&ffmpeg, PermissionsExt::from_mode(0o700)).unwrap();
        let make = |name: &str, mode| {
            let folder = dir.path().join(name);
            let mut builder = std::fs::DirBuilder::new();
            builder.mode(mode).create(&folder).unwrap();
            std::fs::set_permissions(&folder, PermissionsExt::from_mode(mode)).unwrap();
            std::fs::write(folder.join(segment_name(0)), "x").unwrap();
            folder
        };

        let other = make(".kap-recording-a.mp4x", 0o700);
        assert!(!recover(&output, &ffmpeg).unwrap());
        let folder = dir.path().join(".kap-recording-a.mp4");
        symlink(&other, &folder).unwrap();
        assert!(!recover(&output, &ffmpeg).unwrap());
        std::fs::remove_file(&folder).unwrap();
        make(".kap-recording-a.mp4", 0o755);
        assert!(!recover(&output, &ffmpeg).unwrap());
        assert!(!output.exists() && folder.exists() && other.exists());

        std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o700)).unwrap();
        std::fs::remove_file(folder.join(segment_name(0))).unwrap();
        symlink(&ffmpeg, folder.join(segment_name(0))).unwrap();
        assert!(recover(&output, &ffmpeg).is_err());
        assert!(!output.exists() && folder.exists());

        std::fs::remove_file(folder.join(segment_name(0))).unwrap();
        std::fs::write(folder.join(segment_name(0)), "x").unwrap();
        assert!(recover(&output, &ffmpeg).unwrap());
        assert_eq!(std::fs::read(&output).unwrap(), b"joined\n");
        assert_eq!(
            output.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!folder.exists() && other.exists());

        // A finished recording is never replaced.
        let folder = make(".kap-recording-a.mp4", 0o700);
        std::fs::write(&output, "finished").unwrap();
        assert!(!recover(&output, &ffmpeg).unwrap());
        assert_eq!(std::fs::read(&output).unwrap(), b"finished");
        assert!(folder.exists());
    }

    #[test]
    fn concat_lists_segments_in_order() {
        assert_eq!(
            concat_list(&[0, 1]),
            "file 'segment-000.mp4'\nfile 'segment-001.mp4'\n"
        );
        let args = concat_args(Path::new("list"), Path::new("out"));
        assert!(args.windows(2).any(|pair| pair == ["-c", "copy"]));
    }
}
