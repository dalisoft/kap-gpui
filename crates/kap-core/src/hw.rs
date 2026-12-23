//! Hardware encoder and decoder selection. FFmpeg lists every encoder it was built with, so each
//! backend has to pass a real test encode before it is used.

use crate::{
    CancelToken, Result, ffmpeg,
    process::{Job, run},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

/// Generous, because the first use of a GPU driver can take seconds.
const TEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a wait for the detection looks at the cancel token, which can't wake it.
const CANCEL_CHECK: Duration = Duration::from_millis(100);

static DETECTED: OnceLock<Detected> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    VideoToolbox,
    Nvenc,
    QuickSync,
    Amf,
    Vaapi,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::VideoToolbox => "Apple VideoToolbox",
            Self::Nvenc => "NVIDIA NVENC",
            Self::QuickSync => "Intel Quick Sync",
            Self::Amf => "AMD AMF",
            Self::Vaapi => "VA-API",
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::VideoToolbox => "videotoolbox",
            Self::Nvenc => "nvenc",
            Self::QuickSync => "qsv",
            Self::Amf => "amf",
            Self::Vaapi => "vaapi",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    const ALL: [Self; 3] = [Self::H264, Self::Hevc, Self::Av1];

    fn name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }
}

/// Backends that passed a real test encode on this machine.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Hardware {
    pub h264: Option<Backend>,
    pub hevc: Option<Backend>,
    pub av1: Option<Backend>,
    pub decode: Option<Backend>,
}

impl Hardware {
    pub fn encoder(&self, codec: Codec) -> Option<Backend> {
        match codec {
            Codec::H264 => self.h264,
            Codec::Hevc => self.hevc,
            Codec::Av1 => self.av1,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Detected {
    pub hardware: Hardware,
    /// The `/dev/dri/renderD*` node that passed the VA-API tests.
    pub vaapi_device: Option<PathBuf>,
}

/// Detected once per process and cached. Blocking.
pub fn detect() -> &'static Hardware {
    &DETECTED.get_or_init(run_detection).hardware
}

/// Waits for the detection. After a cancellation it continues, for the next caller.
pub(crate) fn detected(cancel: &CancelToken) -> Result<&'static Detected> {
    wait_for(&DETECTED, run_detection, cancel)
}

/// Fills `cell` on another thread. The cell runs only one `init` at a time and keeps its result.
fn wait_for<T: Send + Sync>(
    cell: &'static OnceLock<T>,
    init: fn() -> T,
    cancel: &CancelToken,
) -> Result<&'static T> {
    if let Some(value) = cell.get() {
        return Ok(value);
    }
    cancel.check()?;
    let (sender, done) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(cell.get_or_init(init));
    });
    loop {
        match done.recv_timeout(CANCEL_CHECK) {
            Ok(value) => return Ok(value),
            Err(RecvTimeoutError::Timeout) => cancel.check()?,
            Err(RecvTimeoutError::Disconnected) => panic!("the detection panicked"),
        }
    }
}

fn run_detection() -> Detected {
    match ffmpeg::ffmpeg_path() {
        Ok(ffmpeg) => {
            let started = Instant::now();
            let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
            let found = detect_with(&ffmpeg, os, arch, &render_nodes());
            log::info!("Detected {found:?} in {:?}", started.elapsed());
            found
        }
        Err(error) => {
            log::warn!("Hardware detection skipped: {error}");
            Detected::default()
        }
    }
}

/// In order of preference.
fn encode_candidates(os: &str) -> &'static [Backend] {
    match os {
        "macos" => &[Backend::VideoToolbox],
        "windows" => &[Backend::Nvenc, Backend::QuickSync, Backend::Amf],
        // AMF on Linux needs AMD's proprietary driver; Ryzen iGPUs work through VA-API.
        "linux" => &[
            Backend::Nvenc,
            Backend::QuickSync,
            Backend::Vaapi,
            Backend::Amf,
        ],
        _ => &[],
    }
}

fn decode_candidates(os: &str, arch: &str) -> &'static [Backend] {
    match os {
        // Kap only ever used hardware decoding on Apple Silicon.
        "macos" if arch == "aarch64" => &[Backend::VideoToolbox],
        "windows" => &[Backend::Nvenc, Backend::QuickSync, Backend::Amf],
        "linux" => &[Backend::Nvenc, Backend::QuickSync, Backend::Vaapi],
        _ => &[],
    }
}

fn render_nodes() -> Vec<PathBuf> {
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
        .map(|entry| entry.path())
        .collect();
    nodes.sort();
    nodes
}

fn strings(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// Global options an encoder needs before the input.
pub(crate) fn device_args(backend: Backend, vaapi_device: Option<&Path>) -> Vec<OsString> {
    match (backend, vaapi_device) {
        (Backend::Vaapi, Some(device)) => vec!["-vaapi_device".into(), device.into()],
        _ => Vec::new(),
    }
}

/// VA-API takes frames from GPU memory only. `-s` would scale after the upload, which fails,
/// so scaling belongs in this filter. The other encoders upload system memory themselves.
pub(crate) fn upload_filter(backend: Backend, size: Option<(u32, u32)>) -> Option<String> {
    if backend != Backend::Vaapi {
        return None;
    }
    let scale = size.map_or(String::new(), |(width, height)| {
        format!("scale={width}:{height},")
    });
    Some(format!("{scale}format=nv12,hwupload"))
}

/// Constant quality, near x264/x265 defaults and VideoToolbox's `-q:v 50`.
///
/// The VideoToolbox arguments are the ones Kap 3.x shipped. The quality numbers of the other
/// backends come from the scales in FFmpeg's documentation; they are NOT yet measured on a GPU.
pub(crate) fn encoder_args(backend: Backend, codec: Codec) -> Vec<OsString> {
    let encoder = format!("{}_{}", codec.name(), backend.suffix());
    let mut args = strings(&["-c:v", &encoder]);
    let pick = |h264, hevc, av1| match codec {
        Codec::H264 => h264,
        Codec::Hevc => hevc,
        Codec::Av1 => av1,
    };
    args.extend(match backend {
        Backend::VideoToolbox => strings(&["-allow_sw", "0", "-q:v", "50"]),
        // Temporal AQ is left out: older cards reject it, which would disable NVENC entirely.
        Backend::Nvenc => strings(&[
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "p6",
            "-tune",
            "hq",
            "-rc",
            "vbr",
            "-cq",
            pick("24", "28", "34"),
            "-b:v",
            "0",
            "-rc-lookahead",
            "32",
            "-spatial-aq",
            "1",
        ]),
        // Without a bitrate this selects ICQ. LA_ICQ is H.264-only and gone from low-power
        // encoders, the only kind in recent GPUs.
        Backend::QuickSync => strings(&[
            "-pix_fmt",
            "nv12",
            "-preset",
            "slower",
            "-global_quality",
            pick("24", "28", "30"),
        ]),
        // Constant QP works on every generation; QVBR does not. AV1 counts to 255, not 51.
        Backend::Amf => strings(&[
            "-pix_fmt",
            "nv12",
            "-usage",
            "transcoding",
            "-quality",
            "quality",
            "-rc",
            "cqp",
            "-qp_i",
            pick("22", "26", "110"),
            "-qp_p",
            pick("24", "28", "125"),
        ]),
        Backend::Vaapi => strings(&[
            "-rc_mode",
            "CQP",
            if codec == Codec::Av1 {
                "-global_quality"
            } else {
                "-qp"
            },
            pick("24", "28", "125"),
        ]),
    });
    if backend == Backend::Amf && codec == Codec::H264 {
        args.extend(strings(&["-qp_b", "26"]));
    }
    // Same keyframe distance as x264 and x265. GPU defaults are far shorter and waste space.
    args.extend(strings(&["-g", "250"]));
    args
}

/// Input options for hardware decoding with frames delivered in system memory, so that any
/// filter and any encoder can follow.
pub(crate) fn decode_args(backend: Backend, vaapi_device: Option<&Path>) -> Vec<OsString> {
    let mut args = strings(&["-hwaccel", decode_method(backend).0]);
    match (backend, vaapi_device) {
        // FFmpeg otherwise keeps Quick Sync frames in GPU memory for old command lines.
        (Backend::QuickSync, _) => args.extend(strings(&["-hwaccel_output_format", "nv12"])),
        (Backend::Vaapi, Some(device)) => {
            args.extend(["-hwaccel_device".into(), device.into()]);
        }
        _ => {}
    }
    args
}

/// FFmpeg's method name and the pixel format of its GPU frames.
fn decode_method(backend: Backend) -> (&'static str, &'static str) {
    match backend {
        Backend::VideoToolbox => ("videotoolbox", "videotoolbox_vld"),
        Backend::Nvenc => ("cuda", "cuda"),
        Backend::QuickSync => ("qsv", "qsv"),
        // AMD's decoder is reached through the Windows API; AMF itself only adds an encoder.
        Backend::Amf => ("d3d11va", "d3d11"),
        Backend::Vaapi => ("vaapi", "vaapi"),
    }
}

/// Runs a few probes at once, never more than one encode per codec next to the decoder sample,
/// which is encoded in software.
fn detect_with(ffmpeg: &Path, os: &str, arch: &str, nodes: &[PathBuf]) -> Detected {
    let decoders = decode_candidates(os, arch);
    let dir = tempfile::tempdir()
        .inspect_err(|error| log::warn!("Hardware decoding not tested: {error}"))
        .ok();
    let sample = dir.as_ref().map(|dir| dir.path().join("sample.mp4"));
    let without_gpu = os == "linux" && nodes.is_empty();
    std::thread::scope(|scope| {
        let write = |sample| write_software_sample(ffmpeg, sample);
        // Without a render node there is rarely anything to decode with, so wait for an encoder.
        let early = sample
            .as_deref()
            .filter(|_| !decoders.is_empty() && !without_gpu)
            .map(|sample| scope.spawn(move || write(sample)));
        let mut found = select_encoders(ffmpeg, os, nodes);
        let early = early.map(|thread| {
            thread
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        let hardware = &found.hardware;
        let encoders = [hardware.h264, hardware.hevc, hardware.av1];
        if let Some(sample) = &sample
            && !decoders.is_empty()
            && !(without_gpu && encoders == [None; 3])
        {
            let written = early
                .unwrap_or_else(|| write(sample))
                .or_else(|error| write_hardware_sample(ffmpeg, sample, &found, error));
            match written {
                Ok(()) => select_decoder(ffmpeg, decoders, nodes, sample, &mut found),
                Err(error) => log::warn!("Hardware decoding not tested: {error}"),
            }
        }
        found
    })
}

/// Quick Sync, VA-API and AMF reach the GPU through a render node on Linux. NVIDIA's driver has
/// its own devices, which may not exist before its first use.
fn is_possible(backend: Backend, os: &str, nodes: &[PathBuf]) -> bool {
    os != "linux" || backend == Backend::Nvenc || !nodes.is_empty()
}

fn select_encoders(ffmpeg: &Path, os: &str, nodes: &[PathBuf]) -> Detected {
    let listed = ffmpeg::encoders(ffmpeg);
    let mut found = Detected::default();
    for &backend in encode_candidates(os) {
        if !is_possible(backend, os, nodes) {
            continue;
        }
        let wanted: Vec<_> = Codec::ALL
            .into_iter()
            .filter(|&codec| found.hardware.encoder(codec).is_none())
            .filter(|codec| {
                let name = format!("{}_{}", codec.name(), backend.suffix());
                listed.as_ref().is_none_or(|names| names.contains(&name))
            })
            .collect();
        if wanted.is_empty() {
            continue;
        }
        let passed = if backend == Backend::Vaapi {
            let Some((node, passed)) = select_vaapi_node(ffmpeg, &wanted, nodes) else {
                continue;
            };
            found.vaapi_device = Some(node);
            passed
        } else {
            test_codecs(ffmpeg, backend, &wanted, None)
        };
        for codec in passed {
            let slot = match codec {
                Codec::H264 => &mut found.hardware.h264,
                Codec::Hevc => &mut found.hardware.hevc,
                Codec::Av1 => &mut found.hardware.av1,
            };
            *slot = Some(backend);
        }
    }
    found
}

/// All codecs share one device: the first that encodes the most important codec possible.
fn select_vaapi_node(
    ffmpeg: &Path,
    wanted: &[Codec],
    nodes: &[PathBuf],
) -> Option<(PathBuf, Vec<Codec>)> {
    let mut usable = Vec::new();
    for node in nodes {
        let passed = test_codecs(ffmpeg, Backend::Vaapi, wanted, Some(node));
        let Some(best) = wanted.iter().position(|codec| passed.contains(codec)) else {
            continue;
        };
        usable.push((best, node.clone(), passed));
        if best == 0 {
            break;
        }
    }
    let (_, node, passed) = usable.into_iter().min_by_key(|(best, ..)| *best)?;
    Some((node, passed))
}

/// Tests the codecs of one backend at the same time and returns those that work.
fn test_codecs(
    ffmpeg: &Path,
    backend: Backend,
    wanted: &[Codec],
    device: Option<&Path>,
) -> Vec<Codec> {
    let works = |codec| test_encode(ffmpeg, backend, codec, device).is_ok();
    let mut results = at_once(wanted, |&codec| works(codec));
    // Some drivers limit the number of sessions, so a test may have failed only because another
    // one was running. When all failed, none of them held a session.
    if results.contains(&true) {
        for (passed, &codec) in results.iter_mut().zip(wanted) {
            *passed = *passed || works(codec);
        }
    }
    let results = wanted.iter().zip(results);
    results
        .filter_map(|(&codec, passed)| passed.then_some(codec))
        .collect()
}

/// One thread per item; only for the handful of probes of one backend.
fn at_once<T: Sync>(items: &[T], test: impl Fn(&T) -> bool + Sync) -> Vec<bool> {
    let test = &test;
    std::thread::scope(|scope| {
        let threads: Vec<_> = items
            .iter()
            .map(|item| scope.spawn(move || test(item)))
            .collect();
        threads
            .into_iter()
            .map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

fn select_decoder(
    ffmpeg: &Path,
    candidates: &[Backend],
    nodes: &[PathBuf],
    sample: &Path,
    found: &mut Detected,
) {
    let encoders = [found.hardware.h264, found.hardware.hevc, found.hardware.av1];
    for &backend in candidates {
        let encodes = encoders.contains(&Some(backend));
        // D3D11 works on any vendor's GPU, so only name AMD when its encoder is there too.
        if backend == Backend::Amf && !encodes {
            continue;
        }
        if backend != Backend::Vaapi {
            if test_decode(ffmpeg, backend, sample, None, encodes) {
                found.hardware.decode = Some(backend);
                return;
            }
            continue;
        }
        let known = found.vaapi_device.clone();
        let usable = known
            .as_ref()
            .map_or(nodes, std::slice::from_ref)
            .iter()
            .find(|node| test_decode(ffmpeg, backend, sample, Some(node), encodes));
        if let Some(node) = usable {
            found.vaapi_device = Some(node.clone());
            found.hardware.decode = Some(backend);
            return;
        }
    }
}

fn test(ffmpeg: &Path, what: &str, args: &[OsString]) -> Result<()> {
    let mut all = strings(&["-v", "error", "-nostdin", "-y"]);
    all.extend_from_slice(args);
    run(
        &Job {
            tool: "ffmpeg",
            program: ffmpeg,
            args: &all,
            timeout: Some(TEST_TIMEOUT),
            cancel: &CancelToken::new(),
        },
        |_| {},
    )
    .inspect_err(|error| log::debug!("{what} is not usable: {error}"))
}

const TEST_SOURCE: [&str; 4] = [
    "-f",
    "lavfi",
    "-i",
    "testsrc2=size=640x480:rate=30:duration=0.5",
];

fn test_encode_args(backend: Backend, codec: Codec, device: Option<&Path>) -> Vec<OsString> {
    let mut args = device_args(backend, device);
    args.extend(strings(&TEST_SOURCE));
    if let Some(filter) = upload_filter(backend, None) {
        args.extend(["-vf".into(), filter.into()]);
    }
    args.extend(encoder_args(backend, codec));
    args
}

fn test_encode(ffmpeg: &Path, backend: Backend, codec: Codec, device: Option<&Path>) -> Result<()> {
    let mut args = test_encode_args(backend, codec, device);
    args.extend(strings(&["-f", "null", "-"]));
    test(
        ffmpeg,
        &format!("{} {}", backend.label(), codec.name()),
        &args,
    )
}

/// Any H.264 encoder will do; the sample only exists to be decoded.
fn write_software_sample(ffmpeg: &Path, output: &Path) -> Result<()> {
    let mut args = strings(&TEST_SOURCE);
    args.extend(strings(&["-c:v", "libx264", "-pix_fmt", "yuv420p"]));
    args.push(output.into());
    test(ffmpeg, "Software H.264", &args)
}

/// For builds without libx264. `error` says why the software encode failed.
fn write_hardware_sample(
    ffmpeg: &Path,
    output: &Path,
    found: &Detected,
    error: crate::Error,
) -> Result<()> {
    let Some(backend) = found.hardware.h264 else {
        return Err(error);
    };
    let mut args = test_encode_args(backend, Codec::H264, found.vaapi_device.as_deref());
    args.push(output.into());
    test(ffmpeg, "Decoder sample", &args)
}

/// Both tests must pass. `likely` runs them at the same time, which wastes one if the first fails.
fn test_decode(
    ffmpeg: &Path,
    backend: Backend,
    sample: &Path,
    device: Option<&Path>,
    likely: bool,
) -> bool {
    let (method, format) = decode_method(backend);
    // Demands frames in GPU memory. With plain `-hwaccel` FFmpeg quietly decodes in software when
    // the driver refuses, and the test would prove nothing.
    let mut memory = strings(&["-xerror", "-hwaccel", method]);
    memory.extend(strings(&["-hwaccel_output_format", format]));
    if let Some(device) = device {
        memory.extend(["-hwaccel_device".into(), device.into()]);
    }
    memory.extend(["-i".into(), sample.into()]);
    memory.extend(strings(&["-vf", "hwdownload,format=nv12"]));
    memory.extend(strings(&["-f", "null", "-"]));
    // The arguments used for exports must work as well.
    let mut export = strings(&["-xerror"]);
    export.extend(decode_args(backend, device));
    export.extend(["-i".into(), sample.into()]);
    export.extend(strings(&["-f", "null", "-"]));

    let tests = [
        (format!("{method} decoding"), memory),
        (format!("{method} export decoding"), export),
    ];
    let works = |(what, args): &(String, Vec<OsString>)| test(ffmpeg, what, args).is_ok();
    if !likely {
        return tests.iter().all(works);
    }
    let results = at_once(&tests, works);
    // As with encoders, a failure next to a success may only be a session limit.
    results.contains(&true)
        && tests
            .iter()
            .zip(results)
            .all(|(test, passed)| passed || works(test))
}

/// For tests and diagnostics: whether the error is about the arguments, not the machine.
#[cfg(test)]
fn is_argument_error(error: &crate::Error) -> bool {
    let text = error.to_string();
    [
        "Unrecognized option",
        "Option not found",
        "Undefined constant",
        "Unable to parse",
        "Error setting option",
        "Error splitting",
        "not been used for any stream",
        "Unknown encoder",
        "out of range",
        "Impossible to convert",
    ]
    .iter()
    .any(|message| text.contains(message))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn text(args: Vec<OsString>) -> String {
        let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
        args.join(" ")
    }

    #[test]
    fn encoder_arguments() {
        let args = |backend, codec| text(encoder_args(backend, codec));
        assert_eq!(
            args(Backend::VideoToolbox, Codec::Hevc),
            "-c:v hevc_videotoolbox -allow_sw 0 -q:v 50 -g 250"
        );
        assert_eq!(
            args(Backend::Nvenc, Codec::Hevc),
            "-c:v hevc_nvenc -pix_fmt yuv420p -preset p6 -tune hq -rc vbr -cq 28 -b:v 0 -rc-lookahead 32 -spatial-aq 1 -g 250"
        );
        assert_eq!(
            args(Backend::QuickSync, Codec::Av1),
            "-c:v av1_qsv -pix_fmt nv12 -preset slower -global_quality 30 -g 250"
        );
        assert_eq!(
            args(Backend::Amf, Codec::H264),
            "-c:v h264_amf -pix_fmt nv12 -usage transcoding -quality quality -rc cqp -qp_i 22 -qp_p 24 -qp_b 26 -g 250"
        );
        assert!(!args(Backend::Amf, Codec::Hevc).contains("qp_b"));
        assert_eq!(
            args(Backend::Vaapi, Codec::Hevc),
            "-c:v hevc_vaapi -rc_mode CQP -qp 28 -g 250"
        );
        assert_eq!(
            args(Backend::Vaapi, Codec::Av1),
            "-c:v av1_vaapi -rc_mode CQP -global_quality 125 -g 250"
        );
    }

    #[test]
    fn devices_filters_and_decoding() {
        let node = Path::new("/dev/dri/renderD129");
        assert_eq!(
            text(device_args(Backend::Vaapi, Some(node))),
            "-vaapi_device /dev/dri/renderD129"
        );
        assert!(device_args(Backend::Nvenc, Some(node)).is_empty());
        assert_eq!(
            upload_filter(Backend::Vaapi, Some((960, 540))).unwrap(),
            "scale=960:540,format=nv12,hwupload"
        );
        assert_eq!(
            upload_filter(Backend::Vaapi, None).unwrap(),
            "format=nv12,hwupload"
        );
        assert_eq!(upload_filter(Backend::Amf, Some((2, 2))), None);

        let decode = |backend| text(decode_args(backend, Some(node)));
        assert_eq!(decode(Backend::VideoToolbox), "-hwaccel videotoolbox");
        assert_eq!(decode(Backend::Nvenc), "-hwaccel cuda");
        assert_eq!(
            decode(Backend::QuickSync),
            "-hwaccel qsv -hwaccel_output_format nv12"
        );
        assert_eq!(decode(Backend::Amf), "-hwaccel d3d11va");
        assert_eq!(
            decode(Backend::Vaapi),
            "-hwaccel vaapi -hwaccel_device /dev/dri/renderD129"
        );
    }

    #[test]
    fn preference_order() {
        use Backend::*;
        assert_eq!(encode_candidates("macos"), [VideoToolbox]);
        assert_eq!(encode_candidates("windows"), [Nvenc, QuickSync, Amf]);
        assert_eq!(encode_candidates("linux"), [Nvenc, QuickSync, Vaapi, Amf]);
        assert!(decode_candidates("macos", "x86_64").is_empty());
        assert_eq!(decode_candidates("macos", "aarch64"), [VideoToolbox]);
    }

    /// FFmpeg parses options before it opens the device, so this works without a GPU.
    #[test]
    fn ffmpeg_accepts_every_encoder_argument() {
        let ffmpeg = ffmpeg::ffmpeg_path().unwrap();
        let listed = ffmpeg::encoders(&ffmpeg).unwrap();
        for backend in [
            Backend::VideoToolbox,
            Backend::Nvenc,
            Backend::QuickSync,
            Backend::Amf,
            Backend::Vaapi,
        ] {
            for codec in Codec::ALL {
                let name = format!("{}_{}", codec.name(), backend.suffix());
                if !listed.contains(&name) {
                    continue;
                }
                let help = ffmpeg::command(&ffmpeg)
                    .args(["-v", "error", "-h", &format!("encoder={name}")])
                    .output()
                    .unwrap();
                let help = String::from_utf8_lossy(&help.stdout);
                for option in encoder_args(backend, codec).iter().skip(2).step_by(2) {
                    let option = option.to_str().unwrap();
                    let generic = ["-pix_fmt", "-b:v", "-q:v", "-global_quality", "-g"];
                    let own = help
                        .lines()
                        .any(|line| line.split_whitespace().next() == Some(option));
                    assert!(own || generic.contains(&option), "{name} has no {option}");
                }
                if let Err(error) = test_encode(&ffmpeg, backend, codec, None) {
                    // Without a device VA-API stops at the upload filter instead.
                    let upload = backend == Backend::Vaapi
                        && error.to_string().contains("hardware device reference");
                    assert!(upload || !is_argument_error(&error), "{name}: {error}");
                }
            }
        }
    }

    #[test]
    fn real_detection_finishes() {
        let found = detect();
        println!("{found:?}");
        assert_eq!(detect(), found);
    }

    #[test]
    fn a_canceled_wait_keeps_the_detection_for_the_next() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CELL: OnceLock<u32> = OnceLock::new();
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        fn slow() -> u32 {
            RUNS.fetch_add(1, Ordering::Relaxed);
            drop(GATE.lock().unwrap());
            7
        }

        let running = GATE.lock().unwrap();
        let cancel = CancelToken::new();
        std::thread::scope(|scope| {
            let wait = scope.spawn(|| wait_for(&CELL, slow, &cancel));
            while RUNS.load(Ordering::Relaxed) == 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            let canceled = Instant::now();
            cancel.cancel();
            assert!(wait.join().unwrap().unwrap_err().is_canceled());
            assert!(canceled.elapsed() < Duration::from_millis(500));
        });

        // The next export joins the same run instead of starting another.
        let next = std::thread::spawn(|| wait_for(&CELL, slow, &CancelToken::new()).copied());
        std::thread::sleep(CANCEL_CHECK * 2);
        assert!(!next.is_finished());
        drop(running);
        assert_eq!(next.join().unwrap().unwrap(), 7);
        assert_eq!(RUNS.load(Ordering::Relaxed), 1);
    }

    /// Writes a script that stands in for FFmpeg and must accept `-encoders`.
    #[cfg(unix)]
    pub(crate) fn write_script(script: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(script, text).unwrap();
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A process forked by another test can hold the file open for a moment.
        while let Err(error) = std::process::Command::new(script).arg("-encoders").output() {
            assert_eq!(error.kind(), std::io::ErrorKind::ExecutableFileBusy);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A stand-in for FFmpeg that lists every encoder, logs each test and then runs `body`.
    #[cfg(unix)]
    fn fake_ffmpeg(dir: &Path, body: &str) -> PathBuf {
        let script = dir.join("ffmpeg");
        let text = format!(
            r#"#!/bin/sh
case "$*" in
  *-encoders*) for c in h264 hevc av1; do for b in nvenc qsv vaapi amf videotoolbox; do echo " V....D ${{c}}_$b x"; done; done; exit;;
esac
echo "$*" >> '{0}/log'
cd '{0}'
{body}
"#,
            dir.display()
        );
        write_script(&script, &text);
        script
    }

    #[cfg(unix)]
    fn log(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("log")).unwrap_or_default()
    }

    #[cfg(unix)]
    #[test]
    fn selects_the_first_backend_that_really_encodes() {
        let dir = tempfile::tempdir().unwrap();
        // Only runs VA-API on the second node, without AV1.
        let script = fake_ffmpeg(
            dir.path(),
            r#"case "$*" in
  *libx264*) ;;
  *av1_vaapi*) exit 1;;
  *renderD129*) ;;
  *) echo "no device" >&2; exit 1;;
esac"#,
        );
        let nodes = ["/dev/dri/renderD128", "/dev/dri/renderD129"].map(PathBuf::from);
        let found = detect_with(&script, "linux", "x86_64", &nodes);
        assert_eq!(
            found.hardware,
            Hardware {
                h264: Some(Backend::Vaapi),
                hevc: Some(Backend::Vaapi),
                av1: None,
                decode: Some(Backend::Vaapi),
            }
        );
        assert_eq!(found.vaapi_device, Some(nodes[1].clone()));
        assert_eq!(
            detect_with(&script, "windows", "x86_64", &[]).hardware,
            Hardware::default()
        );
    }

    #[cfg(unix)]
    #[test]
    fn prefers_the_node_with_the_most_important_codec() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake_ffmpeg(
            dir.path(),
            r#"case "$*" in
  *libx264*|*renderD128*hevc_vaapi*|*renderD129*h264_vaapi*) ;;
  *) exit 1;;
esac"#,
        );
        let nodes = ["/dev/dri/renderD128", "/dev/dri/renderD129"].map(PathBuf::from);
        let found = detect_with(&script, "linux", "x86_64", &nodes);
        assert_eq!(found.hardware.h264, Some(Backend::Vaapi));
        assert_eq!(found.hardware.hevc, None);
        assert_eq!(found.vaapi_device, Some(nodes[1].clone()));
    }

    #[cfg(unix)]
    #[test]
    fn skips_backends_without_a_render_node() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake_ffmpeg(dir.path(), "exit 1");
        let found = detect_with(&script, "linux", "x86_64", &[]);
        assert_eq!(found.hardware, Hardware::default());
        let log = log(dir.path());
        assert_eq!(log.lines().count(), 3, "{log}");
        assert!(log.lines().all(|line| line.contains("_nvenc")), "{log}");
    }

    /// `mkdir` is atomic, so only one hardware test can run at any moment.
    #[cfg(unix)]
    #[test]
    fn session_limits_do_not_hide_an_encoder() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake_ffmpeg(
            dir.path(),
            r#"case "$*" in *libx264*) exit;; esac
mkdir session || exit 1
sleep 0.1
rmdir session"#,
        );
        for (os, arch, backend) in [
            ("macos", "aarch64", Backend::VideoToolbox),
            ("windows", "x86_64", Backend::Nvenc),
        ] {
            assert_eq!(
                detect_with(&script, os, arch, &[]).hardware,
                Hardware {
                    h264: Some(backend),
                    hevc: Some(backend),
                    av1: Some(backend),
                    decode: Some(backend),
                }
            );
        }
    }

    /// The driver may work in FFmpeg's test but not with the arguments used for exports.
    #[cfg(unix)]
    #[test]
    fn decoding_needs_both_tests() {
        for broken in ["*hwdownload*", "*'-hwaccel videotoolbox -i'*"] {
            let dir = tempfile::tempdir().unwrap();
            let script = fake_ffmpeg(
                dir.path(),
                &format!(r#"case "$*" in {broken}) exit 1;; esac"#),
            );
            let found = detect_with(&script, "macos", "aarch64", &[]);
            assert_eq!(found.hardware.h264, Some(Backend::VideoToolbox));
            assert_eq!(found.hardware.decode, None, "{broken}");
        }
    }
}
