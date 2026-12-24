//! Starting Kap when the user logs in. `--hidden` keeps that launch in the tray.
#[cfg(any(not(windows), test))]
use kap_core::paths::APP_ID;
#[cfg(not(windows))]
use kap_core::paths::FORMER_APP_ID;
use std::{io, path::Path};

pub const HIDDEN_FLAG: &str = "--hidden";

/// Registers or removes the login item for the current user.
pub fn set_start_at_login(enabled: bool) -> io::Result<()> {
    // An AppImage runs from a temporary mount, so its own path is the one to start.
    let executable = match std::env::var_os("APPIMAGE") {
        Some(image) if cfg!(target_os = "linux") => image.into(),
        _ => std::env::current_exe()?,
    };
    apply(enabled, &executable)
}

/// Replaces the login item of version 4.0.0, which had another ID. On Windows it had the same name.
pub fn replace_former() -> io::Result<()> {
    #[cfg(not(windows))]
    {
        let former = entry_file(FORMER_APP_ID)?;
        if former.exists() {
            set_start_at_login(true)?;
            std::fs::remove_file(former)?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn entry_file(id: &str) -> io::Result<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    let file = dirs::home_dir().map(|home| home.join(format!("Library/LaunchAgents/{id}.plist")));
    #[cfg(not(target_os = "macos"))]
    let file = dirs::config_dir().map(|config| config.join(format!("autostart/{id}.desktop")));
    file.ok_or_else(|| io::Error::other("there is no home folder"))
}

#[cfg(not(windows))]
fn apply(enabled: bool, executable: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let content = launch_agent(executable);
    #[cfg(not(target_os = "macos"))]
    let content = desktop_entry(executable);
    write_entry(&entry_file(APP_ID)?, enabled.then_some(content))
}

#[cfg(windows)]
fn apply(enabled: bool, executable: &Path) -> io::Result<()> {
    let run = windows_registry::CURRENT_USER
        .create(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .map_err(io::Error::other)?;
    if enabled {
        run.set_string("Kap", run_command(executable))
            .map_err(io::Error::other)
    } else if run.get_string("Kap").is_ok() {
        run.remove_value("Kap").map_err(io::Error::other)
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn write_entry(path: &Path, content: Option<String>) -> io::Result<()> {
    match content {
        Some(content) => {
            std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
            std::fs::write(path, content)
        }
        None => match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    }
}

#[cfg(any(target_os = "macos", test))]
fn launch_agent(executable: &Path) -> String {
    let path = executable
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{APP_ID}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{path}</string>
		<string>{HIDDEN_FLAG}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#
    )
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn desktop_entry(executable: &Path) -> String {
    // Quoting rules of the Desktop Entry specification; `%` starts a field code.
    let mut path = String::new();
    for character in executable.to_string_lossy().chars() {
        match character {
            // The backslash itself is escaped once more by the string rules.
            '"' | '`' | '$' => path.push_str(r"\\"),
            '\\' => path.push_str(r"\\\"),
            '%' => path.push('%'),
            _ => {}
        }
        path.push(character);
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Kap\nComment=Screen recorder\n\
         Exec=\"{path}\" {HIDDEN_FLAG}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(any(windows, test))]
fn run_command(executable: &Path) -> String {
    format!("\"{}\" {HIDDEN_FLAG}", executable.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_quote_the_path() {
        let agent = launch_agent(Path::new("/Apps/Kap & <Co>/kap"));
        assert!(agent.contains("<string>/Apps/Kap &amp; &lt;Co&gt;/kap</string>"));
        let entry = desktop_entry(Path::new("/opt/my $apps/100%/kap"));
        assert!(entry.contains("Exec=\"/opt/my \\\\$apps/100%%/kap\" --hidden\n"));
        assert_eq!(
            run_command(Path::new("C:\\My Apps\\kap.exe")),
            "\"C:\\My Apps\\kap.exe\" --hidden"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn entry_is_written_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("autostart/kap");
        write_entry(&file, Some("x".into())).unwrap();
        assert!(file.exists());
        write_entry(&file, None).unwrap();
        assert!(!file.exists());
        write_entry(&file, None).unwrap();
    }
}
