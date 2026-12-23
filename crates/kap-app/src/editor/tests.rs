use super::*;
use crate::{exports, state};
use gpui::{AnyWindowHandle, Entity, TestAppContext, VisualTestContext};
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
        let view = cx.new(|cx| view::Editor::new(file, "Clip".into(), info, source, window, cx));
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
fn escape_closes_the_window(cx: &mut TestAppContext) {
    let (_, cx) = editor(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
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
fn windows_follow_the_video() {
    let screen = size(px(1440.), px(900.));
    let content = |width, height| content_size(Dimensions { width, height }, screen);
    let wide = content(5120, 1440);
    let tall = content(720, 1280);
    assert_eq!(wide.width, px(WIDTH));
    assert!(wide.height < tall.height);
    assert_eq!(tall.width, px(MIN_WIDTH));
}
