//! Resizing the editor's window for the conversion view and back.

use gpui::{App, Pixels, Size, Window};

/// Animates to the new size around the window's center.
#[cfg(target_os = "macos")]
pub fn resize(size: Size<Pixels>, resizable: bool, window: &mut Window, cx: &mut App) {
    use objc2_app_kit::{NSView, NSWindowStyleMask};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(RawWindowHandle::AppKit(handle)) =
        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw())
    else {
        return;
    };
    // SAFETY: GPUI's handle points to the live content view, and we are on its thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(native) = view.window() else { return };
    let (width, height) = (
        f64::from(f32::from(size.width)),
        f64::from(f32::from(size.height)),
    );
    // AppKit reports every step back to GPUI, which must be done with this event by then.
    cx.spawn(async move |_| {
        let mut style = native.styleMask();
        style.set(NSWindowStyleMask::Resizable, resizable);
        native.setStyleMask(style);
        let mut frame = native.frame();
        frame.origin.x = (frame.origin.x + (frame.size.width - width) / 2.).round();
        frame.origin.y = (frame.origin.y + (frame.size.height - height) / 2.).round();
        frame.size.width = width;
        frame.size.height = height;
        native.setFrame_display_animate(frame, true, true);
    })
    .detach();
}

/// GPUI can't move windows or lock their size, so the top left corner stays where it is.
#[cfg(not(target_os = "macos"))]
pub fn resize(size: Size<Pixels>, _resizable: bool, window: &mut Window, _: &mut App) {
    window.resize(size);
}
