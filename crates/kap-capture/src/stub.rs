use crate::*;
use kap_core::Error;

pub fn capabilities() -> Capabilities {
    Capabilities {
        region_selection: true,
        window_list: true,
        highlight_clicks: false,
        pause: true,
    }
}
pub fn permission() -> Permission {
    Permission::Granted
}
pub fn request_permission() -> Permission {
    Permission::Granted
}
pub fn open_permission_settings() -> Result<()> {
    Ok(())
}
pub fn displays() -> Result<Vec<Display>> {
    Ok(Vec::new())
}
pub fn windows() -> Result<Vec<WindowInfo>> {
    Ok(Vec::new())
}
pub fn audio_inputs() -> Result<Vec<AudioInput>> {
    Ok(Vec::new())
}
pub fn start(_: CaptureOptions) -> Result<Box<dyn Recording>> {
    Err(Error::Unsupported("capture".into()))
}
