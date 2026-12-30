//! Platform-neutral core of Kap: shared types, settings, media conversion and history.
//! Everything here is blocking; the UI runs it on a background executor.

pub mod cancel;
pub mod convert;
pub mod error;
pub mod ffmpeg;
pub mod gif_estimate;
pub mod history;
pub mod hw;
pub mod keys;
pub mod paths;
mod process;
pub mod settings;
pub mod types;
mod version;

pub use cancel::CancelToken;
pub use error::{Error, Result};
pub use types::*;
pub use version::version;
