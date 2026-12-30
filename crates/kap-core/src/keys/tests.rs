use super::*;

fn press(time: f64, label: &str, typed: bool) -> KeyPress {
    KeyPress {
        time,
        label: label.into(),
        typed,
    }
}

fn texts(captions: &[Caption]) -> Vec<&str> {
    captions.iter().map(|c| c.text.as_str()).collect()
}

#[test]
fn typed_text_grows_and_shortcuts_are_counted() {
    let shown = captions(&[
        press(1.0, "h", true),
        press(1.2, "i", true),
        press(1.4, "⌘S", false),
        press(1.6, "⌘S", false),
        press(1.8, "x", true),
        press(4.0, "y", true),
    ]);
    assert_eq!(texts(&shown), ["h", "hi", "⌘S", "⌘S ×2", "x", "y"]);
    let times: Vec<_> = shown.iter().map(|c| (c.start, c.end)).collect();
    assert_eq!(
        times,
        [
            (1.0, 1.2),
            (1.2, 1.4),
            (1.4, 1.6),
            (1.6, 1.8),
            (1.8, 3.3),
            (4.0, 5.5)
        ]
    );
    assert_eq!(caption_at(&shown, 0.9), None);
    assert_eq!(caption_at(&shown, 1.2).unwrap().text, "hi");
    assert_eq!(caption_at(&shown, 3.4), None);

    let long: Vec<_> = (0..40)
        .map(|index| press(f64::from(index) / 10.0, "a", true))
        .collect();
    let longest = captions(&long).iter().map(|c| c.text.len()).max();
    assert_eq!(longest, Some(LINE));
    // Two keys at once.
    let both = captions(&[press(1.0, "a", true), press(1.0, "b", true)]);
    assert_eq!(texts(&both), ["ab"]);
}

#[test]
fn key_presses_are_kept_next_to_the_recording() {
    let dir = tempfile::tempdir().unwrap();
    let recording = dir.path().join("kap-1.mp4");
    assert!(load(&recording).is_empty());
    let presses = [press(0.5, "⌘S", false)];
    save(&recording, &presses).unwrap();
    assert_eq!(load(&recording), presses);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(file_for(&recording)).unwrap();
        assert_eq!(mode.permissions().mode() & 0o077, 0);
    }
    fs::write(file_for(&recording), "[").unwrap();
    assert!(load(&recording).is_empty());
}

#[test]
fn captions_stay_inside_the_video() {
    let frame = (640, 360);
    let short = draw("a", frame, 1.0).unwrap();
    assert!(short.width >= short.height);
    assert_eq!(short.rgba.len() as u32, short.width * short.height * 4);
    // White letters on a dark ground.
    assert!(short.rgba.chunks(4).any(|pixel| pixel == [255; 4]));
    for text in ["W".repeat(200), "<&>\u{1}\"'".into(), " ".into()] {
        let picture = draw(&text, frame, 1.0).unwrap();
        assert!(picture.width <= 580, "{text}: {}", picture.width);
    }
    let size = (100.0, 40.0);
    let frame = (640.0, 360.0);
    assert_eq!(place(size, frame, (0.5, 0.5)), (270.0, 160.0));
    assert_eq!(place(size, frame, (0.0, 1.0)), (0.0, 320.0));
    assert_eq!(place((700.0, 40.0), frame, (0.9, 0.5)), (0.0, 160.0));
}
