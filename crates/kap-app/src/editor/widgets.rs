//! What the editor and the exports window are drawn with, sized and colored like Kap 3's CSS.

use gpui::{
    Animation, AnimationExt, App, Bounds, BoxShadow, ClickEvent, Div, ElementId, Hsla, MouseButton,
    PathBuilder, Pixels, Point, SharedString, Stateful, Svg, Window, canvas, div, point,
    prelude::*, px, rgb, svg,
};
use std::{cell::Cell, f32::consts::TAU, rc::Rc, time::Duration};

pub mod icons {
    macro_rules! icons {
        ($($name:ident = $file:literal),* $(,)?) => {$(
            pub const $name: &[u8] =
                include_bytes!(concat!("../../assets/icons/", $file, ".svg"));
        )*};
    }
    icons! {
        BACK = "back-plain",
        CANCEL = "cancel",
        DROPDOWN = "dropdown-arrow",
        GEAR = "gear",
        MORE = "more",
        PAUSE = "pause",
        PLAY = "play",
        TOOLTIP = "tooltip",
        VOLUME_HIGH = "volume-high",
        VOLUME_OFF = "volume-off",
    }
}

/// Height of the title bar the windows draw themselves.
pub const TITLE_HEIGHT: Pixels = px(36.);
/// `--icon-color`
pub const STORM: u32 = 0x808080;
/// Behind everything in the editor, in both themes.
pub const BACKGROUND: u32 = 0x222222;

pub fn white(opacity: f32) -> Hsla {
    gpui::hsla(0., 0., 1., opacity)
}

pub fn black(opacity: f32) -> Hsla {
    gpui::hsla(0., 0., 0., opacity)
}

/// macOS hides the system's title bar, so the editor draws Kap's own. Other systems draw theirs.
/// Debug builds can look at Kap's with `KAP_TITLE_BAR=1`.
pub fn draws_title_bar() -> bool {
    cfg!(target_os = "macos")
        || (cfg!(debug_assertions) && std::env::var_os("KAP_TITLE_BAR").is_some())
}

pub fn icon(data: &'static [u8], size: f32, color: impl Into<Hsla>) -> Svg {
    svg()
        .data(data)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

/// An icon with CSS's `drop-shadow(0 1px 2px rgba(0, 0, 0, .1))`, without the blur.
pub fn shadowed_icon(data: &'static [u8], size: f32, color: impl Into<Hsla>) -> Div {
    div()
        .relative()
        .size(px(size))
        .flex_shrink_0()
        .child(icon(data, size, black(0.1)).absolute().top(px(1.)).left_0())
        .child(icon(data, size, color).absolute().top_0().left_0())
}

/// Text on the video. GPUI has no text shadow, so darker copies lie below the text.
pub fn shadowed_text(text: SharedString, shadows: &[(f32, f32, f32)]) -> Div {
    div()
        .relative()
        .children(shadows.iter().map(|(x, y, opacity)| {
            div()
                .absolute()
                .left(px(*x))
                .top(px(*y))
                .size_full()
                .text_color(black(*opacity))
                .child(text.clone())
        }))
        .child(div().relative().child(text.clone()))
}

/// The look shared by all of the option bar's controls.
pub fn control<T: Styled>(element: T) -> T {
    element
        .h(px(24.))
        .flex_shrink_0()
        .bg(white(0.1))
        .shadow(vec![
            BoxShadow::new(px(0.), px(1.), white(0.04)).inset(),
            BoxShadow::new(px(0.), px(1.), black(0.2)).blur_radius(px(2.)),
        ])
        .text_size(px(12.))
        .text_color(gpui::white())
}

pub fn button(id: impl Into<ElementId>) -> Stateful<Div> {
    control(div().id(id))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .line_height(px(12.))
        .hover(|style| style.bg(white(0.2)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Hands the bounds an element got to whoever keeps the other end.
pub fn measure(bounds: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(move |laid_out, _, _| bounds.set(laid_out), |_, _, _, _| {})
        .absolute()
        .size_full()
}

type Click = Box<dyn Fn(&mut Window, &mut App)>;

/// Turns a select's arrow into a cross.
pub struct Clear {
    pub hover: u32,
    pub on_click: Click,
}

/// Looks like a pop-up button; `open` gets the place for its menu.
pub fn select(
    id: &'static str,
    width: f32,
    label: SharedString,
    clear: Option<Clear>,
    open: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let arrow = div()
        .id("arrow")
        .w(px(18.))
        .h_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center();
    button(id)
        .relative()
        .w(px(width))
        .px(px(8.))
        .py(px(4.))
        .items_start()
        .line_height(px(14.))
        .child(measure(bounds.clone()))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(match clear {
            Some(clear) => arrow
                .group("clear")
                .child(
                    icon(icons::CANCEL, 16., rgb(STORM))
                        .group_hover("clear", |style| style.text_color(rgb(clear.hover))),
                )
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    (clear.on_click)(window, cx);
                }),
            None => arrow.child(icon(icons::DROPDOWN, 24., rgb(STORM))),
        })
        .on_click(move |_, window, cx| open(bounds.get().origin, window, cx))
}

#[derive(Clone, Copy)]
struct Arc {
    radius: f32,
    stroke: f32,
    /// Turns, clockwise from three o'clock.
    from: f32,
    length: f32,
    round: bool,
}

/// White, around the middle of an element of the given size. May reach over its edge.
fn arc(size: f32, arc: Arc) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if arc.length <= 0. {
                return;
            }
            let center = bounds.center();
            let at = |turns: f32| {
                let angle = turns * TAU;
                center + point(px(angle.cos() * arc.radius), px(angle.sin() * arc.radius))
            };
            let mut path = PathBuilder::stroke(px(arc.stroke));
            if arc.round
                && let gpui::PathStyle::Stroke(options) = &mut path.style
            {
                options.line_cap = gpui::LineCap::Round;
            }
            // A single arc can't be a whole circle.
            let half = arc.length.min(1.) / 2.;
            path.move_to(at(arc.from));
            for step in [1., 2.] {
                let radii = point(px(arc.radius), px(arc.radius));
                path.arc_to(radii, px(0.), false, true, at(arc.from + half * step));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, gpui::white());
            }
        },
    )
    .size(px(size))
}

/// Starts at twelve o'clock.
pub fn progress_circle(size: f32, fraction: f32) -> impl IntoElement {
    arc(
        size,
        Arc {
            radius: size / 2.,
            stroke: size / 12.,
            from: -0.25,
            length: fraction,
            round: false,
        },
    )
}

/// Start and length of the spinner's arc in turns. Two CSS animations at once: the circle turns
/// while its dash shrinks and grows.
fn spinner_arc(time: f32) -> (f32, f32) {
    const DASH: f32 = 50.24;
    let (turns, offset) = if time < 0.5 {
        let t = time * 2.;
        (2. * t, 10.56 + (50.24 - 10.56) * t)
    } else {
        let t = time * 2. - 1.;
        (2. + t, 50.24 + (0.66 - 50.24) * t)
    };
    (turns, ((DASH - offset) / (7. * TAU)).clamp(0., 1.))
}

pub fn spinner(id: impl Into<ElementId>, size: f32) -> impl IntoElement {
    let animation = Animation::new(Duration::from_secs(3)).repeat();
    div()
        .size(px(size))
        .with_animation(id, animation, move |element, time| {
            let (from, length) = spinner_arc(time);
            element.child(arc(
                size,
                Arc {
                    radius: size * 7. / 16.,
                    stroke: size / 16.,
                    from,
                    length,
                    round: true,
                },
            ))
        })
}

/// The three window buttons as Kap 3 draws them.
pub fn traffic_lights(
    can_fullscreen: bool,
    close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let light = |id: &'static str, border: u32, color: u32, active: u32| {
        div()
            .id(id)
            .relative()
            .size(px(12.))
            .mr(px(8.))
            .rounded_full()
            .bg(rgb(color))
            .border(px(0.5))
            .border_color(rgb(border))
            .active(move |style| style.bg(rgb(active)).border_color(rgb(active)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    };
    let symbol = |data: &'static [u8], color: u32| {
        icon(data, 12., rgb(color))
            .absolute()
            .top(px(-0.5))
            .left(px(-0.5))
            .invisible()
            .group_hover("traffic-lights", |style| style.visible())
    };
    div()
        .group("traffic-lights")
        .flex()
        .flex_shrink_0()
        .items_center()
        .ml(px(12.))
        .child(
            light("close", 0xe24640, 0xff6155, 0xc1483f)
                .child(symbol(CLOSE, 0x580300))
                .on_click(close),
        )
        .child(
            light("minimize", 0xdfa023, 0xffc008, 0xc0910a)
                .child(symbol(MINIMIZE, 0xa66400))
                .on_click(|_, window, _| window.minimize_window()),
        )
        .child(
            light("maximize", 0x1bac2c, 0x16d137, 0x119b29)
                .child(symbol(MAXIMIZE, 0x27272c))
                .child(symbol(MAXIMIZE_GAP, 0x16d137))
                .on_click(move |_, window, _| {
                    if can_fullscreen {
                        window.toggle_fullscreen();
                    }
                }),
        )
}

const CLOSE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12"><path d="M3.17 3.17L8.83 8.83M3.17 8.83L8.83 3.17" stroke="#000"/></svg>"##;
const MINIMIZE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12"><path d="M2 6H10" stroke="#000"/></svg>"##;
const MAXIMIZE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12"><rect x="3.5" y="3.5" width="5" height="5" rx="1" ry="1" stroke="#000"/></svg>"##;
const MAXIMIZE_GAP: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12"><rect x="5.5" y="1.5" width="1" height="9" transform="rotate(-45 6 6)" stroke="#000"/></svg>"##;

/// CSS's `ease-in-out`, closely enough.
pub fn ease(time: f32) -> f32 {
    let time = time.clamp(0., 1.);
    time * time * (3. - 2. * time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinner_shrinks_then_grows() {
        let length = |time| spinner_arc(time).1;
        assert!(length(0.) > 0.85);
        assert!(length(0.5) < 0.01);
        assert_eq!(length(1.), 1.);
        assert_eq!(spinner_arc(1.).0, 3.);
    }
}
