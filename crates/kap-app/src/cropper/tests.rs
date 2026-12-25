use super::*;
use crate::{
    capture_backend::fake::Fake,
    state::{self, AppState},
};
use gpui::{Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px};
use std::sync::{Arc, atomic::Ordering};

fn setup(cx: &mut TestAppContext) -> Arc<Fake> {
    let backend = Arc::new(Fake::default());
    cx.update(|cx| {
        gpui_component::init(cx);
        state::init_for_test(cx);
        recorder::init_with(backend.clone(), cx);
    });
    backend
}

/// Opens the cropper and returns the overlay of the only display.
fn show(cx: &mut TestAppContext) -> (Entity<Overlay>, VisualTestContext) {
    cx.update(open);
    cx.run_until_parked();
    let overlay = cx.update(|cx| current(cx).unwrap().overlays[0].clone());
    (
        overlay.view,
        VisualTestContext::from_window(overlay.window, cx),
    )
}

fn at(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
    let none = Modifiers::none();
    cx.simulate_mouse_move(from, None, none);
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(to, MouseButton::Left, none);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
}

fn selected(view: &Entity<Overlay>, cx: &mut VisualTestContext) -> Option<(f64, f64, f64, f64)> {
    view.read_with(cx, |view, _| {
        let rect = view.selection.rect?;
        Some((rect.x, rect.y, rect.width, rect.height))
    })
}

#[gpui::test]
fn toggles_and_closes_with_escape(cx: &mut TestAppContext) {
    setup(cx);
    cx.update(toggle);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    cx.update(toggle);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 0);

    let (_, mut window) = show(cx);
    window.simulate_keystrokes("escape");
    assert!(!cx.update(|cx| is_open(cx)));
    assert_eq!(cx.windows().len(), 0);
}

#[gpui::test]
fn records_the_dragged_area_and_remembers_it(cx: &mut TestAppContext) {
    let fake = setup(cx);
    let (view, mut window) = show(cx);
    window.simulate_keystrokes("enter");
    assert_eq!(cx.update(|cx| recorder::phase(cx)), Phase::Idle, "no area");

    drag(at(100., 120.), at(500., 420.), &mut window);
    assert_eq!(selected(&view, &mut window), Some((100., 120., 400., 300.)));
    window.simulate_keystrokes("right shift-down");
    assert_eq!(selected(&view, &mut window), Some((101., 130., 400., 300.)));

    window.simulate_keystrokes("enter");
    window.run_until_parked();
    assert_eq!(cx.update(|cx| recorder::phase(cx)), Phase::Recording);
    cx.update(recorder::stop);
    cx.run_until_parked();
    assert_eq!(fake.stopped.load(Ordering::SeqCst), 1);
    assert!(!cx.update(|cx| is_open(cx)));

    let (view, mut window) = show(cx);
    assert_eq!(selected(&view, &mut window), Some((101., 130., 400., 300.)));
}

#[gpui::test]
fn clicking_outside_closes_but_the_bar_does_not(cx: &mut TestAppContext) {
    setup(cx);
    let (view, mut window) = show(cx);
    drag(at(100., 100.), at(400., 300.), &mut window);
    let bar = view.read_with(&window, |view, _| view.bar);
    // The space between the bar's edge and its first button.
    let edge = at(bar.x as f32 + 4., bar.y as f32 + 4.);
    drag(edge, edge + at(-60., -80.), &mut window);
    let moved = view.read_with(&window, |view, _| view.bar);
    assert_eq!((moved.x, moved.y), (bar.x - 60., bar.y - 80.));
    assert_eq!(selected(&view, &mut window), Some((100., 100., 300., 200.)));

    window.simulate_click(at(800., 500.), Modifiers::none());
    window.run_until_parked();
    assert!(!cx.update(|cx| is_open(cx)));
    // Settings outlive the overlay.
    cx.update(|cx| {
        let extra = &AppState::global(cx).settings.read(cx).get().extra;
        assert!(extra.contains_key("cropper"));
    });
}

#[gpui::test]
fn an_area_can_be_chosen_after_the_full_screen(cx: &mut TestAppContext) {
    setup(cx);
    let (view, mut window) = show(cx);
    let fullscreen = |window: &VisualTestContext| {
        view.read_with(window, |view, _| view.selection.is_fullscreen())
    };
    let enter = |window: &mut VisualTestContext| {
        view.update_in(window, |view, window, cx| {
            view.edit(window, cx, |selection| selection.toggle_fullscreen());
        });
        window.run_until_parked();
        assert!(fullscreen(window));
    };

    enter(&mut window);
    window.simulate_click(at(200., 200.), Modifiers::none());
    assert!(
        cx.update(|cx| is_open(cx)),
        "a click keeps the selection open"
    );
    assert!(fullscreen(&window));
    drag(at(100., 120.), at(500., 420.), &mut window);
    assert_eq!(selected(&view, &mut window), Some((100., 120., 400., 300.)));
    assert!(!fullscreen(&window));

    enter(&mut window);
    let bar = view.read_with(&window, |view, _| view.bar);
    let size_button = at(bar.x as f32 + 44., bar.y as f32 + 32.);
    window.simulate_click(size_button, Modifiers::none());
    assert!(
        !fullscreen(&window),
        "the size button leaves the full screen"
    );
    assert_eq!(selected(&view, &mut window), Some((100., 120., 400., 300.)));
}

#[gpui::test]
fn the_portal_window_records_and_closes_from_the_keyboard(cx: &mut TestAppContext) {
    let fake = setup(cx);
    let show = |cx: &mut TestAppContext| {
        cx.update(|cx| open_with(false, cx));
        cx.run_until_parked();
        let window = cx.update(|cx| current(cx).unwrap().portal.unwrap());
        VisualTestContext::from_window(window, cx)
    };
    show(cx).simulate_keystrokes("escape");
    assert!(!cx.update(|cx| is_open(cx)));

    show(cx).simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| recorder::phase(cx)), Phase::Recording);
    assert_eq!(fake.started.load(Ordering::SeqCst), 1);
    // It must not cover the desktop's own picker.
    assert!(!cx.update(|cx| is_open(cx)));
}

#[gpui::test]
fn draws_only_when_something_changes(cx: &mut TestAppContext) {
    setup(cx);
    let (view, mut window) = show(cx);
    drag(at(100., 100.), at(400., 300.), &mut window);
    let none = Modifiers::none();
    window.simulate_mouse_move(at(600., 400.), None, none);
    window.run_until_parked();
    let frames = |window: &VisualTestContext| view.read_with(window, |view, _| view.frames);

    let before = frames(&window);
    for x in 0..20 {
        window.simulate_mouse_move(at(600. + x as f32, 400.), None, none);
    }
    assert_eq!(frames(&window), before, "the same cursor");
    window.simulate_mouse_move(at(200., 200.), None, none);
    assert_eq!(frames(&window), before + 1, "another cursor");

    // The first key after the mouse ends hovering, which GPUI draws.
    window.simulate_keystrokes("a");
    let before = frames(&window);
    for _ in 0..5 {
        // As the recorder does every second. A window is drawn before it handles a key.
        cx.update(|cx| Recorder::global(cx).update(cx, |_, cx| cx.notify()));
        window.simulate_keystrokes("a");
    }
    assert_eq!(frames(&window), before, "the same recorder phase");

    cx.update(close);
    let closed = view.downgrade();
    drop((view, window));
    cx.run_until_parked();
    assert!(closed.upgrade().is_none(), "nothing keeps a closed overlay");
}

#[test]
fn lists_each_app_once_with_the_last_used_first() {
    let window = |id, app: &str, title: &str| WindowInfo {
        id,
        app_name: app.into(),
        title: title.into(),
        bounds: Rect::default(),
    };
    let windows = vec![
        window(1, "Mail", ""),
        window(2, "Notes", "a"),
        window(3, "Mail", "Inbox"),
        window(4, "Finder", "b"),
        window(5, "Mail", "Draft"),
        window(6, "Music", ""),
    ];
    let used = |count, last_used| Usage { count, last_used };
    let usage = HashMap::from([
        ("Finder".into(), used(5, 1)),
        ("Music".into(), used(1, 9)),
        ("Mail".into(), used(2, 3)),
    ]);
    let ids = |usage: &HashMap<_, _>| {
        let apps = app_windows(windows.clone(), usage);
        apps.iter().map(|window| window.id).collect::<Vec<_>>()
    };
    assert_eq!(ids(&HashMap::new()), [3, 2, 4, 6]);
    assert_eq!(ids(&usage), [6, 4, 3, 2]);
}
