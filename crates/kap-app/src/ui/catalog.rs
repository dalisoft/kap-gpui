//! Installed plugins, read in the background and shared by the editor and Preferences.

use crate::state::AppState;
use gpui::{App, Context, Entity, Global, Task, prelude::*};
use kap_core::Format;
use kap_plugins::{PluginInfo, ServiceInfo, ServiceKind};
use std::collections::HashSet;

pub use crate::services::id as service_id;

/// Plugin names may be scoped (`@me/kap-x`), service titles may contain slashes too.
pub fn split_service_id(id: &str) -> Option<(&str, &str)> {
    let from = if id.starts_with('@') {
        id.find('/')? + 1
    } else {
        0
    };
    let at = from + id[from..].find('/')?;
    Some((&id[..at], &id[at + 1..]))
}

#[derive(Default)]
pub struct Catalog {
    pub installed: Vec<PluginInfo>,
    /// Services whose required configuration is complete.
    configured: HashSet<String>,
    refresh: Option<Task<()>>,
}

struct GlobalCatalog(Entity<Catalog>);
impl Global for GlobalCatalog {}

impl Catalog {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(catalog) = cx.try_global::<GlobalCatalog>() {
            return catalog.0.clone();
        }
        let catalog = cx.new(|cx| {
            let mut catalog = Self::default();
            catalog.refresh(cx);
            catalog
        });
        cx.set_global(GlobalCatalog(catalog.clone()));
        catalog
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let plugins = AppState::global(cx).plugins.clone();
        let task = cx.background_spawn(async move {
            let installed = plugins.installed();
            let configured = installed
                .iter()
                .flat_map(|plugin| {
                    plugin
                        .services
                        .iter()
                        .filter(|service| {
                            service.config.is_empty()
                                || plugins.is_configured(&plugin.name, &service.title)
                        })
                        .map(|service| service_id(&plugin.name, &service.title))
                })
                .collect();
            (installed, configured)
        });
        // Replacing the task drops a refresh that would deliver older data.
        self.refresh = Some(cx.spawn(async move |catalog, cx| {
            let (installed, configured) = task.await;
            let _ = catalog.update(cx, |catalog, cx| {
                catalog.installed = installed;
                catalog.configured = configured;
                cx.notify();
                // The tray and the cropper list recording services.
                crate::services::refresh(cx);
            });
        }));
    }

    pub fn is_configured(&self, plugin: &str, service: &str) -> bool {
        self.configured.contains(&service_id(plugin, service))
    }

    fn services(&self, kind: ServiceKind) -> impl Iterator<Item = (&PluginInfo, &ServiceInfo)> {
        self.installed
            .iter()
            .filter(|plugin| plugin.problem.is_none())
            .flat_map(|plugin| plugin.services.iter().map(move |service| (plugin, service)))
            .filter(move |(_, service)| service.kind == kind)
    }

    /// Ready to use, so an export can't fail for missing settings.
    pub fn edit_services(&self) -> impl Iterator<Item = (&PluginInfo, &ServiceInfo)> {
        self.services(ServiceKind::Edit)
            .filter(|(plugin, service)| self.is_configured(&plugin.name, &service.title))
    }

    pub fn share_services(
        &self,
        format: Format,
    ) -> impl Iterator<Item = (&PluginInfo, &ServiceInfo)> {
        self.services(ServiceKind::Share)
            .filter(move |(_, service)| service.formats.contains(&format))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for (plugin, service) in [("kap-giphy", "Share to GIPHY"), ("@me/kap-x", "A/B")] {
            assert_eq!(
                split_service_id(&service_id(plugin, service)),
                Some((plugin, service))
            );
        }
        assert_eq!(split_service_id("nothing"), None);
        assert_eq!(split_service_id("@scope"), None);
        assert_eq!(split_service_id("@me/kap-x"), None);
    }
}
