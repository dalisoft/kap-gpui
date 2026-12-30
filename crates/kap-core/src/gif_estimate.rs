use crate::{
    CancelToken, ConversionOptions, Error, Result, ffmpeg,
    keys::Track,
    process::{Job, run},
    settings::Settings,
};
use std::{
    ffi::OsString,
    panic::resume_unwind,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const STEP_TIMEOUT: Duration = Duration::from_secs(15);
/// Decoded frames FFmpeg may hold, over all samples, so that one decode gives both the palette
/// and the GIF.
const BUFFER_BYTES: u64 = 512 << 20;

/// Estimated GIF size in bytes from short sample encodes.
pub fn estimate(
    options: &ConversionOptions,
    settings: &Settings,
    cancel: &CancelToken,
) -> Result<u64> {
    Estimator {
        ffmpeg: ffmpeg::ffmpeg_path()?,
        gifsicle: ffmpeg::gifsicle_path(),
        temporary_root: std::env::temp_dir(),
        buffer_bytes: BUFFER_BYTES,
    }
    .estimate(options, settings, cancel)
}

struct Estimator {
    ffmpeg: PathBuf,
    gifsicle: Option<PathBuf>,
    temporary_root: PathBuf,
    buffer_bytes: u64,
}

#[derive(Debug, PartialEq)]
struct Sample {
    start: f64,
    duration: f64,
}

/// Short clips are encoded completely, longer ones at the beginning, middle and end.
fn samples(options: &ConversionOptions) -> Result<Vec<Sample>> {
    let &ConversionOptions {
        start,
        end,
        width,
        height,
        fps,
        ..
    } = options;
    let valid = start.is_finite()
        && end.is_finite()
        && start >= 0.0
        && end > start
        && width > 0
        && height > 0
        && u64::from(width) * u64::from(height) <= 16_777_216
        && (1..=240).contains(&fps);
    if !valid {
        return Err(Error::other("Invalid GIF estimate options"));
    }
    let duration = end - start;
    if duration <= 3.0 {
        return Ok(vec![Sample { start, duration }]);
    }
    let at = |position| Sample {
        start: start + (duration - 1.0) * position,
        duration: 1.0,
    };
    Ok([0.0, 0.5, 1.0].map(at).into())
}

/// Memory needed to hold every scaled frame of a sample.
fn frame_bytes(options: &ConversionOptions, sample: &Sample) -> u64 {
    // The frame rate filter can add a frame at the end.
    let frames = (sample.duration * f64::from(options.fps)).ceil() as u64 + 1;
    frames.saturating_mul(u64::from(options.width) * u64::from(options.height) * 4)
}

fn list(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

impl Estimator {
    fn estimate(
        &self,
        options: &ConversionOptions,
        settings: &Settings,
        cancel: &CancelToken,
    ) -> Result<u64> {
        let samples = samples(options)?;
        cancel.check()?;
        let input = std::path::absolute(&options.input)?;
        let dir = tempfile::Builder::new()
            .prefix("kap-gif-estimate-")
            .tempdir_in(&self.temporary_root)?;
        // At most three samples, each in its own FFmpeg.
        let sizes: Vec<Result<u64>> = thread::scope(|scope| {
            let jobs: Vec<_> = samples
                .iter()
                .enumerate()
                .map(|(index, sample)| {
                    let files = dir.path().join(index.to_string());
                    let (input, count) = (&input, samples.len());
                    scope.spawn(move || {
                        self.sample(options, settings, input, sample, count, &files, cancel)
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|job| job.join().unwrap_or_else(|panic| resume_unwind(panic)))
                .collect()
        });
        let bytes = sizes.into_iter().sum::<Result<u64>>()?;
        let sampled: f64 = samples.iter().map(|sample| sample.duration).sum();
        let estimate = (bytes as f64 * (options.end - options.start) / sampled).round();
        if estimate < 1.0 {
            return Err(Error::other("Invalid GIF size estimate"));
        }
        Ok(estimate as u64)
    }

    /// Encodes one sample and returns its size. `files` is the path prefix for its outputs.
    #[allow(clippy::too_many_arguments)]
    fn sample(
        &self,
        options: &ConversionOptions,
        settings: &Settings,
        input: &Path,
        sample: &Sample,
        count: usize,
        files: &Path,
        cancel: &CancelToken,
    ) -> Result<u64> {
        let output = files.with_extension("gif");
        let palette = files.with_extension("png");
        let timeout = step_timeout(count);
        let filter = format!(
            "fps={},scale={}:{}:flags=lanczos",
            options.fps, options.width, options.height
        );
        // The sample's time begins at 0.
        let end = sample.start + sample.duration;
        let keys = match &options.keys {
            Some(keys) => Track::new(keys, sample.start, end, sample.start)?,
            None => None,
        };
        let with_keys = |args: Vec<OsString>| match &keys {
            Some(keys) => keys.add_to(args),
            None => args,
        };
        let mut source = list(&["-v", "error", "-nostdin", "-y"]);
        source.extend(list(&["-ss", &sample.start.to_string()]));
        source.extend(list(&["-t", &sample.duration.to_string()]));
        source.extend(["-i".into(), input.into()]);
        let repeat = if settings.loop_exports { "0" } else { "-1" };

        // Decoding dominates, so small samples are decoded once and split. Large ones take two
        // passes, which avoids holding every frame in memory.
        let buffer = self.buffer_bytes / count as u64;
        let graph = if frame_bytes(options, sample) <= buffer {
            format!("[0:v]{filter},split[x][y];[y]palettegen[p];[x][p]paletteuse")
        } else {
            let mut args = source.clone();
            args.extend(list(&["-vf", &format!("{filter},palettegen")]));
            args.push(palette.clone().into());
            step("ffmpeg", &self.ffmpeg, &with_keys(args), timeout, cancel)?;
            source.extend(["-i".into(), palette.into()]);
            format!("[0:v]{filter}[x];[x][1:v]paletteuse")
        };

        let mut args = source;
        args.extend(list(&[
            "-filter_complex_threads",
            "1",
            "-filter_complex",
            &graph,
            "-an",
            "-loop",
            repeat,
        ]));
        args.push(output.clone().into());
        step("ffmpeg", &self.ffmpeg, &with_keys(args), timeout, cancel)?;

        if let Some(gifsicle) = &self.gifsicle {
            let mut args = list(&["--batch"]);
            if settings.lossy_compression {
                args.push("--lossy=50".into());
            }
            args.push(output.clone().into());
            step("gifsicle", gifsicle, &args, timeout, cancel)?;
        }
        Ok(std::fs::metadata(&output)?.len())
    }
}

fn step_timeout(samples: usize) -> Duration {
    // Concurrent samples share the machine.
    STEP_TIMEOUT * samples as u32
}

fn step(
    tool: &str,
    program: &Path,
    args: &[OsString],
    timeout: Duration,
    cancel: &CancelToken,
) -> Result<()> {
    run(
        &Job {
            tool,
            program,
            args,
            timeout: Some(timeout),
            cancel,
        },
        |_| {},
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Format, convert};
    use std::{fs, sync::OnceLock, time::Instant};

    fn source() -> &'static Path {
        static SOURCE: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
        &SOURCE
            .get_or_init(|| {
                let dir = tempfile::tempdir().unwrap();
                let file = dir.path().join("input.mp4");
                let status = ffmpeg::command(ffmpeg::ffmpeg_path().unwrap())
                    .args(["-v", "error", "-f", "lavfi"])
                    .args(["-i", "testsrc2=size=256x192:rate=30"])
                    .args(["-t", "8", "-pix_fmt", "yuv420p"])
                    .arg(&file)
                    .status()
                    .unwrap();
                assert!(status.success());
                (dir, file)
            })
            .1
    }

    fn options(start: f64, end: f64) -> ConversionOptions {
        ConversionOptions {
            input: source().into(),
            format: Format::Gif,
            start,
            end,
            width: 128,
            height: 96,
            fps: 10,
            should_crop: true,
            mute: true,
            edit_service: None,
            keys: None,
        }
    }

    fn estimator(root: &Path) -> Estimator {
        Estimator {
            ffmpeg: ffmpeg::ffmpeg_path().unwrap(),
            gifsicle: ffmpeg::gifsicle_path(),
            temporary_root: root.into(),
            buffer_bytes: BUFFER_BYTES,
        }
    }

    fn is_empty(dir: &Path) -> bool {
        fs::read_dir(dir).unwrap().next().is_none()
    }

    #[test]
    fn samples_within_the_trim() {
        let sample = |start, duration| Sample { start, duration };
        assert_eq!(samples(&options(4.0, 6.0)).unwrap(), [sample(4.0, 2.0)]);
        assert_eq!(
            samples(&options(2.0, 10.0)).unwrap(),
            [sample(2.0, 1.0), sample(5.5, 1.0), sample(9.0, 1.0)]
        );
    }

    #[test]
    fn rejects_invalid_or_excessive_options() {
        let changes: [fn(&mut ConversionOptions); 9] = [
            |o| o.start = -1.0,
            |o| o.end = 0.0,
            |o| o.end = f64::NAN,
            |o| o.end = f64::INFINITY,
            |o| o.fps = 0,
            |o| o.fps = 241,
            |o| o.width = 0,
            |o| o.height = 0,
            |o| (o.width, o.height) = (8192, 8192),
        ];
        for change in changes {
            let mut options = options(0.0, 2.0);
            change(&mut options);
            assert!(samples(&options).is_err(), "{options:?}");
        }
    }

    #[test]
    fn size_rate_and_trim_change_the_estimate_and_nothing_is_left() {
        let root = tempfile::tempdir().unwrap();
        let estimator = estimator(root.path());
        let size = |options: &ConversionOptions| {
            estimator
                .estimate(options, &Settings::default(), &CancelToken::new())
                .unwrap()
        };
        let large = size(&options(0.0, 2.0));
        let small = size(&ConversionOptions {
            width: 64,
            height: 48,
            fps: 5,
            ..options(0.0, 2.0)
        });
        assert!(large > 1000 && large > small);
        assert!(large > size(&options(1.0, 1.5)));
        assert!(is_empty(root.path()));
    }

    #[test]
    fn one_and_two_passes_give_the_same_size() {
        let root = tempfile::tempdir().unwrap();
        let options = options(0.0, 8.0);
        let size = |buffer_bytes| {
            let estimator = Estimator {
                buffer_bytes,
                ..estimator(root.path())
            };
            estimator
                .estimate(&options, &Settings::default(), &CancelToken::new())
                .unwrap()
        };
        assert_eq!(size(BUFFER_BYTES), size(0));
    }

    #[test]
    fn is_close_to_a_real_export() {
        let dir = tempfile::tempdir().unwrap();
        let options = options(1.0, 7.0);
        for lossy_compression in [false, true] {
            let settings = Settings {
                lossy_compression,
                loop_exports: !lossy_compression,
                ..Default::default()
            };
            let cancel = CancelToken::new();
            let estimate = estimate(&options, &settings, &cancel).unwrap();
            let output = dir.path().join("full.gif");
            convert::convert(&options, &settings, &output, &|_| {}, &cancel).unwrap();
            let actual = fs::metadata(&output).unwrap().len();
            let ratio = estimate as f64 / actual as f64;
            assert!((0.5..2.0).contains(&ratio), "{estimate} vs {actual}");
        }
    }

    #[test]
    fn failure_and_cancellation_clean_up() {
        let root = tempfile::tempdir().unwrap();
        let estimator = estimator(root.path());
        let settings = Settings::default();
        let mut missing = options(0.0, 2.0);
        missing.input = root.path().join("missing.mp4");
        let error = estimator
            .estimate(&missing, &settings, &CancelToken::new())
            .unwrap_err();
        assert!(matches!(error, Error::Process { .. }), "{error}");
        assert!(is_empty(root.path()));

        let cancel = CancelToken::new();
        let large = ConversionOptions {
            width: 2048,
            height: 1536,
            fps: 60,
            ..options(0.0, 3.0)
        };
        thread::scope(|scope| {
            let job = scope.spawn(|| estimator.estimate(&large, &settings, &cancel));
            thread::sleep(Duration::from_millis(100));
            let canceled = Instant::now();
            cancel.cancel();
            assert!(job.join().unwrap().unwrap_err().is_canceled());
            assert!(canceled.elapsed() < Duration::from_secs(5));
        });
        assert!(is_empty(root.path()));
    }
}
