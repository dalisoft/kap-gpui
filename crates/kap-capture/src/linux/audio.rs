//! Audio inputs through `pactl`, which PulseAudio and PipeWire (`pipewire-pulse`) both support.

use crate::{AudioInput, child};
use kap_core::{Error, Result};
use serde::Deserialize;
use std::{collections::HashMap, io::ErrorKind, path::Path, time::Duration};

/// `pactl` waits forever for a sound server that accepts connections but doesn't answer, and
/// recording with a microphone waits for this list.
const LIMIT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct Info {
    default_source_name: Option<String>,
}

#[derive(Deserialize)]
struct Source {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    properties: HashMap<String, serde_json::Value>,
}

impl Source {
    fn property(&self, key: &str) -> Option<&str> {
        self.properties.get(key)?.as_str()
    }

    /// Monitors record what a speaker plays; they aren't inputs.
    fn is_monitor(&self) -> bool {
        self.property("device.class") == Some("monitor") || self.name.ends_with(".monitor")
    }

    fn is_builtin(&self) -> bool {
        self.property("device.bus") == Some("pci")
    }
}

pub fn audio_inputs() -> Result<Vec<AudioInput>> {
    std::thread::scope(|scope| {
        let info = scope.spawn(|| pactl(["-f", "json", "info"]));
        let sources = pactl(["-f", "json", "list", "sources"]);
        let info = info.join().expect("listing does not panic");
        parse(&sources?, &info?)
    })
}

fn pactl<const N: usize>(args: [&str; N]) -> Result<Vec<u8>> {
    let args = child::args(args);
    child::run_within(Path::new("pactl"), &args, LIMIT).map_err(|error| match error {
        Error::File { source, .. } if source.kind() == ErrorKind::NotFound => Error::other(
            "listing microphones needs `pactl`. Install the package pulseaudio-utils \
             (libpulse on Arch Linux)",
        ),
        error => error,
    })
}

/// Built-in inputs first, then by name, like the original device list.
fn parse(sources: &[u8], info: &[u8]) -> Result<Vec<AudioInput>> {
    let info: Info = serde_json::from_slice(info)?;
    let mut sources: Vec<Source> = serde_json::from_slice(sources)?;
    sources.retain(|source| !source.is_monitor());
    sources.sort_by_cached_key(|source| {
        let name = source.description.as_ref().unwrap_or(&source.name);
        (!source.is_builtin(), name.to_lowercase())
    });
    Ok(sources
        .into_iter()
        .map(|source| AudioInput {
            is_default: info.default_source_name.as_ref() == Some(&source.name),
            name: source.description.unwrap_or_else(|| source.name.clone()),
            id: source.name,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sorts_and_drops_monitors() {
        let sources = br#"[
            {"index":1,"name":"alsa_output.pci.monitor","description":"Monitor of Speakers",
             "properties":{"device.class":"monitor","device.bus":"pci"}},
            {"index":2,"name":"usb_mic","description":"A USB Mic","properties":{"device.bus":"usb"}},
            {"index":3,"name":"pci_mic","description":"Internal Mic","properties":{"device.bus":"pci"}},
            {"index":4,"name":"bare"}
        ]"#;
        let info = br#"{"server_name":"x","default_source_name":"usb_mic"}"#;
        let inputs = parse(sources, info).unwrap();
        let ids: Vec<_> = inputs.iter().map(|input| input.id.as_str()).collect();
        assert_eq!(ids, ["pci_mic", "usb_mic", "bare"]);
        assert_eq!(inputs[0].name, "Internal Mic");
        assert_eq!(inputs[2].name, "bare");
        assert!(inputs[1].is_default && !inputs[0].is_default);
    }
}
