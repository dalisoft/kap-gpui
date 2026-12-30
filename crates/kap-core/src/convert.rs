//! Exports recordings through FFmpeg.
//!
//! Software arguments are exactly those of Kap 3.x (`main/converters/h264.ts`): their size at a
//! given quality is what people rely on. Only global options (logging, progress, overwriting) and
//! a coarse seek for trims are added in front, which do not affect the output. The one exception
//! is the palette of GIFs with a trimmed start, see `palette_args`.

use crate::{
    CancelToken, ConversionOptions, Error, Format, Progress, Result, ffmpeg,
    hw::{self, Backend, Codec, Detected},
    keys::Track,
    process::{self, Job},
    settings::Settings,
};
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

pub type OnProgress<'a> = &'a (dyn Fn(Progress) + Send + Sync);

const CONVERTING: &str = "Converting";
/// Seconds decoded before a trim, so that audio decoders have settled when it starts.
const PREROLL: f64 = 1.0;

/// Converts into `output` and returns it. `options.edit_service` is ignored here; the exports
/// layer runs the plugin first and passes its result as `options.input`.
///
/// `output` appears only once the export is complete; an existing file is replaced.
pub fn convert(
    options: &ConversionOptions,
    settings: &Settings,
    output: &Path,
    progress: OnProgress,
    cancel: &CancelToken,
) -> Result<PathBuf> {
    let accelerated = matches!(options.format, Format::Mp4 | Format::Hevc | Format::Av1);
    Tools::find(
        accelerated && (settings.hardware_encode || settings.hardware_decode),
        cancel,
    )?
    .convert(options, settings, output, progress, cancel)
}

/// Trims and scales without changing format, for edit plugins.
pub fn crop(
    options: &ConversionOptions,
    settings: &Settings,
    output: &Path,
    progress: OnProgress,
    cancel: &CancelToken,
) -> Result<PathBuf> {
    Tools::find(settings.hardware_decode, cancel)?.crop(options, settings, output, progress, cancel)
}

/// Runs ffmpeg with a plugin's own arguments.
///
/// Nothing is added that changes the result, and existing files are not overwritten unless the
/// plugin passes `-y`.
pub fn run_ffmpeg(
    args: &[String],
    duration: f64,
    label: &str,
    progress: OnProgress,
    cancel: &CancelToken,
) -> Result<()> {
    let args: Vec<_> = args.iter().map(OsString::from).collect();
    Tools::find(false, cancel)?.ffmpeg(&args, duration, label, progress, cancel)
}

/// What one export may use. Separate from the environment so that tests can replace parts.
#[derive(Clone)]
struct Tools {
    ffmpeg: PathBuf,
    ffprobe: Option<PathBuf>,
    gifsicle: Option<PathBuf>,
    detected: Detected,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Encoder {
    /// Software, with what this FFmpeg build has.
    Software {
        libaom: bool,
    },
    Hardware(Backend),
}

impl Tools {
    fn find(detect: bool, cancel: &CancelToken) -> Result<Self> {
        Ok(Self {
            ffmpeg: ffmpeg::ffmpeg_path()?,
            ffprobe: ffmpeg::ffprobe_path().ok(),
            gifsicle: ffmpeg::gifsicle_path(),
            detected: if detect {
                hw::detected(cancel)?.clone()
            } else {
                Detected::default()
            },
        })
    }

    fn convert(
        &self,
        options: &ConversionOptions,
        settings: &Settings,
        output: &Path,
        progress: OnProgress,
        cancel: &CancelToken,
    ) -> Result<PathBuf> {
        cancel.check()?;
        let options = &absolute(options)?;
        // FFmpeg's time begins at the trim when it seeks by itself.
        let keys = &track(
            options,
            options.format == Format::Mp4 && needs_resize(options),
        )?;
        let codec = match options.format {
            Format::Mp4 => Some(Codec::H264),
            Format::Hevc => Some(Codec::Hevc),
            Format::Av1 => Some(Codec::Av1),
            _ => None,
        };
        let partial = Partial::new(output)?;
        // Formats that decode from the beginning and trim the output. H.264 and GIF seek by
        // themselves.
        let trims = match options.format {
            Format::Hevc | Format::Av1 | Format::Webm => needs_resize(options),
            Format::Apng => options.should_crop,
            Format::Mp4 | Format::Gif => false,
        };
        let seek = if trims {
            self.seek(options, cancel)?
        } else {
            Vec::new()
        };
        match options.format {
            Format::Gif => self.gif(options, keys, settings, &partial.file, progress, cancel)?,
            Format::Webm | Format::Apng => {
                let mut args = seek;
                args.extend(if options.format == Format::Webm {
                    webm_args(options, &partial.file)
                } else {
                    apng_args(options, settings.loop_exports, &partial.file)
                });
                self.own(
                    &with_keys(args, keys),
                    options,
                    CONVERTING,
                    progress,
                    cancel,
                )?;
            }
            Format::Mp4 | Format::Hevc | Format::Av1 => {
                let hardware = &self.detected.hardware;
                let decode = hardware.decode.filter(|_| settings.hardware_decode);
                let encode = codec
                    .and_then(|codec| hardware.encoder(codec))
                    .filter(|_| settings.hardware_encode);
                // Unknown means assume a complete build; FFmpeg reports it otherwise.
                let has = |name: &str| {
                    ffmpeg::encoders(&self.ffmpeg).is_none_or(|list| list.contains(name))
                };
                let libaom = options.format != Format::Av1 || has("libaom-av1");
                let opus = options.format == Format::Mp4 || has("libopus");
                self.ladder(
                    options,
                    CONVERTING,
                    decode,
                    encode,
                    progress,
                    cancel,
                    &|e| {
                        let encoder = e.map_or(Encoder::Software { libaom }, Encoder::Hardware);
                        let mut args = seek.clone();
                        args.extend(video_args(options, encoder, opus, &partial.file));
                        with_keys(args, keys)
                    },
                )?;
            }
        }
        partial.finish(cancel)
    }

    fn crop(
        &self,
        options: &ConversionOptions,
        settings: &Settings,
        output: &Path,
        progress: OnProgress,
        cancel: &CancelToken,
    ) -> Result<PathBuf> {
        cancel.check()?;
        let options = &absolute(options)?;
        let partial = Partial::new(output)?;
        let mut args = trimmed_input(options);
        args.extend(size_args(options));
        args.push(partial.file.clone().into());
        let args = with_keys(args, &track(options, true)?);
        let decode = self.detected.hardware.decode;
        let decode = decode.filter(|_| settings.hardware_decode);
        self.ladder(options, "Cropping", decode, None, progress, cancel, &|_| {
            args.clone()
        })?;
        partial.finish(cancel)
    }

    /// Input options that skip most of what an output trim would decode and drop.
    ///
    /// The clip keeps its original timestamps and `output_trim` still cuts it, so the export is the
    /// same as without them, except for the random noise that AAC decoders fill in. Seeking to the
    /// exact start instead moves the frame grid of `fps`.
    fn seek(&self, options: &ConversionOptions, cancel: &CancelToken) -> Result<Vec<OsString>> {
        let start = options.start - PREROLL;
        let Some(ffprobe) = self.ffprobe.as_ref().filter(|_| start > 0.0) else {
            return Ok(Vec::new());
        };
        let streams = match ffmpeg::indexed_streams(ffprobe, &options.input, cancel) {
            Err(error) if error.is_canceled() => return Err(error),
            Err(error) => {
                log::warn!("Decoding from the beginning: {error}");
                None
            }
            Ok(streams) => streams,
        };
        Ok(streams.map_or(Vec::new(), |streams| seek_args(start, streams)))
    }

    /// Hardware decoding and encoding, then hardware encoding alone, then all software. A source
    /// can fail hardware decoding even when hardware encoding works.
    #[allow(clippy::too_many_arguments)]
    fn ladder(
        &self,
        options: &ConversionOptions,
        label: &str,
        decode: Option<Backend>,
        encode: Option<Backend>,
        progress: OnProgress,
        cancel: &CancelToken,
        args: &dyn Fn(Option<Backend>) -> Vec<OsString>,
    ) -> Result<()> {
        let mut attempts = vec![(decode, encode), (None, encode), (None, None)];
        attempts.dedup();
        let device = self.detected.vaapi_device.as_deref();
        let last = attempts.len() - 1;
        for (index, (decode, encode)) in attempts.into_iter().enumerate() {
            let mut all = Vec::new();
            if let Some(backend) = decode {
                // FFmpeg can otherwise continue after a failed frame and report success.
                // Stop at the first decode error so the software retry gets every frame.
                all.push("-xerror".into());
                all.extend(hw::decode_args(backend, device));
            }
            if let Some(backend) = encode {
                all.extend(hw::device_args(backend, device));
            }
            all.extend(args(encode));
            match self.own(&all, options, label, progress, cancel) {
                Err(error @ Error::Process { .. }) if index < last => {
                    log::warn!("Retrying with less hardware ({decode:?}, {encode:?}): {error}");
                }
                result => return result,
            }
        }
        unreachable!("the last attempt returns")
    }

    fn gif(
        &self,
        options: &ConversionOptions,
        keys: &Option<Track>,
        settings: &Settings,
        output: &Path,
        progress: OnProgress,
        cancel: &CancelToken,
    ) -> Result<()> {
        // Not next to the output: FFmpeg reads `%` in the path of an image as a pattern.
        let dir = tempfile::tempdir()?;
        let palette = dir.path().join("palette.png");
        // This pass reads many frames but writes one, so FFmpeg reports no position.
        progress(Progress {
            label: CONVERTING.into(),
            ..Default::default()
        });
        let seek = if trims_start(options) {
            self.seek(options, cancel)?
        } else {
            Vec::new()
        };
        let mut args = seek.clone();
        args.extend(palette_args(options, &palette));
        self.own(&with_keys(args, keys), options, CONVERTING, &|_| {}, cancel)?;
        // Sometimes if the clip is too short or fps too low, the palette is not generated.
        let palette = palette.exists().then_some(palette);
        // Without the seek this pass also dithers every frame before the trim.
        let mut args = seek;
        args.extend(gif_args(
            options,
            palette.as_deref(),
            settings.loop_exports,
            output,
        ));
        self.own(
            &with_keys(args, keys),
            options,
            CONVERTING,
            progress,
            cancel,
        )?;

        let Some(gifsicle) = &self.gifsicle else {
            log::info!("gifsicle was not found; the GIF is not compressed");
            return Ok(());
        };
        progress(Progress {
            label: "Compressing".into(),
            ..Default::default()
        });
        let mut args = vec!["--batch".into(), output.into()];
        if settings.lossy_compression {
            args.push("--lossy=50".into());
        }
        process::run(
            &Job {
                tool: "gifsicle",
                program: gifsicle,
                args: &args,
                timeout: None,
                cancel,
            },
            |_| {},
        )
    }

    /// For Kap's own temporary outputs, where a failed attempt can leave a partial file.
    fn own(
        &self,
        args: &[OsString],
        options: &ConversionOptions,
        label: &str,
        progress: OnProgress,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut all = vec!["-y".into()];
        all.extend_from_slice(args);
        let duration = options.end - options.start;
        self.ffmpeg(&all, duration, label, progress, cancel)
    }

    fn ffmpeg(
        &self,
        args: &[OsString],
        duration: f64,
        label: &str,
        progress: OnProgress,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut all = list(&[
            "-hide_banner",
            "-nostdin",
            "-v",
            "warning",
            "-nostats",
            "-progress",
            "pipe:1",
        ]);
        all.extend_from_slice(args);
        let mut tracker = Tracker::new(duration);
        process::run(
            &Job {
                tool: "ffmpeg",
                program: &self.ffmpeg,
                args: &all,
                timeout: None,
                cancel,
            },
            |line| {
                if let Some((fraction, eta)) = tracker.line(line) {
                    progress(Progress {
                        label: label.into(),
                        fraction,
                        eta,
                    });
                }
            },
        )
    }
}

/// A directory next to the output that is removed unless `finish` moves the file into place.
/// FFmpeg creates the file itself, so it gets normal permissions.
struct Partial {
    file: PathBuf,
    output: PathBuf,
    _dir: tempfile::TempDir,
}

impl Partial {
    fn new(output: &Path) -> Result<Self> {
        let output = std::path::absolute(output)?;
        let parent = output
            .parent()
            .ok_or_else(|| Error::other("The export has no destination folder"))?;
        let at = |path: &Path| {
            let path = path.to_owned();
            move |source: io::Error| Error::File { path, source }
        };
        fs::create_dir_all(parent).map_err(at(parent))?;
        let dir = tempfile::Builder::new()
            .prefix(".kap-export-")
            .tempdir_in(parent)
            .map_err(at(parent))?;
        // FFmpeg chooses the container by extension.
        let mut file = dir.path().join("export");
        if let Some(extension) = output.extension() {
            file.set_extension(extension);
        }
        Ok(Self {
            file,
            output,
            _dir: dir,
        })
    }

    fn finish(self, cancel: &CancelToken) -> Result<PathBuf> {
        cancel.check()?;
        fs::rename(&self.file, &self.output).map_err(|source| Error::File {
            path: self.output.clone(),
            source,
        })?;
        Ok(self.output.clone())
    }
}

/// The key presses to draw. `seeks` tells that FFmpeg's time begins at the start of the trim.
fn track(options: &ConversionOptions, seeks: bool) -> Result<Option<Track>> {
    let origin = if seeks { options.start } else { 0.0 };
    options.keys.as_ref().map_or(Ok(None), |keys| {
        Track::new(keys, options.start, options.end, origin)
    })
}

fn with_keys(args: Vec<OsString>, keys: &Option<Track>) -> Vec<OsString> {
    match keys {
        Some(keys) => keys.add_to(args),
        None => args,
    }
}

/// Absolute paths can't be mistaken for an option or a protocol.
fn absolute(options: &ConversionOptions) -> Result<ConversionOptions> {
    let mut options = options.clone();
    options.input = std::path::absolute(&options.input)?;
    Ok(options)
}

fn list(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// Rounds halves up, like the original.
fn make_even(value: u32) -> u32 {
    value.div_ceil(2) * 2
}

fn even_size(options: &ConversionOptions) -> (u32, u32) {
    (make_even(options.width), make_even(options.height))
}

/// Video encoders need even dimensions, so odd ones are resized even without a crop.
fn needs_resize(options: &ConversionOptions) -> bool {
    options.should_crop || even_size(options) != (options.width, options.height)
}

fn size_args(options: &ConversionOptions) -> Vec<OsString> {
    let (width, height) = even_size(options);
    vec!["-s".into(), format!("{width}x{height}").into()]
}

fn input(options: &ConversionOptions) -> Vec<OsString> {
    vec!["-i".into(), options.input.clone().into()]
}

/// Seek to the preceding keyframe before decoding. FFmpeg discards frames up to the exact start
/// time when transcoding, including for audio.
fn trimmed_input(options: &ConversionOptions) -> Vec<OsString> {
    let mut args = list(&["-ss", &options.start.to_string()]);
    args.extend(input(options));
    args.extend(list(&["-t", &(options.end - options.start).to_string()]));
    args
}

fn output_trim(options: &ConversionOptions) -> Vec<OsString> {
    list(&[
        "-ss",
        &options.start.to_string(),
        "-to",
        &options.end.to_string(),
    ])
}

/// Seeks to the keyframe before `start` without changing timestamps.
///
/// `-r` fills a gap at the start of a trim unless the file has a single stream and no `-itsoffset`.
/// `-copyts` turns the filling off, so each kind of file needs its own way to stay as it was.
fn seek_args(start: f64, streams: u32) -> Vec<OsString> {
    let start = start.to_string();
    let mut args = if streams == 1 {
        list(&["-copyts", "-start_at_zero"])
    } else {
        list(&["-itsoffset", &start])
    };
    args.extend(list(&["-noaccurate_seek", "-ss", &start]));
    args
}

/// H.264, H.265 and AV1.
fn video_args(
    options: &ConversionOptions,
    encoder: Encoder,
    opus: bool,
    output: &Path,
) -> Vec<OsString> {
    let resize = needs_resize(options);
    let hardware = match encoder {
        Encoder::Hardware(backend) => Some(backend),
        Encoder::Software { .. } => None,
    };
    let filter =
        hardware.and_then(|backend| hw::upload_filter(backend, resize.then(|| even_size(options))));
    let size = if resize && filter.is_none() {
        size_args(options)
    } else {
        Vec::new()
    };
    let mute: &[&str] = if options.mute { &["-an"] } else { &[] };
    let fps = options.fps.to_string();
    let audio = if opus { "libopus" } else { "aac" };

    let mut args = Vec::new();
    if options.format == Format::Mp4 {
        if resize {
            args.extend(trimmed_input(options));
            args.extend(size);
        } else {
            args.extend(input(options));
        }
        args.extend(list(&["-r", &fps]));
        args.extend(list(mute));
    } else {
        args.extend(input(options));
        args.extend(list(&["-r", &fps]));
        if options.format == Format::Hevc {
            args.extend(list(&["-c:a", audio]));
            // Metadata for macOS
            args.extend(list(&["-tag:v", "hvc1"]));
        } else {
            match encoder {
                Encoder::Hardware(_) => args.extend(list(&["-c:a", audio])),
                Encoder::Software { libaom: true } => args.extend(list(&[
                    "-c:v",
                    "libaom-av1",
                    "-c:a",
                    audio,
                    "-crf",
                    "34",
                    "-b:v",
                    "0",
                    "-strict",
                    "experimental",
                    // Enables row-based multi-threading which maximizes CPU usage
                    // https://trac.ffmpeg.org/wiki/Encode/AV1
                    "-cpu-used",
                    "4",
                    "-row-mt",
                    "1",
                    "-tiles",
                    "2x2",
                ])),
                // Some builds have no libaom. On two of Kap's test recordings this gave the same
                // VMAF as the libaom arguments, with files 20 and 50 % larger.
                Encoder::Software { libaom: false } => args.extend(list(&[
                    "-c:v",
                    "libsvtav1",
                    "-c:a",
                    audio,
                    "-crf",
                    "35",
                    "-preset",
                    "4",
                    "-g",
                    "250",
                ])),
            }
        }
        args.extend(list(mute));
        if resize {
            args.extend(size);
            args.extend(output_trim(options));
        }
        if options.format == Format::Hevc && hardware.is_none() {
            args.extend(list(&["-c:v", "libx265", "-preset", "medium"]));
        }
    }
    if let Some(filter) = filter {
        args.extend(["-vf".into(), filter.into()]);
    }
    if let Some(backend) = hardware {
        let codec = match options.format {
            Format::Mp4 => Codec::H264,
            Format::Hevc => Codec::Hevc,
            _ => Codec::Av1,
        };
        args.extend(hw::encoder_args(backend, codec));
    }
    args.push(output.into());
    args
}

fn webm_args(options: &ConversionOptions, output: &Path) -> Vec<OsString> {
    let cores = std::thread::available_parallelism().map_or(1, |count| count.get());
    let mut args = input(options);
    args.extend(list(&[
        // http://wiki.webmproject.org/ffmpeg
        // https://trac.ffmpeg.org/wiki/Encode/VP9
        "-threads",
        &(cores - 1).max(1).to_string(),
        "-deadline",
        "good", // `best` is twice as slow and only slightly better
        "-b:v",
        "1M", // Bitrate (same as the MP4)
        "-codec:v",
        "vp9",
        "-codec:a",
        "vorbis",
        "-ac",
        "2", // FFmpeg's `vorbis` encoder is stereo only
        "-strict",
        "-2", // Needed because `vorbis` is experimental
        "-r",
        &options.fps.to_string(),
    ]));
    if options.mute {
        args.push("-an".into());
    }
    if needs_resize(options) {
        args.extend(size_args(options));
        args.extend(output_trim(options));
    }
    args.push(output.into());
    args
}

/// GIF and APNG accept odd sizes.
fn frame_filter(options: &ConversionOptions) -> String {
    let fps = options.fps;
    if options.should_crop {
        let (width, height) = (options.width, options.height);
        format!("fps={fps},scale={width}:{height}:flags=lanczos")
    } else {
        format!("fps={fps}")
    }
}

fn apng_args(options: &ConversionOptions, repeat: bool, output: &Path) -> Vec<OsString> {
    let mut args = input(options);
    args.extend(list(&[
        "-vf",
        &frame_filter(options),
        // Strange for APNG instead of -loop it uses -plays see: https://stackoverflow.com/questions/43795518/using-ffmpeg-to-create-looping-apng
        "-plays",
        if repeat { "0" } else { "1" }, // 0 == forever; 1 == no loop
    ]));
    if options.mute {
        args.push("-an".into());
    }
    if options.should_crop {
        args.extend(output_trim(options));
    }
    args.push(output.into());
    args
}

fn trims_start(options: &ConversionOptions) -> bool {
    options.should_crop && options.start > 0.0
}

/// Kap 3.x trims the output here too. FFmpeg gives a palette the time 0, so a trimmed start cut the
/// palette itself, and the GIF got FFmpeg's generic colors. Such GIFs now trim the frames that the
/// palette is made from. All others keep the arguments of Kap 3.x and stay the same.
fn palette_args(options: &ConversionOptions, palette: &Path) -> Vec<OsString> {
    let mut args = input(options);
    let filter = frame_filter(options);
    if trims_start(options) {
        let start = options.start;
        // At least one frame: FFmpeg rounds less than half of one to 0, which means no limit.
        let duration = (options.end - start).max(1.0 / f64::from(options.fps));
        let trim = format!("trim=start={start}:duration={duration}");
        args.extend(list(&["-vf", &format!("{filter},{trim},palettegen")]));
    } else {
        args.extend(list(&["-vf", &format!("{filter},palettegen")]));
        if options.should_crop {
            args.extend(output_trim(options));
        }
    }
    args.push(palette.into());
    args
}

fn gif_args(
    options: &ConversionOptions,
    palette: Option<&Path>,
    repeat: bool,
    output: &Path,
) -> Vec<OsString> {
    let mut args = input(options);
    let filter = frame_filter(options);
    if let Some(palette) = palette {
        args.extend(["-i".into(), palette.into()]);
        let filter = format!("{filter}[x]; [x][1:v]paletteuse");
        args.extend(list(&["-filter_complex", &filter]));
    } else {
        args.extend(list(&["-vf", &filter]));
    }
    // 0 == forever; -1 == no loop
    args.extend(list(&["-loop", if repeat { "0" } else { "-1" }]));
    if options.should_crop {
        args.extend(output_trim(options));
    }
    args.push(output.into());
    args
}

/// Reads FFmpeg's `-progress` output.
struct Tracker {
    duration: f64,
    started: Instant,
    position: f64,
    speed: f64,
}

impl Tracker {
    fn new(duration: f64) -> Self {
        Self {
            duration,
            started: Instant::now(),
            position: 0.0,
            speed: 0.0,
        }
    }

    /// Fraction and time left, once per report.
    fn line(&mut self, line: &str) -> Option<(Option<f32>, Option<String>)> {
        let (key, value) = line.split_once('=')?;
        // Values are "N/A" at first.
        match key.trim() {
            "out_time_us" => {
                if let Ok(time) = value.trim().parse::<f64>() {
                    self.position = (time / 1e6).max(0.0);
                }
            }
            "speed" => {
                self.speed = value.trim().trim_end_matches('x').parse().unwrap_or(0.0);
            }
            "progress" => return Some(self.report()),
            _ => {}
        }
        None
    }

    fn report(&self) -> (Option<f32>, Option<String>) {
        if self.duration.is_nan() || self.duration <= 0.0 || self.position <= 0.0 {
            return (None, None);
        }
        let fraction = (self.position / self.duration).min(1.0) as f32;
        // Wait for speed to be stable: either 2 seconds of the video or 15 seconds real time
        // (for super slow conversion like AV1).
        let stable = self.position > 2.0 || self.started.elapsed() > Duration::from_secs(15);
        let eta = (stable && self.speed > 0.0)
            .then(|| format_eta((self.duration - self.position) / self.speed));
        (Some(fraction), eta)
    }
}

/// Largest unit only, e.g. `12s` or `3m`.
fn format_eta(seconds: f64) -> String {
    let seconds = seconds.max(1.0) as u64;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}
