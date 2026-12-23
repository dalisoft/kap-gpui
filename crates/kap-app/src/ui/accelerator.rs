//! Electron-style accelerators such as `Command+Shift+5`.

use gpui::Keystroke;

const MODIFIERS: [&str; 7] = [
    "Command", "Cmd", "Control", "Ctrl", "Alt", "Option", "Shift",
];

const NAMED: [&str; 23] = [
    "Plus",
    "Space",
    "Tab",
    "Capslock",
    "Numlock",
    "Scrolllock",
    "Backspace",
    "Delete",
    "Insert",
    "Return",
    "Enter",
    "Up",
    "Down",
    "Left",
    "Right",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Escape",
    "VolumeUp",
    "VolumeDown",
    "VolumeMute",
];

fn is_key(key: &str) -> bool {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c.is_ascii_graphic() && !c.is_ascii_lowercase(),
        _ => {
            NAMED.contains(&key)
                || key
                    .strip_prefix('F')
                    .and_then(|n| n.parse::<u8>().ok())
                    .is_some_and(|n| (1..=24).contains(&n))
        }
    }
}

/// Empty means "no shortcut" and is valid. Otherwise at least one modifier besides Shift is
/// needed, so a global shortcut can't swallow plain typing.
pub fn is_valid(accelerator: &str) -> bool {
    if accelerator.is_empty() {
        return true;
    }
    let mut parts: Vec<&str> = accelerator.split('+').collect();
    let Some(key) = parts.pop() else { return false };
    is_key(key)
        && parts.iter().all(|part| MODIFIERS.contains(part))
        && parts.iter().any(|part| *part != "Shift")
}

fn key_name(key: &str) -> String {
    match key {
        " " | "space" => "Space".into(),
        "+" => "Plus".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        key if key.chars().count() == 1 => key.to_uppercase(),
        key => {
            let mut chars = key.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

/// `None` when the keystroke can't be a global shortcut.
pub fn from_keystroke(keystroke: &Keystroke) -> Option<String> {
    let m = &keystroke.modifiers;
    let mut parts: Vec<String> = [
        (m.platform, "Command"),
        (m.control, "Control"),
        (m.alt, "Alt"),
        (m.shift, "Shift"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| name.to_owned())
    .collect();
    parts.push(key_name(&keystroke.key));
    let accelerator = parts.join("+");
    is_valid(&accelerator).then_some(accelerator)
}

/// Key caps to draw, using the platform's own names.
pub fn display_keys(accelerator: &str) -> Vec<String> {
    accelerator
        .split('+')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mac = cfg!(target_os = "macos");
            match part {
                "Command" | "Cmd" if mac => "⌘",
                "Command" | "Cmd" if cfg!(windows) => "Win",
                "Command" | "Cmd" => "Super",
                "Control" | "Ctrl" if mac => "⌃",
                "Control" | "Ctrl" => "Ctrl",
                "Alt" | "Option" if mac => "⌥",
                "Alt" | "Option" => "Alt",
                "Shift" if mac => "⇧",
                "Plus" => "+",
                other => other,
            }
            .to_owned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates() {
        for good in [
            "",
            "Command+Shift+5",
            "Ctrl+A",
            "Alt+F12",
            "Control+Space",
            "Command+Plus",
        ] {
            assert!(is_valid(good), "{good}");
        }
        for bad in [
            "A",
            "Shift+A",
            "Ctrl+",
            "Ctrl+a",
            "Foo+A",
            "Ctrl+F25",
            "Ctrl+Shift",
        ] {
            assert!(!is_valid(bad), "{bad}");
        }
    }

    #[test]
    fn from_keys() {
        let parse = |s: &'static str| from_keystroke(&Keystroke::parse(s).unwrap());
        assert_eq!(parse("ctrl-shift-5").as_deref(), Some("Control+Shift+5"));
        assert_eq!(parse("alt-pageup").as_deref(), Some("Alt+PageUp"));
        assert_eq!(parse("cmd-f5").as_deref(), Some("Command+F5"));
        assert_eq!(parse("a"), None);
        assert_eq!(parse("shift-a"), None);
    }
}
