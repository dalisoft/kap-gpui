use crate::{CancelToken, ConversionOptions, Error, Progress, Result, settings::Settings};
use std::path::{Path, PathBuf};

pub type OnProgress<'a> = &'a (dyn Fn(Progress) + Send + Sync);

/// Converts into `output` and returns it. `options.edit_service` is ignored here; the exports
/// layer runs the plugin first and passes its result as `options.input`.
pub fn convert(
    _options: &ConversionOptions,
    _settings: &Settings,
    _output: &Path,
    _progress: OnProgress,
    _cancel: &CancelToken,
) -> Result<PathBuf> {
    Err(Error::Unsupported("conversion".into()))
}

/// Trims and scales without changing format, for edit plugins.
pub fn crop(
    _options: &ConversionOptions,
    _settings: &Settings,
    _output: &Path,
    _progress: OnProgress,
    _cancel: &CancelToken,
) -> Result<PathBuf> {
    Err(Error::Unsupported("cropping".into()))
}

/// Runs ffmpeg with a plugin's own arguments.
pub fn run_ffmpeg(
    _args: &[String],
    _duration: f64,
    _label: &str,
    _progress: OnProgress,
    _cancel: &CancelToken,
) -> Result<()> {
    Err(Error::Unsupported("conversion".into()))
}
