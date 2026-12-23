use crate::{Error, Result, VideoInfo};
use std::path::{Path, PathBuf};

pub fn ffmpeg_path() -> Result<PathBuf> {
    Err(Error::ToolNotFound("ffmpeg", "KAP_FFMPEG"))
}

pub fn probe(_path: &Path) -> Result<VideoInfo> {
    Err(Error::ToolNotFound("ffprobe", "KAP_FFPROBE"))
}
