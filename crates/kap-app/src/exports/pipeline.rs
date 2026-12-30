//! One run of an export, on a background thread: edit plugin, conversion, then the target.

use super::{ExportRequest, Target, save};
use crate::ui::platform;
use kap_core::{
    CancelToken, ConversionOptions, EditService, Error, Format, Progress, Result, convert,
    settings::Settings,
};
use kap_plugins::{EditRequest, PluginManager, ShareRequest};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};
use tempfile::TempDir;

/// What a run needs from the outside, so tests can replace it.
pub trait Engine: Send + Sync {
    fn crop(&self, job: &Job, options: &ConversionOptions, output: &Path) -> Result<PathBuf>;
    fn convert(&self, job: &Job, options: &ConversionOptions, output: &Path) -> Result<PathBuf>;
    fn ffmpeg(&self, job: &Job, args: &[String], duration: f64, label: &str) -> Result<()>;
    fn edit(&self, service: &EditService, request: EditRequest) -> Result<()>;
    fn share(&self, plugin: &str, service: &str, request: ShareRequest) -> Result<()>;
    fn copy_file(&self, file: &Path) -> Result<()>;
    fn open_with(&self, file: &Path, app: Option<&Path>) -> Result<()>;
    fn duration(&self, file: &Path) -> Result<f64>;
}

pub struct RealEngine(pub PluginManager);

impl Engine for RealEngine {
    fn crop(&self, job: &Job, options: &ConversionOptions, output: &Path) -> Result<PathBuf> {
        let progress = |progress| job.progress(progress);
        convert::crop(options, &job.settings, output, &progress, &job.cancel)
    }
    fn convert(&self, job: &Job, options: &ConversionOptions, output: &Path) -> Result<PathBuf> {
        let progress = |progress| job.progress(progress);
        convert::convert(options, &job.settings, output, &progress, &job.cancel)
    }
    fn ffmpeg(&self, job: &Job, args: &[String], duration: f64, label: &str) -> Result<()> {
        let progress = |progress| job.progress(progress);
        convert::run_ffmpeg(args, duration, label, &progress, &job.cancel)
    }
    fn edit(&self, service: &EditService, request: EditRequest) -> Result<()> {
        self.0.edit(&service.plugin, &service.service, request)
    }
    fn share(&self, plugin: &str, service: &str, request: ShareRequest) -> Result<()> {
        self.0.share(plugin, service, request)
    }
    fn copy_file(&self, file: &Path) -> Result<()> {
        platform::copy_file(file)
    }
    fn open_with(&self, file: &Path, app: Option<&Path>) -> Result<()> {
        platform::open_with(file, app)
    }
    fn duration(&self, file: &Path) -> Result<f64> {
        kap_core::ffmpeg::probe(file).map(|info| info.duration)
    }
}

pub enum Update {
    Progress(Progress),
    /// The encoder is free; what follows only uploads or copies.
    Encoded,
}

/// The file a finished run leaves behind.
#[derive(Debug)]
pub struct Output {
    pub file: PathBuf,
    pub bytes: u64,
    /// Written to where the user wants it, not only to a temporary folder.
    pub is_saved: bool,
}

pub struct Job {
    pub request: ExportRequest,
    pub settings: Settings,
    pub cancel: CancelToken,
    /// Own folder per run, so a canceled run can't touch its retry's files.
    pub dir: Arc<TempDir>,
    pub engine: Arc<dyn Engine>,
    pub update: Box<dyn Fn(Update) + Send + Sync>,
    pub converted: Mutex<HashMap<Format, PathBuf>>,
}

/// Plugins may ask for a second conversion while another export is already encoding.
static ENCODER: Mutex<()> = Mutex::new(());

impl Job {
    fn progress(&self, progress: Progress) {
        if !self.cancel.is_canceled() {
            (self.update)(Update::Progress(progress));
        }
    }

    /// Converts once per format and returns the file.
    fn file(self: &Arc<Self>, format: Format) -> Result<PathBuf> {
        let mut converted = self
            .converted
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = converted.get(&format) {
            return Ok(file.clone());
        }
        self.cancel.check()?;
        let file = {
            let _one_at_a_time = ENCODER.lock().unwrap_or_else(PoisonError::into_inner);
            self.cancel.check()?;
            self.encode(format)?
        };
        self.cancel.check()?;
        converted.insert(format, file.clone());
        (self.update)(Update::Encoded);
        Ok(file)
    }

    fn encode(self: &Arc<Self>, format: Format) -> Result<PathBuf> {
        let mut options = ConversionOptions {
            format,
            ..self.request.options.clone()
        };
        if let Some(service) = options.edit_service.take() {
            let edited = self.edit(&service, &options)?;
            // The plugin may have changed the length, e.g. by slowing the video down.
            options.end = self
                .engine
                .duration(&edited)
                .unwrap_or(options.end - options.start);
            options.start = 0.;
            options.input = edited;
            options.should_crop = false;
            options.keys = None;
        }
        let dir = self.dir.path().join(format.id());
        std::fs::create_dir_all(&dir)?;
        let output = dir.join(save::with_title(&self.request.title, format.extension()));
        self.engine.convert(self, &options, &output)
    }

    fn edit(
        self: &Arc<Self>,
        service: &EditService,
        options: &ConversionOptions,
    ) -> Result<PathBuf> {
        let extension = options
            .input
            .extension()
            .map_or("mp4".into(), |extension| extension.to_string_lossy());
        let path = |name: &str| {
            self.dir
                .path()
                .join(format!("{name}-{}.{extension}", options.format.id()))
        };
        // The plugin may change the speed, so the keys must be on the video before it.
        let input = if options.should_crop || options.keys.is_some() {
            self.engine.crop(self, options, &path("cropped"))?
        } else {
            options.input.clone()
        };
        self.cancel.check()?;
        let output = path("edited");
        let duration = options.end - options.start;
        let (convert, progress) = (self.clone(), self.clone());
        self.engine.edit(
            service,
            EditRequest {
                input,
                output: output.clone(),
                width: options.width,
                height: options.height,
                format: options.format,
                fps: options.fps,
                duration,
                is_muted: options.mute,
                loops: self.settings.loop_exports,
                convert: Arc::new(move |args, label| {
                    convert.engine.ffmpeg(&convert, &args, duration, &label)
                }),
                progress: Arc::new(move |update| progress.progress(update)),
                cancel: self.cancel.clone(),
            },
        )?;
        self.cancel.check()?;
        if !output.is_file() {
            return Err(Error::Other(format!(
                "{} did not produce a video",
                service.service
            )));
        }
        Ok(output)
    }

    /// Blocks until the export is done.
    pub fn run(self: &Arc<Self>) -> Result<Output> {
        let format = self.request.options.format;
        let title = &self.request.title;
        let mut is_saved = false;
        let file = match &self.request.target {
            Target::SaveToDisk(path) => {
                let source = self.file(format)?;
                is_saved = true;
                save::save_as(&source, path, &self.request.options.input, &self.cancel)?
            }
            Target::Copy => {
                let file = self.file(format)?;
                self.engine.copy_file(&file)?;
                file
            }
            Target::OpenWith(app) => {
                let file = self.file(format)?;
                self.engine
                    .open_with(&file, app.as_ref().map(|app| app.path.as_path()))?;
                file
            }
            Target::Plugin { plugin, service } => {
                let (convert, progress) = (self.clone(), self.clone());
                self.engine.share(
                    plugin,
                    service,
                    ShareRequest {
                        format,
                        default_file_name: title.clone(),
                        file_path: Arc::new(move |wanted| convert.file(wanted.unwrap_or(format))),
                        progress: Arc::new(move |update| progress.progress(update)),
                        cancel: self.cancel.clone(),
                    },
                )?;
                let converted = self
                    .converted
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                match converted.get(&format).or(converted.values().next()) {
                    Some(file) => file.clone(),
                    // The plugin never asked for the file.
                    None => PathBuf::new(),
                }
            }
        };
        self.cancel.check()?;
        Ok(Output {
            bytes: std::fs::metadata(&file).map_or(0, |file| file.len()),
            file,
            is_saved,
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::fs;

    /// Writes small files instead of running ffmpeg and records what was asked for.
    #[derive(Default)]
    pub struct FakeEngine {
        pub calls: Mutex<Vec<String>>,
        pub fail_convert: bool,
        /// Conversions wait for a message when set.
        pub gate: Option<Mutex<std::sync::mpsc::Receiver<()>>>,
    }

    impl FakeEngine {
        fn log(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }
        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Engine for FakeEngine {
        fn crop(&self, _: &Job, options: &ConversionOptions, output: &Path) -> Result<PathBuf> {
            let keys = if options.keys.is_some() { " keys" } else { "" };
            self.log(format!("crop{keys}"));
            fs::write(output, "cropped")?;
            Ok(output.into())
        }
        fn convert(&self, _: &Job, options: &ConversionOptions, output: &Path) -> Result<PathBuf> {
            self.log(format!(
                "convert {} {}..{} crop={}{}",
                options.format.id(),
                options.start,
                options.end,
                options.should_crop,
                if options.keys.is_some() { " keys" } else { "" }
            ));
            if let Some(gate) = &self.gate {
                let _ = gate.lock().unwrap().recv();
            }
            if self.fail_convert {
                return Err(Error::other("no encoder"));
            }
            fs::write(output, "video")?;
            Ok(output.into())
        }
        fn ffmpeg(&self, _: &Job, args: &[String], _: f64, label: &str) -> Result<()> {
            self.log(format!("ffmpeg {} {label}", args.join(" ")));
            Ok(())
        }
        fn edit(&self, service: &EditService, request: EditRequest) -> Result<()> {
            self.log(format!(
                "edit {} {}",
                service.service,
                fs::read_to_string(&request.input)?
            ));
            (request.convert)(vec!["-an".into()], "Muting".into())?;
            fs::write(&request.output, "edited")?;
            Ok(())
        }
        fn share(&self, plugin: &str, _: &str, request: ShareRequest) -> Result<()> {
            let first = (request.file_path)(None)?;
            let again = (request.file_path)(None)?;
            assert_eq!(first, again);
            let other = (request.file_path)(Some(Format::Mp4))?;
            self.log(format!("share {plugin} {}", other.display()));
            Ok(())
        }
        fn copy_file(&self, file: &Path) -> Result<()> {
            self.log(format!("copy {}", file.is_file()));
            Ok(())
        }
        fn open_with(&self, _: &Path, _: Option<&Path>) -> Result<()> {
            self.log("open".into());
            Ok(())
        }
        fn duration(&self, _: &Path) -> Result<f64> {
            Ok(8.)
        }
    }

    pub fn options(input: &Path) -> ConversionOptions {
        ConversionOptions {
            input: input.into(),
            format: Format::Gif,
            start: 1.,
            end: 5.,
            width: 100,
            height: 50,
            fps: 10,
            should_crop: true,
            mute: false,
            edit_service: None,
            keys: None,
        }
    }

    fn job(engine: Arc<FakeEngine>, target: Target, edit: bool, out: &Path) -> Arc<Job> {
        let input = out.join("input.mp4");
        fs::write(&input, "original").unwrap();
        let mut options = options(&input);
        options.edit_service = edit.then(|| EditService {
            plugin: "kap-slow".into(),
            service: "Slow".into(),
        });
        Arc::new(Job {
            request: ExportRequest {
                title: "My clip".into(),
                options,
                target,
            },
            settings: Settings::default(),
            cancel: CancelToken::new(),
            dir: Arc::new(tempfile::tempdir().unwrap()),
            engine,
            update: Box::new(|_| {}),
            converted: Mutex::default(),
        })
    }

    #[test]
    fn edits_before_converting() {
        let out = tempfile::tempdir().unwrap();
        let engine = Arc::new(FakeEngine::default());
        let path = out.path().join("Picked.gif");
        let output = job(
            engine.clone(),
            Target::SaveToDisk(path.clone()),
            true,
            out.path(),
        )
        .run()
        .unwrap();
        assert!(output.is_saved);
        assert_eq!(output.bytes, 5);
        assert_eq!(output.file, path);
        assert_eq!(
            engine.calls(),
            [
                "crop",
                "edit Slow cropped",
                "ffmpeg -an Muting",
                "convert gif 0..8 crop=false"
            ]
        );
    }

    /// A plugin can change the speed, and then the times of the keys no longer fit.
    #[test]
    fn keys_are_drawn_before_a_plugin_edits() {
        let out = tempfile::tempdir().unwrap();
        let engine = Arc::new(FakeEngine::default());
        let mut job = job(engine.clone(), Target::Copy, true, out.path());
        let options = &mut Arc::get_mut(&mut job).unwrap().request.options;
        options.should_crop = false;
        options.keys = Some(kap_core::keys::Overlay {
            captions: Default::default(),
            frame: (640, 480),
            center: (0.5, 0.5),
        });
        job.run().unwrap();
        let calls = engine.calls();
        assert_eq!(calls[..2], ["crop keys", "edit Slow cropped"]);
        assert_eq!(calls[3], "convert gif 0..8 crop=false");
    }

    #[test]
    fn plain_export_trims_in_the_converter() {
        let out = tempfile::tempdir().unwrap();
        let engine = Arc::new(FakeEngine::default());
        let output = job(engine.clone(), Target::Copy, false, out.path())
            .run()
            .unwrap();
        assert!(!output.is_saved);
        assert_eq!(engine.calls(), ["convert gif 1..5 crop=true", "copy true"]);
    }

    #[test]
    fn plugins_convert_lazily_and_once_per_format() {
        let out = tempfile::tempdir().unwrap();
        let engine = Arc::new(FakeEngine::default());
        let target = Target::Plugin {
            plugin: "kap-x".into(),
            service: "X".into(),
        };
        let output = job(engine.clone(), target, false, out.path())
            .run()
            .unwrap();
        assert!(output.file.ends_with("gif/My clip.gif"));
        let calls = engine.calls();
        assert_eq!(calls.len(), 3);
        assert!(calls[1].starts_with("convert mp4"));
    }

    #[test]
    fn canceled_job_saves_nothing() {
        let out = tempfile::tempdir().unwrap();
        let engine = Arc::new(FakeEngine::default());
        let path = out.path().join("Picked.gif");
        let target = Target::SaveToDisk(path.clone());
        let job = job(engine.clone(), target, false, out.path());
        job.cancel.cancel();
        assert!(job.run().unwrap_err().is_canceled());
        assert!(engine.calls().is_empty());
        assert!(!path.exists());
    }
}
