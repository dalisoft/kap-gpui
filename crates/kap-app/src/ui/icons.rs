//! Kap's own icons: the paths of `renderer/vectors`, kept under the vector's file name.
//!
//! They are served as `kap/<name>.svg`, so none replaces an icon of GPUI Component.

use gpui::{Image, ImageFormat, Pixels, Svg, prelude::*, svg};
use std::sync::{Arc, LazyLock};

macro_rules! icons {
    ($($name:literal),+ $(,)?) => {
        pub fn load(path: &str) -> Option<&'static [u8]> {
            match path.strip_prefix("kap/")? {
                $(concat!($name, ".svg") => Some(include_bytes!(concat!(
                    "../../assets/icons/",
                    $name,
                    ".svg"
                ))),)+
                _ => None,
            }
        }
    };
}

icons!(
    "cancel",
    "dropdown-arrow",
    "edit",
    "error",
    "help",
    "open-config",
    "open-on-github",
    "plugins",
    "settings",
    "spinner",
);

/// A square icon. Colour it with `text_color`.
pub fn icon(name: &str, size: Pixels) -> Svg {
    svg()
        .path(format!("kap/{name}.svg"))
        .size(size)
        .flex_shrink_0()
}

/// The application icon of dialogs.
pub fn app_icon() -> Arc<Image> {
    static ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../assets/icons/kap-icon.png").to_vec(),
        ))
    });
    ICON.clone()
}
