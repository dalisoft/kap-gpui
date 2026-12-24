//! Opening windows the same way everywhere.

use gpui::{
    AnyWindowHandle, App, Bounds, Entity, Global, Pixels, Render, SharedString, Size, Subscription,
    TitlebarOptions, WeakEntity, Window, WindowBounds, WindowKind, WindowOptions, point,
    prelude::*, px,
};
use gpui_component::{Root, Theme};
use std::collections::HashMap;

#[derive(Default)]
struct Windows(HashMap<SharedString, Slot>);

enum Slot {
    Opening,
    Open(AnyWindowHandle),
}

impl Global for Windows {}

pub struct Options {
    pub title: SharedString,
    pub size: Size<Pixels>,
    pub min_size: Size<Pixels>,
    pub resizable: bool,
}

/// Focuses the window registered under `key`, or opens it. Kap's windows are found by key so the
/// same video never opens twice.
pub fn open_or_focus<V: Render + 'static>(
    key: SharedString,
    options: Options,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) {
    open(key, options, WindowKind::Normal, cx, build);
}

/// Like [`open_or_focus`], for a window that blocks the one it is opened from.
pub fn open_modal<V: Render + 'static>(
    key: SharedString,
    options: Options,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) {
    open(key, options, WindowKind::Dialog, cx, build);
}

fn open<V: Render + 'static>(
    key: SharedString,
    options: Options,
    kind: WindowKind,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) {
    if focus(&key, cx) {
        return;
    }
    let Options {
        title,
        size,
        min_size,
        resizable,
    } = options;
    let window_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(title),
            // Only macOS keeps its buttons with a hidden title bar; elsewhere the system draws one.
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: cfg!(target_os = "macos").then(|| point(px(12.), px(12.))),
        }),
        window_min_size: Some(min_size),
        is_resizable: resizable,
        app_id: Some("kap".into()),
        is_minimizable: resizable,
        kind,
        ..Default::default()
    };
    cx.default_global::<Windows>()
        .0
        .insert(key.clone(), Slot::Opening);
    let opening = cx.open_window(window_options, move |window, cx| {
        Theme::sync_system_appearance(Some(window), cx);
        window
            .observe_window_appearance(|window, cx| {
                Theme::sync_system_appearance(Some(window), cx);
            })
            .detach();
        let view = build(window, cx);
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |cx| {
        let result = opening.await;
        cx.update(|cx| match result {
            Ok(handle) => {
                let handle: AnyWindowHandle = handle.into();
                let _ = handle.update(cx, |_, window, _| window.activate_window());
                cx.default_global::<Windows>()
                    .0
                    .insert(key, Slot::Open(handle));
                cx.activate(true);
            }
            Err(error) => {
                log::error!("Could not open a window: {error:#}");
                cx.default_global::<Windows>().0.remove(&key);
            }
        });
    })
    .detach();
}

/// True if the window exists or is about to.
pub fn focus(key: &SharedString, cx: &mut App) -> bool {
    let handle = match cx.default_global::<Windows>().0.get(key) {
        None => return false,
        Some(Slot::Opening) => return true,
        Some(Slot::Open(handle)) => *handle,
    };
    let exists = handle
        .update(cx, |_, window, _| window.activate_window())
        .is_ok();
    if exists {
        cx.activate(true);
    } else {
        cx.default_global::<Windows>().0.remove(key);
    }
    exists
}

pub fn close(key: &SharedString, cx: &mut App) {
    if let Some(Slot::Open(handle)) = cx.default_global::<Windows>().0.get(key) {
        let handle = *handle;
        // Fails when the user already closed it.
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

pub fn is_active(key: &SharedString, cx: &mut App) -> bool {
    match cx.default_global::<Windows>().0.get(key) {
        Some(Slot::Open(handle)) => {
            let handle = *handle;
            handle
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false)
        }
        _ => false,
    }
}

/// Redraws a view when the app's settings change.
pub fn observe_settings<V: 'static>(cx: &mut gpui::Context<V>) -> Subscription {
    let settings = crate::state::AppState::global(cx).settings.clone();
    cx.observe(&settings, |_, _, cx| cx.notify())
}

/// Runs blocking work in the background and hands the result to the view, if it still exists.
pub fn background<V: 'static, R: Send + 'static>(
    window: &Window,
    cx: &mut gpui::Context<V>,
    work: impl FnOnce() -> R + Send + 'static,
    done: impl FnOnce(&mut V, R, &mut Window, &mut gpui::Context<V>) + 'static,
) -> gpui::Task<()> {
    let task = cx.background_spawn(async move { work() });
    cx.spawn_in(window, async move |view: WeakEntity<V>, cx| {
        let result = task.await;
        let _ = view.update_in(cx, |view, window, cx| done(view, result, window, cx));
    })
}
