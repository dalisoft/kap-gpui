//! Where an export goes, as chosen in the editor and remembered per format.

use crate::{
    exports::Target,
    ui::{
        catalog::{Catalog, service_id, split_service_id},
        platform::OpenApp,
    },
};
use gpui::SharedString;
use kap_core::Format;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Share {
    #[default]
    SaveToDisk,
    /// Asks for a file name when converting.
    SaveAs,
    /// `None` leaves the choice to the system.
    OpenWith(Option<OpenApp>),
    Copy,
    Plugin {
        plugin: String,
        service: String,
    },
}

impl Share {
    /// Settings value. Built-in targets keep Kap 3's plugin names.
    pub fn id(&self) -> String {
        match self {
            Self::SaveToDisk => "_saveToDisk/Save to Disk".into(),
            Self::SaveAs => "_saveToDisk/Save As".into(),
            Self::OpenWith(_) => "_openWith/Open With".into(),
            Self::Copy => "_copyToClipboard/Copy to Clipboard".into(),
            Self::Plugin { plugin, service } => service_id(plugin, service),
        }
    }

    /// Unknown built-ins and malformed values give `None`.
    pub fn from_id(id: &str) -> Option<Self> {
        for share in [
            Self::SaveToDisk,
            Self::SaveAs,
            Self::OpenWith(None),
            Self::Copy,
        ] {
            if share.id() == id {
                return Some(share);
            }
        }
        let (plugin, service) = split_service_id(id)?;
        (!plugin.starts_with('_')).then(|| Self::Plugin {
            plugin: plugin.into(),
            service: service.into(),
        })
    }

    pub fn label(&self) -> SharedString {
        match self {
            Self::SaveToDisk => "Save to Disk".into(),
            Self::SaveAs => "Save As…".into(),
            Self::OpenWith(Some(app)) => app.name.clone().into(),
            Self::OpenWith(None) if cfg!(windows) => "Open With…".into(),
            Self::OpenWith(None) => "Open in Default App".into(),
            Self::Copy => "Copy to Clipboard".into(),
            Self::Plugin { service, .. } => service.clone().into(),
        }
    }

    pub fn is_available(&self, format: Format, catalog: &Catalog) -> bool {
        match self {
            Self::Plugin { plugin, service } => catalog
                .share_services(format)
                .any(|(info, candidate)| info.name == *plugin && candidate.title == *service),
            _ => true,
        }
    }

    /// `None` for `SaveAs`, which still needs a path.
    pub fn target(&self) -> Option<Target> {
        Some(match self {
            Self::SaveToDisk => Target::SaveToDisk,
            Self::SaveAs => return None,
            Self::OpenWith(app) => Target::OpenWith(app.clone()),
            Self::Copy => Target::Copy,
            Self::Plugin { plugin, service } => Target::Plugin {
                plugin: plugin.clone(),
                service: service.clone(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for share in [
            Share::SaveToDisk,
            Share::SaveAs,
            Share::OpenWith(None),
            Share::Copy,
            Share::Plugin {
                plugin: "@me/kap-x".into(),
                service: "Share to X".into(),
            },
        ] {
            assert_eq!(Share::from_id(&share.id()), Some(share));
        }
        assert_eq!(Share::from_id("_gone/Thing"), None);
        assert_eq!(Share::from_id("garbage"), None);
    }
}
