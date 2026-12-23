use super::*;

#[test]
fn records_the_portal_node_at_a_fixed_size() {
    let args = record_args(
        source_args(7, 42),
        (1920, 1080),
        60,
        None,
        Path::new("/a b/s.mp4"),
    );
    let has = |arg: &str| args.iter().any(|candidate| candidate == arg);
    assert!(has("-e") && has("fd=7") && has("path=42"));
    assert!(has("video/x-raw,framerate=60/1"));
    assert!(has(r#"location="/a b/s.mp4""#));
    assert!(!has("pulsesrc"));
    let args = record_args(
        source_args(7, 42),
        (2, 2),
        30,
        Some("mic"),
        Path::new("s.mp4"),
    );
    assert!(args.iter().any(|arg| arg == "device=mic"));
    assert_eq!(args.last().unwrap(), "mux.");
}

#[test]
fn odd_screen_sizes_are_cropped_to_even_ones() {
    let args = |size| record_args(source_args(7, 42), size, 60, None, Path::new("s.mp4"));
    let odd = args((1367, 769));
    let has = |args: &[OsString], arg: &str| args.iter().any(|candidate| candidate == arg);
    assert!(has(&odd, "right=1") && has(&odd, "bottom=1"));
    assert!(
        odd.iter()
            .any(|arg| arg.to_string_lossy().contains("width=1366,height=768"))
    );
    let even = args((1920, 1080));
    assert!(has(&even, "right=0") && has(&even, "bottom=0"));
}

#[test]
fn location_escapes_only_backslashes_and_quotes() {
    let property = |path| location_property(Path::new(path));
    assert_eq!(
        property(r#"/a b/c\d/"e" ! f/é 画.mp4"#),
        r#"location="/a b/c\\d/\"e\" ! f/é 画.mp4""#
    );
    assert_eq!(property(r#"\"\\.mp4"#), r#"location="\\\"\\\\.mp4""#);
}

#[test]
fn reads_the_size_from_caps() {
    let line = "/GstPipeline:pipeline0/GstPipeWireSrc:pipewiresrc0.GstPad:src: caps = \
                video/x-raw, format=(string)BGRx, width=(int)1367, height=(int)768, \
                framerate=(fraction)0/1";
    assert_eq!(caps_size(line), Some((1367, 768)));
    assert_eq!(caps_size("Setting pipeline to PLAYING ..."), None);
}

#[test]
fn missing_plugins_name_each_package_once() {
    assert_eq!(missing_message(&[]), None);
    let missing = [
        &("videoconvert", BASE),
        &("videorate", BASE),
        &("mp4mux", GOOD),
    ];
    let message = missing_message(&missing).unwrap();
    assert!(message.contains("videoconvert, videorate, mp4mux"));
    assert_eq!(message.matches("gstreamer1.0-plugins-base").count(), 1);
    assert!(message.contains("gstreamer1.0-plugins-good"));
}

/// Tests of the portal client and the GStreamer pipeline, one by one and together:
///
/// `cargo test -p kap-capture -- --ignored --test-threads=1 wayland_`
///
/// - `KAP_FFMPEG`, with `ffprobe` beside it.
/// - `wayland_pipeline_*` need GStreamer, and an audio server for the audio test.
/// - `wayland_portal_*` need `DBUS_SESSION_BUS_ADDRESS` of a private bus.
/// - `wayland_full_*` need both, a PipeWire server in `XDG_RUNTIME_DIR`, the node id of a video
///   source in `KAP_TEST_NODE` and its size in `KAP_TEST_NODE_SIZE`, like `641x481`.
mod live {
    use super::*;
    use crate::platform::tests::{assert_color, probe, rgb_frames};
    use std::{
        collections::HashMap,
        os::unix::net::UnixStream,
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
        time::Duration,
    };
    use zbus::{
        Connection,
        connection::Builder,
        interface,
        message::Header,
        wire::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant},
    };

    const DESKTOP: &str = "/org/freedesktop/portal/desktop";
    type Options = HashMap<String, OwnedVariant>;

    #[derive(Default)]
    struct Seen {
        open_sessions: AtomicU32,
        cursor_mode: AtomicU32,
        connections: AtomicU32,
    }

    struct FakePortal {
        seen: Arc<Seen>,
        cancel: bool,
    }

    struct FakeSession(Arc<Seen>);

    #[interface(name = "org.freedesktop.portal.Session")]
    impl FakeSession {
        fn close(&self) {
            self.0.open_sessions.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn text(options: &Options, key: &str) -> String {
        String::try_from(options[key].try_clone().unwrap()).unwrap()
    }

    fn path(kind: &str, header: &Header<'_>, token: &str) -> OwnedObjectPath {
        let sender = header.sender().unwrap().trim_start_matches(':');
        let sender = sender.replace('.', "_");
        ObjectPath::try_from(format!("{DESKTOP}/{kind}/{sender}/{token}"))
            .unwrap()
            .into()
    }

    impl FakePortal {
        async fn respond(
            &self,
            connection: &zbus::Connection,
            header: &Header<'_>,
            options: &Options,
            code: u32,
            results: HashMap<&str, Variant<'_>>,
        ) -> OwnedObjectPath {
            let request = path("request", header, &text(options, "handle_token"));
            connection
                .emit_signal(
                    header.sender(),
                    &request,
                    "org.freedesktop.portal.Request",
                    "Response",
                    &(code, results),
                )
                .await
                .unwrap();
            request
        }
    }

    #[interface(name = "org.freedesktop.portal.ScreenCast")]
    impl FakePortal {
        #[zbus(property, name = "version")]
        fn version(&self) -> u32 {
            5
        }
        #[zbus(property)]
        fn available_cursor_modes(&self) -> u32 {
            3
        }
        #[zbus(property)]
        fn available_source_types(&self) -> u32 {
            3
        }

        async fn create_session(
            &self,
            options: Options,
            #[zbus(connection)] connection: &zbus::Connection,
            #[zbus(header)] header: Header<'_>,
        ) -> OwnedObjectPath {
            let session = path("session", &header, &text(&options, "session_handle_token"));
            self.seen.open_sessions.fetch_add(1, Ordering::SeqCst);
            connection
                .object_server()
                .at(&session, FakeSession(self.seen.clone()))
                .await
                .unwrap();
            let results = HashMap::from([("session_handle", session.as_str().into())]);
            self.respond(connection, &header, &options, 0, results)
                .await
        }

        async fn select_sources(
            &self,
            _session: OwnedObjectPath,
            options: Options,
            #[zbus(connection)] connection: &zbus::Connection,
            #[zbus(header)] header: Header<'_>,
        ) -> OwnedObjectPath {
            let mode = u32::try_from(&options["cursor_mode"]).unwrap();
            self.seen.cursor_mode.store(mode, Ordering::SeqCst);
            self.respond(connection, &header, &options, 0, HashMap::new())
                .await
        }

        async fn start(
            &self,
            _session: OwnedObjectPath,
            _parent: String,
            options: Options,
            #[zbus(connection)] connection: &zbus::Connection,
            #[zbus(header)] header: Header<'_>,
        ) -> OwnedObjectPath {
            let node: u32 = test_node();
            let streams = vec![(node, HashMap::<&str, Variant<'_>>::new())];
            let results = HashMap::from([("streams", Variant::new(streams))]);
            let code = u32::from(self.cancel);
            self.respond(connection, &header, &options, code, results)
                .await
        }

        fn open_pipe_wire_remote(
            &self,
            _session: OwnedObjectPath,
            _options: Options,
        ) -> zbus::wire::OwnedFd {
            self.seen.connections.fetch_add(1, Ordering::SeqCst);
            let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
            let socket = UnixStream::connect(runtime.join("pipewire-0")).unwrap();
            OwnedFd::from(socket).into()
        }
    }

    fn portal(cancel: bool) -> (Connection, Arc<Seen>) {
        let seen = Arc::new(Seen::default());
        let portal = FakePortal {
            seen: seen.clone(),
            cancel,
        };
        let connection = Builder::session()
            .serve_at(DESKTOP, portal)
            .name("org.freedesktop.portal.Desktop")
            .build();
        let connection = pollster::block_on(connection).unwrap();
        (connection, seen)
    }

    fn options(dir: &tempfile::TempDir) -> CaptureOptions {
        CaptureOptions {
            display_id: 0,
            crop: None,
            fps: 30,
            show_cursor: true,
            highlight_clicks: false,
            audio_input: None,
            output: dir.path().join("out.mp4"),
        }
    }

    fn ffmpeg() -> PathBuf {
        std::env::var_os("KAP_FFMPEG").unwrap().into()
    }

    fn test_node() -> u32 {
        std::env::var("KAP_TEST_NODE").map_or(5, |node| node.parse().unwrap())
    }

    fn expected_size() -> String {
        let size = std::env::var("KAP_TEST_NODE_SIZE").unwrap();
        let (width, height) = size.split_once('x').unwrap();
        let even = |value: &str| value.parse::<u32>().unwrap() & !1;
        format!("{}x{}", even(width), even(height))
    }

    #[test]
    #[ignore = "needs PipeWire and a private session bus"]
    fn wayland_full_recording_keeps_one_session() {
        let (_portal, seen) = portal(false);
        let dir = tempfile::tempdir().unwrap();
        let mut recording = start(options(&dir), &ffmpeg()).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        recording.pause().unwrap();
        assert_eq!(seen.open_sessions.load(Ordering::SeqCst), 1);
        std::thread::sleep(Duration::from_secs(1));
        recording.resume().unwrap();
        std::thread::sleep(Duration::from_secs(2));
        assert!(recording.take_failure().is_none());
        let output = recording.stop().unwrap();
        assert_eq!(seen.open_sessions.load(Ordering::SeqCst), 0);
        assert_eq!(seen.cursor_mode.load(Ordering::SeqCst), 2);
        assert_eq!(seen.connections.load(Ordering::SeqCst), 3);

        let probe = probe(&output);
        assert_eq!(probe.size, expected_size());
        assert_eq!(probe.fps, "30/1");
        assert!((3.8..5.2).contains(&probe.duration), "{}", probe.duration);
        assert_moves(&output);
    }

    /// Frames from GStreamer itself instead of PipeWire. The descriptor must reach the child.
    struct TestPattern(&'static str);

    impl Remote for TestPattern {
        fn connect(&self) -> Result<(Vec<OsString>, OwnedFd)> {
            let mut args = child::args(["videotestsrc", "is-live=true"]);
            args.extend(self.0.split(' ').map(OsString::from));
            Ok((args, std::fs::File::open("/dev/null")?.into()))
        }
    }

    fn assert_moves(output: &Path) {
        let pixels = rgb_frames(output, "scale=8:8");
        let frames: Vec<_> = pixels.chunks(8 * 8 * 3).collect();
        let changes = frames.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert!(
            changes * 10 > frames.len() * 7,
            "{changes} of {}",
            frames.len()
        );
    }

    #[test]
    #[ignore = "needs GStreamer"]
    fn wayland_pipeline_joins_segments_with_even_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Box::new(TestPattern(
            "pattern=snow ! video/x-raw,format=BGRx,width=641,height=481,framerate=30/1",
        ));
        check_gstreamer(false).unwrap();
        let mut recording = record(remote, options(&dir), &ffmpeg()).unwrap();
        for _ in 0..2 {
            std::thread::sleep(Duration::from_secs(2));
            assert!(recording.take_failure().is_none());
            recording.pause().unwrap();
            recording.resume().unwrap();
        }
        recording.pause().unwrap();
        let output = recording.stop().unwrap();
        let probe = probe(&output);
        assert_eq!(
            (probe.size.as_str(), probe.fps.as_str()),
            ("640x480", "30/1")
        );
        assert!((3.9..5.2).contains(&probe.duration), "{}", probe.duration);
        assert_moves(&output);
        // Noise needs far more than the encoder's default 2 Mbit/s, so nothing limits it.
        let bits = std::fs::metadata(&output).unwrap().len() as f64 * 8.0;
        assert!(bits / probe.duration > 20e6, "{}", bits / probe.duration);
    }

    #[test]
    #[ignore = "needs GStreamer"]
    fn wayland_pipeline_writes_to_paths_that_need_escaping() {
        let dir = tempfile::tempdir().unwrap();
        // Segments are recorded next to the output, so GStreamer gets these names too.
        let folder = dir.path().join(r#"a b  c\d\\e\ "f" \"g 'h' ! i=é 画"#);
        std::fs::create_dir(&folder).unwrap();
        let mut options = options(&dir);
        options.output = folder.join(r#"j "k" \l.mp4"#);
        let expected = options.output.clone();
        let remote = Box::new(TestPattern(
            "pattern=ball ! video/x-raw,format=BGRx,width=640,height=480,framerate=30/1",
        ));
        let mut recording = record(remote, options, &ffmpeg()).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        recording.pause().unwrap();
        recording.resume().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let output = recording.stop().unwrap();
        assert_eq!(output, expected);
        assert_eq!(probe(&output).size, "640x480");
        // Nothing was written under a name that lost or gained a character.
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    #[ignore = "needs GStreamer"]
    fn wayland_pipeline_keeps_colors() {
        let dir = tempfile::tempdir().unwrap();
        let remote = Box::new(TestPattern(
            "pattern=solid-color foreground-color=0xffff8000 ! \
             video/x-raw,format=BGRx,width=640,height=480,framerate=30/1",
        ));
        let recording = record(remote, options(&dir), &ffmpeg()).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let pixels = rgb_frames(&recording.stop().unwrap(), "trim=end_frame=1");
        assert_color(&pixels[..3], [255, 128, 0]);
    }

    #[test]
    #[ignore = "needs GStreamer"]
    fn wayland_pipeline_that_ends_by_itself_can_be_saved() {
        // Like the "stop sharing" button of the desktop, which ends the stream.
        let dir = tempfile::tempdir().unwrap();
        let remote = Box::new(TestPattern(
            "num-buffers=30 ! video/x-raw,format=BGRx,width=640,height=480,framerate=30/1",
        ));
        let mut recording = record(remote, options(&dir), &ffmpeg()).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        assert!(recording.take_failure().is_some());
        assert!(recording.take_failure().is_none());
        let duration = probe(&recording.stop().unwrap()).duration;
        assert!((0.9..1.1).contains(&duration), "{duration}");
    }

    #[test]
    #[ignore = "needs GStreamer and an audio server"]
    fn wayland_pipeline_records_audio() {
        check_gstreamer(true).unwrap();
        let inputs = crate::audio_inputs().unwrap();
        let input = inputs.iter().find(|input| input.is_default).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut options = options(&dir);
        options.audio_input = Some(input.id.clone());
        let remote = Box::new(TestPattern(
            "pattern=ball ! video/x-raw,format=BGRx,width=640,height=480,framerate=30/1",
        ));
        let recording = record(remote, options, &ffmpeg()).unwrap();
        std::thread::sleep(Duration::from_secs(3));
        let probe = probe(&recording.stop().unwrap());
        let audio = probe.audio.unwrap();
        assert!((2.9..3.9).contains(&probe.duration), "{}", probe.duration);
        assert!(
            (audio - probe.duration).abs() < 0.25,
            "{audio} {}",
            probe.duration
        );
    }

    #[test]
    #[ignore = "needs a private session bus"]
    fn wayland_portal_session_stays_open_until_dropped() {
        let (_portal, seen) = portal(false);
        for (show_cursor, mode) in [(true, 2), (false, 1)] {
            let portal = pollster::block_on(Portal::open(show_cursor)).unwrap();
            assert_eq!(portal.node, test_node());
            assert_eq!(seen.cursor_mode.load(Ordering::SeqCst), mode);
            assert_eq!(seen.open_sessions.load(Ordering::SeqCst), 1);
            drop(portal);
            assert_eq!(seen.open_sessions.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    #[ignore = "needs a private session bus"]
    fn wayland_portal_dismissed_picker_is_canceled() {
        let (_portal, seen) = portal(true);
        let dir = tempfile::tempdir().unwrap();
        let error = start(options(&dir), &ffmpeg()).err().unwrap();
        assert!(error.is_canceled(), "{error}");
        assert_eq!(seen.open_sessions.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "needs a private session bus"]
    fn wayland_portal_missing_says_what_to_install() {
        let dir = tempfile::tempdir().unwrap();
        let error = start(options(&dir), &ffmpeg()).err().unwrap().to_string();
        assert!(error.contains("xdg-desktop-portal"), "{error}");
    }
}
