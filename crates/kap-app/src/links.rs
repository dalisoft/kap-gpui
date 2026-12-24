//! Files and `kap://` URLs from the command line, the OS and other launches.
use crate::{
    cropper, editor, preferences,
    recorder::{self, Phase},
    state::AppState,
    tray,
};
use gpui::App;
use std::path::{Path, PathBuf};

const VIDEO_EXTENSIONS: [&str; 3] = ["mp4", "mov", "m4v"];

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Video(PathBuf),
    /// `kap://plugins/<name>/<rest>`, awaited by a plugin.
    Plugin {
        name: String,
        rest: String,
    },
    InstallPlugin(String),
    ConfigurePlugin(String),
}

fn parse(argument: &str) -> Option<Target> {
    // A plain path; `C:\…` also parses as a URL, so existing files win.
    let path = Path::new(argument);
    if path.is_file() {
        return is_video(path).then(|| Target::Video(path.into()));
    }
    let url = url::Url::parse(argument).ok()?;
    match url.scheme() {
        "file" => {
            let path = url.to_file_path().ok()?;
            is_video(&path).then_some(Target::Video(path))
        }
        "kap" => {
            let path = url.path().trim_start_matches('/');
            let (name, rest) = split_plugin(path);
            if name.is_empty() {
                return None;
            }
            match url.host_str()? {
                "plugins" => Some(Target::Plugin {
                    name,
                    // `waitForDeepLink` resolves with everything after the name.
                    rest: match url.query() {
                        Some(query) => format!("{rest}?{query}"),
                        None => rest.into(),
                    },
                }),
                "install-plugin" => Some(Target::InstallPlugin(name)),
                "configure-plugin" => Some(Target::ConfigurePlugin(name)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Splits off an npm name, which has two segments when scoped.
fn split_plugin(path: &str) -> (String, &str) {
    let slashes = if path.starts_with('@') || path.starts_with("%40") {
        2
    } else {
        1
    };
    let end = path
        .match_indices('/')
        .nth(slashes - 1)
        .map_or(path.len(), |(index, _)| index);
    let rest = path[end..].trim_start_matches('/');
    (path[..end].replace("%40", "@"), rest)
}

pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            VIDEO_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Makes this process's arguments usable by another one with a different working directory.
pub fn launch_arguments() -> Vec<String> {
    std::env::args_os()
        .skip(1)
        .filter(|argument| !argument.to_string_lossy().starts_with('-'))
        .map(|argument| {
            let path = Path::new(&argument);
            match std::path::absolute(path) {
                Ok(absolute) if path.exists() => absolute.to_string_lossy().into_owned(),
                _ => argument.to_string_lossy().into_owned(),
            }
        })
        .collect()
}

/// Opens everything Kap understands. A launch without arguments shows nothing, as the tray has it all.
/// Without a tray it shows the cropper, or how to stop the recording.
pub fn open(arguments: &[String], cx: &mut App) {
    if arguments.is_empty() && !tray::is_available(cx) {
        if recorder::phase(cx) == Phase::Idle {
            cropper::open(cx);
        } else {
            cropper::controls::show(cx);
        }
    }
    for argument in arguments {
        match parse(argument) {
            Some(Target::Video(path)) => {
                log::info!("Opening {}", path.display());
                // It would cover the editor. While recording it can't, and marks the area.
                if recorder::phase(cx) == Phase::Idle {
                    cropper::close(cx);
                }
                editor::open(path, None, cx);
            }
            Some(Target::Plugin { name, rest }) => {
                AppState::global(cx).plugins.deep_link(&name, &rest);
            }
            Some(Target::InstallPlugin(name) | Target::ConfigurePlugin(name)) => {
                log::info!("Opening Preferences for the plugin “{name}”");
                preferences::open(cx);
            }
            None => log::error!("Kap can't open “{argument}”"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_deep_links() {
        let plugin = |name: &str, rest: &str| {
            Some(Target::Plugin {
                name: name.into(),
                rest: rest.into(),
            })
        };
        assert_eq!(
            parse("kap://plugins/kap-draggable/callback/x?code=1"),
            plugin("kap-draggable", "callback/x?code=1")
        );
        assert_eq!(
            parse("kap://plugins/@me/kap-s3/done"),
            plugin("@me/kap-s3", "done")
        );
        assert_eq!(
            parse("kap://install-plugin/kap-s3"),
            Some(Target::InstallPlugin("kap-s3".into()))
        );
        assert_eq!(
            parse("kap://configure-plugin/kap-s3/"),
            Some(Target::ConfigurePlugin("kap-s3".into()))
        );
        for unknown in ["kap://plugins", "kap://nope/x", "https://x.y/z", "x"] {
            assert_eq!(parse(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn opens_only_videos() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("my video.MP4");
        let text = dir.path().join("notes.txt");
        std::fs::write(&video, "").unwrap();
        std::fs::write(&text, "").unwrap();
        let expected = Some(Target::Video(video.clone()));
        assert_eq!(parse(video.to_str().unwrap()), expected);
        assert_eq!(
            parse(url::Url::from_file_path(&video).unwrap().as_str()),
            expected
        );
        assert_eq!(parse(text.to_str().unwrap()), None);
    }
}
