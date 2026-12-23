use crate::{
    CancelToken, CaptureOptions, Error, Result, ffmpeg,
    process::{Job, run},
    settings::write_json,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PastRecording {
    pub file: PathBuf,
    pub name: String,
    /// Unix seconds.
    pub date: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveRecording {
    pub options: CaptureOptions,
    pub name: Option<String>,
    pub date: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct State {
    #[serde(skip_serializing_if = "Option::is_none")]
    active_recording: Option<ActiveRecording>,
    recordings: Vec<PastRecording>,
}

/// Past recordings plus the one in progress, so a crash can be recovered on next launch.
#[derive(Debug)]
pub struct History {
    path: PathBuf,
    state: State,
}

pub enum Recovery {
    None,
    Playable(PastRecording),
    /// Repair may be possible with `repair`.
    Corrupt(ActiveRecording),
}

impl History {
    pub fn load(path: PathBuf) -> Self {
        let state = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                log::error!("Ignoring unreadable history: {error}");
                // Keep the damaged file instead of overwriting it on the next update.
                let _ = fs::rename(&path, path.with_extension("invalid.json"));
                State::default()
            }),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    log::error!("Could not read the history: {error}");
                }
                State::default()
            }
        };
        Self { path, state }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Newest first, only files that still exist.
    pub fn recordings(&self) -> Vec<PastRecording> {
        self.recent(usize::MAX)
    }

    /// The first `count` of `recordings`, without checking the files of the others.
    pub fn recent(&self, count: usize) -> Vec<PastRecording> {
        self.state
            .recordings
            .iter()
            .filter(|recording| recording.file.exists())
            .take(count)
            .cloned()
            .collect()
    }

    /// Left over from a crash, or in progress.
    pub fn active(&self) -> Option<&ActiveRecording> {
        self.state.active_recording.as_ref()
    }

    pub fn set_active(&mut self, active: ActiveRecording) -> Result<()> {
        self.change(|state| state.active_recording = Some(active))
    }

    /// Moves the active recording to the past list. Does nothing without one.
    pub fn finish_active(&mut self, file: PathBuf, name: Option<String>) -> Result<()> {
        let Some(active) = self.active() else {
            return Ok(());
        };
        let recording = PastRecording {
            file,
            name: name.unwrap_or_else(|| title(active)),
            date: now(),
        };
        self.finish(recording)
    }

    pub fn discard_active(&mut self) -> Result<()> {
        if self.state.active_recording.is_none() {
            return Ok(());
        }
        self.change(|state| state.active_recording = None)
    }

    /// Checks a recording left over from a crash. Decodes the whole file, so it can take a while.
    ///
    /// A playable one moves to the past list. A corrupt one stays active, so that closing Kap does
    /// not lose it: call `repair`, or `discard_active` when the user is done with it.
    pub fn recover(&mut self) -> Result<Recovery> {
        let Some(active) = self.active().cloned() else {
            return Ok(Recovery::None);
        };
        let file = std::path::absolute(&active.options.output)?;
        if !file.exists() {
            self.discard_active()?;
            return Ok(Recovery::None);
        }
        let args = [
            "-nostdin".into(),
            "-i".into(),
            file.into(),
            "-v".into(),
            "error".into(),
            // We don't want to actually generate a file
            // https://trac.ffmpeg.org/wiki/Null
            "-f".into(),
            "null".into(),
            "-".into(),
        ];
        match run_ffmpeg(&args) {
            Ok(()) => {}
            Err(error @ Error::Process { .. }) => {
                log::warn!("Corrupt recording: {error}");
                return Ok(Recovery::Corrupt(active));
            }
            Err(error) => return Err(error),
        }
        let recording = PastRecording {
            name: title(&active),
            file: active.options.output,
            date: active.date,
        };
        self.finish(recording.clone())?;
        Ok(Recovery::Playable(recording))
    }

    /// Attempts a stream copy of a damaged file into a new one.
    ///
    /// The damaged file is kept. On failure the recording stays active.
    pub fn repair(&mut self, active: &ActiveRecording) -> Result<PastRecording> {
        let input = std::path::absolute(&active.options.output)?;
        let output = repaired_path(&input);
        let parent = output.parent().unwrap_or(Path::new("."));
        let dir = tempfile::Builder::new()
            .prefix(".kap-repair-")
            .tempdir_in(parent)?;
        let partial = dir.path().join("repaired.mp4");
        let mut args: Vec<OsString> = vec!["-nostdin".into(), "-v".into(), "error".into()];
        args.extend(["-i".into(), input.into()]);
        args.extend(
            [
                // Copy both streams
                "-vcodec",
                "copy",
                "-acodec",
                "copy",
                // Attempt to move the moov atom to the start of the file
                "-movflags",
                "faststart",
            ]
            .map(OsString::from),
        );
        args.push(partial.clone().into());
        run_ffmpeg(&args)?;
        // FFmpeg also succeeds when it found nothing to copy.
        if ffmpeg::probe(&partial)?.duration <= 0.0 {
            return Err(Error::other("The recording has no usable content"));
        }
        fs::rename(&partial, &output)?;
        let recording = PastRecording {
            file: output,
            name: title(active),
            date: now(),
        };
        self.finish(recording.clone())?;
        Ok(recording)
    }

    fn finish(&mut self, recording: PastRecording) -> Result<()> {
        self.change(|state| {
            state.recordings.insert(0, recording);
            state.active_recording = None;
            // Only here, so that starting a recording doesn't check every past file.
            state.recordings.retain(|recording| recording.file.exists());
        })
    }

    /// Memory changes only after the file did, so both always agree.
    fn change(&mut self, change: impl FnOnce(&mut State)) -> Result<()> {
        let mut state = self.state.clone();
        change(&mut state);
        write_json(&self.path, &state)?;
        self.state = state;
        Ok(())
    }
}

fn run_ffmpeg(args: &[OsString]) -> Result<()> {
    run(
        &Job {
            tool: "ffmpeg",
            program: &ffmpeg::ffmpeg_path()?,
            args,
            timeout: None,
            cancel: &CancelToken::new(),
        },
        |_| {},
    )
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn title(active: &ActiveRecording) -> String {
    active
        .name
        .clone()
        .unwrap_or_else(|| timestamped_name(active.date))
}

/// Default title for a recording made at `date` (Unix seconds), in local time.
pub fn timestamped_name(date: u64) -> String {
    let time = i64::try_from(date)
        .ok()
        .and_then(|date| jiff::Timestamp::from_second(date).ok())
        .unwrap_or_default();
    name_in(time, jiff::tz::TimeZone::system())
}

fn name_in(time: jiff::Timestamp, zone: jiff::tz::TimeZone) -> String {
    time.to_zoned_datetime(zone)
        .strftime("Kapture %Y-%m-%d at %H.%M.%S")
        .to_string()
}

fn repaired_path(input: &Path) -> PathBuf {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    (1..)
        .map(|count| match count {
            1 => format!("{stem} (repaired).mp4"),
            _ => format!("{stem} (repaired {count}).mp4"),
        })
        .map(|name| input.with_file_name(name))
        .find(|file| !file.exists())
        .expect("some name is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(tempfile::TempDir);

    impl Folder {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        fn load(&self) -> History {
            History::load(self.path("history.json"))
        }

        fn fixture(&self, name: &str) -> PathBuf {
            let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../test/fixtures")
                .join(name);
            fs::copy(source, self.path(name)).unwrap();
            self.path(name)
        }

        fn file(&self, name: &str) -> PathBuf {
            fs::write(self.path(name), "data").unwrap();
            self.path(name)
        }
    }

    fn active(output: PathBuf, name: Option<&str>) -> ActiveRecording {
        ActiveRecording {
            options: CaptureOptions {
                display_id: 1,
                crop: None,
                fps: 30,
                show_cursor: true,
                highlight_clicks: false,
                audio_input: None,
                output,
            },
            name: name.map(Into::into),
            date: 1_595_345_246,
        }
    }

    #[test]
    fn finishes_recordings_newest_first_and_hides_missing_files() {
        let folder = Folder::new();
        let mut history = folder.load();
        history.finish_active(folder.file("x.mp4"), None).unwrap();
        assert!(history.recordings().is_empty());
        assert!(!history.path().exists());

        for (file, name) in [("a.mp4", None), ("b.mp4", Some("New name".to_owned()))] {
            let file = folder.file(file);
            let active = active(file.clone(), Some("Some name"));
            history.set_active(active).unwrap();
            assert!(folder.load().active().is_some());
            history.finish_active(file, name).unwrap();
            assert!(folder.load().active().is_none());
        }
        let names = |history: History| {
            let names = history.recordings().into_iter().map(|r| r.name);
            names.collect::<Vec<_>>()
        };
        assert_eq!(names(folder.load()), ["New name", "Some name"]);
        assert_eq!(history.recent(1)[0].name, "New name");
        assert!(now() - history.recordings()[0].date < 60);
        fs::remove_file(folder.path("b.mp4")).unwrap();
        assert_eq!(names(folder.load()), ["Some name"]);
        assert_eq!(folder.load().recent(1)[0].name, "Some name");
        // Starting a recording leaves the past ones alone, so one that comes back is listed again.
        history = folder.load();
        history
            .set_active(active(folder.path("c.mp4"), None))
            .unwrap();
        folder.file("b.mp4");
        assert_eq!(names(folder.load()), ["New name", "Some name"]);
        fs::remove_file(folder.path("b.mp4")).unwrap();

        // A file that does not exist is not added.
        let missing = folder.path("missing.mp4");
        history.set_active(active(missing.clone(), None)).unwrap();
        history.finish_active(missing, None).unwrap();
        assert_eq!(names(folder.load()), ["Some name"]);
        assert!(folder.load().active().is_none());
    }

    #[test]
    fn recovers_nothing_or_a_playable_file() {
        let folder = Folder::new();
        assert!(matches!(folder.load().recover().unwrap(), Recovery::None));
        let mut history = folder.load();
        let gone = active(folder.path("gone.mp4"), None);
        history.set_active(gone).unwrap();
        assert!(matches!(folder.load().recover().unwrap(), Recovery::None));
        assert!(folder.load().active().is_none());

        let file = folder.fixture("incomplete.mp4");
        let recording = active(file.clone(), Some("Incomplete"));
        history.set_active(recording).unwrap();
        let mut history = folder.load();
        let Recovery::Playable(recording) = history.recover().unwrap() else {
            panic!("not playable")
        };
        assert_eq!(recording.file, file);
        assert_eq!(recording.name, "Incomplete");
        assert_eq!(recording.date, 1_595_345_246);
        assert!(folder.load().active().is_none());
        assert_eq!(folder.load().recordings().len(), 1);
    }

    #[test]
    fn keeps_corrupt_recordings_until_discarded() {
        let folder = Folder::new();
        let mut history = folder.load();
        for file in [folder.fixture("corrupt.mp4"), folder.file("bad.mp4")] {
            history.set_active(active(file.clone(), None)).unwrap();
            let Recovery::Corrupt(active) = history.recover().unwrap() else {
                panic!("not corrupt")
            };
            assert!(history.repair(&active).is_err());
            assert!(file.exists());
            assert!(folder.load().active().is_some());
            history.discard_active().unwrap();
            assert!(folder.load().active().is_none());
            assert!(history.recordings().is_empty());
        }
        // Only the history and the two damaged files remain.
        assert_eq!(fs::read_dir(folder.0.path()).unwrap().count(), 3);
    }

    #[test]
    fn repairs_into_a_new_file() {
        let folder = Folder::new();
        let file = folder.fixture("incomplete.mp4");
        folder.file("incomplete (repaired).mp4");
        let mut history = folder.load();
        let damaged = active(file.clone(), Some("Mine"));
        history.set_active(damaged.clone()).unwrap();
        let repaired = history.repair(&damaged).unwrap();
        assert_eq!(repaired.file, folder.path("incomplete (repaired 2).mp4"));
        assert_eq!(repaired.name, "Mine");
        assert!(ffmpeg::probe(&repaired.file).unwrap().duration > 10.0);
        assert!(file.exists());
        assert!(folder.load().active().is_none());
        assert_eq!(folder.load().recordings()[0].file, repaired.file);
    }

    #[test]
    fn sets_a_damaged_history_aside() {
        let folder = Folder::new();
        fs::write(folder.path("history.json"), "{").unwrap();
        assert!(folder.load().recordings().is_empty());
        assert!(folder.path("history.invalid.json").exists());
    }

    #[test]
    fn names_by_local_time() {
        let time = jiff::Timestamp::from_second(1_595_345_246).unwrap();
        let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(-4));
        assert_eq!(name_in(time, zone), "Kapture 2020-07-21 at 11.27.26");
    }
}
