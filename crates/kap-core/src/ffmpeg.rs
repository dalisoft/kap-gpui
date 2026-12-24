//! Locates the media tools and reads media information.

use crate::{
    CancelToken, Error, Result, VideoInfo,
    process::{Job, run},
};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

/// Apps started from Finder do not inherit the shell's `PATH`.
const COMMON_DIRS: &[&str] = if cfg!(windows) {
    &[]
} else {
    &[
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/opt/local/bin",
        "/home/linuxbrew/.linuxbrew/bin",
    ]
};

pub fn ffmpeg_path() -> Result<PathBuf> {
    find("ffmpeg", "KAP_FFMPEG").ok_or(Error::ToolNotFound("ffmpeg", "KAP_FFMPEG"))
}

pub fn ffprobe_path() -> Result<PathBuf> {
    find("ffprobe", "KAP_FFPROBE").ok_or(Error::ToolNotFound("ffprobe", "KAP_FFPROBE"))
}

/// Optional: GIF exports are left uncompressed without it.
pub fn gifsicle_path() -> Option<PathBuf> {
    find("gifsicle", "KAP_GIFSICLE")
}

/// A command that does not open a console window on Windows.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn find(name: &str, variable: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    search(
        name,
        std::env::var_os(variable),
        exe.as_deref().and_then(Path::parent),
        std::env::var_os("PATH"),
        COMMON_DIRS.iter().map(PathBuf::from),
    )
}

/// An explicit override that does not work is an error, not a reason to use another build.
fn search(
    name: &str,
    override_path: Option<OsString>,
    exe_dir: Option<&Path>,
    path: Option<OsString>,
    common: impl Iterator<Item = PathBuf>,
) -> Option<PathBuf> {
    if let Some(file) = override_path.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(file)).filter(|file| is_executable(file));
    }
    let mut dirs = Vec::new();
    if let Some(dir) = exe_dir {
        dirs.push(dir.to_owned());
        if cfg!(target_os = "macos") {
            dirs.push(dir.join("../Resources"));
        }
    }
    if let Some(path) = &path {
        // Relative entries would run whatever is in the current directory.
        dirs.extend(std::env::split_paths(path).filter(|dir| dir.is_absolute()));
    }
    dirs.extend(common);
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    dirs.into_iter()
        .map(|dir| dir.join(&file))
        .find(|file| is_executable(file))
}

fn is_executable(file: &Path) -> bool {
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

/// Names of the encoders in this build. Listed does not mean the machine can run them.
/// `None` when the list is unavailable.
pub(crate) fn encoders(ffmpeg: &Path) -> Option<Arc<HashSet<String>>> {
    static CACHE: LazyLock<Mutex<HashMap<PathBuf, Arc<HashSet<String>>>>> =
        LazyLock::new(Default::default);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = cache.get(ffmpeg) {
        return Some(known.clone());
    }
    let mut names = HashSet::new();
    let args = ["-v", "error", "-encoders"].map(OsString::from);
    run(
        &Job {
            tool: "ffmpeg",
            program: ffmpeg,
            args: &args,
            timeout: Some(std::time::Duration::from_secs(15)),
            cancel: &CancelToken::new(),
        },
        |line| {
            let mut words = line.split_whitespace();
            if let (Some(flags), Some(name)) = (words.next(), words.next())
                && flags.starts_with(['V', 'A'])
                && name != "="
            {
                names.insert(name.to_owned());
            }
        },
    )
    .inspect_err(|error| log::warn!("Could not list encoders: {error}"))
    .ok()?;
    let names = Arc::new(names);
    cache.insert(ffmpeg.into(), names.clone());
    Some(names)
}

#[derive(Deserialize)]
struct Output {
    #[serde(default)]
    streams: Vec<Stream>,
    #[serde(default)]
    format: Container,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Container {
    duration: Option<String>,
    format_name: String,
    nb_streams: u32,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Stream {
    codec_type: String,
    codec_name: String,
    width: u32,
    height: u32,
    avg_frame_rate: String,
    r_frame_rate: String,
    duration: Option<String>,
    side_data_list: Vec<SideData>,
    disposition: HashMap<String, i64>,
    tags: HashMap<String, String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SideData {
    rotation: Option<f64>,
}

fn ratio(value: &str) -> Option<f64> {
    let (numerator, denominator) = value.split_once('/')?;
    positive(numerator.parse::<f64>().ok()? / denominator.parse::<f64>().ok()?)
}

fn positive(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0.0).then_some(value)
}

fn seconds(value: &Option<String>) -> Option<f64> {
    positive(value.as_ref()?.parse().ok()?)
}

/// Screen recordings leave out frames in which nothing changed, so their average is below the rate
/// they were made with. `nominal` is FFmpeg's guess of that rate from the times of the frames.
fn frame_rate(average: Option<f64>, nominal: Option<f64>) -> f64 {
    let Some(average) = average else {
        return nominal.unwrap_or(0.0);
    };
    nominal
        // Irregular times give rates like 12000.
        .filter(|nominal| (average..=120.0).contains(nominal))
        // Interlaced video can count every frame twice.
        .filter(|nominal| (average * 2.0 / nominal - 1.0).abs() > 0.005)
        .unwrap_or(average)
}

/// `duration` is 0 when the file does not state one; `fps` is 0 when it is unknown.
fn parse(json: &str) -> Result<VideoInfo> {
    let output: Output = serde_json::from_str(json)?;
    let video = output
        .streams
        .iter()
        .find(|stream| {
            stream.codec_type == "video" && stream.disposition.get("attached_pic") != Some(&1)
        })
        .ok_or_else(|| Error::Unsupported("file without a video stream".into()))?;
    let rotation = video
        .side_data_list
        .iter()
        .find_map(|data| data.rotation)
        .or_else(|| video.tags.get("rotate")?.parse().ok())
        .unwrap_or(0.0);
    // FFmpeg rotates while decoding, so callers need the size as displayed.
    let sideways = (rotation.abs() % 180.0 - 90.0).abs() < 45.0;
    let (width, height) = if sideways {
        (video.height, video.width)
    } else {
        (video.width, video.height)
    };
    Ok(VideoInfo {
        width,
        height,
        fps: frame_rate(ratio(&video.avg_frame_rate), ratio(&video.r_frame_rate)),
        duration: seconds(&output.format.duration)
            .or_else(|| seconds(&video.duration))
            .unwrap_or(0.0),
        codec: video.codec_name.clone(),
        has_audio: output
            .streams
            .iter()
            .any(|stream| stream.codec_type == "audio"),
    })
}

/// How many streams an MP4 or MOV file has; `None` for anything else. These files have an index of
/// exact keyframe times. MPEG-TS and Matroska may not, and then seeking loses frames.
pub(crate) fn indexed_streams(
    ffprobe: &Path,
    input: &Path,
    cancel: &CancelToken,
) -> Result<Option<u32>> {
    let mut args: Vec<_> = ["-v", "error", "-of", "json", "-show_entries"]
        .map(OsString::from)
        .into();
    // `-i`, or a name that starts with a dash would be read as an option.
    args.extend([
        "format=format_name,nb_streams".into(),
        "-i".into(),
        input.into(),
    ]);
    let mut json = String::new();
    run(
        &Job {
            tool: "ffprobe",
            program: ffprobe,
            args: &args,
            timeout: Some(std::time::Duration::from_secs(15)),
            cancel,
        },
        |line| json.push_str(line),
    )?;
    let format = serde_json::from_str::<Output>(&json)?.format;
    let indexed = format.format_name.split(',').any(|name| name == "mp4");
    Ok(indexed.then_some(format.nb_streams))
}

pub fn probe(path: &Path) -> Result<VideoInfo> {
    let program = ffprobe_path()?;
    // An absolute path can't be mistaken for an option or a protocol.
    let path = std::path::absolute(path)?;
    let ffprobe = |options: &[&str], on_line: &mut dyn FnMut(&str)| {
        let mut args: Vec<OsString> = options.iter().map(OsString::from).collect();
        args.push(path.clone().into());
        run(
            &Job {
                tool: "ffprobe",
                program: &program,
                args: &args,
                timeout: None,
                cancel: &CancelToken::new(),
            },
            on_line,
        )
    };
    let mut json = String::new();
    ffprobe(
        &[
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ],
        &mut |line| {
            json.push_str(line);
            json.push('\n');
        },
    )?;
    let mut info = parse(&json)?;
    if info.duration == 0.0 {
        // Unfinished Matroska and WebM files state no duration; the last packet does.
        let mut end = 0.0_f64;
        ffprobe(
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts_time,duration_time",
                "-of",
                "csv=p=0",
            ],
            &mut |line| {
                let mut fields = line.split(',').map(|field| field.parse().unwrap_or(0.0));
                let start: f64 = fields.next().unwrap_or(0.0);
                end = end.max(start + fields.next().unwrap_or(0.0));
            },
        )?;
        info.duration = end;
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reads_rotation_rates_and_missing_duration() {
        let info = parse(
            r#"{"streams":[
                {"codec_type":"video","codec_name":"mjpeg","width":9,"height":9,"disposition":{"attached_pic":1}},
                {"codec_type":"video","codec_name":"hevc","width":1920,"height":1080,"avg_frame_rate":"30000/1001","r_frame_rate":"60/1","side_data_list":[{"side_data_type":"x"},{"rotation":-90}]},
                {"codec_type":"audio","codec_name":"aac","avg_frame_rate":"0/0"}],"format":{}}"#,
        )
        .unwrap();
        assert_eq!((info.width, info.height), (1080, 1920));
        assert!((info.fps - 29.97).abs() < 0.01);
        assert_eq!(info.duration, 0.0);
        assert_eq!(info.codec, "hevc");
        assert!(info.has_audio);

        let info = parse(
            r#"{"streams":[{"codec_type":"video","width":4,"height":2,"avg_frame_rate":"0/0","r_frame_rate":"25/1","duration":"1.5","tags":{"rotate":"180"}}]}"#,
        )
        .unwrap();
        assert_eq!((info.width, info.fps, info.duration), (4, 25.0, 1.5));
        assert!(!info.has_audio);
        assert!(parse(r#"{"streams":[{"codec_type":"audio"}]}"#).is_err());
    }

    #[test]
    fn recordings_with_skipped_frames_keep_their_rate() {
        let rate = |average, nominal| frame_rate(Some(average), Some(nominal));
        assert_eq!(rate(55200.0 / 1517.0, 60.0), 60.0);
        assert_eq!(rate(21.3, 30.0), 30.0);
        assert_eq!(rate(57.7, 12000.0), 57.7);
        assert_eq!(rate(29.97, 59.94), 29.97);
        assert_eq!(rate(25.0, 24.0), 25.0);
        assert_eq!(frame_rate(None, Some(25.0)), 25.0);
        assert_eq!(frame_rate(None, None), 0.0);
    }

    #[test]
    fn searches_in_order_and_respects_the_override() {
        let root = tempfile::tempdir().unwrap();
        let tool = |dir: &str| {
            let file = root
                .path()
                .join(dir)
                .join(format!("tool{}", std::env::consts::EXE_SUFFIX));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            }
            file
        };
        let (exe, path, common, custom) =
            (tool("exe"), tool("path"), tool("common"), tool("custom"));
        let look = |custom: Option<&Path>, exe: Option<&Path>, path: Option<&Path>| {
            search(
                "tool",
                custom.map(Into::into),
                exe.and_then(Path::parent),
                path.and_then(Path::parent).map(Into::into),
                std::iter::once(common.parent().unwrap().to_owned()),
            )
        };
        assert_eq!(
            look(Some(&custom), Some(&exe), Some(&path)),
            Some(custom.clone())
        );
        assert_eq!(look(None, Some(&exe), Some(&path)), Some(exe.clone()));
        assert_eq!(look(None, None, Some(&path)), Some(path.clone()));
        assert_eq!(look(None, None, None), Some(common.clone()));
        assert_eq!(
            look(Some(Path::new("/missing")), Some(&exe), Some(&path)),
            None
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(look(None, Some(&exe), Some(&path)), Some(path.clone()));
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn probes_real_files() {
        let info = probe(&fixture("input@2x.mp4")).unwrap();
        assert_eq!((info.width, info.height), (3358, 1874));
        assert!((info.duration - 84.52).abs() < 0.01);
        assert_eq!(info.fps, 60.0);
        assert!(info.has_audio && info.codec == "h264");
        assert!(!probe(&fixture("input.mp4")).unwrap().has_audio);

        let error = probe(&fixture("corrupt.mp4")).unwrap_err();
        assert!(error.to_string().contains("moov atom not found"), "{error}");
    }

    #[test]
    fn measures_files_without_a_duration() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("live.mkv");
        let status = command(ffmpeg_path().unwrap())
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=128x96:r=10"])
            .args(["-t", "2", "-c:v", "libx264", "-live", "1"])
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        assert!((probe(&file).unwrap().duration - 2.0).abs() < 0.11);
    }
}
