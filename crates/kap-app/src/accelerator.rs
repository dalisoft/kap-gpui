//! Electron-style accelerators such as `Command+Shift+5`.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Accelerator {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// Command on macOS, the Windows or Super key elsewhere.
    pub meta: bool,
    /// W3C `KeyboardEvent.code` name, e.g. `Digit5`.
    pub code: String,
}

impl std::str::FromStr for Accelerator {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let mut parsed = Self::default();
        for token in text.split('+').map(str::trim) {
            match token.to_ascii_lowercase().as_str() {
                "" => return Err(format!("“{text}” has an empty part")),
                "command" | "cmd" | "super" | "meta" => parsed.meta = true,
                "control" | "ctrl" => parsed.control = true,
                "commandorcontrol" | "cmdorctrl" if cfg!(target_os = "macos") => parsed.meta = true,
                "commandorcontrol" | "cmdorctrl" => parsed.control = true,
                "alt" | "option" => parsed.alt = true,
                "altgr" => (parsed.alt, parsed.control) = (true, true),
                "shift" => parsed.shift = true,
                key if parsed.code.is_empty() => {
                    parsed.code =
                        code(key).ok_or_else(|| format!("“{token}” is not a known key"))?;
                }
                _ => return Err(format!("“{text}” has more than one key")),
            }
        }
        if parsed.code.is_empty() {
            return Err(format!("“{text}” has no key besides modifiers"));
        }
        Ok(parsed)
    }
}

fn code(key: &str) -> Option<String> {
    if let &[byte] = key.as_bytes() {
        if byte.is_ascii_alphabetic() {
            return Some(format!("Key{}", byte.to_ascii_uppercase() as char));
        }
        if byte.is_ascii_digit() {
            return Some(format!("Digit{key}"));
        }
    }
    let number = |prefix: &str| key.strip_prefix(prefix)?.parse::<u8>().ok();
    if let Some(number @ 1..=24) = number("f") {
        return Some(format!("F{number}"));
    }
    if let Some(number @ 0..=9) = number("num") {
        return Some(format!("Numpad{number}"));
    }
    let name = match key {
        "-" => "Minus",
        "=" | "plus" => "Equal",
        "[" => "BracketLeft",
        "]" => "BracketRight",
        "\\" => "Backslash",
        ";" => "Semicolon",
        "'" => "Quote",
        "`" => "Backquote",
        "," => "Comma",
        "." => "Period",
        "/" => "Slash",
        "space" => "Space",
        "tab" => "Tab",
        "capslock" => "CapsLock",
        "numlock" => "NumLock",
        "scrolllock" => "ScrollLock",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "insert" => "Insert",
        "return" | "enter" => "Enter",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "escape" | "esc" => "Escape",
        "printscreen" => "PrintScreen",
        "volumeup" => "AudioVolumeUp",
        "volumedown" => "AudioVolumeDown",
        "volumemute" => "AudioVolumeMute",
        "medianexttrack" => "MediaTrackNext",
        "mediaprevioustrack" => "MediaTrackPrevious",
        "mediastop" => "MediaStop",
        "mediaplaypause" => "MediaPlayPause",
        "numdec" => "NumpadDecimal",
        "numadd" => "NumpadAdd",
        "numsub" => "NumpadSubtract",
        "nummult" => "NumpadMultiply",
        "numdiv" => "NumpadDivide",
        _ => return None,
    };
    Some(name.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Accelerator, String> {
        text.parse()
    }

    #[test]
    fn parses_electron_accelerators() {
        assert_eq!(
            parse("Command+Shift+5").unwrap(),
            Accelerator {
                meta: true,
                shift: true,
                code: "Digit5".into(),
                ..Default::default()
            }
        );
        let either = parse("CmdOrCtrl + alt + k").unwrap();
        assert_eq!(either.meta, cfg!(target_os = "macos"));
        assert_ne!(either.meta, either.control);
        assert!(either.alt);
        assert_eq!(either.code, "KeyK");
        assert_eq!(parse("F13").unwrap().code, "F13");
        assert_eq!(parse("Ctrl+Plus").unwrap().code, "Equal");
        assert_eq!(parse("Ctrl+num7").unwrap().code, "Numpad7");
    }

    #[test]
    fn rejects_incomplete_accelerators() {
        for text in ["", "Command", "Command+", "A+B", "Ctrl+Nope", "F25"] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    fn every_code_is_known_to_the_hotkey_library() {
        use global_hotkey::hotkey::Code;
        for key in "a,5,f1,f24,num0,-,=,[,],\\,;,',`,.,/,space,tab,capslock,numlock,scrolllock,\
                    backspace,delete,insert,enter,up,down,left,right,home,end,pageup,pagedown,esc,\
                    printscreen,volumeup,volumedown,volumemute,medianexttrack,mediaprevioustrack,\
                    mediastop,mediaplaypause,numdec,numadd,numsub,nummult,numdiv"
            .split(',')
        {
            let code = code(key).unwrap_or_else(|| panic!("{key}"));
            assert!(code.parse::<Code>().is_ok(), "{code}");
        }
    }
}
