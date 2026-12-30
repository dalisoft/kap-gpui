use super::*;
use crate::{exports, state};
use futures::FutureExt as _;
use gpui::{AnyWindowHandle, Entity, MouseButton, TestAppContext, VisualTestContext};
use gpui_component::Root;
use kap_core::VideoInfo;

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        state::init_for_test(cx);
        exports::init(cx);
    });
}

/// An editor whose file is missing: everything but the picture works.
fn editor(cx: &mut TestAppContext) -> (Entity<view::Editor>, &mut VisualTestContext) {
    editor_with(Vec::new(), cx)
}

fn editor_with(
    captions: Vec<kap_core::keys::Caption>,
    cx: &mut TestAppContext,
) -> (Entity<view::Editor>, &mut VisualTestContext) {
    setup(cx);
    let info = VideoInfo {
        width: 1280,
        height: 720,
        fps: 30.,
        duration: 10.,
        codec: "hevc".into(),
        has_audio: false,
    };
    let mut editor = None;
    let window = cx.add_window(|window, cx| {
        let file = PathBuf::from("/missing/clip.mp4");
        let source = Source::new(file.clone(), false);
        let view = cx.new(|cx| {
            let captions = captions.clone();
            view::Editor::new(file, "Clip".into(), info, source, captions, window, cx)
        });
        editor = Some(view.clone());
        Root::new(view, window, cx)
    });
    let cx = VisualTestContext::from_window(AnyWindowHandle::from(window), cx).into_mut();
    cx.run_until_parked();
    (editor.unwrap(), cx)
}

#[gpui::test]
fn keys_move_and_trim(cx: &mut TestAppContext) {
    let (editor, cx) = editor(cx);
    let state = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let player = editor.read(cx).player.read(cx);
            (player.time(), player.trim)
        })
    };
    cx.update(|window, cx| {
        let player = editor.read(cx).player.clone();
        player.update(cx, |player, cx| {
            player.pause(cx);
            player.seek(2., window, cx);
        });
    });
    cx.simulate_keystrokes("i");
    assert_eq!(state(cx).1.start, 2.);
    cx.simulate_keystrokes("shift-right");
    let time = state(cx).0;
    assert!(time > 2.);
    cx.simulate_keystrokes("o");
    assert_eq!(state(cx).1.end, time);
}

#[gpui::test]
fn controls_stay_while_the_pointer_is_on_them(cx: &mut TestAppContext) {
    let (editor, cx) = editor(cx);
    let bar = cx.debug_bounds("play-bar").unwrap();
    let mut over = |position| {
        cx.simulate_mouse_move(position, None, gpui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|_, cx| editor.read(cx).mouse_over)
    };
    assert!(over(gpui::point(bar.center().x, px(100.))));
    for x in [bar.left() + px(20.), bar.center().x, bar.right() - px(20.)] {
        assert!(over(gpui::point(x, bar.center().y)));
    }
    // Below the video are the export options.
    assert!(!over(gpui::point(bar.center().x, bar.bottom() + px(40.))));
}

#[gpui::test]
fn conversion_replaces_the_editor(cx: &mut TestAppContext) {
    let (editor, cx) = editor(cx);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| editor.show_conversion(1, window, cx));
    });
    // Nothing moves until the editor has faded out.
    assert!(cx.debug_bounds("play-bar").is_some());
    let after_fading = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
    };
    after_fading(cx);
    assert!(cx.debug_bounds("play-bar").is_none());
    let back = cx.debug_bounds("conversion-back").unwrap();
    assert_eq!(back.size, size(px(24.), px(24.)));
    cx.simulate_click(back.center(), gpui::Modifiers::default());
    after_fading(cx);
    assert!(cx.debug_bounds("play-bar").is_some());
}

#[gpui::test]
fn play_bar_moves_between_the_controls(cx: &mut TestAppContext) {
    let (_, cx) = editor(cx);
    let idle = cx.debug_bounds("play-bar").unwrap();
    let window = cx.update(|window, _| window.viewport_size());
    assert_eq!(idle.size.width, window.width);
    cx.simulate_mouse_move(
        gpui::point(idle.center().x, px(100.)),
        None,
        gpui::Modifiers::default(),
    );
    std::thread::sleep(std::time::Duration::from_millis(150));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let shown = cx.debug_bounds("play-bar").unwrap();
    assert!((shown.size.width - window.width * 0.6).abs() < px(0.5));
    assert_eq!(idle.center().y - shown.center().y, px(30.));
}

#[gpui::test]
fn escape_closes_the_window(cx: &mut TestAppContext) {
    let (_, cx) = editor(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn closing_a_new_recording_asks_first(cx: &mut TestAppContext) {
    let (_, cx) = editor(cx);
    let editor = cx.windows()[0];
    cx.update(|_, cx| {
        cx.default_global::<NewRecordings>()
            .0
            .insert("/missing/clip.mp4".into());
    });
    let answer = |key: &str, cx: &mut VisualTestContext| {
        let windows = cx.windows();
        assert_eq!(windows.len(), 2, "one question, however often it was asked");
        let dialog = windows.into_iter().find(|window| *window != editor);
        VisualTestContext::from_window(dialog.unwrap(), cx).simulate_keystrokes(key);
        cx.run_until_parked();
    };
    // The system's close button, twice.
    for _ in 0..2 {
        cx.update(|window, _| window.activate_window());
        assert!(!cx.simulate_close());
        cx.run_until_parked();
        let active = cx.update(|_, cx| cx.active_window());
        assert!(
            active.is_some_and(|active| active != editor),
            "the question is in front"
        );
    }
    // The selection would cover the question.
    cx.update(|_, cx| {
        crate::recorder::init(cx);
        crate::cropper::open(cx);
    });
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| crate::cropper::is_open(cx)));
    answer("escape", cx);
    assert_eq!(cx.windows(), [editor]);

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    answer("enter", cx);
    assert!(cx.windows().is_empty());
    assert!(!cx.cx.update(is_asking));
}

#[gpui::test]
fn quitting_asks_about_new_recordings(cx: &mut TestAppContext) {
    let (_, cx) = editor(cx);
    let editor = cx.windows()[0];
    let quit = |cx: &mut VisualTestContext| {
        let quits = cx.update(|_, cx| discard_all(cx));
        cx.run_until_parked();
        quits
    };
    // Other videos stay open and don't ask.
    assert_eq!(quit(cx).now_or_never(), Some(true));
    assert_eq!(cx.windows(), [editor]);

    cx.update(|_, cx| {
        cx.default_global::<NewRecordings>()
            .0
            .insert("/missing/clip.mp4".into());
    });
    for (key, quits) in [("escape", false), ("enter", true)] {
        let first = quit(cx);
        // Quitting again while the question is open doesn't ask twice.
        assert_eq!(quit(cx).now_or_never(), Some(false));
        let windows = cx.windows();
        assert_eq!(windows.len(), 2);
        let dialog = windows.into_iter().find(|window| *window != editor);
        VisualTestContext::from_window(dialog.unwrap(), cx).simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(first.now_or_never(), Some(quits));
        assert_eq!(cx.windows().is_empty(), quits);
    }
}

#[gpui::test]
fn unreadable_file_opens_one_message(cx: &mut TestAppContext) {
    setup(cx);
    for _ in 0..2 {
        cx.update(|cx| open("/missing/clip.mp4".into(), None, cx));
        cx.run_until_parked();
    }
    assert_eq!(cx.windows().len(), 1);
}

#[test]
fn windows_fit_small_screens() {
    assert_eq!(
        content_size(size(px(1440.), px(900.))),
        size(px(900.), px(554.))
    );
    assert_eq!(
        content_size(size(px(800.), px(500.))),
        size(px(800.), px(500.))
    );
}

#[gpui::test]
fn keys_can_be_moved_and_hidden(cx: &mut TestAppContext) {
    let caption = kap_core::keys::Caption {
        start: 0.,
        end: 10.,
        text: "a".into(),
    };
    let (editor, cx) = editor_with(vec![caption], cx);
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("keys")
    };
    let exported = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let options = editor.read(cx).options.read(cx).conversion(cx);
            options.keys.map(|keys| keys.center)
        })
    };
    let before = draw(cx).unwrap();
    assert_eq!(exported(cx), Some((0.5, 0.85)));

    // To the top left, further than the video goes.
    let none = gpui::Modifiers::default();
    cx.simulate_mouse_down(before.center(), MouseButton::Left, none);
    let target = gpui::point(px(-50.), px(-50.));
    cx.simulate_mouse_move(target, MouseButton::Left, none);
    cx.simulate_mouse_up(target, MouseButton::Left, none);
    let after = draw(cx).unwrap();
    assert_eq!(after.size, before.size);
    assert!(after.left() < before.left() && after.top() < before.top());
    let center = exported(cx).unwrap();
    assert!(center.0 < 0.1 && center.1 < 0.1, "{center:?}");
    // Moving the pointer without the button does nothing, and the place is remembered.
    cx.simulate_mouse_move(before.center(), None, none);
    assert_eq!(draw(cx), Some(after));
    cx.update(|_, cx| assert_eq!(state::settings(cx).keys_position, center));

    let keys = cx.update(|_, cx| editor.read(cx).keys.clone());
    cx.update(|_, cx| keys.update(cx, |keys, cx| keys.toggle(cx)));
    assert_eq!(draw(cx), None);
    assert_eq!(exported(cx), None);
    cx.update(|_, cx| {
        keys.update(cx, |keys, cx| {
            keys.toggle(cx);
            keys.reset_position(cx);
        })
    });
    assert_eq!(draw(cx), Some(before));
}
