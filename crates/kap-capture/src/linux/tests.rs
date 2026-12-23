//! Real recordings of an X server. They need `DISPLAY` with a 24-bit screen of at least 1280x800
//! at scale 1 and no window manager (such as Xvfb), and `KAP_FFMPEG` with `ffprobe` beside it:
//!
//! `cargo test -p kap-capture -- --ignored --test-threads=1 x11_`
//!
//! The audio test also needs a PulseAudio server whose default source makes a sound, without a
//! backlog of old audio like the one an unread `module-pipe-source` builds up.

use super::*;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection as _, protocol::xproto::*, rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

fn ffmpeg() -> PathBuf {
    std::env::var_os("KAP_FFMPEG")
        .expect("set KAP_FFMPEG")
        .into()
}

pub(super) struct Probe {
    pub size: String,
    pub fps: String,
    pub frames: u32,
    pub duration: f64,
    pub audio: Option<f64>,
}

pub(super) fn probe(file: &Path) -> Probe {
    let output = Command::new(ffmpeg().with_file_name("ffprobe"))
        .args(["-v", "error", "-of", "json", "-count_frames"])
        .args(["-show_streams", "-show_format"])
        .arg(file)
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let streams = json["streams"].as_array().unwrap();
    let find = |kind: &str| streams.iter().find(|stream| stream["codec_type"] == kind);
    let number = |value: &serde_json::Value| value.as_str().unwrap().parse::<f64>().unwrap();
    let video = find("video").unwrap();
    assert_eq!(video["pix_fmt"], "yuv420p");
    assert_eq!(video["color_space"], "bt709");
    Probe {
        size: format!("{}x{}", video["width"], video["height"]),
        fps: video["avg_frame_rate"].as_str().unwrap().into(),
        frames: number(&video["nb_read_frames"]) as u32,
        duration: number(&video["duration"]),
        audio: find("audio").map(|audio| number(&audio["duration"])),
    }
}

/// Decodes to RGB with the color matrix the file declares, like a player does.
pub(super) fn rgb_frames(file: &Path, filter: &str) -> Vec<u8> {
    let output = Command::new(ffmpeg())
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-vf", filter, "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    output.stdout
}

pub(super) fn assert_color(pixel: &[u8], expected: [u8; 3]) {
    let close = pixel
        .iter()
        .zip(expected)
        .all(|(actual, expected)| actual.abs_diff(expected) <= 4);
    assert!(close, "{pixel:?} is not {expected:?}");
}

/// A window whose color changes about 100 times a second.
struct Animation {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Animation {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            let (connection, screen) = x11rb::connect(None).unwrap();
            let window = create(&connection, screen, (0, 0, 200, 200), 0);
            let mut step = 0_u32;
            while !stopped.load(Ordering::Relaxed) {
                step += 1;
                let color = (step * 5 % 256) << 16 | (step * 3 % 256);
                let color = ChangeWindowAttributesAux::new().background_pixel(color);
                connection.change_window_attributes(window, &color).unwrap();
                connection.clear_area(false, window, 0, 0, 0, 0).unwrap();
                connection.sync().unwrap();
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Animation {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn create(
    connection: &RustConnection,
    screen: usize,
    (x, y, width, height): (i16, i16, u16, u16),
    color: u32,
) -> Window {
    let screen = &connection.setup().roots[screen];
    let window = connection.generate_id().unwrap();
    connection
        .create_window(
            screen.root_depth,
            window,
            screen.root,
            x,
            y,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new().background_pixel(color),
        )
        .unwrap();
    connection.map_window(window).unwrap();
    connection.sync().unwrap();
    window
}

fn options(dir: &tempfile::TempDir) -> CaptureOptions {
    CaptureOptions {
        display_id: displays().unwrap()[0].id,
        crop: None,
        fps: 30,
        show_cursor: true,
        highlight_clicks: false,
        audio_input: None,
        output: dir.path().join("it's a recording.mp4"),
    }
}

/// Starts on a thread that ends right away, like a thread pool may do.
fn record(options: CaptureOptions) -> Box<dyn Recording> {
    std::thread::spawn(move || start_with(options, &ffmpeg()))
        .join()
        .unwrap()
        .unwrap()
}

fn sleep(seconds: f64) {
    std::thread::sleep(Duration::from_secs_f64(seconds));
}

fn assert_only_output(dir: &tempfile::TempDir) {
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["it's a recording.mp4"]);
}

fn recorder_pids(marker: &Path) -> Vec<libc::pid_t> {
    let marker = marker.to_str().unwrap();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let command = std::fs::read(entry.path().join("cmdline")).ok()?;
            let command = String::from_utf8_lossy(&command);
            (command.contains("x11grab") && command.contains(marker)).then_some(pid)
        })
        .collect()
}

#[test]
#[ignore = "needs an X server"]
fn x11_lists_displays_and_windows() {
    let displays = displays().unwrap();
    assert!(!displays.is_empty());
    assert_eq!(
        displays.iter().filter(|display| display.is_primary).count(),
        1
    );
    assert!(displays[0].bounds.width >= 1280.0);

    let (connection, screen) = x11rb::connect(None).unwrap();
    let root = connection.setup().roots[screen].root;
    let atom = |name: &str| {
        let cookie = connection.intern_atom(false, name.as_bytes()).unwrap();
        cookie.reply().unwrap().atom
    };
    let describe = |window, title: &str, pid| {
        let replace = PropMode::REPLACE;
        connection
            .change_property8(
                replace,
                window,
                atom("_NET_WM_NAME"),
                atom("UTF8_STRING"),
                title.as_bytes(),
            )
            .unwrap();
        connection
            .change_property8(
                replace,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                b"app\0App\0",
            )
            .unwrap();
        connection
            .change_property32(
                replace,
                window,
                atom("_NET_WM_PID"),
                AtomEnum::CARDINAL,
                &[pid],
            )
            .unwrap();
    };
    let back = create(&connection, screen, (300, 200, 320, 240), 0);
    let front = create(&connection, screen, (350, 250, 100, 100), 0);
    let own = create(&connection, screen, (0, 0, 10, 10), 0);
    let hidden = create(&connection, screen, (0, 0, 10, 10), 0);
    let gone = connection.generate_id().unwrap();
    describe(back, "Back ✓", 1);
    describe(front, "Front", 1);
    describe(own, "Kap", std::process::id());
    connection.unmap_window(hidden).unwrap();
    connection
        .change_property32(
            PropMode::REPLACE,
            root,
            atom("_NET_CLIENT_LIST_STACKING"),
            AtomEnum::WINDOW,
            &[hidden, back, front, gone, own],
        )
        .unwrap();
    connection.sync().unwrap();

    let windows = windows().unwrap();
    let titles: Vec<_> = windows.iter().map(|window| window.title.as_str()).collect();
    assert_eq!(titles, ["Front", "Back ✓"]);
    assert_eq!(windows[1].app_name, "App");
    assert_eq!(
        windows[1].bounds,
        kap_core::Rect {
            x: 300.0,
            y: 200.0,
            width: 320.0,
            height: 240.0
        }
    );
}

#[test]
#[ignore = "needs an X server"]
fn x11_records_the_full_screen() {
    let _animation = Animation::start();
    let dir = tempfile::tempdir().unwrap();
    let options = options(&dir);
    let mut recording = record(options.clone());
    sleep(3.0);
    assert!(recording.take_failure().is_none());
    let output = recording.stop().unwrap();
    assert_eq!(output, options.output);
    let bounds = displays().unwrap()[0].bounds;
    let probe = probe(&output);
    assert_eq!(probe.size, format!("{}x{}", bounds.width, bounds.height));
    assert_eq!(probe.fps, "30/1");
    assert!((2.9..3.8).contains(&probe.duration), "{}", probe.duration);
    assert!(probe.audio.is_none());

    // Nearly every frame differs, so motion was really captured.
    let pixels = rgb_frames(&output, "crop=2:2:50:50,scale=1:1");
    let changes = pixels
        .chunks(3)
        .zip(pixels.chunks(3).skip(1))
        .filter(|(before, after)| before != after)
        .count();
    assert!(changes as u32 > probe.frames * 8 / 10, "{changes} changes");
    assert_only_output(&dir);
}

#[test]
#[ignore = "needs an X server"]
fn x11_records_a_crop_at_60_fps() {
    let (connection, screen) = x11rb::connect(None).unwrap();
    // A blue frame around an orange area that is exactly the crop.
    create(&connection, screen, (380, 280, 341, 261), 0x0000ff);
    create(&connection, screen, (400, 300, 300, 200), 0xff8000);
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&dir);
    options.fps = 60;
    options.show_cursor = false;
    options.crop = Some(kap_core::Rect {
        x: 400.0,
        y: 300.0,
        width: 301.0,
        height: 201.0,
    });
    let recording = record(options);
    sleep(3.0);
    let output = recording.stop().unwrap();
    let probe = probe(&output);
    assert_eq!(
        (probe.size.as_str(), probe.fps.as_str()),
        ("300x200", "60/1")
    );
    assert!((2.9..3.8).contains(&probe.duration), "{}", probe.duration);
    let frame = &rgb_frames(&output, "trim=end_frame=1")[..300 * 200 * 3];
    for corner in [0, 299, 199 * 300, 200 * 300 - 1] {
        assert_color(&frame[corner * 3..][..3], [255, 128, 0]);
    }
}

#[test]
#[ignore = "needs an X server"]
fn x11_joins_segments_after_pausing() {
    let _animation = Animation::start();
    let dir = tempfile::tempdir().unwrap();
    let mut recording = record(options(&dir));
    sleep(1.0);
    for _ in 0..2 {
        recording.pause().unwrap();
        assert!(recording.is_paused());
        recording.pause().unwrap();
        sleep(1.0);
        assert!(recording.take_failure().is_none());
        recording.resume().unwrap();
        assert!(!recording.is_paused());
        sleep(1.0);
    }
    recording.pause().unwrap();
    let probe = probe(&recording.stop().unwrap());
    assert!((2.9..4.4).contains(&probe.duration), "{}", probe.duration);
    assert_eq!(probe.frames, (probe.duration * 30.0).round() as u32);
    assert_only_output(&dir);
}

#[test]
#[ignore = "needs an X server"]
fn x11_recordings_are_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    let dir = tempfile::tempdir().unwrap();
    for joined in [false, true] {
        let mut recording = record(options(&dir));
        let entries = std::fs::read_dir(dir.path()).unwrap();
        let folder = entries.map(|entry| entry.unwrap().path()).find(|path| {
            let name = path.file_name().unwrap();
            name.to_str().unwrap().starts_with(".kap-recording-")
        });
        assert_eq!(mode(&folder.unwrap()), 0o700);
        if joined {
            recording.pause().unwrap();
            recording.resume().unwrap();
        }
        assert_eq!(mode(&recording.stop().unwrap()), 0o600);
    }
}

#[test]
#[ignore = "needs an X server"]
fn x11_reports_a_killed_recorder_once_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut recording = record(options(&dir));
    let pids = recorder_pids(dir.path());
    assert_eq!(pids.len(), 1);
    unsafe { libc::kill(pids[0], libc::SIGKILL) };
    sleep(0.3);
    let failure = recording.take_failure().unwrap().to_string();
    assert!(failure.contains("ffmpeg failed (signal: 9"), "{failure}");
    assert!(recording.take_failure().is_none());
    assert!(recording.resume().is_err());
    assert!(recording.stop().is_err());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "needs an X server"]
fn x11_saves_what_a_killed_recorder_wrote() {
    let _animation = Animation::start();
    let dir = tempfile::tempdir().unwrap();
    let mut recording = record(options(&dir));
    sleep(1.0);
    recording.pause().unwrap();
    recording.resume().unwrap();
    sleep(3.5);
    unsafe { libc::kill(recorder_pids(dir.path())[0], libc::SIGKILL) };
    sleep(0.3);
    assert!(recording.take_failure().is_some());
    let duration = probe(&recording.stop().unwrap()).duration;
    assert!((2.9..5.0).contains(&duration), "{duration}");
    assert_only_output(&dir);
}

#[test]
#[ignore = "needs an X server"]
fn x11_recovers_a_recording_after_kap_was_killed() {
    const DIR: &str = "KAP_TEST_CRASH_DIR";
    if let Some(dir) = std::env::var_os(DIR) {
        // The part that plays Kap, in a process of its own.
        let mut options = options(&tempfile::tempdir().unwrap());
        options.output = PathBuf::from(&dir).join("it's a recording.mp4");
        let mut recording = record(options);
        sleep(1.5);
        recording.pause().unwrap();
        recording.resume().unwrap();
        std::fs::write(PathBuf::from(dir).join("resumed"), "").unwrap();
        sleep(60.0);
        return;
    }
    let _animation = Animation::start();
    let dir = tempfile::tempdir().unwrap();
    let mut kap = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "platform::tests::x11_recovers_a_recording_after_kap_was_killed",
        ])
        .env(DIR, dir.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let resumed = dir.path().join("resumed");
    while !resumed.exists() {
        assert!(Instant::now() < deadline);
        sleep(0.05);
    }
    sleep(3.5);
    kap.kill().unwrap();
    kap.wait().unwrap();
    sleep(0.3);
    std::fs::remove_file(resumed).unwrap();

    let output = dir.path().join("it's a recording.mp4");
    assert!(!output.exists());
    assert!(crate::child::recover(&output, &ffmpeg()).unwrap());
    let probe = probe(&output);
    assert!((3.9..6.0).contains(&probe.duration), "{}", probe.duration);
    assert_eq!(probe.frames, (probe.duration * 30.0).round() as u32);
    assert_only_output(&dir);
    assert!(!crate::child::recover(&output, &ffmpeg()).unwrap());
}

#[test]
#[ignore = "needs an X server"]
fn x11_start_failure_has_the_reason_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut broken = options(&dir);
    broken.audio_input = Some("no-such-microphone".into());
    let started = Instant::now();
    let error = start_with(broken, &ffmpeg()).err().unwrap().to_string();
    assert!(error.contains("no-such-microphone"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    let mut unplugged = options(&dir);
    unplugged.display_id = u64::MAX;
    assert!(start_with(unplugged, &ffmpeg()).is_err());
}

#[test]
#[ignore = "needs an X server"]
fn x11_dropping_a_recording_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    let recording = record(options(&dir));
    assert_eq!(recorder_pids(dir.path()).len(), 1);
    drop(recording);
    assert!(recorder_pids(dir.path()).is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "needs an X server"]
fn x11_recorder_dies_with_kap() {
    const DIR: &str = "KAP_TEST_ORPHAN_DIR";
    if let Some(dir) = std::env::var_os(DIR) {
        // The part that plays Kap, in a process of its own.
        let mut options = options(&tempfile::tempdir().unwrap());
        options.output = PathBuf::from(dir).join("out.mp4");
        let _recording = record(options);
        sleep(60.0);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut kap = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "platform::tests::x11_recorder_dies_with_kap",
        ])
        .env(DIR, dir.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while recorder_pids(dir.path()).is_empty() {
        assert!(Instant::now() < deadline);
        sleep(0.05);
    }
    // Long enough for the thread that asked for the recording to have ended.
    sleep(1.0);
    assert_eq!(recorder_pids(dir.path()).len(), 1);
    kap.kill().unwrap();
    kap.wait().unwrap();
    sleep(0.3);
    assert!(recorder_pids(dir.path()).is_empty());
}

#[test]
#[ignore = "needs an X server and PulseAudio"]
fn x11_records_audio_across_a_pause() {
    let inputs = audio_inputs().unwrap();
    assert!(inputs.iter().all(|input| !input.id.ends_with(".monitor")));
    let input = inputs.iter().find(|input| input.is_default).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut options = options(&dir);
    options.audio_input = Some(input.id.clone());
    let mut recording = record(options);
    sleep(2.0);
    recording.pause().unwrap();
    recording.resume().unwrap();
    sleep(2.0);
    let output = recording.stop().unwrap();
    let probe = probe(&output);
    let audio = probe.audio.unwrap();
    assert!((3.9..5.4).contains(&probe.duration), "{}", probe.duration);
    assert!(
        (audio - probe.duration).abs() < 0.15,
        "{audio} {}",
        probe.duration
    );

    // Loud nearly all the time: neither silence nor long gaps.
    let samples = Command::new(ffmpeg())
        .args(["-v", "error", "-i"])
        .arg(&output)
        .args(["-map", "0:a", "-ac", "1", "-ar", "8000", "-f", "s16le", "-"])
        .output()
        .unwrap()
        .stdout;
    let blocks: Vec<bool> = samples
        .chunks(1600)
        .map(|block| {
            block
                .as_chunks()
                .0
                .iter()
                .any(|sample| i16::from_le_bytes(*sample).unsigned_abs() > 500)
        })
        .collect();
    let loud = blocks.iter().filter(|loud| **loud).count();
    assert!(loud * 10 > blocks.len() * 9, "{loud} of {}", blocks.len());
}
