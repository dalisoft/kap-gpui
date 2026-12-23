use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("canceled")]
    Canceled,
    #[error("{0} was not found. Install it or set {1}")]
    ToolNotFound(&'static str, &'static str),
    #[error("{tool} failed ({status}): {stderr}")]
    Process {
        tool: String,
        status: String,
        stderr: String,
    },
    #[error("could not access {path}: {source}")]
    File {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("screen recording permission is required")]
    PermissionDenied,
    #[error("not supported here: {0}")]
    Unsupported(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn other(message: impl Into<String>) -> Self {
        Self::Other(message.into())
    }

    pub fn is_canceled(&self) -> bool {
        matches!(self, Self::Canceled)
    }
}
