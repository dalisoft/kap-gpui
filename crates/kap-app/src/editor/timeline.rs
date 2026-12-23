//! Trim range and position math, free of UI and clocks.

/// Shortest clip a user can trim to.
const MIN_LENGTH: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trim {
    pub start: f64,
    pub end: f64,
    pub duration: f64,
}

impl Trim {
    pub fn new(duration: f64) -> Self {
        let duration = if duration.is_finite() {
            duration.max(0.)
        } else {
            0.
        };
        Self {
            start: 0.,
            end: duration,
            duration,
        }
    }

    fn min_length(&self) -> f64 {
        MIN_LENGTH.min(self.duration)
    }

    pub fn length(&self) -> f64 {
        self.end - self.start
    }

    pub fn is_full(&self) -> bool {
        self.start <= 0. && self.end >= self.duration
    }

    pub fn set_start(&mut self, time: f64) {
        if time.is_finite() {
            self.start = time.min(self.end - self.min_length()).max(0.);
        }
    }

    pub fn set_end(&mut self, time: f64) {
        if time.is_finite() {
            self.end = time.max(self.start + self.min_length()).min(self.duration);
        }
    }

    pub fn clamp(&self, time: f64) -> f64 {
        if time.is_finite() {
            time.max(self.start).min(self.end)
        } else {
            self.start
        }
    }

    pub fn contains(&self, time: f64) -> bool {
        (self.start..=self.end).contains(&time)
    }

    /// 0..=1 along the whole video.
    pub fn fraction(&self, time: f64) -> f32 {
        if self.duration > 0. {
            (time / self.duration).clamp(0., 1.) as f32
        } else {
            0.
        }
    }

    pub fn time_at(&self, fraction: f32) -> f64 {
        f64::from(fraction.clamp(0., 1.)) * self.duration
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_never_cross() {
        let mut trim = Trim::new(10.);
        assert!(trim.is_full());
        trim.set_end(4.);
        trim.set_start(8.);
        assert!((trim.start - 3.9).abs() < 1e-9);
        trim.set_end(0.);
        assert!((trim.end - 4.).abs() < 1e-9);
        trim.set_start(-5.);
        trim.set_end(99.);
        assert!(trim.is_full());
        trim.set_start(f64::NAN);
        assert_eq!(trim.start, 0.);
    }

    #[test]
    fn positions() {
        let mut trim = Trim::new(8.);
        trim.set_start(2.);
        trim.set_end(6.);
        assert_eq!(trim.length(), 4.);
        assert_eq!(trim.clamp(1.), 2.);
        assert_eq!(trim.clamp(7.), 6.);
        assert_eq!(trim.clamp(f64::NAN), 2.);
        assert!(trim.contains(2.) && !trim.contains(6.1));
        assert_eq!(trim.fraction(2.), 0.25);
        assert_eq!(trim.time_at(0.5), 4.);
        assert_eq!(trim.time_at(9.), 8.);
    }

    #[test]
    fn tiny_and_broken_durations() {
        let mut trim = Trim::new(0.05);
        trim.set_start(0.04);
        assert_eq!((trim.start, trim.end), (0., 0.05));
        let trim = Trim::new(f64::NAN);
        assert_eq!(trim.fraction(3.), 0.);
        assert_eq!(trim.length(), 0.);
    }
}
