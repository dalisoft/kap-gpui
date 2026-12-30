//! The key presses of a recording: which to show, where, and their picture on top of the video.

use crate::{
    editor::dimensions::Dimensions, state, ui::frame::render_image, ui::window::background,
};
use gpui::{Bounds, Context, Pixels, Point, RenderImage, Window, point, px, size};
use kap_core::keys::{Caption, Overlay, caption_at, draw, place};
use std::sync::Arc;

/// What a picture depends on.
#[derive(Clone, PartialEq)]
struct Wanted {
    text: String,
    /// Pixels of the screen per pixel of the video.
    scale: f32,
}

struct Drawn {
    image: Arc<RenderImage>,
    /// In pixels of the video.
    size: (f64, f64),
}

pub struct Keys {
    captions: Arc<Vec<Caption>>,
    video: Dimensions,
    pub shown: bool,
    center: (f64, f64),
    /// The area that the video is fitted into.
    stage: Bounds<Pixels>,
    wanted: Option<Wanted>,
    drawn: Option<Drawn>,
}

impl Keys {
    pub fn new(
        captions: Vec<Caption>,
        video: Dimensions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release_in(window, |this, window, _| {
            if let Some(drawn) = this.drawn.take() {
                let _ = window.drop_image(drawn.image);
            }
        })
        .detach();
        Self {
            captions: Arc::new(captions),
            video,
            shown: true,
            center: state::settings(cx).keys_position,
            stage: Bounds::default(),
            wanted: None,
            drawn: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.captions.is_empty()
    }

    /// What exports draw.
    pub fn overlay(&self) -> Option<Overlay> {
        (self.shown && !self.is_empty()).then(|| Overlay {
            captions: self.captions.clone(),
            frame: (self.video.width, self.video.height),
            center: self.center,
        })
    }

    pub fn set_stage(&mut self, stage: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.stage != stage {
            self.stage = stage;
            cx.notify();
        }
    }

    pub fn stage(&self) -> Bounds<Pixels> {
        self.stage
    }

    /// Points per pixel of the video, and where the video begins.
    fn fit(&self) -> (f64, Point<Pixels>) {
        let (width, height) = (f64::from(self.video.width), f64::from(self.video.height));
        let stage = self.stage.size;
        let scale = (f64::from(stage.width) / width).min(f64::from(stage.height) / height);
        let left = (f64::from(stage.width) - width * scale) / 2.;
        let top = (f64::from(stage.height) - height * scale) / 2.;
        let origin = self.stage.origin + point(px(left as f32), px(top as f32));
        (scale, origin)
    }

    /// Follows the video. Pictures are drawn in the background; until then the last one stays.
    pub fn follow(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        let (scale, _) = self.fit();
        let caption = caption_at(&self.captions, time).filter(|_| self.shown && scale > 0.);
        let wanted = caption.map(|caption| Wanted {
            text: caption.text.clone(),
            scale: scale as f32 * window.scale_factor(),
        });
        if wanted == self.wanted {
            return;
        }
        self.wanted = wanted.clone();
        let Some(wanted) = wanted else {
            return self.set_drawn(None, window);
        };
        let frame = (self.video.width, self.video.height);
        background(
            window,
            cx,
            {
                let wanted = wanted.clone();
                move || draw(&wanted.text, frame, wanted.scale)
            },
            move |this: &mut Self, picture, window, cx| {
                // The video may have moved on meanwhile.
                if this.wanted.as_ref() != Some(&wanted) {
                    return;
                }
                let drawn = picture.and_then(|mut picture| {
                    let scale = f64::from(wanted.scale);
                    let size = Dimensions {
                        width: picture.width,
                        height: picture.height,
                    };
                    for pixel in picture.rgba.as_chunks_mut::<4>().0 {
                        *pixel = straight_bgra(*pixel);
                    }
                    Some(Drawn {
                        image: render_image(size, picture.rgba)?,
                        size: (
                            f64::from(size.width) / scale,
                            f64::from(size.height) / scale,
                        ),
                    })
                });
                this.set_drawn(drawn, window);
                cx.notify();
            },
        )
        .detach();
    }

    fn set_drawn(&mut self, drawn: Option<Drawn>, window: &mut Window) {
        if let Some(old) = std::mem::replace(&mut self.drawn, drawn) {
            let _ = window.drop_image(old.image);
        }
    }

    /// The picture and its place in the window.
    pub fn picture(&self) -> Option<(Arc<RenderImage>, Bounds<Pixels>)> {
        let drawn = self.drawn.as_ref()?;
        let (scale, origin) = self.fit();
        let frame = (f64::from(self.video.width), f64::from(self.video.height));
        let (left, top) = place(drawn.size, frame, self.center);
        let points = |length: f64| px((length * scale) as f32);
        let bounds = Bounds::new(
            origin + point(points(left), points(top)),
            size(points(drawn.size.0), points(drawn.size.1)),
        );
        Some((drawn.image.clone(), bounds))
    }

    /// Moves the caption's top left corner in the window.
    pub fn move_to(&mut self, corner: Point<Pixels>, cx: &mut Context<Self>) {
        let (Some(drawn), (scale, origin)) = (&self.drawn, self.fit()) else {
            return;
        };
        let axis = |corner: Pixels, size: f64, frame: u32| {
            let frame = f64::from(frame);
            let start = (f64::from(corner) / scale).clamp(0., (frame - size).max(0.));
            (start + size / 2.) / frame
        };
        let corner = corner - origin;
        self.center = (
            axis(corner.x, drawn.size.0, self.video.width),
            axis(corner.y, drawn.size.1, self.video.height),
        );
        cx.notify();
    }

    /// Later recordings begin with the same place.
    pub fn remember_position(&self, cx: &mut Context<Self>) {
        let center = self.center;
        if state::settings(cx).keys_position != center {
            state::update_settings(cx, |settings| settings.keys_position = center);
        }
    }

    pub fn reset_position(&mut self, cx: &mut Context<Self>) {
        self.center = kap_core::settings::Settings::default().keys_position;
        self.remember_position(cx);
        cx.notify();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.shown = !self.shown;
        cx.notify();
    }
}

/// From premultiplied RGBA to what GPUI draws.
fn straight_bgra([red, green, blue, alpha]: [u8; 4]) -> [u8; 4] {
    let straight = |color: u8| match alpha {
        0 => 0,
        _ => (u32::from(color) * 255 / u32::from(alpha)).min(255) as u8,
    };
    [straight(blue), straight(green), straight(red), alpha]
}
