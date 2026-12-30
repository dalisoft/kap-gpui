use super::*;
use crate::{VideoInfo, hw::Hardware};
use std::{
    sync::{Mutex, OnceLock, atomic::AtomicUsize, atomic::Ordering},
    thread,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The first seconds of `input@2x.mp4`. GIFs are decoded from the beginning, so the complete
/// file would take most of the suite's time.
fn short_clip() -> PathBuf {
    static CLIP: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    CLIP.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("short.mp4");
        let status = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap())
            .args(["-v", "error", "-t", "5", "-i"])
            .arg(fixture("input@2x.mp4"))
            .args(["-c", "copy"])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(status.success());
        (dir, clip)
    })
    .1
    .clone()
}

fn options(format: Format, input: &str, size: (u32, u32), trim: (f64, f64)) -> ConversionOptions {
    ConversionOptions {
        input: fixture(input),
        format,
        start: trim.0,
        end: trim.1,
        width: size.0,
        height: size.1,
        fps: 15,
        should_crop: true,
        mute: false,
        edit_service: None,
        keys: None,
    }
}

fn software() -> Tools {
    Tools::find(false, &CancelToken::new()).unwrap()
}

/// Converts in an empty folder and checks that only the export remains in it.
fn export_with(tools: &Tools, options: &ConversionOptions) -> (VideoInfo, Vec<u8>, Vec<Progress>) {
    let dir = tempfile::tempdir().unwrap();
    let output = dir
        .path()
        .join("100%d done")
        .with_extension(options.format.extension());
    let reports = Mutex::new(Vec::new());
    let result = tools
        .convert(
            options,
            &Settings::default(),
            &output,
            &|progress| reports.lock().unwrap().push(progress),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(result, output);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    (
        ffmpeg::probe(&output).unwrap(),
        fs::read(&output).unwrap(),
        reports.into_inner().unwrap(),
    )
}

fn export(options: &ConversionOptions) -> (VideoInfo, Vec<Progress>) {
    let (info, _, reports) = export_with(&software(), options);
    (info, reports)
}

fn assert_media(info: &VideoInfo, codec: &str, size: (u32, u32), fps: f64, duration: f64) {
    assert_eq!(info.codec, codec);
    assert_eq!((info.width, info.height), size);
    assert!((info.fps - fps).abs() < 0.1, "{info:?}");
    assert!((info.duration - duration).abs() < 0.25, "{info:?}");
}

fn audio_codec(file: &[u8]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    fs::write(&path, file).unwrap();
    let output = ffmpeg::command(ffmpeg::ffprobe_path().unwrap())
        .args(["-v", "error", "-select_streams", "a:0"])
        .args(["-show_entries", "stream=codec_name", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

// Arguments, compared literally with what main/converters/h264.ts builds.

fn joined(args: &[OsString]) -> String {
    let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
    args.join(" ")
}

fn sample(format: Format) -> ConversionOptions {
    ConversionOptions {
        input: "/in.mp4".into(),
        fps: 30,
        ..options(format, "", (469, 839), (30.0, 43.5))
    }
}

const SOFTWARE: Encoder = Encoder::Software { libaom: true };

#[test]
fn software_arguments_match_the_original() {
    let video = |options: &ConversionOptions| {
        joined(&video_args(options, SOFTWARE, true, Path::new("/out.mp4")))
    };
    assert_eq!(
        video(&sample(Format::Mp4)),
        "-ss 30 -i /in.mp4 -t 13.5 -s 470x840 -r 30 /out.mp4"
    );
    assert_eq!(
        video(&sample(Format::Hevc)),
        "-i /in.mp4 -r 30 -c:a libopus -tag:v hvc1 -s 470x840 -ss 30 -to 43.5 -c:v libx265 -preset medium /out.mp4"
    );
    assert_eq!(
        video(&sample(Format::Av1)),
        "-i /in.mp4 -r 30 -c:v libaom-av1 -c:a libopus -crf 34 -b:v 0 -strict experimental -cpu-used 4 -row-mt 1 -tiles 2x2 -s 470x840 -ss 30 -to 43.5 /out.mp4"
    );

    let whole = |format| ConversionOptions {
        width: 640,
        height: 480,
        should_crop: false,
        mute: true,
        ..sample(format)
    };
    assert_eq!(video(&whole(Format::Mp4)), "-i /in.mp4 -r 30 -an /out.mp4");
    assert_eq!(
        video(&whole(Format::Hevc)),
        "-i /in.mp4 -r 30 -c:a libopus -tag:v hvc1 -an -c:v libx265 -preset medium /out.mp4"
    );
    // Odd dimensions are resized without a crop too.
    let odd = ConversionOptions {
        width: 641,
        ..whole(Format::Mp4)
    };
    assert_eq!(
        video(&odd),
        "-ss 30 -i /in.mp4 -t 13.5 -s 642x480 -r 30 -an /out.mp4"
    );

    let webm = joined(&webm_args(&sample(Format::Webm), Path::new("/out.webm")));
    let (start, rest) = webm.split_once(" -deadline ").unwrap();
    assert!(start.starts_with("-i /in.mp4 -threads "));
    assert_eq!(
        rest,
        "good -b:v 1M -codec:v vp9 -codec:a vorbis -ac 2 -strict -2 -r 30 -s 470x840 -ss 30 -to 43.5 /out.webm"
    );
    assert_eq!(
        joined(&apng_args(&sample(Format::Apng), true, Path::new("/o"))),
        "-i /in.mp4 -vf fps=30,scale=469:839:flags=lanczos -plays 0 -ss 30 -to 43.5 /o"
    );
    assert_eq!(
        joined(&apng_args(&whole(Format::Apng), false, Path::new("/o"))),
        "-i /in.mp4 -vf fps=30 -plays 1 -an /o"
    );
    // A trimmed start is the one difference from the original.
    let gif = sample(Format::Gif);
    assert_eq!(
        joined(&palette_args(&gif, Path::new("/p"))),
        "-i /in.mp4 -vf fps=30,scale=469:839:flags=lanczos,trim=start=30:duration=13.5,palettegen /p"
    );
    let from_zero = ConversionOptions {
        start: 0.0,
        ..sample(Format::Gif)
    };
    assert_eq!(
        joined(&palette_args(&from_zero, Path::new("/p"))),
        "-i /in.mp4 -vf fps=30,scale=469:839:flags=lanczos,palettegen -ss 0 -to 43.5 /p"
    );
    assert_eq!(
        joined(&palette_args(&whole(Format::Gif), Path::new("/p"))),
        "-i /in.mp4 -vf fps=30,palettegen /p"
    );
    assert_eq!(
        joined(&gif_args(
            &gif,
            Some(Path::new("/p")),
            true,
            Path::new("/o")
        )),
        "-i /in.mp4 -i /p -filter_complex fps=30,scale=469:839:flags=lanczos[x]; [x][1:v]paletteuse -loop 0 -ss 30 -to 43.5 /o"
    );
    assert_eq!(
        joined(&gif_args(&whole(Format::Gif), None, false, Path::new("/o"))),
        "-i /in.mp4 -vf fps=30 -loop -1 /o"
    );
}

#[test]
fn hardware_arguments() {
    let args = |format, backend| {
        joined(&video_args(
            &sample(format),
            Encoder::Hardware(backend),
            true,
            Path::new("/out.mp4"),
        ))
    };
    assert_eq!(
        args(Format::Hevc, Backend::VideoToolbox),
        "-i /in.mp4 -r 30 -c:a libopus -tag:v hvc1 -s 470x840 -ss 30 -to 43.5 -c:v hevc_videotoolbox -allow_sw 0 -q:v 50 -g 250 /out.mp4"
    );
    // VA-API scales before the upload.
    assert_eq!(
        args(Format::Mp4, Backend::Vaapi),
        "-ss 30 -i /in.mp4 -t 13.5 -r 30 -vf scale=470:840,format=nv12,hwupload -c:v h264_vaapi -rc_mode CQP -qp 24 -g 250 /out.mp4"
    );
    let av1 = args(Format::Av1, Backend::Nvenc);
    assert!(av1.contains("-c:v av1_nvenc") && !av1.contains("-crf"));
}

#[test]
fn seeking_depends_on_the_streams() {
    assert_eq!(
        joined(&seek_args(12.5, 1)),
        "-copyts -start_at_zero -noaccurate_seek -ss 12.5"
    );
    assert_eq!(
        joined(&seek_args(12.5, 2)),
        "-itsoffset 12.5 -noaccurate_seek -ss 12.5"
    );
}

#[test]
fn progress_reports() {
    let mut tracker = Tracker::new(10.0);
    assert_eq!(tracker.line("out_time_us=N/A"), None);
    assert_eq!(tracker.line("speed=N/A"), None);
    assert_eq!(tracker.line("progress=continue"), Some((None, None)));
    tracker.line("out_time_us=1000000");
    tracker.line("speed= 2.0x");
    assert_eq!(tracker.line("progress=continue"), Some((Some(0.1), None)));
    tracker.line("out_time_us=5000000");
    assert_eq!(
        tracker.line("progress=continue"),
        Some((Some(0.5), Some("2s".into())))
    );
    tracker.line("out_time_us=12000000");
    assert_eq!(
        tracker.line("progress=end"),
        Some((Some(1.0), Some("1s".into())))
    );
    assert_eq!(format_eta(59.9), "59s");
    assert_eq!(format_eta(179.0), "2m");
    assert_eq!(format_eta(7300.0), "2h");
}

// Real exports.

#[test]
fn mp4_with_and_without_sound() {
    let mut options = options(Format::Mp4, "input@2x.mp4", (469, 839), (30.0, 36.5));
    options.fps = 39;
    let (info, bytes, reports) = export_with(&software(), &options);
    assert_media(&info, "h264", (470, 840), 39.0, 6.5);
    assert_eq!(audio_codec(&bytes), "aac");
    assert!(reports.iter().all(|report| report.label == "Converting"));
    let fractions: Vec<_> = reports.iter().filter_map(|r| r.fraction).collect();
    assert!(fractions.is_sorted());
    assert!(*fractions.last().unwrap() > 0.95);
    assert!(reports.iter().any(|report| report.eta.is_some()));

    options.mute = true;
    options.end = 32.0;
    assert!(!export(&options).0.has_audio);
}

#[test]
fn odd_dimensions_are_resized_without_a_crop() {
    let mut options = options(Format::Mp4, "input.mp4", (255, 143), (11.5, 14.0));
    options.should_crop = false;
    let (info, _) = export(&options);
    assert_media(&info, "h264", (256, 144), 15.0, 2.5);
    assert!(!info.has_audio);
}

#[test]
fn containers_accept_the_audio() {
    for (format, video, audio, size) in [
        (Format::Hevc, "hevc", "opus", (236, 132)),
        (Format::Av1, "av1", "opus", (236, 132)),
        (Format::Webm, "vp9", "vorbis", (236, 132)),
        (Format::Apng, "apng", "", (235, 131)),
        (Format::Gif, "gif", "", (235, 131)),
    ] {
        // GIF delays are whole hundredths of a second, so 15 fps would not be exact.
        let options = ConversionOptions {
            fps: 10,
            input: short_clip(),
            ..options(format, "", (235, 131), (1.0, 3.0))
        };
        let (info, bytes, _) = export_with(&software(), &options);
        assert_eq!(info.codec, video);
        assert_eq!((info.width, info.height), size);
        assert!((info.fps - 10.0).abs() < 0.1, "{info:?}");
        assert_eq!(audio_codec(&bytes), audio);
        // FFmpeg states no duration for APNG; `probe` measures it.
        assert!((info.duration - 2.0).abs() < 0.25, "{info:?}");
    }
}

/// Every packet with its time and checksum.
fn packets(file: &[u8]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    fs::write(&path, file).unwrap();
    let output = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap())
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0", "-c", "copy", "-f", "framemd5", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn seeking_changes_no_packet() {
    let dir = tempfile::tempdir().unwrap();
    let make = |name: &str, extra: &[&str]| {
        let file = dir.path().join(name);
        // Uneven frame times with a gap at 5 s, like a recording of a mostly static screen.
        let select = "select='gt(random(1),0.3)*not(between(t,4.9,5.4))'";
        let status = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap())
            .args(["-v", "error", "-f", "lavfi"])
            .args(["-i", "testsrc2=s=192x108:r=60", "-f", "lavfi"])
            .args(["-i", "sine=b=4:r=48000", "-t", "8", "-vf", select])
            .args(["-fps_mode", "passthrough", "-c:v", "libx264", "-g", "60"])
            // The decoder fills PNS bands with random noise, different after every seek.
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-aac_pns", "0"])
            .args(extra)
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        file
    };
    let sound = make("sound.mp4", &[]);
    let silent = make("silent.mp4", &["-an"]);
    let matroska = make("sound.mkv", &[]);

    let tools = software();
    let mut plain = software();
    plain.ffprobe = None;
    for (input, args) in [
        (&sound, "-itsoffset"),
        (&silent, "-copyts"),
        (&matroska, ""),
    ] {
        // One trim starts inside the gap.
        for start in [3.3, 5.0] {
            for format in [Format::Hevc, Format::Webm, Format::Apng] {
                let options = ConversionOptions {
                    input: input.clone(),
                    fps: 25,
                    ..options(format, "", (96, 54), (start, 6.7))
                };
                let seek = tools.seek(&options, &CancelToken::new()).unwrap();
                assert!(joined(&seek).starts_with(args) && seek.is_empty() == args.is_empty());
                let (_, expected, _) = export_with(&plain, &options);
                let (_, actual, _) = export_with(&tools, &options);
                assert_eq!(packets(&actual), packets(&expected), "{options:?}");
            }
        }
    }
}

#[test]
fn svt_replaces_a_missing_libaom() {
    // Kap's own build has libaom instead; the fallback is for builds from elsewhere.
    let encoders = ffmpeg::encoders(&software().ffmpeg).unwrap();
    if !encoders.contains("libsvtav1") {
        eprintln!("skipped: this ffmpeg has no SVT-AV1");
        return;
    }
    let options = &options(Format::Av1, "input@2x.mp4", (235, 131), (1.0, 3.0));
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.mp4");
    let args = video_args(options, Encoder::Software { libaom: false }, true, &output);
    software()
        .own(&args, options, "", &|_| {}, &CancelToken::new())
        .unwrap();
    let info = ffmpeg::probe(&output).unwrap();
    assert_media(&info, "av1", (236, 132), 15.0, 2.0);
    assert!(info.has_audio);
}

/// 6 s at 10 fps: 2 s red, then 2 s of blue shades, then 2 s green.
fn color_clip(dir: &Path) -> PathBuf {
    let file = dir.join("colors.mp4");
    let status = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap())
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=red:s=64x36:r=10:d=2",
        ])
        .args(["-f", "lavfi", "-i"])
        .arg(
            "gradients=s=64x36:r=10:d=2:c0=0x000020:c1=0x4060ff:x0=0:y0=0:x1=63:y1=0:speed=0.00001",
        )
        .args(["-f", "lavfi", "-i", "color=green:s=64x36:r=10:d=2"])
        .args(["-filter_complex", "concat=n=3,format=yuv420p"])
        .args(["-c:v", "libx264", "-crf", "1"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(status.success());
    file
}

/// The colors of a palette as RGB.
fn palette_colors(palette: &Path) -> Vec<[u8; 3]> {
    let output = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap())
        .args(["-v", "error", "-i"])
        .arg(palette)
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let (colors, _) = output.stdout.as_chunks::<4>();
    colors
        .iter()
        .filter(|color| color[3] == 255)
        .map(|color| [color[0], color[1], color[2]])
        .collect()
}

/// Kap 3.x lost the palette of every GIF with a trimmed start.
#[test]
fn trimmed_gifs_get_the_colors_of_their_part() {
    let dir = tempfile::tempdir().unwrap();
    let input = color_clip(dir.path());
    let is_red = |color: &[u8; 3]| color[0] > 128 && color[2] < 64;
    let is_green = |color: &[u8; 3]| color[1] > 100 && color[2] < 64;
    let tools = software();
    // The last trim is shorter than half a frame.
    for (start, end) in [(2.0, 4.0), (2.5, 3.5), (3.0, 3.01)] {
        let options = ConversionOptions {
            fps: 10,
            input: input.clone(),
            ..options(Format::Gif, "", (64, 36), (start, end))
        };
        let palette = dir.path().join(format!("{start}.png"));
        let mut args = tools.seek(&options, &CancelToken::new()).unwrap();
        assert!(!args.is_empty());
        args.extend(palette_args(&options, &palette));
        tools
            .own(&args, &options, "", &|_| {}, &CancelToken::new())
            .unwrap();
        let colors = palette_colors(&palette);
        assert!(colors.len() > 10, "{start}: {colors:?}");
        assert!(
            !colors.iter().any(|c| is_red(c) || is_green(c)),
            "{start}: {colors:?}"
        );

        // Compare the export with its source, frame by frame.
        let output = dir.path().join("trimmed.gif");
        tools
            .convert(
                &options,
                &Settings::default(),
                &output,
                &|_| {},
                &CancelToken::new(),
            )
            .unwrap();
        let pixels = |file: &Path, after: &[&str]| {
            let output = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap())
                .args(["-v", "error"])
                .arg("-i")
                .arg(file)
                .args(after)
                .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .output()
                .unwrap();
            assert!(output.status.success());
            output.stdout
        };
        let (start, end) = (start.to_string(), end.to_string());
        let expected = pixels(&input, &["-vf", "fps=10", "-ss", &start, "-to", &end]);
        let actual = pixels(&output, &["-fps_mode", "passthrough"]);
        assert_eq!(actual.len(), expected.len());
        let error: u64 = actual
            .iter()
            .zip(&expected)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        let mean = error as f64 / actual.len() as f64;
        assert!(mean < 2.0, "{start}: {mean}");
    }
}

#[test]
fn gif_compression_is_optional() {
    let mut options = options(Format::Gif, "", (510, 286), (1.0, 4.0));
    options.input = short_clip();
    options.fps = 10;
    let mut tools = software();
    let (_, compressed, reports) = export_with(&tools, &options);
    let is_compressing = |report: &Progress| report.label == "Compressing";
    assert_eq!(reports.iter().any(is_compressing), tools.gifsicle.is_some());
    tools.gifsicle = None;
    let (info, plain, reports) = export_with(&tools, &options);
    assert_media(&info, "gif", (510, 286), 10.0, 3.0);
    assert!(!reports.iter().any(is_compressing));
    assert!(plain.len() >= compressed.len());
}

#[test]
fn crop_trims_and_keeps_the_sound() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("cropped.mp4");
    let options = options(Format::Gif, "input@2x.mp4", (301, 201), (2.0, 4.0));
    let labels = Mutex::new(Vec::new());
    software()
        .crop(
            &options,
            &Settings::default(),
            &output,
            &|progress| labels.lock().unwrap().push(progress.label),
            &CancelToken::new(),
        )
        .unwrap();
    let info = ffmpeg::probe(&output).unwrap();
    assert_eq!((info.width, info.height), (302, 202));
    assert!((info.duration - 2.0).abs() < 0.1);
    assert!(info.has_audio);
    assert!(labels.lock().unwrap().iter().all(|l| l == "Cropping"));
}

#[test]
fn plugin_arguments_run_as_given() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("reversed.mp4").display().to_string();
    let input = fixture("input@2x.mp4").display().to_string();
    let args: Vec<String> = [
        "-t",
        "1",
        "-i",
        &input,
        "-an",
        "-vf",
        "scale=64:-2",
        &output,
    ]
    .map(Into::into)
    .into();
    let run = || run_ffmpeg(&args, 1.0, "Reversing", &|_| {}, &CancelToken::new());
    run().unwrap();
    let before = fs::read(&output).unwrap();
    // Neither overwrites nor waits for an answer.
    let error = run().unwrap_err();
    assert!(error.to_string().contains("already exists"), "{error}");
    assert_eq!(fs::read(&output).unwrap(), before);
}

#[test]
fn failure_keeps_the_previous_export() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.mp4");
    fs::write(&output, "previous").unwrap();
    let mut tools = software();
    // The whole ladder runs and the last error is the useful one.
    tools.detected.hardware = Hardware {
        hevc: Some(Backend::Nvenc),
        decode: Some(Backend::Nvenc),
        ..Default::default()
    };
    let options = options(Format::Hevc, "corrupt.mp4", (100, 100), (0.0, 1.0));
    let error = tools
        .convert(
            &options,
            &Settings::default(),
            &output,
            &|_| {},
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("moov atom not found"), "{error}");
    assert_eq!(fs::read(&output).unwrap(), b"previous");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn cancel_is_prompt_and_leaves_nothing() {
    // Clearing away a killed ffmpeg takes a while on busy CI machines, those with Windows longest.
    let limit = Duration::from_secs(if cfg!(windows) { 20 } else { 5 });
    for format in [Format::Hevc, Format::Gif] {
        // Such a machine also stops for half a minute at times, but not again and again.
        let prompt = (0..3).any(|_| {
            let elapsed = cancel_export(format);
            eprintln!("{format:?} took {elapsed:?}");
            elapsed < limit
        });
        assert!(prompt, "canceling {format:?} took more than {limit:?}");
    }
}

/// Returns how long it took to cancel a running export.
fn cancel_export(format: Format) -> Duration {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out").with_extension(format.extension());
    let options = options(format, "input@2x.mp4", (1920, 1080), (0.0, 60.0));
    let cancel = CancelToken::new();
    let reports = AtomicUsize::new(0);
    let elapsed = thread::scope(|scope| {
        let job = scope.spawn(|| {
            software().convert(
                &options,
                &Settings::default(),
                &output,
                &|_| {
                    reports.fetch_add(1, Ordering::Relaxed);
                },
                &cancel,
            )
        });
        while reports.load(Ordering::Relaxed) == 0 {
            assert!(!job.is_finished());
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(300));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        let canceled = Instant::now();
        cancel.cancel();
        assert!(job.join().unwrap().unwrap_err().is_canceled());
        canceled.elapsed()
    });
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    elapsed
}

/// Stands in for a GPU: logs every call and fails those that match `fails`. Hardware encodes
/// that do not fail are done by libx264 or libx265.
#[cfg(unix)]
fn fake_gpu(dir: &Path, fails: &str) -> Tools {
    let mut tools = software();
    let script = format!(
        r#"#!/bin/bash
real='{}'
case "$*" in *-encoders*) exec "$real" "$@";; esac
echo "$*" >> '{}'
for last; do :; done
case "$*" in {fails}) echo partial > "$last"; echo "GPU failure" >&2; exit 1;; esac
args=()
while (($#)); do
  case "$1" in
    -hwaccel|-allow_sw|-q:v) shift;;
    h264_videotoolbox) args+=(libx264);;
    hevc_videotoolbox) args+=(libx265);;
    *) args+=("$1");;
  esac
  shift
done
exec "$real" "${{args[@]}}"
"#,
        tools.ffmpeg.display(),
        dir.join("log").display(),
    );
    let program = dir.join("ffmpeg");
    hw::tests::write_script(&program, &script);
    tools.ffmpeg = program;
    tools.detected.hardware = Hardware {
        h264: Some(Backend::VideoToolbox),
        hevc: Some(Backend::VideoToolbox),
        av1: None,
        decode: Some(Backend::VideoToolbox),
    };
    tools
}

#[cfg(unix)]
#[test]
fn retries_with_less_hardware() {
    for format in [Format::Mp4, Format::Hevc] {
        let options = ConversionOptions {
            mute: true,
            ..options(format, "input.mp4", (320, 180), (1.0, 2.0))
        };
        let (expected, expected_bytes, _) = export_with(&software(), &options);
        // (decode, encode) per attempt
        for (fails, attempts) in [
            ("nothing", &[(true, true)][..]),
            ("*-hwaccel*", &[(true, true), (false, true)]),
            (
                "*_videotoolbox*",
                &[(true, true), (false, true), (false, false)],
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let tools = fake_gpu(dir.path(), fails);
            let (info, bytes, _) = export_with(&tools, &options);
            let log = fs::read_to_string(dir.path().join("log")).unwrap();
            let actual: Vec<_> = log
                .lines()
                .map(|line| {
                    assert_eq!(line.contains("-xerror"), line.contains("-hwaccel"));
                    (line.contains("-hwaccel"), line.contains("_videotoolbox"))
                })
                .collect();
            assert_eq!(actual, attempts, "{fails}: {log}");
            assert_eq!(info, expected);
            if attempts.last() == Some(&(false, false)) {
                // The fallback is the plain software export, byte for byte.
                assert!(bytes == expected_bytes);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn settings_turn_hardware_off() {
    let dir = tempfile::tempdir().unwrap();
    let tools = fake_gpu(dir.path(), "nothing");
    let options = options(Format::Mp4, "input.mp4", (320, 180), (1.0, 2.0));
    for (hardware_encode, hardware_decode) in [(false, false), (true, false), (false, true)] {
        let settings = Settings {
            hardware_encode,
            hardware_decode,
            ..Default::default()
        };
        let _ = fs::remove_file(dir.path().join("log"));
        let output = dir.path().join("out.mp4");
        tools
            .convert(&options, &settings, &output, &|_| {}, &CancelToken::new())
            .unwrap();
        let log = fs::read_to_string(dir.path().join("log")).unwrap();
        assert_eq!(log.contains("_videotoolbox"), hardware_encode);
        assert_eq!(log.contains("-hwaccel"), hardware_decode);
    }
}

/// Times of the frames in which something white is near the given height, and the frame count.
fn white_frames(file: &Path, size: (u32, u32), y: f64) -> (Vec<usize>, usize) {
    let output = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap())
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-fps_mode", "passthrough"])
        .args(["-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let (width, height) = (size.0 as usize, size.1 as usize);
    let frames = output.stdout.chunks(width * height);
    let count = frames.len();
    let rows = |frame: &[u8]| {
        frame
            .chunks(width)
            .enumerate()
            .filter(|(_, row)| row.iter().any(|&gray| gray > 180))
            .map(|(row, _)| row)
            .collect::<Vec<_>>()
    };
    let white = frames
        .enumerate()
        .filter_map(|(index, frame)| {
            let rows = rows(frame);
            let middle = (rows.first()? + rows.last()?) as f64 / 2.0 / height as f64;
            assert!((middle - y).abs() < 0.05, "{index}: {middle}");
            Some(index)
        })
        .collect();
    (white, count)
}

/// Every format, whole and trimmed, with and without sound, which FFmpeg seeks differently.
#[test]
fn key_presses_are_drawn_at_their_time() {
    let dir = tempfile::tempdir().unwrap();
    let video = |name: &str, sound: bool| {
        let file = dir.path().join(name);
        let mut command = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap());
        command.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=black:s=320x180:r=10",
        ]);
        if sound {
            command.args(["-f", "lavfi", "-i", "sine"]);
        }
        let status = command
            .args(["-t", "6", "-pix_fmt", "yuv420p"])
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        file
    };
    let inputs = [video("silent.mp4", false), video("sound.mp4", true)];
    let caption = |start: f64, end: f64| crate::keys::Caption {
        start,
        end,
        text: "MMMM".into(),
    };
    let keys = crate::keys::Overlay {
        captions: std::sync::Arc::new(vec![
            caption(1.0, 2.0),
            caption(3.0, 3.5),
            caption(4.5, 9.0),
        ]),
        frame: (320, 180),
        center: (0.5, 0.25),
    };
    let trims = [
        // Whole, from the middle of a caption, and after a long silence.
        ((0.0, 6.0), [(10, 20), (30, 35), (45, 60)].as_slice()),
        ((1.5, 4.0), &[(0, 5), (15, 20)]),
        ((3.2, 6.0), &[(0, 3), (13, 28)]),
    ];
    thread::scope(|scope| {
        for format in Format::ALL {
            let (inputs, keys, dir) = (&inputs, &keys, dir.path());
            scope.spawn(move || {
                for (input, sound) in inputs.iter().zip([false, true]) {
                    for ((start, end), expected) in trims {
                        let whole = (start, end) == (0.0, 6.0);
                        let mut options = ConversionOptions {
                            input: input.clone(),
                            fps: 10,
                            should_crop: !whole,
                            ..options(format, "", (320, 180), (start, end))
                        };
                        let name = format!("{sound}-{start}-{}", format.id());
                        let mut frames = |keys| {
                            options.keys = keys;
                            // `with_extension` would cut the name at the point of the time.
                            let output = dir.join(format!("{name}.{}", format.extension()));
                            software()
                                .convert(
                                    &options,
                                    &Settings::default(),
                                    &output,
                                    &|_| {},
                                    &CancelToken::new(),
                                )
                                .unwrap();
                            white_frames(&output, (320, 180), 0.25)
                        };
                        let (none, plain) = frames(None);
                        assert!(none.is_empty());
                        let (white, count) = frames(Some(keys.clone()));
                        assert_eq!(count, plain, "{name}");
                        let expected: Vec<_> =
                            expected.iter().flat_map(|&(from, to)| from..to).collect();
                        // FFmpeg rounds times to the nearest frame of the export.
                        let wrong = |a: &[usize], b: &[usize]| {
                            a.iter().filter(|frame| !b.contains(frame)).count()
                        };
                        let wrong = wrong(&white, &expected) + wrong(&expected, &white);
                        assert!(wrong <= 3, "{name}: {white:?} of {count}");
                    }
                }
            });
        }
    });
}

#[test]
fn key_presses_come_before_other_filters() {
    let keys = crate::keys::Overlay {
        captions: std::sync::Arc::new(vec![crate::keys::Caption {
            start: 0.0,
            end: 1.0,
            text: "a".into(),
        }]),
        frame: (640, 480),
        center: (0.5, 0.0),
    };
    let keys = Track::new(&keys, 0.0, 2.0, 0.0).unwrap().unwrap();
    let args = |args: &str| {
        let args = joined(&keys.add_to(args.split(' ').map(OsString::from).collect()));
        let list = args.split(' ').find(|arg| arg.ends_with("keys.txt"));
        // The left edge depends on the font.
        let args = args.replace(list.unwrap(), "/k");
        args.replace(&format!("overlay={}:", keys.left), "overlay=L:")
    };
    assert_eq!(
        args("-ss 1 -i /in -t 2 -s 10x10 /out"),
        "-ss 1 -i /in -f concat -safe 0 -i /k -t 2 -s 10x10 -filter_complex [0:v][1:v]overlay=L:0 /out"
    );
    assert_eq!(
        args("-i /in -vf fps=1 /out"),
        "-i /in -f concat -safe 0 -i /k -filter_complex [0:v][1:v]overlay=L:0[keys];[keys]fps=1 /out"
    );
    assert_eq!(
        args("-i /in -i /p -filter_complex [0:v]fps=1[x];[x][1:v]paletteuse /out"),
        "-i /in -i /p -f concat -safe 0 -i /k -filter_complex [0:v][2:v]overlay=L:0[keys];[keys]fps=1[x];[x][1:v]paletteuse /out"
    );
}
