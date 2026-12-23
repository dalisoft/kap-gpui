use crate::{CancelToken, ConversionOptions, Error, Result, settings::Settings};

/// Estimated GIF size in bytes from short sample encodes.
pub fn estimate(_: &ConversionOptions, _: &Settings, _: &CancelToken) -> Result<u64> {
    Err(Error::Unsupported("GIF size estimate".into()))
}
