use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Hevc,
    Mp4,
    Gif,
    Av1,
    Webm,
    Apng,
}

impl Format {
    /// Menu order for new profiles; H.265 is the default.
    pub const ALL: [Self; 6] = [
        Self::Hevc,
        Self::Mp4,
        Self::Gif,
        Self::Av1,
        Self::Webm,
        Self::Apng,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Hevc => "hevc",
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
            Self::Av1 => "av1",
            Self::Webm => "webm",
            Self::Apng => "apng",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.id() == id)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Hevc | Self::Mp4 | Self::Av1 => "mp4",
            Self::Gif => "gif",
            Self::Webm => "webm",
            Self::Apng => "apng",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hevc => "MP4 (H.265)",
            Self::Mp4 => "MP4 (H.264)",
            Self::Gif => "GIF",
            Self::Av1 => "MP4 (AV1)",
            Self::Webm => "WebM",
            Self::Apng => "APNG",
        }
    }
}

/// Rectangle in logical units, origin top-left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureOptions {
    /// `kap_capture::Display::id`.
    pub display_id: u64,
    /// Logical units relative to the display's top-left. `None` records the whole display.
    pub crop: Option<Rect>,
    pub fps: u32,
    pub show_cursor: bool,
    pub highlight_clicks: bool,
    /// `kap_capture::AudioInput::id`; `None` records no audio.
    pub audio_input: Option<String>,
    pub output: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditService {
    pub plugin: String,
    pub service: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversionOptions {
    pub input: PathBuf,
    pub format: Format,
    pub start: f64,
    pub end: f64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// True when the clip is trimmed or scaled relative to the source.
    pub should_crop: bool,
    pub mute: bool,
    pub edit_service: Option<EditService>,
    /// Key presses to draw on the video.
    #[serde(skip)]
    pub keys: Option<crate::keys::Overlay>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub label: String,
    /// 0.0..=1.0; `None` while indeterminate.
    pub fraction: Option<f32>,
    /// Human readable time left.
    pub eta: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub codec: String,
    pub has_audio: bool,
}
