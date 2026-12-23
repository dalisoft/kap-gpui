//! Small per-OS services: copying files and opening them elsewhere.

use kap_core::{Error, Result, ffmpeg::command};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

fn run(mut command: std::process::Command) -> Result<()> {
    let tool = command.get_program().to_string_lossy().into_owned();
    let output = command.stdin(Stdio::null()).output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(Error::Process {
            tool,
            status: output.status.to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().into(),
        })
    }
}

/// `file://` URL with everything outside the unreserved set percent-encoded.
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                url.push(char::from(*byte))
            }
            byte => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

/// Puts the file itself, not its path, on the clipboard. GPUI can read files from the clipboard
/// but not write them, so each OS's own tool does it. Blocking.
#[cfg(target_os = "macos")]
pub fn copy_file(path: &Path) -> Result<()> {
    let mut command = command("/usr/bin/osascript");
    command
        .args(["-e", "on run argv"])
        .args(["-e", "set the clipboard to (POSIX file (item 1 of argv))"])
        .args(["-e", "end run"])
        .arg(path);
    run(command)
}

#[cfg(windows)]
pub fn copy_file(path: &Path) -> Result<()> {
    let mut command = command("powershell.exe");
    // Passed through the environment, so no quoting in the path can become code.
    command
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg("$ErrorActionPreference='Stop'; Set-Clipboard -LiteralPath $env:KAP_COPY_FILE")
        .env("KAP_COPY_FILE", path);
    run(command)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn copy_file(path: &Path) -> Result<()> {
    use std::io::Write;
    let list = format!("{}\r\n", file_url(path));
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let wl_copy: (&str, &[&str]) = ("wl-copy", &["--type", "text/uri-list"]);
    let xclip: (&str, &[&str]) = (
        "xclip",
        &["-selection", "clipboard", "-t", "text/uri-list", "-i"],
    );
    let tools = if wayland {
        [wl_copy, xclip]
    } else {
        [xclip, wl_copy]
    };
    for (tool, args) in tools {
        // Both tools stay behind in the background to serve the clipboard, so their output must
        // not be a pipe we wait on.
        let child = command(tool)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        let written = child
            .stdin
            .take()
            .is_some_and(|mut stdin| stdin.write_all(list.as_bytes()).is_ok());
        if child.wait()?.success() && written {
            return Ok(());
        }
    }
    Err(Error::other(
        "Install wl-clipboard (Wayland) or xclip (X11) to copy files",
    ))
}

/// An application that can open a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenApp {
    pub name: String,
    pub path: PathBuf,
    pub is_default: bool,
}

/// Applications for a file extension, default first. Only macOS offers a list; elsewhere the
/// system's own choice or picker is used. Blocking.
#[cfg(target_os = "macos")]
pub fn apps_for(extension: &str) -> Vec<OpenApp> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};

    // Launch Services wants a file, which may be empty.
    let Ok(sample) = tempfile::Builder::new()
        .suffix(&format!(".{extension}"))
        .tempfile()
    else {
        return Vec::new();
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(&sample.path().to_string_lossy()));
    let workspace = NSWorkspace::sharedWorkspace();
    let path = |url: &NSURL| url.path().map(|path| PathBuf::from(path.to_string()));
    let default = workspace
        .URLForApplicationToOpenURL(&url)
        .and_then(|url| path(&url));
    let mut apps: Vec<OpenApp> = workspace
        .URLsForApplicationsToOpenURL(&url)
        .iter()
        .filter_map(|url| path(&url))
        .filter_map(|path| {
            let name = path.file_stem()?.to_string_lossy().into_owned();
            Some(OpenApp {
                is_default: Some(&path) == default.as_ref(),
                name,
                path,
            })
        })
        .filter(|app| app.name != "Kap" && app.name != "Kap Beta")
        .collect();
    apps.sort_by_key(|app| (!app.is_default, app.name != "Gifski"));
    apps.dedup_by(|a, b| a.path == b.path);
    apps
}

#[cfg(not(target_os = "macos"))]
pub fn apps_for(_extension: &str) -> Vec<OpenApp> {
    Vec::new()
}

/// Opens the file with `app`, or with the system's default or picker. Blocking.
#[cfg(target_os = "macos")]
pub fn open_with(path: &Path, app: Option<&Path>) -> Result<()> {
    use objc2_app_kit::{NSWorkspace, NSWorkspaceOpenConfiguration};
    use objc2_foundation::{NSArray, NSString, NSURL};

    let url = |path: &Path| NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let workspace = NSWorkspace::sharedWorkspace();
    match app {
        Some(app) => {
            workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
                &NSArray::from_retained_slice(&[url(path)]),
                &url(app),
                &NSWorkspaceOpenConfiguration::configuration(),
                None,
            );
            Ok(())
        }
        None if workspace.openURL(&url(path)) => Ok(()),
        None => Err(Error::other("No application can open this file")),
    }
}

#[cfg(windows)]
pub fn open_with(path: &Path, _app: Option<&Path>) -> Result<()> {
    use std::os::windows::process::CommandExt;
    // OpenAs_RunDLL takes the rest of the line as the path and does not understand quotes. The
    // dialog blocks rundll32, so it isn't waited for.
    let mut command = command("rundll32.exe");
    command
        .raw_arg("shell32.dll,OpenAs_RunDLL ")
        .raw_arg(path.as_os_str())
        .spawn()?;
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn open_with(path: &Path, _app: Option<&Path>) -> Result<()> {
    let mut command = command("xdg-open");
    command.arg(path);
    run(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_encoded() {
        assert_eq!(
            file_url(Path::new("/a b/ü#1.mp4")),
            "file:///a%20b/%C3%BC%231.mp4"
        );
    }
}
