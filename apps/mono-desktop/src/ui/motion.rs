//! The one transition curve every page switch and panel slide uses.
//!
//! Transitions are time-boxed: frames are requested only while one runs, and
//! a page switch only changes opacity, never layout.

use std::time::Duration;

/// CSS-style `cubic-bezier(x1, y1, x2, y2)` easing.
#[derive(Debug, Clone, Copy)]
pub struct CubicBezier {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

impl CubicBezier {
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    fn sample(a1: f32, a2: f32, t: f32) -> f32 {
        let u = 1. - t;
        3. * u * u * t * a1 + 3. * u * t * t * a2 + t * t * t
    }

    fn slope(a1: f32, a2: f32, t: f32) -> f32 {
        let u = 1. - t;
        3. * u * u * a1 + 6. * u * t * (a2 - a1) + 3. * t * t * (1. - a2)
    }

    /// Eased progress for linear progress `x` in `0..=1`.
    pub fn ease(&self, x: f32) -> f32 {
        if x <= 0. {
            return 0.;
        }
        if x >= 1. {
            return 1.;
        }
        // Solve x(t) = x: Newton first, bisection if it stalls.
        let mut t = x;
        for _ in 0..6 {
            let err = Self::sample(self.x1, self.x2, t) - x;
            if err.abs() < 1e-5 {
                return Self::sample(self.y1, self.y2, t);
            }
            let d = Self::slope(self.x1, self.x2, t);
            if d.abs() < 1e-6 {
                break;
            }
            t -= err / d;
        }
        let (mut lo, mut hi) = (0f32, 1f32);
        t = x;
        for _ in 0..24 {
            let v = Self::sample(self.x1, self.x2, t);
            if (v - x).abs() < 1e-5 {
                break;
            }
            if v < x {
                lo = t;
            } else {
                hi = t;
            }
            t = (lo + hi) / 2.;
        }
        Self::sample(self.y1, self.y2, t)
    }
}

/// Fast start, long soft landing (ease-out quint).
pub const CURVE: CubicBezier = CubicBezier::new(0.22, 1., 0.36, 1.);

/// [`CURVE`] as a plain easing function (`Animation::with_easing`).
pub fn ease(t: f32) -> f32 {
    CURVE.ease(t)
}

/// Page switch: the incoming page fades in, in place.
pub const PAGE_DURATION: Duration = Duration::from_millis(220);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_hits_endpoints_and_is_monotonic() {
        assert_eq!(ease(0.), 0.);
        assert_eq!(ease(1.), 1.);
        let mut last = 0.;
        for i in 1..=100 {
            let v = ease(i as f32 / 100.);
            assert!(v >= last - 1e-4, "not monotonic at {i}");
            last = v;
        }
        // Decelerating: well past halfway at the midpoint.
        assert!(ease(0.5) > 0.85);
    }

    #[test]
    fn linear_control_points_are_identity() {
        let linear = CubicBezier::new(1. / 3., 1. / 3., 2. / 3., 2. / 3.);
        for i in 0..=10 {
            let x = i as f32 / 10.;
            assert!((linear.ease(x) - x).abs() < 1e-3);
        }
    }
}
