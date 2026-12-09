//! Shared motion curves and critically-damped spring presets.
//!
//! Inspired by osu!lazer (`OutQuint` / `OutExpo`) and modern desktop craft
//! (Emil Kowalski / Rauno Freiberg): instant attack with a long, weightless,
//! mathematically smooth deceleration — never sluggish, never gimmicky bounce.

use std::time::Duration;

use gpui_kit::SpringConfig;

/// Critically-damped silky glide: fast initial response with zero cartoonish
/// overshoot. Used for hover pills, segmented sliders, switch thumbs, and
/// popover height morphs.
pub const SPRING_SILK: SpringConfig = SpringConfig::new(420., 40., 1.);

/// Slightly softer critically-damped spring for larger spatial moves
/// (scrubber preview pill, rail expansion, cover lift).
pub const SPRING_GLIDE: SpringConfig = SpringConfig::new(320., 35., 1.);

/// Subtle elastic settle reserved solely for intentional tactile beats
/// (like-heart toggle, play-button press release).
pub const SPRING_TACTILE: SpringConfig = SpringConfig::new(480., 34., 1.);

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

/// Exact osu!lazer `OutQuint`: `1 - (1 - t)^5`.
/// Rapid burst of speed at t=0 followed by an ultra-smooth deceleration tail.
pub fn out_quint(t: f32) -> f32 {
    let u = 1. - t.clamp(0., 1.);
    1. - u * u * u * u * u
}

/// Exact osu!lazer `OutExpo`: `1 - 2^(-10t)`.
/// Weightless, instantaneous punch for click halos and short micro-transitions.
pub fn out_expo(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t >= 1. {
        1.
    } else {
        1. - 2f32.powf(-10. * t)
    }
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
    fn out_quint_and_out_expo_hit_endpoints() {
        assert_eq!(out_quint(0.), 0.);
        assert_eq!(out_quint(1.), 1.);
        assert!(out_quint(0.5) > 0.95);
        assert!((out_expo(0.) - 0.).abs() < 1e-3);
        assert_eq!(out_expo(1.), 1.);
        assert!(out_expo(0.3) > 0.85);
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
