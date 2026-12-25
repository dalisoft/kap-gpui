//! Selection maths without any UI. Coordinates are logical pixels relative to one display.
use kap_core::Rect;

pub const MIN_SIZE: f64 = 20.;
pub const HANDLE_REACH: f64 = 8.;
/// How far the pointer moves before a press on the whole screen selects a part of it.
const DRAG_START: f64 = 4.;
pub const RATIOS: [Ratio; 6] = [
    Ratio(16, 9),
    Ratio(5, 4),
    Ratio(5, 3),
    Ratio(4, 3),
    Ratio(3, 2),
    Ratio(1, 1),
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pos {
    pub x: f64,
    pub y: f64,
}

pub fn pos(x: f64, y: f64) -> Pos {
    Pos { x, y }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ratio(pub u32, pub u32);

impl Ratio {
    fn value(self) -> f64 {
        self.0 as f64 / self.1 as f64
    }

    /// A well-known ratio when the size is close to one, otherwise the simplest exact one.
    pub fn for_size(width: f64, height: f64) -> Self {
        let (width, height) = (width.round().max(1.), height.round().max(1.));
        if let Some(known) = RATIOS
            .into_iter()
            .find(|ratio| (width - height * ratio.value()).abs() <= 1.)
        {
            return known;
        }
        let (a, b) = (width as u32, height as u32);
        let divisor = gcd(a, b);
        Self(a / divisor, b / divisor)
    }

    pub fn swapped(self) -> Self {
        Self(self.1, self.0)
    }
}

impl std::fmt::Display for Ratio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.0, self.1)
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a.max(1) } else { gcd(b, a % b) }
}

/// Which edges a handle moves: -1 is left/top, 1 is right/bottom, 0 leaves the axis alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle {
    pub x: i8,
    pub y: i8,
}

impl Handle {
    /// Corners first, so they win over edges on small selections.
    pub const ALL: [Self; 8] = [
        Self { x: -1, y: -1 },
        Self { x: 1, y: -1 },
        Self { x: -1, y: 1 },
        Self { x: 1, y: 1 },
        Self { x: 0, y: -1 },
        Self { x: 0, y: 1 },
        Self { x: -1, y: 0 },
        Self { x: 1, y: 0 },
    ];

    pub fn is_corner(self) -> bool {
        self.x != 0 && self.y != 0
    }

    pub fn position(self, rect: Rect) -> Pos {
        pos(
            rect.x + rect.width * (self.x as f64 + 1.) / 2.,
            rect.y + rect.height * (self.y as f64 + 1.) / 2.,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Handle(Handle),
    Inside,
    Outside,
}

pub fn contains(rect: Rect, at: Pos) -> bool {
    at.x >= rect.x && at.y >= rect.y && at.x < rect.x + rect.width && at.y < rect.y + rect.height
}

fn overlap(a: Rect, b: Rect) -> f64 {
    let width = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let height = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    width.max(0.) * height.max(0.)
}

/// Index of the candidate sharing the largest area with `rect`.
pub fn best_overlap(rect: Rect, candidates: impl IntoIterator<Item = Rect>) -> Option<usize> {
    candidates
        .into_iter()
        .map(|candidate| overlap(rect, candidate))
        .enumerate()
        .filter(|(_, area)| *area > 0.)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

/// The part of a global rectangle on a display, relative to that display.
pub fn to_local(rect: Rect, display: Rect) -> Option<Rect> {
    let x = (rect.x - display.x).max(0.);
    let y = (rect.y - display.y).max(0.);
    let right = (rect.x + rect.width - display.x).min(display.width);
    let bottom = (rect.y + rect.height - display.y).min(display.height);
    (right > x && bottom > y).then_some(Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

/// The rectangle whose edges lie on the device pixels that are recorded, still in logical pixels.
/// Changes nothing at whole-number scales.
pub fn on_pixels(rect: Rect, scale: f64) -> Rect {
    let snap = |value: f64| (value * scale).round() / scale;
    let (x, y) = (snap(rect.x), snap(rect.y));
    Rect {
        x,
        y,
        width: snap(rect.x + rect.width) - x,
        height: snap(rect.y + rect.height) - y,
    }
}

/// Position after dragging something of `size` by a pointer delta without leaving the screen.
pub fn slide(from: Pos, delta: Pos, size: Area, screen: Area) -> Pos {
    pos(
        (from.x + delta.x)
            .min(screen.width - size.width)
            .max(0.)
            .round(),
        (from.y + delta.y)
            .min(screen.height - size.height)
            .max(0.)
            .round(),
    )
}

fn resize(
    from: Rect,
    handle: Handle,
    pointer: Pos,
    screen: Area,
    lock: Option<Ratio>,
    centered: bool,
) -> Rect {
    let pointer = pos(
        pointer.x.clamp(0., screen.width),
        pointer.y.clamp(0., screen.height),
    );
    // One axis: fixed point, growth direction, wanted length and the room for it.
    let axis = |start: f64, length: f64, edge: i8, pointer: f64, limit: f64| {
        let anchor = if centered {
            start + length / 2.
        } else if edge < 0 {
            start + length
        } else {
            start
        };
        let backwards = edge != 0 && pointer < anchor;
        let wanted = match (edge, centered) {
            (0, _) => length,
            (_, true) => (pointer - anchor).abs() * 2.,
            (_, false) => (pointer - anchor).abs(),
        };
        let room = match (centered, backwards) {
            (true, _) => anchor.min(limit - anchor) * 2.,
            (false, true) => anchor,
            (false, false) => limit - anchor,
        };
        (anchor, backwards, wanted, room)
    };
    let (ax, left, mut width, room_x) = axis(from.x, from.width, handle.x, pointer.x, screen.width);
    let (ay, up, mut height, room_y) =
        axis(from.y, from.height, handle.y, pointer.y, screen.height);

    if let Some(ratio) = lock.map(Ratio::value) {
        if handle.y == 0 || (handle.x != 0 && width / ratio > height) {
            height = width / ratio;
        } else {
            width = height * ratio;
        }
        let scale = (room_x / width).min(room_y / height).min(1.);
        if scale.is_finite() {
            width *= scale;
            height *= scale;
        }
    }
    let (width, height) = (
        width.min(room_x).max(0.).round(),
        height.min(room_y).max(0.).round(),
    );
    let place = |anchor: f64, backwards: bool, length: f64| {
        if centered {
            (anchor - length / 2.).round()
        } else if backwards {
            anchor - length
        } else {
            anchor
        }
    };
    Rect {
        x: place(ax, left, width),
        y: place(ay, up, height),
        width,
        height,
    }
}

/// Grows to the minimum size and keeps the rectangle on screen.
fn settle(rect: Rect, screen: Area) -> Rect {
    let width = rect.width.round().clamp(MIN_SIZE, screen.width);
    let height = rect.height.round().clamp(MIN_SIZE, screen.height);
    let at = slide(
        pos(rect.x, rect.y),
        Pos::default(),
        Area { width, height },
        screen,
    );
    Rect {
        x: at.x,
        y: at.y,
        width,
        height,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    /// Pressed outside, or on a selection of the whole screen, which has no outside. Becomes a
    /// new selection once the pointer moves.
    Pending(Pos),
    Move {
        from: Rect,
        start: Pos,
    },
    Resize {
        from: Rect,
        handle: Handle,
        grab: Pos,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Released {
    Nothing,
    /// A click on the dimmed area without dragging.
    ClickedOutside,
    Changed,
}

/// The selection on one display and the pointer interaction changing it.
#[derive(Clone, Debug)]
pub struct Selection {
    pub screen: Area,
    pub rect: Option<Rect>,
    pub ratio: Ratio,
    pub locked: bool,
    /// Selection to return to when leaving full screen.
    restore: Option<Option<Rect>>,
    drag: Option<Drag>,
}

impl Selection {
    pub fn new(screen: Area) -> Self {
        Self {
            screen,
            rect: None,
            ratio: Ratio(4, 3),
            locked: false,
            restore: None,
            drag: None,
        }
    }

    pub fn is_fullscreen(&self) -> bool {
        self.restore.is_some()
    }

    /// Whether the selection covers the whole screen, chosen by the button or not.
    pub fn covers_screen(&self) -> bool {
        self.rect.is_some() && self.crop().is_none()
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn is_resizing(&self) -> bool {
        matches!(self.drag, Some(Drag::Resize { .. }))
    }

    pub fn is_moving(&self) -> bool {
        matches!(self.drag, Some(Drag::Move { .. }))
    }

    pub fn clear(&mut self) {
        *self = Self {
            ratio: self.ratio,
            locked: self.locked,
            ..Self::new(self.screen)
        };
    }

    pub fn handles(&self) -> impl Iterator<Item = Handle> + use<> {
        let locked = self.locked;
        let visible = self.rect.is_some() && !self.is_fullscreen();
        Handle::ALL
            .into_iter()
            .filter(move |handle| visible && (!locked || handle.is_corner()))
    }

    pub fn hit(&self, at: Pos) -> Hit {
        let Some(rect) = self.rect else {
            return Hit::Outside;
        };
        let near = |handle: &Handle| {
            let center = handle.position(rect);
            (center.x - at.x).abs() <= HANDLE_REACH && (center.y - at.y).abs() <= HANDLE_REACH
        };
        if let Some(handle) = self.handles().find(near) {
            Hit::Handle(handle)
        } else if contains(rect, at) {
            Hit::Inside
        } else {
            Hit::Outside
        }
    }

    pub fn press(&mut self, at: Pos) {
        self.drag = Some(match (self.hit(at), self.rect) {
            (Hit::Handle(handle), Some(from)) => {
                let center = handle.position(from);
                Drag::Resize {
                    from,
                    handle,
                    grab: pos(at.x - center.x, at.y - center.y),
                }
            }
            (Hit::Inside, Some(from)) if !self.covers_screen() => Drag::Move { from, start: at },
            _ => Drag::Pending(at),
        });
    }

    /// `lock` and `centered` are the momentary Shift and Alt modifiers.
    pub fn drag_to(&mut self, at: Pos, lock: bool, centered: bool) {
        if let Some(Drag::Pending(start)) = self.drag {
            let moved = (at.x - start.x).abs().max((at.y - start.y).abs());
            // A click must not replace the whole screen with a tiny area.
            if moved == 0. || self.covers_screen() && moved < DRAG_START {
                return;
            }
            self.restore = None;
            self.drag = Some(Drag::Resize {
                from: Rect {
                    x: start.x.round(),
                    y: start.y.round(),
                    ..Rect::default()
                },
                handle: Handle { x: 1, y: 1 },
                grab: Pos::default(),
            });
        }
        match self.drag {
            Some(Drag::Move { from, start }) => {
                let to = slide(
                    pos(from.x, from.y),
                    pos(at.x - start.x, at.y - start.y),
                    Area {
                        width: from.width,
                        height: from.height,
                    },
                    self.screen,
                );
                self.rect = Some(Rect {
                    x: to.x,
                    y: to.y,
                    ..from
                });
            }
            Some(Drag::Resize { from, handle, grab }) => {
                let lock = (self.locked || lock).then_some(self.ratio);
                let pointer = pos(at.x - grab.x, at.y - grab.y);
                self.rect = Some(resize(from, handle, pointer, self.screen, lock, centered));
            }
            _ => {}
        }
    }

    pub fn release(&mut self) -> Released {
        match self.drag.take() {
            None => Released::Nothing,
            Some(Drag::Pending(_)) if self.covers_screen() => Released::Nothing,
            Some(Drag::Pending(_)) => Released::ClickedOutside,
            Some(_) => {
                if let Some(rect) = self.rect {
                    self.set(rect);
                }
                Released::Changed
            }
        }
    }

    pub fn set(&mut self, rect: Rect) {
        let rect = settle(rect, self.screen);
        self.restore = None;
        self.rect = Some(rect);
        if !self.locked {
            self.ratio = Ratio::for_size(rect.width, rect.height);
        }
    }

    /// Applies a typed width or height, following the ratio when it is locked.
    pub fn set_size(&mut self, width: Option<f64>, height: Option<f64>) {
        let current = self.rect.unwrap_or_else(|| self.default_rect());
        let wide = |width: f64| (width, width / self.ratio.value());
        let tall = |height: f64| (height * self.ratio.value(), height);
        let clamp = |value: f64, limit: f64| value.clamp(MIN_SIZE, limit);
        let (width, height) = match (width, height) {
            (Some(width), None) if self.locked => {
                let (width, height) = wide(clamp(width, self.screen.width));
                if height > self.screen.height {
                    tall(self.screen.height)
                } else {
                    (width, height)
                }
            }
            (None, Some(height)) if self.locked => {
                let (width, height) = tall(clamp(height, self.screen.height));
                if width > self.screen.width {
                    wide(self.screen.width)
                } else {
                    (width, height)
                }
            }
            (width, height) => (
                width.unwrap_or(current.width),
                height.unwrap_or(current.height),
            ),
        };
        self.set(Rect {
            width,
            height,
            ..current
        });
    }

    pub fn set_ratio(&mut self, ratio: Ratio) {
        self.ratio = ratio;
        self.locked = true;
        let width = self.rect.unwrap_or_else(|| self.default_rect()).width;
        self.set_size(Some(width), None);
    }

    pub fn toggle_lock(&mut self) {
        self.locked = !self.locked;
        if let Some(rect) = self.rect {
            self.ratio = Ratio::for_size(rect.width, rect.height);
        }
    }

    pub fn swap(&mut self) {
        let Some(rect) = self.rect else { return };
        self.ratio = self.ratio.swapped();
        if self.locked {
            self.set_size(Some(rect.height), None);
        } else {
            self.set(Rect {
                width: rect.height,
                height: rect.width,
                ..rect
            });
        }
    }

    pub fn nudge(&mut self, x: f64, y: f64) {
        if let (Some(rect), false) = (self.rect, self.is_fullscreen()) {
            self.set(Rect {
                x: rect.x + x,
                y: rect.y + y,
                ..rect
            });
        }
    }

    pub fn toggle_fullscreen(&mut self) {
        self.drag = None;
        match self.restore.take() {
            Some(previous) => self.rect = previous,
            None => {
                self.restore = Some(self.rect);
                self.rect = Some(Rect {
                    x: 0.,
                    y: 0.,
                    width: self.screen.width,
                    height: self.screen.height,
                });
            }
        }
    }

    /// `None` records the whole display.
    pub fn crop(&self) -> Option<Rect> {
        self.rect
            .filter(|rect| rect.width < self.screen.width || rect.height < self.screen.height)
    }

    /// Centered 4:3 area for typing a size before anything was selected.
    pub fn default_rect(&self) -> Rect {
        let width = (self.screen.width * 0.2).round();
        let height = (width * 0.75).round();
        Rect {
            x: ((self.screen.width - width) / 2.).round(),
            y: ((self.screen.height - height) / 2.).round(),
            width,
            height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = Area {
        width: 1000.,
        height: 800.,
    };

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn selected(area: Rect) -> Selection {
        let mut selection = Selection::new(SCREEN);
        selection.set(area);
        selection
    }

    #[test]
    fn edges_lie_on_recorded_pixels() {
        let rect = Rect {
            x: 133.,
            y: 134.,
            width: 201.,
            height: 199.,
        };
        assert_eq!(on_pixels(rect, 1.), rect);
        assert_eq!(on_pixels(rect, 2.), rect);
        let snapped = on_pixels(rect, 1.5);
        let pixels = |value: f64| (value * 1.5 * 1000.).round() / 1000.;
        assert_eq!((pixels(snapped.x), pixels(snapped.y)), (200., 201.));
        assert_eq!(pixels(snapped.x + snapped.width), 501.);
        assert_eq!(pixels(snapped.y + snapped.height), 500.);
    }

    #[test]
    fn drags_a_new_selection_in_any_direction() {
        for (to, expected) in [
            (pos(500., 400.), rect(300., 300., 200., 100.)),
            (pos(100., 200.), rect(100., 200., 200., 100.)),
            (pos(-50., 900.), rect(0., 300., 300., 500.)),
        ] {
            let mut selection = Selection::new(SCREEN);
            selection.press(pos(300., 300.));
            selection.drag_to(to, false, false);
            assert_eq!(selection.release(), Released::Changed);
            assert_eq!(selection.rect, Some(expected));
        }
    }

    #[test]
    fn click_outside_is_not_a_selection() {
        let mut selection = selected(rect(100., 100., 100., 100.));
        selection.press(pos(500., 500.));
        assert_eq!(selection.release(), Released::ClickedOutside);
        assert_eq!(selection.rect, Some(rect(100., 100., 100., 100.)));
        assert_eq!(selection.release(), Released::Nothing);
    }

    #[test]
    fn tiny_selections_grow_to_the_minimum_on_screen() {
        let mut selection = Selection::new(SCREEN);
        selection.press(pos(995., 795.));
        selection.drag_to(pos(998., 798.), false, false);
        selection.release();
        assert_eq!(selection.rect, Some(rect(980., 780., 20., 20.)));
    }

    #[test]
    fn moving_stays_on_screen() {
        let mut selection = selected(rect(100., 100., 200., 200.));
        selection.press(pos(150., 150.));
        assert!(selection.is_moving());
        selection.drag_to(pos(2000., 0.), false, false);
        selection.release();
        assert_eq!(selection.rect, Some(rect(800., 0., 200., 200.)));
    }

    #[test]
    fn handles_keep_the_grab_offset_and_flip() {
        let mut selection = selected(rect(100., 100., 200., 200.));
        // Right edge, grabbed 3px off center.
        selection.press(pos(303., 200.));
        assert!(selection.is_resizing());
        selection.drag_to(pos(353., 500.), false, false);
        assert_eq!(selection.rect, Some(rect(100., 100., 250., 200.)));
        selection.drag_to(pos(53., 500.), false, false);
        assert_eq!(selection.rect, Some(rect(50., 100., 50., 200.)));
    }

    #[test]
    fn alt_resizes_from_the_center() {
        let mut selection = selected(rect(100., 100., 200., 200.));
        selection.press(pos(300., 300.));
        selection.drag_to(pos(350., 320.), false, true);
        assert_eq!(selection.rect, Some(rect(50., 80., 300., 240.)));
        // Limited by the nearest screen edge so it stays symmetric.
        selection.drag_to(pos(900., 320.), false, true);
        assert_eq!(selection.rect, Some(rect(0., 80., 400., 240.)));
    }

    #[test]
    fn locked_ratio_survives_screen_edges() {
        for (handle, to) in [
            (pos(300., 200.), pos(990., 790.)),
            (pos(100., 100.), pos(0., 0.)),
            (pos(300., 100.), pos(1000., 0.)),
            (pos(100., 200.), pos(0., 800.)),
        ] {
            for centered in [false, true] {
                let mut selection = selected(rect(100., 100., 200., 100.));
                selection.toggle_lock();
                assert_eq!(selection.ratio, Ratio(2, 1));
                selection.press(handle);
                selection.drag_to(to, false, centered);
                selection.release();
                let area = selection.rect.unwrap();
                assert!((area.width - area.height * 2.).abs() <= 1., "{area:?}");
                assert!(area.x >= 0. && area.y >= 0.);
                assert!(area.x + area.width <= 1000. && area.y + area.height <= 800.);
                assert_eq!(selection.ratio, Ratio(2, 1));
            }
        }
    }

    #[test]
    fn locking_hides_edge_handles() {
        let mut selection = selected(rect(100., 100., 200., 100.));
        assert_eq!(selection.handles().count(), 8);
        assert!(matches!(selection.hit(pos(200., 100.)), Hit::Handle(_)));
        selection.toggle_lock();
        assert_eq!(selection.handles().count(), 4);
        assert_eq!(selection.hit(pos(200., 100.)), Hit::Inside);
        assert_eq!(selection.hit(pos(200., 95.)), Hit::Outside);
    }

    #[test]
    fn typed_sizes_follow_the_lock_and_screen() {
        let mut selection = selected(rect(100., 100., 160., 90.));
        assert_eq!(selection.ratio, Ratio(16, 9));
        selection.set_size(Some(5000.), None);
        assert_eq!(selection.rect, Some(rect(0., 100., 1000., 90.)));
        selection.set_ratio(Ratio(1, 1));
        assert_eq!(selection.rect, Some(rect(0., 0., 800., 800.)));
        selection.set_size(None, Some(100.));
        assert_eq!(selection.rect, Some(rect(0., 0., 100., 100.)));
        selection.set_size(Some(1.), None);
        assert_eq!(selection.rect, Some(rect(0., 0., 20., 20.)));
    }

    #[test]
    fn swaps_dimensions() {
        let mut selection = selected(rect(0., 0., 900., 300.));
        selection.swap();
        assert_eq!(selection.rect, Some(rect(0., 0., 300., 800.)));
        let mut selection = selected(rect(0., 0., 900., 300.));
        selection.toggle_lock();
        selection.swap();
        assert_eq!(selection.ratio, Ratio(1, 3));
        let area = selection.rect.unwrap();
        assert!((area.width * 3. - area.height).abs() <= 2., "{area:?}");
    }

    #[test]
    fn full_screen_restores_the_previous_area() {
        let mut selection = selected(rect(1., 2., 100., 100.));
        selection.toggle_fullscreen();
        assert_eq!(selection.crop(), None);
        selection.toggle_fullscreen();
        assert_eq!(selection.crop(), Some(rect(1., 2., 100., 100.)));
        let mut empty = Selection::new(SCREEN);
        empty.toggle_fullscreen();
        empty.toggle_fullscreen();
        assert_eq!(empty.rect, None);
    }

    #[test]
    fn a_drag_selects_a_part_of_the_whole_screen() {
        let mut full = selected(rect(1., 2., 100., 100.));
        full.toggle_fullscreen();
        let covering = selected(rect(0., 0., 1000., 800.));
        for mut selection in [full, covering] {
            // Neither a click nor a trembling hand changes it.
            selection.press(pos(300., 300.));
            selection.drag_to(pos(302., 301.), false, false);
            assert_eq!(selection.release(), Released::Nothing);
            assert_eq!(selection.rect, Some(rect(0., 0., 1000., 800.)));

            selection.press(pos(300., 300.));
            selection.drag_to(pos(500., 400.), false, false);
            assert_eq!(selection.release(), Released::Changed);
            assert_eq!(selection.crop(), Some(rect(300., 300., 200., 100.)));
            assert!(!selection.is_fullscreen());
        }
    }

    #[test]
    fn maps_windows_to_displays() {
        let left = rect(0., 0., 1000., 800.);
        let right = rect(1000., -100., 500., 500.);
        let window = rect(900., 100., 400., 900.);
        assert_eq!(best_overlap(window, [left, right]), Some(1));
        assert_eq!(
            best_overlap(rect(-500., 0., 100., 100.), [left, right]),
            None
        );
        assert_eq!(to_local(window, right), Some(rect(0., 200., 300., 300.)));
        assert_eq!(to_local(left, right), None);
    }
}
