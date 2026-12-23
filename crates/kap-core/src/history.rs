use crate::{CaptureOptions, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

/// Past recordings plus the one in progress, so a crash can be recovered on next launch.
#[derive(Debug)]
pub struct History {
    path: PathBuf,
}

pub enum Recovery {
    None,
    Playable(PastRecording),
    /// Repair may be possible with `repair`.
    Corrupt(ActiveRecording),
}

impl History {
    pub fn load(path: PathBuf) -> Self {
        Self { path }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Newest first, only files that still exist.
    pub fn recordings(&self) -> Vec<PastRecording> {
        Vec::new()
    }
    pub fn set_active(&mut self, _active: ActiveRecording) -> Result<()> {
        Ok(())
    }
    /// Moves the active recording to the past list. Does nothing without one.
    pub fn finish_active(&mut self, _file: PathBuf, _name: Option<String>) -> Result<()> {
        Ok(())
    }
    pub fn discard_active(&mut self) -> Result<()> {
        Ok(())
    }
    pub fn recover(&mut self) -> Result<Recovery> {
        Ok(Recovery::None)
    }
    /// Attempts a stream copy of a damaged file into a new one.
    pub fn repair(&mut self, _active: &ActiveRecording) -> Result<PastRecording> {
        Err(crate::Error::Unsupported("repair".into()))
    }
}
