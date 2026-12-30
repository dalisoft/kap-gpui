//! Draws a circle around the pointer while a mouse button is down.
//!
//! macOS can draw one itself, but only from version 15 and in a format that has to be converted for
//! the encoder. That circle is also half as large as the one of Kap 3, and next to the pointer.

use super::{MILLISECOND, Settings, boolean, dictionary, int};
use kap_core::Rect;
use objc2::rc::Retained;
use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
use objc2_core_graphics::*;
use objc2_core_video::*;
use objc2_foundation::NSString;
use std::{collections::VecDeque, ptr::NonNull};

// The circle in recordings of Kap 3, in points: a black line with a white edge on both sides.
const RADIUS: f64 = 21.5;
const BLACK_WIDTH: f64 = 1.25;
const WHITE_WIDTH: f64 = 2.75;
/// A tap can be over before the next frame, so every click is shown for at least this long.
const SHOWN_AT_LEAST: i64 = 120 * MILLISECOND;
/// Frames arrive a little after the moment they show. This many changes cover far more than that.
const REMEMBERED: usize = 64;

pub(super) type Point = (f64, f64);

pub(super) struct Clicks {
    /// Top left corner of the recorded area in global points.
    origin: Point,
    scale: f64,
    presses: Option<u32>,
    shown_until: i64,
    /// Where the circle was in the recording's pixels from each host time on.
    changes: VecDeque<(i64, Option<Point>)>,
    pool: Option<CFRetained<CVPixelBufferPool>>,
}

impl Clicks {
    pub(super) fn new(display: &Rect, scale: f64, area: &super::PixelRect) -> Self {
        Self {
            origin: (
                display.x + area.x as f64 / scale,
                display.y + area.y as f64 / scale,
            ),
            scale,
            presses: None,
            shown_until: i64::MIN,
            changes: VecDeque::new(),
            pool: None,
        }
    }

    /// Asks the system for the mouse. This needs no permission, unlike listening to its events.
    pub(super) fn sample(&mut self, now: i64) {
        const STATE: CGEventSourceStateID = CGEventSourceStateID::CombinedSessionState;
        let down = CGEventSource::button_state(STATE, CGMouseButton::Left)
            || CGEventSource::button_state(STATE, CGMouseButton::Right);
        let presses =
            CGEventSource::counter_for_event_type(STATE, CGEventType::LeftMouseDown).wrapping_add(
                CGEventSource::counter_for_event_type(STATE, CGEventType::RightMouseDown),
            );
        let Some(event) = CGEvent::new(None) else {
            return;
        };
        let pointer = CGEvent::location(Some(&event));
        self.update(now, down, presses, (pointer.x, pointer.y));
    }

    pub(super) fn update(&mut self, now: i64, down: bool, presses: u32, pointer: Point) {
        if self
            .presses
            .replace(presses)
            .is_some_and(|old| old != presses)
        {
            self.shown_until = now + SHOWN_AT_LEAST;
        }
        let center = (
            (pointer.0 - self.origin.0) * self.scale,
            (pointer.1 - self.origin.1) * self.scale,
        );
        let circle = (down || now < self.shown_until).then_some(center);
        if self.changes.back().and_then(|change| change.1) != circle {
            if self.changes.len() == REMEMBERED {
                self.changes.pop_front();
            }
            self.changes.push_back((now, circle));
        }
    }

    /// Where the circle was at a host time.
    pub(super) fn at(&self, time: i64) -> Option<Point> {
        self.changes
            .iter()
            .rev()
            .find(|change| change.0 <= time)
            .and_then(|change| change.1)
    }

    /// A copy of the frame with the circle, because the next frames may still need the original.
    pub(super) fn draw(
        &mut self,
        frame: &CVPixelBuffer,
        center: Point,
    ) -> Option<CFRetained<CVPixelBuffer>> {
        if CVPixelBufferGetPixelFormatType(frame) != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        {
            return None;
        }
        if self.pool.is_none() {
            self.pool = pool(frame);
        }
        let mut copy = std::ptr::null_mut();
        // SAFETY: The new buffer is ours alone. Both stay locked while their planes are used, and
        // every access is inside the rows and the row length that they report.
        unsafe {
            CVPixelBufferPool::create_pixel_buffer(
                None,
                self.pool.as_deref()?,
                NonNull::from(&mut copy),
            );
            let copy = CFRetained::from_raw(NonNull::new(copy)?);
            CVBuffer::propagate_attachments(frame, &copy);
            if CVPixelBufferLockBaseAddress(frame, CVPixelBufferLockFlags::ReadOnly) != 0 {
                return None;
            }
            let locked = CVPixelBufferLockBaseAddress(&copy, CVPixelBufferLockFlags(0)) == 0;
            if locked {
                for index in 0..2 {
                    let (from, mut to) = (Plane::new(frame, index), Plane::new(&copy, index));
                    to.copy(&from);
                    to.circle(center, self.scale, index == 1);
                }
                CVPixelBufferUnlockBaseAddress(&copy, CVPixelBufferLockFlags(0));
            }
            CVPixelBufferUnlockBaseAddress(frame, CVPixelBufferLockFlags::ReadOnly);
            locked.then_some(copy)
        }
    }
}

/// Buffers like `frame` that are used again, which is faster than new ones.
fn pool(frame: &CVPixelBuffer) -> Option<CFRetained<CVPixelBufferPool>> {
    let mut pool = std::ptr::null_mut();
    // SAFETY: The keys are constants, and Foundation and Core Foundation share these types.
    unsafe {
        let key = |key: &'static CFString| &*(&raw const *key).cast::<NSString>();
        let attributes: Settings = dictionary([
            (
                key(kCVPixelBufferPixelFormatTypeKey),
                int(CVPixelBufferGetPixelFormatType(frame).into()),
            ),
            (
                key(kCVPixelBufferWidthKey),
                int(CVPixelBufferGetWidth(frame) as i64),
            ),
            (
                key(kCVPixelBufferHeightKey),
                int(CVPixelBufferGetHeight(frame) as i64),
            ),
            // Lets the hardware encoder read them without another copy.
            (key(kCVPixelBufferMetalCompatibilityKey), boolean(true)),
        ]);
        CVPixelBufferPool::create(
            None,
            None,
            Some(&*Retained::as_ptr(&attributes).cast::<CFDictionary>()),
            NonNull::from(&mut pool),
        );
        Some(CFRetained::from_raw(NonNull::new(pool)?))
    }
}

/// One plane of a locked buffer.
struct Plane {
    start: *mut u8,
    row: usize,
    height: usize,
}

impl Plane {
    fn new(buffer: &CVPixelBuffer, index: usize) -> Self {
        Self {
            start: CVPixelBufferGetBaseAddressOfPlane(buffer, index).cast(),
            row: CVPixelBufferGetBytesPerRowOfPlane(buffer, index),
            height: CVPixelBufferGetHeightOfPlane(buffer, index),
        }
    }

    /// # Safety
    /// Both buffers are locked, and this one is locked for writing.
    unsafe fn copy(&mut self, from: &Self) {
        let length = self.row.min(from.row);
        for y in 0..self.height.min(from.height) {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    from.start.add(y * from.row),
                    self.start.add(y * self.row),
                    length,
                );
            }
        }
    }

    /// Draws the circle into the brightness, or into the colors, which have half the resolution.
    ///
    /// # Safety
    /// The buffer is locked for writing.
    unsafe fn circle(&mut self, center: Point, scale: f64, colors: bool) {
        let step = if colors { 2. } else { 1. };
        let reach = (RADIUS + WHITE_WIDTH / 2.) * scale + step;
        // `as` limits what is outside, so a circle past an edge is cut off.
        let range = |center: f64, length: usize| {
            let from = ((center - reach) / step).floor() as usize;
            let to = ((center + reach) / step).ceil().max(0.) as usize;
            from..to.min(length)
        };
        for y in range(center.1, self.height) {
            for x in range(center.0, self.row / if colors { 2 } else { 1 }) {
                let distance =
                    ((x as f64 + 0.5) * step - center.0).hypot((y as f64 + 0.5) * step - center.1);
                let off = (distance - RADIUS * scale).abs();
                // How much of the pixel a line covers.
                let cover = |width: f64| ((width * scale / 2. - off) / step + 0.5).clamp(0., 1.);
                let (white, black) = (cover(WHITE_WIDTH), cover(BLACK_WIDTH));
                if white == 0. {
                    continue;
                }
                let blend = |pixel: *mut u8, to: f64, amount: f64| unsafe {
                    let from = f64::from(*pixel);
                    *pixel = (from + (to - from) * amount).round() as u8;
                };
                unsafe {
                    let row = self.start.add(y * self.row);
                    if colors {
                        blend(row.add(2 * x), 128., white);
                        blend(row.add(2 * x + 1), 128., white);
                    } else {
                        blend(row.add(x), 235., white);
                        blend(row.add(x), 16., black);
                    }
                }
            }
        }
    }
}
