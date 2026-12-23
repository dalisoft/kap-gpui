//! Icons for the whole app: GPUI Component's own set plus the ones Kap adds.
use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

gpui_kit_assets::icon_assets!(
    Extra,
    [AppWindow, ArrowLeftRight, Crop, Lock, LockOpen, MicOff, X]
);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(icon) = crate::ui::icons::load(path) {
            return Ok(Some(Cow::Borrowed(icon)));
        }
        match Extra.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut icons = gpui_kit_assets::Assets.list(path)?;
        icons.extend(Extra.list(path)?);
        Ok(icons)
    }
}
