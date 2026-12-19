//! Microsecond-resolution timeline time.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::iter::Sum;
use std::ops::{Add, AddAssign, Sub};

/// Timeline ticks: 1 tick = 1 microsecond. Integer math avoids frame drift
/// when cuts land on sample boundaries from ASR word timestamps.
pub const TICKS_PER_SECOND: i64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Ticks(pub i64);

impl Ticks {
    pub const ZERO: Ticks = Ticks(0);

    pub fn from_secs(secs: f64) -> Ticks {
        Ticks((secs * TICKS_PER_SECOND as f64).round() as i64)
    }

    pub const fn from_millis(ms: i64) -> Ticks {
        Ticks(ms * 1_000)
    }

    pub fn as_secs(self) -> f64 {
        self.0 as f64 / TICKS_PER_SECOND as f64
    }

    pub fn as_millis(self) -> i64 {
        self.0 / 1_000
    }

    pub fn max_zero(self) -> Ticks {
        Ticks(self.0.max(0))
    }

    pub fn saturating_sub(self, other: Ticks) -> Ticks {
        Ticks((self.0 - other.0).max(0))
    }

    /// Map a tick to a frame index at `fps`, rounding down.
    pub fn to_frame(self, fps: f64) -> i64 {
        ((self.0 as f64 / TICKS_PER_SECOND as f64) * fps).floor() as i64
    }
}

impl Add for Ticks {
    type Output = Ticks;
    fn add(self, rhs: Ticks) -> Ticks {
        Ticks(self.0 + rhs.0)
    }
}

impl AddAssign for Ticks {
    fn add_assign(&mut self, rhs: Ticks) {
        self.0 += rhs.0;
    }
}

impl Sub for Ticks {
    type Output = Ticks;
    fn sub(self, rhs: Ticks) -> Ticks {
        Ticks(self.0 - rhs.0)
    }
}

impl Sum for Ticks {
    fn sum<I: Iterator<Item = Ticks>>(iter: I) -> Ticks {
        Ticks(iter.map(|t| t.0).sum())
    }
}

impl<'a> Sum<&'a Ticks> for Ticks {
    fn sum<I: Iterator<Item = &'a Ticks>>(iter: I) -> Ticks {
        Ticks(iter.map(|t| t.0).sum())
    }
}

impl fmt::Display for Ticks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.0 as f64 / TICKS_PER_SECOND as f64;
        write!(f, "{:.3}s", secs)
    }
}

/// A half-open time range `[start, end)` on some timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: Ticks,
    pub end: Ticks,
}

impl Span {
    pub fn new(start: Ticks, end: Ticks) -> Span {
        Span { start, end }
    }

    pub fn duration(&self) -> Ticks {
        (self.end - self.start).max_zero()
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    pub fn contains(&self, t: Ticks) -> bool {
        t >= self.start && t < self.end
    }

    pub fn overlaps(&self, other: &Span) -> bool {
        self.start < other.end && other.start < self.end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_roundtrip_secs() {
        let t = Ticks::from_secs(1.25);
        assert_eq!(t.0, 1_250_000);
        assert!((t.as_secs() - 1.25).abs() < 1e-12);
    }

    #[test]
    fn frame_mapping() {
        assert_eq!(Ticks::from_secs(2.0).to_frame(30.0), 60);
        assert_eq!(Ticks::from_secs(2.01).to_frame(30.0), 60);
    }

    #[test]
    fn span_overlap() {
        let a = Span::new(Ticks::from_millis(0), Ticks::from_millis(100));
        let b = Span::new(Ticks::from_millis(99), Ticks::from_millis(200));
        let c = Span::new(Ticks::from_millis(100), Ticks::from_millis(200));
        assert!(a.overlaps(&b));
        assert!(!a.overlaps(&c));
    }
}
