//! Version checks a plugin's package.json asks for.

use node_semver::{Range, Version};
use serde_json::Value;
use std::sync::OnceLock;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The last Electron release. This crate implements its plugin API, so plugins made for it fit too.
const API_VERSION: &str = "3.6.0";

/// Version of the operating system, or empty when unknown.
pub fn os_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        let read = |program: &str, argument: &str| {
            let output = std::process::Command::new(program).arg(argument).output();
            let output = output.ok().filter(|output| output.status.success());
            output.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        };
        if cfg!(target_os = "macos") {
            read("/usr/bin/sw_vers", "-productVersion").unwrap_or_default()
        } else if cfg!(target_os = "linux") {
            std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .map(|text| text.trim().to_owned())
                .unwrap_or_default()
        } else {
            String::new()
        }
    })
}

/// Parses versions like `14` or `14.5` and drops prerelease tags, which ranges never match.
fn version(text: &str) -> Option<Version> {
    let core = text.split(['-', '+', ' ']).next()?;
    let mut parts = core.split('.').map(|part| part.parse::<u64>());
    let mut next = || parts.next().unwrap_or(Ok(0)).ok();
    Some(Version::from((next()?, next()?, next()?)))
}

fn satisfies(text: &str, range: &str) -> bool {
    match (version(text), Range::parse(range)) {
        (Some(version), Ok(range)) => version.satisfies(&range),
        _ => false,
    }
}

/// Why a package can't run here, from its manifest alone.
pub fn incompatibility(manifest: &Value) -> Option<String> {
    incompatibility_with(manifest, std::env::consts::OS, os_version())
}

fn incompatibility_with(manifest: &Value, os: &str, os_version: &str) -> Option<String> {
    let kap = manifest.get("kap");
    let field = |name: &str| kap?.get(name)?.as_str();
    // `kapVersion` is the old name.
    let range = field("version").or_else(|| manifest.get("kapVersion")?.as_str());
    if let Some(range) = range
        && !satisfies(APP_VERSION, range)
        && !satisfies(API_VERSION, range)
    {
        return Some(format!("Requires Kap {range}"));
    }
    if let Some(range) = field("macosVersion").filter(|range| *range != "*") {
        if os != "macos" {
            return Some("Only works on macOS".into());
        }
        if !satisfies(os_version, range) {
            return Some(format!("Requires macOS {range}"));
        }
    }
    let platform = match os {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    if !platform_matches(manifest.get("os"), platform) {
        return Some(format!("Doesn't support {}", name_of(os)));
    }
    None
}

fn name_of(os: &str) -> &str {
    match os {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

/// npm's `os` and `cpu` lists: names to allow, or to block with `!`.
pub fn platform_matches(list: Option<&Value>, name: &str) -> bool {
    let names: Vec<&str> = match list {
        Some(Value::String(name)) => vec![name],
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => return true,
    };
    if names
        .iter()
        .any(|item| item.strip_prefix('!') == Some(name))
    {
        return false;
    }
    let mut allowed = names
        .iter()
        .filter(|item| !item.starts_with('!'))
        .peekable();
    allowed.peek().is_none() || allowed.any(|item| *item == name || *item == "any")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_versions() {
        let check = |manifest: Value, os| incompatibility_with(&manifest, os, "14.5");
        assert_eq!(check(json!({}), "linux"), None);
        assert_eq!(check(json!({"kapVersion": ">=3.2.0"}), "linux"), None);
        assert_eq!(check(json!({"kap": {"version": "3.x"}}), "linux"), None);
        assert!(check(json!({"kap": {"version": ">=99"}}), "linux").is_some());
        let macos = json!({"kap": {"macosVersion": ">=14.0.0"}});
        assert_eq!(check(macos.clone(), "macos"), None);
        assert_eq!(check(macos, "linux").unwrap(), "Only works on macOS");
        assert!(check(json!({"kap": {"macosVersion": ">=15"}}), "macos").is_some());
        assert!(check(json!({"os": ["darwin"]}), "windows").is_some());
        assert_eq!(check(json!({"os": ["!win32"]}), "linux"), None);
    }
}
