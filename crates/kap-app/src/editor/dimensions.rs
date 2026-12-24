//! Width and height that keep the source's aspect ratio.

pub const PERCENTAGES: [u32; 7] = [100, 75, 50, 33, 25, 20, 10];
pub const MIN_FPS: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dimensions {
    pub width: u32,
    pub height: u32,
}

fn round(value: f64, up: bool) -> u32 {
    // Without the epsilon 1080 * (16 / 9) could become 1921.
    let value = if up {
        (value - 1e-6).ceil()
    } else {
        (value + 1e-6).floor()
    };
    (value as u32).max(1)
}

impl Dimensions {
    /// `self` is the source size. The result never exceeds it.
    pub fn with_width(self, width: u32) -> Self {
        let ratio = self.ratio();
        let min = round(ratio, true).min(self.width);
        let width = width.clamp(min, self.width.max(1));
        let height = round(f64::from(width) / ratio, ratio > 1.).min(self.height.max(1));
        Self { width, height }
    }

    pub fn with_height(self, height: u32) -> Self {
        let ratio = self.ratio();
        let min = round(1. / ratio, true).min(self.height);
        let height = height.clamp(min, self.height.max(1));
        let width = round(f64::from(height) * ratio, ratio <= 1.).min(self.width.max(1));
        Self { width, height }
    }

    pub fn percent(self, percent: u32) -> Self {
        self.with_width((f64::from(self.width) * f64::from(percent) / 100.).round() as u32)
    }

    /// How large `size` is relative to `self`.
    pub fn percent_of(self, size: Self) -> u32 {
        (f64::from(size.width) / f64::from(self.width.max(1)) * 100.).round() as u32
    }

    pub fn ratio(self) -> f64 {
        f64::from(self.width.max(1)) / f64::from(self.height.max(1))
    }

    /// The size to export at until another one is chosen. Kap 3 couldn't record more than
    /// 4096 x 2304, so anything larger becomes 4K. Displays slightly above 4K's height stay sharp.
    pub fn default_export(self) -> Self {
        let (long, short) = (self.width.max(self.height), self.width.min(self.height));
        if long <= 4096 && short <= 2304 {
            return self;
        }
        let scale = (3840. / f64::from(long)).min(2160. / f64::from(short));
        self.with_width((f64::from(self.width) * scale).round() as u32)
    }

    /// Largest size with this ratio inside the box, never larger than the source and always even,
    /// for decoding at display size.
    pub fn fit(self, max_width: u32, max_height: u32) -> Self {
        let scale = (f64::from(max_width) / f64::from(self.width.max(1)))
            .min(f64::from(max_height) / f64::from(self.height.max(1)))
            .min(1.);
        let even = |value: u32| ((f64::from(value) * scale).round() as u32).max(2) & !1;
        Self {
            width: even(self.width),
            height: even(self.height),
        }
    }
}

/// Accepts a number or a simple `a op b` sum, as Kap 3 did.
pub fn parse_number(text: &str) -> Option<u32> {
    let text = text.trim();
    let value = if let Ok(value) = text.parse::<f64>() {
        value
    } else {
        let at = text.rfind(['+', '-', '*', '/']).filter(|at| *at > 0)?;
        let left: f64 = text[..at].trim().parse().ok()?;
        let right: f64 = text[at + 1..].trim().parse().ok()?;
        match text.as_bytes()[at] {
            b'+' => left + right,
            b'-' => left - right,
            b'*' => left * right,
            _ => left / right,
        }
    };
    (value.is_finite() && value >= 0.5 && value <= f64::from(u32::MAX))
        .then(|| value.round() as u32)
}

pub fn max_fps(source: f64) -> u32 {
    if source.is_finite() && source >= 1. {
        source.round() as u32
    } else {
        60
    }
}

pub fn clamp_fps(fps: u32, source: f64) -> u32 {
    let max = max_fps(source);
    fps.clamp(MIN_FPS.min(max), max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Dimensions = Dimensions {
        width: 1920,
        height: 1080,
    };

    #[test]
    fn linked() {
        assert_eq!(HD.with_width(1280).height, 720);
        assert_eq!(HD.with_height(720).width, 1280);
        assert_eq!(HD.with_width(9999), HD);
        assert_eq!(HD.with_height(9999), HD);
        assert_eq!(HD.with_width(0).width, 2);
        let tall = Dimensions {
            width: 1080,
            height: 1920,
        };
        assert_eq!(tall.with_height(960).width, 540);
        assert_eq!(tall.with_height(1).height, 2);
        assert!(tall.with_width(1).height >= 1);
    }

    #[test]
    fn percentages() {
        assert_eq!(HD.percent(100), HD);
        assert_eq!(
            HD.percent(50),
            Dimensions {
                width: 960,
                height: 540
            }
        );
        for percent in PERCENTAGES {
            assert_eq!(HD.percent_of(HD.percent(percent)), percent);
        }
    }

    #[test]
    fn exports_are_4k_at_most() {
        let export = |width, height| {
            let size = Dimensions { width, height }.default_export();
            (size.width, size.height)
        };
        assert_eq!(export(5120, 2880), (3840, 2160));
        assert_eq!(export(6016, 3384), (3840, 2160));
        assert_eq!(export(2880, 5120), (2160, 3840));
        assert_eq!(export(5120, 2160), (3840, 1620));
        for size in [(4096, 2304), (3456, 2234), (3840, 2160), (640, 480)] {
            assert_eq!(export(size.0, size.1), size);
        }
    }

    #[test]
    fn display_size() {
        assert_eq!(HD.fit(960, 960).height, 540);
        assert_eq!(HD.fit(4000, 4000), HD);
        assert_eq!(
            HD.fit(0, 0),
            Dimensions {
                width: 2,
                height: 2
            }
        );
        let odd = Dimensions {
            width: 333,
            height: 111,
        };
        assert!(odd.fit(1000, 1000).width.is_multiple_of(2));
    }

    #[test]
    fn numbers() {
        assert_eq!(parse_number(" 640 "), Some(640));
        assert_eq!(parse_number("1920/2"), Some(960));
        assert_eq!(parse_number("100 * 3"), Some(300));
        for bad in ["", "abc", "-5", "1/0", "0", "é+1", "1+é"] {
            assert_eq!(parse_number(bad), None, "{bad}");
        }
    }

    #[test]
    fn fps() {
        assert_eq!(clamp_fps(60, 29.97), 30);
        assert_eq!(clamp_fps(1, 60.), 5);
        assert_eq!(clamp_fps(30, 3.), 3);
        assert_eq!(clamp_fps(90, 0.), 60);
    }
}
