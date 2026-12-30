use super::*;

const DISPLAY: Rect = Rect {
    x: -1440.0,
    y: 100.0,
    width: 1440.0,
    height: 901.0,
};

fn rect(x: f64, y: f64, width: f64, height: f64) -> Option<Rect> {
    Some(Rect {
        x,
        y,
        width,
        height,
    })
}

fn area(x: usize, y: usize, width: usize, height: usize) -> PixelRect {
    PixelRect {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn whole_display_ignores_its_position_and_gets_even_sides() {
    assert_eq!(
        pixel_rect(&DISPLAY, 1.0, None).unwrap(),
        area(0, 0, 1440, 900)
    );
    assert_eq!(
        pixel_rect(&DISPLAY, 2.0, None).unwrap(),
        area(0, 0, 2880, 1802)
    );
}

#[test]
fn crop_is_scaled_rounded_and_clamped() {
    assert_eq!(
        pixel_rect(&DISPLAY, 2.0, rect(10.5, 20.0, 100.5, 50.0)).unwrap(),
        area(21, 40, 200, 100)
    );
    assert_eq!(
        pixel_rect(&DISPLAY, 1.0, rect(-10.0, 890.0, 100.0, 100.0)).unwrap(),
        area(0, 890, 90, 10)
    );
    assert!(pixel_rect(&DISPLAY, 1.0, rect(2000.0, 0.0, 10.0, 10.0)).is_err());
    assert!(pixel_rect(&DISPLAY, 1.0, rect(0.0, 0.0, 1.0, 10.0)).is_err());
}

#[test]
fn timeline_removes_pauses() {
    let mut timeline = Timeline {
        start: 100,
        pauses: Vec::new(),
    };
    assert_eq!(timeline.map(99), None);
    assert_eq!(timeline.map(100), Some(0));

    timeline.pause(200);
    timeline.pause(250); // Already paused.
    assert_eq!(timeline.paused_at(), Some(200));
    // A frame from just before the pause may arrive after it.
    assert_eq!(timeline.map(190), Some(90));
    assert_eq!(timeline.map(200), Some(100));
    assert_eq!(timeline.map(201), None);

    timeline.resume(300);
    timeline.resume(400); // Already running.
    assert_eq!(timeline.paused_at(), None);
    assert_eq!(timeline.map(299), None);
    assert_eq!(timeline.map(300), Some(100));

    timeline.pause(400);
    timeline.resume(500);
    assert_eq!(timeline.map(350), Some(150));
    assert_eq!(timeline.map(510), Some(210));
}

#[test]
fn times_convert_without_losing_precision() {
    assert_eq!(nanoseconds(unsafe { CMTime::new(3, 2) }), SECOND * 3 / 2);
    let host = 987_654_321_123_456_789;
    assert_eq!(nanoseconds(cm_time(host)), host);
    assert_eq!(nanoseconds(unsafe { kCMTimeInvalid }), 0);
}

#[test]
fn bit_rate_stays_in_range() {
    assert_eq!(bit_rate(100, 100, 30), 10_000_000);
    assert_eq!(bit_rate(1920, 1080, 60), 31_104_000);
    assert_eq!(bit_rate(7680, 4320, 60), 200_000_000);
}

#[test]
fn only_sizes_beyond_hardware_h264_use_hevc() {
    assert!(!needs_hevc(3840, 2160) && !needs_hevc(4096, 2304));
    let apple_silicon = cfg!(target_arch = "aarch64");
    assert_eq!(needs_hevc(5120, 2880), apple_silicon);
    assert_eq!(needs_hevc(2880, 5120), apple_silicon);
}

#[test]
fn frame_interval_is_a_tenth_shorter_than_a_frame() {
    for (fps, milliseconds) in [(30, 30), (60, 15)] {
        let interval = nanoseconds(minimum_frame_interval(fps));
        assert_eq!(interval, milliseconds * MILLISECOND);
    }
    assert!(minimum_frame_interval(u32::MAX).timescale > 0);
}

// The tests below encode generated samples, stamped with made-up host times. Run them with
// `cargo test -p kap-capture -- --ignored`.

const START: i64 = 1_000 * SECOND;

fn frame(luma: u8) -> CFRetained<CVPixelBuffer> {
    use objc2_core_video::*;
    let mut buffer = std::ptr::null_mut();
    unsafe {
        let status = CVPixelBufferCreate(
            None,
            320,
            240,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            None,
            NonNull::from(&mut buffer),
        );
        assert_eq!(status, 0);
        let buffer = CFRetained::from_raw(NonNull::new(buffer).unwrap());
        CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
        for (plane, value) in [(0, luma), (1, 128)] {
            CVPixelBufferGetBaseAddressOfPlane(&buffer, plane)
                .cast::<u8>()
                .write_bytes(
                    value,
                    CVPixelBufferGetBytesPerRowOfPlane(&buffer, plane)
                        * CVPixelBufferGetHeightOfPlane(&buffer, plane),
                );
        }
        CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
        buffer
    }
}

/// 10 ms of a 440 Hz tone.
fn tone(time: i64) -> CFRetained<CMSampleBuffer> {
    use objc2_core_audio_types::AudioStreamBasicDescription;
    const FRAMES: usize = 480;
    let samples: Vec<u8> = (0..FRAMES)
        .flat_map(|i| {
            let phase = i as f64 / 48_000.0 * 440.0 * std::f64::consts::TAU;
            ((phase.sin() * 8_000.0) as i16).to_le_bytes()
        })
        .collect();
    unsafe {
        let format = AudioStreamBasicDescription {
            mSampleRate: 48_000.0,
            mFormatID: u32::from_be_bytes(*b"lpcm"),
            mFormatFlags: 4 | 8, // Signed integer, packed.
            mBytesPerPacket: 2,
            mFramesPerPacket: 1,
            mBytesPerFrame: 2,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 16,
            mReserved: 0,
        };
        let mut description = std::ptr::null();
        let status = CMAudioFormatDescriptionCreate(
            None,
            NonNull::from(&format),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            None,
            NonNull::from(&mut description),
        );
        assert_eq!(status, 0);
        let description = CFRetained::from_raw(NonNull::new(description.cast_mut()).unwrap());
        let mut block = std::ptr::null_mut();
        let status = CMBlockBuffer::create_with_memory_block(
            None,
            std::ptr::null_mut(),
            samples.len(),
            None,
            std::ptr::null(),
            0,
            samples.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        );
        assert_eq!(status, 0);
        let block = CFRetained::from_raw(NonNull::new(block).unwrap());
        CMBlockBuffer::replace_data_bytes(
            NonNull::from(&samples[..]).cast(),
            &block,
            0,
            samples.len(),
        );
        let mut sample = std::ptr::null_mut();
        let status = CMAudioSampleBufferCreateReadyWithPacketDescriptions(
            None,
            &block,
            &description,
            FRAMES as isize,
            cm_time(time),
            std::ptr::null(),
            NonNull::from(&mut sample),
        );
        assert_eq!(status, 0);
        CFRetained::from_raw(NonNull::new(sample).unwrap())
    }
}

fn writer(output: PathBuf) -> Writer {
    let options = CaptureOptions {
        display_id: 0,
        crop: None,
        fps: 30,
        show_cursor: true,
        highlight_clicks: false,
        audio_input: None,
        output,
    };
    let mut writer = Writer::new(&options, 320, 240, Some(1)).unwrap();
    writer.audio_clock = Some(unsafe { CMClock::host_time_clock() }.into());
    writer
}

/// Ten times real speed, which leaves the encoder time to keep up.
fn feed(writer: &mut Writer, from: i64, to: i64, moving: bool) {
    for step in 0..(to - from) / (10 * MILLISECOND) {
        let time = START + from + step * 10 * MILLISECOND;
        if moving && step % 4 == 0 {
            writer.push_frame(frame(16 + (step % 200) as u8), time);
        }
        writer.push_audio(&tone(time));
        if step % 25 == 0 {
            writer.heartbeat(time);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Seconds of video and audio, and the picture size.
fn inspect(path: &std::path::Path) -> (f64, f64, CGSize) {
    #[allow(deprecated)] // The replacements are asynchronous.
    unsafe {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()));
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        let track = |kind| {
            asset
                .tracksWithMediaType(symbol(kind))
                .firstObject()
                .expect("missing track")
        };
        let seconds = |track: &AVAssetTrack| track.timeRange().duration.seconds();
        let video = track(AVMediaTypeVideo);
        (
            seconds(&video),
            seconds(&track(AVMediaTypeAudio)),
            video.naturalSize(),
        )
    }
}

#[test]
#[ignore = "needs the system video encoder, which sandboxes hide"]
fn pause_is_cut_out_and_a_static_ending_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.mp4");
    let mut writer = writer(path.clone());

    feed(&mut writer, 0, SECOND, true);
    writer.timeline.as_mut().unwrap().pause(START + SECOND);
    feed(&mut writer, SECOND, 3 * SECOND, true);
    writer.resume(START + 3 * SECOND);
    feed(&mut writer, 3 * SECOND, 5 * SECOND + SECOND / 2, false);
    writer.finish(START + 5 * SECOND + SECOND / 2).unwrap();

    let (video, audio, size) = inspect(&path);
    assert!((video - 3.5).abs() < 0.05, "video lasts {video}");
    assert!((audio - 3.5).abs() < 0.1, "audio lasts {audio}");
    assert_eq!(size, CGSize::new(320.0, 240.0));
}

#[test]
#[ignore = "needs the system video encoder, which sandboxes hide"]
fn stopping_while_paused_ends_at_the_pause() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.mp4");
    let mut writer = writer(path.clone());
    feed(&mut writer, 0, SECOND, true);
    writer.timeline.as_mut().unwrap().pause(START + SECOND);
    writer.finish(START + 9 * SECOND).unwrap();
    let (video, ..) = inspect(&path);
    assert!((video - 1.0).abs() < 0.05, "video lasts {video}");
}

#[test]
#[ignore = "needs the system video encoder, which sandboxes hide"]
fn an_unfinished_file_is_playable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.mp4");
    let mut writer = writer(path.clone());
    writer.push_frame(frame(100), START);
    feed(&mut writer, 0, 12 * SECOND, false);

    let crashed = dir.path().join("crashed.mp4");
    std::fs::copy(&path, &crashed).unwrap();
    let (video, audio, _) = inspect(&crashed);
    writer.finish(START + 12 * SECOND).unwrap();
    assert!(video >= 5.0, "video lasts {video}");
    assert!(audio >= 5.0, "audio lasts {audio}");
}

#[test]
#[ignore = "needs the system video encoder, which sandboxes hide"]
fn a_moving_picture_lasts_until_stop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.mp4");
    let mut writer = writer(path.clone());
    for step in 0..60 {
        writer.push_frame(frame(step as u8 * 3 + 16), START + step * SECOND / 30);
        writer.push_audio(&tone(START + step * SECOND / 30));
        std::thread::sleep(Duration::from_millis(3));
    }
    writer.finish(START + 2 * SECOND).unwrap();
    let (video, ..) = inspect(&path);
    assert!((video - 2.0).abs() < 0.005, "video lasts {video}");
}

#[test]
fn strips_above_a_page_are_a_part_of_its_window() {
    let window = |id, pid, title: &str, [x, y, width, height]: [f64; 4]| {
        let info = WindowInfo {
            id,
            app_name: "App".into(),
            title: title.into(),
            bounds: Rect {
                x,
                y,
                width,
                height,
            },
        };
        (pid, info)
    };
    let join = |windows| {
        join_strips(windows)
            .into_iter()
            .map(
                |WindowInfo {
                     id, title, bounds, ..
                 }| {
                    (id, title, [bounds.x, bounds.y, bounds.width, bounds.height])
                },
            )
            .collect::<Vec<_>>()
    };

    // What Chromium has in full screen on the second display.
    let chromium = vec![
        window(1, 7, "", [2560.0, 0.0, 2560.0, 132.0]),
        window(2, 7, "", [2560.0, 0.0, 2560.0, 41.0]),
        window(3, 7, "", [2560.0, 41.0, 2560.0, 47.0]),
        window(9, 8, "Other", [0.0, 25.0, 800.0, 600.0]),
        window(4, 7, "Page", [2560.0, 88.0, 2560.0, 1352.0]),
    ];
    assert_eq!(
        join(chromium),
        [
            (4, "Page".into(), [2560.0, 0.0, 2560.0, 1440.0]),
            (9, "Other".into(), [0.0, 25.0, 800.0, 600.0]),
        ]
    );

    // Another app, another width, a gap, and two windows that share the display.
    let separate = vec![
        window(1, 8, "", [0.0, 0.0, 1000.0, 88.0]),
        window(2, 7, "", [0.0, 0.0, 900.0, 88.0]),
        window(3, 7, "", [0.0, 0.0, 1000.0, 50.0]),
        window(4, 7, "Page", [0.0, 88.0, 1000.0, 800.0]),
        window(5, 9, "Top", [0.0, 25.0, 1000.0, 400.0]),
        window(6, 9, "Bottom", [0.0, 425.0, 1000.0, 400.0]),
    ];
    assert_eq!(join(separate.clone()).len(), separate.len());
}

// ---- Clicks ----

fn clicks() -> Clicks {
    // An area at (100, 50) of the display.
    Clicks::new(&DISPLAY, 2.0, &area(200, 100, 640, 480))
}

#[test]
fn a_click_is_shown_where_and_as_long_as_the_button_is_down() {
    let mut clicks = clicks();
    let pointer = (DISPLAY.x + 110.0, DISPLAY.y + 70.0);
    let ms = |time| time * MILLISECOND;
    // The clicks from before the recording don't count.
    clicks.update(ms(0), false, 7, pointer);
    assert_eq!(clicks.at(ms(0)), None);

    clicks.update(ms(10), true, 8, pointer);
    clicks.update(ms(500), true, 8, (pointer.0 + 1.0, pointer.1));
    clicks.update(ms(510), false, 8, pointer);
    // Frames ask for the time they show, which is in the past.
    assert_eq!(clicks.at(ms(9)), None);
    assert_eq!(clicks.at(ms(499)), Some((20.0, 40.0)));
    assert_eq!(clicks.at(ms(505)), Some((22.0, 40.0)));
    assert_eq!(clicks.at(ms(510)), None);
}

#[test]
fn a_tap_between_two_looks_at_the_mouse_is_shown() {
    let mut clicks = clicks();
    clicks.update(0, false, 7, (0.0, 0.0));
    clicks.update(10 * MILLISECOND, false, 8, (0.0, 0.0));
    assert!(clicks.at(100 * MILLISECOND).is_some());
    clicks.update(200 * MILLISECOND, false, 8, (0.0, 0.0));
    assert_eq!(clicks.at(200 * MILLISECOND), None);
}

fn luma(buffer: &CVPixelBuffer, x: usize, y: usize) -> u8 {
    use objc2_core_video::*;
    unsafe {
        CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        let value = *CVPixelBufferGetBaseAddressOfPlane(buffer, 0)
            .cast::<u8>()
            .add(y * CVPixelBufferGetBytesPerRowOfPlane(buffer, 0) + x);
        CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        value
    }
}

#[test]
fn the_circle_is_black_with_white_edges_and_leaves_the_frame_alone() {
    let frame = frame(100);
    let drawn = clicks().draw(&frame, (160.0, 120.0)).unwrap();
    for (x, brightness) in [(160, 100), (117, 16), (110, 100)] {
        assert_eq!(luma(&drawn, x, 120), brightness, "at {x}");
    }
    // The edges are thin, so they are smoothed.
    assert!(luma(&drawn, 114, 120) > 190 && luma(&drawn, 119, 120) > 190);
    assert!((0..320).all(|x| luma(&frame, x, 120) == 100));
}

#[test]
fn a_circle_over_the_edge_is_cut_off() {
    let frame = frame(100);
    for center in [(0.0, 0.0), (320.0, 240.0), (-5000.0, 120.0), (1e9, 1e9)] {
        assert!(clicks().draw(&frame, center).is_some());
    }
    let drawn = clicks().draw(&frame, (0.0, 0.0)).unwrap();
    assert_eq!(luma(&drawn, 42, 0), 16);
}

#[test]
#[ignore = "needs the system video encoder, which sandboxes hide"]
fn a_click_on_a_static_screen_gets_its_own_frames() {
    let folder = tempfile::tempdir().unwrap();
    let mut writer = writer(folder.path().join("clicks.mp4"));
    writer.clicks = Some(clicks());
    writer.push_frame(frame(100), START);
    let shown = |writer: &mut Writer, time, down| {
        let clicks = writer.clicks.as_mut().unwrap();
        clicks.update(
            START + time,
            down,
            0,
            (DISPLAY.x + 180.0, DISPLAY.y + 110.0),
        );
        writer.follow(START + time);
        writer.last_time
    };
    assert_eq!(shown(&mut writer, SECOND / 2, false), 0);
    assert_eq!(shown(&mut writer, SECOND, true), SECOND);
    assert_eq!(shown(&mut writer, SECOND * 3 / 2, true), SECOND);
    assert_eq!(shown(&mut writer, SECOND * 2, false), SECOND * 2);
}
