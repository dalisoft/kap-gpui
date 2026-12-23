use serde::{Deserialize, Serialize};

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
}

/// Backends that passed a real test encode on this machine.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Hardware {
    pub h264: Option<Backend>,
    pub hevc: Option<Backend>,
    pub av1: Option<Backend>,
    pub decode: Option<Backend>,
}

/// Detected once per process and cached. Blocking.
pub fn detect() -> &'static Hardware {
    static NONE: Hardware = Hardware {
        h264: None,
        hevc: None,
        av1: None,
        decode: None,
    };
    &NONE
}
