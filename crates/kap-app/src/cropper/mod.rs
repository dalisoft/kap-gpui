//! Choosing what to record: an overlay on every display, or a small window where the desktop
//! only offers its own picker.
mod action_bar;
pub mod controls;
pub mod geometry;
mod overlay;
mod portal;
#[cfg(test)]
mod tests;
mod widgets;

use crate::{
    native::{self, NativeWindow},
    recorder::{self, Phase, Recorder},
};
use geometry::{best_overlap, to_local};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, DisplayId, Entity, Global, RenderImage,
    Styled as _, Subscription, Task, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, point, px, size,
};
use gpui_component::Root;
use kap_capture::WindowInfo;
use kap_core::Rect;
use overlay::Overlay;
use std::{sync::Arc, time::Duration};

/// State shared by the overlays of all displays.
struct Session {
    /// The display with the selection and the action bar.
    active: u64,
    picking: Option<Picking>,
}

/// Choosing a window instead of an area.
#[derive(Default)]
struct Picking {
    /// Front to back; `None` while they are being listed.
    windows: Option<Vec<WindowInfo>>,
    hovered: Option<u64>,
    problem: Option<String>,
}

#[derive(Clone)]
struct OpenOverlay {
    display_id: u64,
    display: Rect,
    window: AnyWindowHandle,
    view: Entity<Overlay>,
}

struct Open {
    overlays: Vec<OpenOverlay>,
    portal: Option<AnyWindowHandle>,
    /// Filled in when the capture library has listed them.
    displays: Vec<kap_capture::Display>,
    session: Entity<Session>,
    /// Set once a recording uses the overlays, which then go away with it.
    recording: bool,
    _subscriptions: Vec<Subscription>,
    /// Windows open asynchronously; dropping these cancels the ones still pending.
    _opening: Vec<Task<()>>,
}

impl Open {
    fn windows(&self) -> impl Iterator<Item = AnyWindowHandle> + '_ {
        let overlays = self.overlays.iter().map(|overlay| overlay.window);
        overlays.chain(self.portal)
    }
}

#[derive(Default)]
struct Cropper(Option<Open>);
impl Global for Cropper {}

fn current_mut(cx: &mut App) -> Option<&mut Open> {
    cx.default_global::<Cropper>().0.as_mut()
}

fn current(cx: &App) -> Option<&Open> {
    cx.try_global::<Cropper>()?.0.as_ref()
}

pub fn is_open(cx: &App) -> bool {
    current(cx).is_some()
}

/// Opens the selection overlay, or closes it when already open.
pub fn toggle(cx: &mut App) {
    if is_open(cx) && recorder::phase(cx) == Phase::Idle {
        close(cx);
    } else {
        open(cx);
    }
}

/// Opens the selection overlay unless something is being recorded. Needs no permission.
pub fn open(cx: &mut App) {
    // Wayland neither places windows nor lets them cover a display.
    let overlays =
        kap_capture::capabilities().region_selection && cx.compositor_name() != "Wayland";
    open_with(overlays, cx);
}

fn open_with(overlays: bool, cx: &mut App) {
    if recorder::phase(cx) != Phase::Idle {
        return;
    }
    recorder::cancel_permission_wait(cx);
    if let Some(open) = current(cx) {
        let window = open.portal.or_else(|| active_window(open, cx));
        focus(window, cx);
        return;
    }
    crate::commands::refresh(cx);
    let subscriptions = vec![
        cx.observe(&Recorder::global(cx), |_, cx| follow_recorder(cx)),
        cx.on_window_closed(|cx, id| {
            if current(cx).is_some_and(|open| open.windows().any(|w| w.window_id() == id)) {
                close(cx);
            }
        }),
        // Displays that come, go or change size need new overlays.
        cx.observe_displays(|_, cx| {
            if recorder::phase(cx) == Phase::Idle
                && current(cx).is_some_and(|open| open.portal.is_none())
            {
                close(cx);
                open_deferred(cx);
            }
        }),
    ];
    let session = cx.new(|cx| Session {
        active: if overlays { first_display(cx) } else { 0 },
        picking: None,
    });
    cx.set_global(Cropper(Some(Open {
        overlays: Vec::new(),
        portal: None,
        displays: Vec::new(),
        session: session.clone(),
        recording: false,
        _subscriptions: subscriptions,
        _opening: Vec::new(),
    })));
    let opening = if overlays {
        open_overlays(session, cx)
    } else {
        vec![portal::open(cx)]
    };
    if let Some(open) = current_mut(cx) {
        open._opening = opening;
    }
}

fn open_deferred(cx: &mut App) {
    cx.defer(open);
}

fn rect_of(bounds: Bounds<gpui::Pixels>) -> Rect {
    Rect {
        x: bounds.origin.x.as_f32().into(),
        y: bounds.origin.y.as_f32().into(),
        width: bounds.size.width.as_f32().into(),
        height: bounds.size.height.as_f32().into(),
    }
}

/// Something an overlay can cover.
struct Screen {
    id: u64,
    /// GPUI's display, which may span several of these.
    display: DisplayId,
    bounds: Rect,
}

fn screens(cx: &App) -> Vec<Screen> {
    let mut screens = Vec::new();
    for display in cx.displays() {
        let (id, bounds) = (display.id(), rect_of(display.bounds()));
        let mut monitors = native::monitors(bounds);
        if monitors.is_empty() {
            monitors.push((id.into(), bounds));
        }
        screens.extend(monitors.into_iter().map(|(monitor, bounds)| Screen {
            id: monitor,
            display: id,
            bounds,
        }));
    }
    screens
}

/// The display with the pointer, or the primary one.
fn first_display(cx: &App) -> u64 {
    let pointer = native::pointer_display();
    let primary = cx.primary_display().map(|display| display.id());
    let screens = screens(cx);
    screens
        .iter()
        .find(|screen| Some(screen.id) == pointer)
        .or_else(|| {
            screens
                .iter()
                .find(|screen| Some(screen.display) == primary)
        })
        .map(|screen| screen.id)
        .unwrap_or_default()
}

/// Bounds of a display in the coordinates `kap_capture` uses for windows.
fn global_bounds(id: u64, bounds: Rect, known: &[kap_capture::Display]) -> Rect {
    // On macOS GPUI reports every display at the origin, but ids are the same.
    known
        .iter()
        .find(|known| cfg!(target_os = "macos") && known.id == id)
        .map_or(bounds, |known| known.bounds)
}

fn open_overlays(session: Entity<Session>, cx: &mut App) -> Vec<Task<()>> {
    // Before any overlay could be part of the picture.
    let mut screens = screens(cx);
    // Windows open one after another; the display with the pointer shouldn't wait for the rest.
    let active = session.read(cx).active;
    screens.sort_by_key(|screen| screen.id != active);
    let screens: Vec<_> = screens
        .into_iter()
        .map(|screen| {
            let backdrop = native::backdrop(screen.id)
                .map(|picture| Arc::new(RenderImage::new([image::Frame::new(picture)])));
            (screen, backdrop)
        })
        .collect();
    let mut tasks: Vec<_> = screens
        .into_iter()
        .map(|(screen, backdrop)| open_overlay(screen, backdrop, session.clone(), cx))
        .collect();
    // Global positions are needed to match windows and may take a moment to get.
    let listed = cx.background_spawn(async { kap_capture::displays() });
    tasks.push(cx.spawn(async move |cx| match listed.await {
        Ok(displays) => cx.update(|cx| {
            let Some(open) = current_mut(cx) else { return };
            for overlay in &mut open.overlays {
                overlay.display = global_bounds(overlay.display_id, overlay.display, &displays);
            }
            open.displays = displays;
        }),
        Err(error) => log::error!("Could not list displays: {error}"),
    }));
    tasks
}

fn open_overlay(
    screen: Screen,
    backdrop: Option<Arc<RenderImage>>,
    session: Entity<Session>,
    cx: &mut App,
) -> Task<()> {
    let Screen {
        id,
        display,
        bounds,
    } = screen;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(bounds.x as f32), px(bounds.y as f32)),
            size: size(px(bounds.width as f32), px(bounds.height as f32)),
        })),
        display_id: Some(display),
        titlebar: None,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        // Shown once it has its final level and size.
        show: false,
        focus: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let opened = cx.open_window(options, {
        let session = session.clone();
        move |window, cx| {
            let view = cx.new(|cx| Overlay::new(id, bounds, backdrop, session, window, cx));
            let handle = window.window_handle();
            if let Some(open) = current_mut(cx) {
                open.overlays.push(OpenOverlay {
                    display_id: id,
                    display: global_bounds(id, bounds, &open.displays),
                    window: handle,
                    view: view.clone(),
                });
            }
            cx.new(|cx| Root::new(view, window, cx).bg(gpui::transparent_black()))
        }
    });
    cx.spawn(async move |cx| {
        let window = match opened.await {
            Ok(window) => window,
            Err(error) => return log::error!("Could not cover a display: {error}"),
        };
        let native = window.update(cx, |_, window, _| NativeWindow::of(window));
        let active = session.read_with(cx, |session, _| session.active) == id;
        if let Ok(Some(native)) = native {
            native.make_overlay(id);
            native.show_inactive();
            if active {
                native.take_keyboard();
            }
        }
        if active {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        }
    })
}

/// Closes the overlay. Does nothing when it isn't open.
pub fn close(cx: &mut App) {
    if !is_open(cx) {
        return;
    }
    let Some(open) = cx.global_mut::<Cropper>().0.take() else {
        return;
    };
    // The caller may be handling an event of one of these windows.
    cx.defer(move |cx| {
        for window in open.windows() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    });
}

/// Where a display is in the coordinates of the window list.
fn display_bounds(display_id: u64, cx: &App) -> Rect {
    let overlays = current(cx).map(|open| &open.overlays[..]);
    overlays
        .unwrap_or_default()
        .iter()
        .find(|overlay| overlay.display_id == display_id)
        .map(|overlay| overlay.display)
        .unwrap_or_default()
}

fn active_window(open: &Open, cx: &App) -> Option<AnyWindowHandle> {
    let active = open.session.read(cx).active;
    let overlay = open
        .overlays
        .iter()
        .find(|overlay| overlay.display_id == active)?;
    Some(overlay.window)
}

fn focus(window: Option<AnyWindowHandle>, cx: &mut App) {
    let Some(window) = window else { return };
    cx.spawn(async move |cx| {
        let native = window.update(cx, |_, window, _| {
            window.activate_window();
            NativeWindow::of(window)
        });
        if let Ok(Some(native)) = native {
            native.take_keyboard();
        }
    })
    .detach();
}

/// Moves the action bar to another display, which drops the selection on the previous one.
fn activate(display_id: u64, cx: &mut App) {
    let Some(open) = current(cx) else { return };
    let session = open.session.clone();
    if session.read(cx).active == display_id {
        return;
    }
    session.update(cx, |session, cx| {
        session.active = display_id;
        cx.notify();
    });
    let window = current(cx).and_then(|open| active_window(open, cx));
    focus(window, cx);
}

/// Hovering another display takes over only while nothing would be lost.
fn may_follow_pointer(cx: &App) -> bool {
    current(cx).is_some_and(|open| {
        let session = open.session.read(cx);
        session.picking.is_none()
            && open
                .overlays
                .iter()
                .filter(|overlay| overlay.display_id == session.active)
                .all(|overlay| overlay.view.read(cx).is_untouched())
    })
}

/// Makes the overlays harmless while recording and removes them afterwards.
fn follow_recorder(cx: &mut App) {
    let phase = recorder::phase(cx);
    let Some(open) = current_mut(cx) else { return };
    let was_recording = open.recording;
    if phase == Phase::Idle {
        if was_recording {
            close(cx);
        }
        return;
    }
    if was_recording {
        return;
    }
    open.recording = true;
    let Some(open) = current(cx) else { return };
    let active = open.session.read(cx).active;
    let crops = open
        .overlays
        .iter()
        .any(|overlay| overlay.display_id == active && overlay.view.read(cx).crops());
    if !crops {
        // Nothing to dim, and the portal's picker must not be covered.
        return close(cx);
    }
    let windows: Vec<_> = open.windows().collect();
    cx.spawn(async move |cx| {
        for window in windows {
            let native = window.update(cx, |_, window, _| NativeWindow::of(window));
            let harmless = matches!(native, Ok(Some(native)) if native.ignore_mouse());
            if !harmless {
                return cx.update(close);
            }
        }
    })
    .detach();
}

/// Lists windows and lets the user point at one.
fn start_picking(cx: &mut App) {
    let Some(open) = current(cx) else { return };
    let session = open.session.clone();
    session.update(cx, |session, cx| {
        session.picking = Some(Picking::default());
        cx.notify();
    });
    let listed = cx.background_spawn(async { kap_capture::windows() });
    let session = session.downgrade();
    cx.spawn(async move |cx| {
        let listed = listed.await;
        let _ = session.update(cx, |session, cx| {
            let Some(picking) = &mut session.picking else {
                return;
            };
            match listed {
                Ok(windows) => picking.windows = Some(windows),
                Err(error) => {
                    log::error!("Could not list windows: {error}");
                    picking.windows = Some(Vec::new());
                    picking.problem = Some(error.to_string());
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// Selects a window's area on the display that shows most of it and brings its app to the front.
fn pick(window: &WindowInfo, cx: &mut App) {
    let Some(open) = current(cx) else { return };
    let Some(index) = best_overlap(
        window.bounds,
        open.overlays.iter().map(|overlay| overlay.display),
    ) else {
        return;
    };
    let overlay = open.overlays[index].clone();
    let Some(area) = to_local(window.bounds, overlay.display) else {
        return;
    };
    let session = open.session.clone();
    session.update(cx, |session, cx| {
        session.picking = None;
        session.active = overlay.display_id;
        cx.notify();
    });
    let app = window.app_name.clone();
    cx.spawn(async move |cx| {
        let _ = overlay.window.update(cx, |_, window, cx| {
            overlay
                .view
                .update(cx, |view, cx| view.select(area, window, cx));
        });
        native::activate_app(&app);
        // The other app takes the keyboard while it comes to the front.
        cx.background_executor()
            .timer(Duration::from_millis(300))
            .await;
        cx.update(|cx| {
            if is_open(cx) && recorder::phase(cx) == Phase::Idle {
                focus(Some(overlay.window), cx);
            }
        });
    })
    .detach();
}
