//! Unified motion foundation for the desktop client.
//!
//! Everything that moves in Mono — page transitions, drawers, hover feedback,
//! lyric following and wheel gliding — draws from the primitives in this
//! module so that motion feels like one continuous system instead of a pile of
//! unrelated CSS-style transitions.
//!
//! Design rules (osu!stable / osu!lazer craft, not just high FPS):
//! - **Absolute time, never frame counting.** Fixed-duration tweens sample a
//!   monotonic clock; continuous motion integrates a real delta time in
//!   seconds. A 240 Hz display must not run an animation four times faster.
//! - **Interrupt from the visible state.** `Tween::retarget` and
//!   `Spring::retarget` keep the current value *and velocity*, so a second
//!   click never snaps back to a preset start pose.
//! - **Fast attack, precise landing.** The default curve is an ease-out quint;
//!   springs are critically damped by default — no cartoon bounce.
//! - **One global accessibility switch.** `reduce_motion` collapses animated
//!   transitions to a single frame without breaking any state machine.
//!
//! This is a toolkit: a few curves/presets are intentionally kept available to
//! call sites that do not exist yet (and are covered by unit tests), so the
//! binary build silences `dead_code` for this module only.

#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{SpringConfig, Window};
use gpui_motion::{ChannelTransitions, MotionState, Transition};

// ─────────────────────────────────────────────────────────────────────────────
// Accessibility: reduced motion
// ─────────────────────────────────────────────────────────────────────────────

static REDUCED_MOTION: AtomicBool = AtomicBool::new(false);

/// Enable or disable the global reduced-motion mode. Mirrored from the
/// persisted `MonoTheme::reduce_motion` setting at startup and on every edit.
pub fn set_reduced_motion(reduced: bool) {
    REDUCED_MOTION.store(reduced, Ordering::Relaxed);
}

pub fn reduced_motion() -> bool {
    REDUCED_MOTION.load(Ordering::Relaxed)
}

/// Maximum elapsed time a single rendered frame may advance a [`SpringValue`].
/// Prevents a cold-start hitch or OS stall from teleporting a transition straight
/// to its settled state (matching [`FrameClock::tick`]).
const MAX_SPRING_FRAME_DT: Duration = Duration::from_millis(50);

/// A scalar spring driven by GPUI's frame clock. The calculation core of
/// gpui-motion works with Mono's existing GPUI backend.
pub struct SpringValue {
    state: MotionState,
    transition: Transition,
    sim_now: Instant,
    last_sample: Option<Instant>,
}

impl SpringValue {
    /// `response` is the natural angular frequency in radians per second.
    pub fn critically_damped(response: f32) -> Self {
        let now = Instant::now();
        Self {
            state: MotionState::new(&[0.], &[0.]),
            transition: gpui_motion::Spring::new(response * response, 2. * response)
                .rest(0.004, 0.045)
                .into(),
            sim_now: now,
            last_sample: Some(now),
        }
    }

    pub fn sample(&mut self, target: f32, window: &Window) -> f32 {
        let now = Instant::now();
        let sim_now = self.advance_sim_now(now);
        let value = self.sample_at(target, sim_now, reduced_motion());
        if self.is_moving() {
            window.request_animation_frame();
        }
        value
    }

    fn advance_sim_now(&mut self, now: Instant) -> Instant {
        let sim_now = match self.last_sample.replace(now) {
            Some(prev) if self.is_moving() => {
                let dt = now.saturating_duration_since(prev).min(MAX_SPRING_FRAME_DT);
                self.sim_now + dt
            }
            _ => now,
        };
        self.sim_now = sim_now;
        sim_now
    }

    fn sample_at(&mut self, target: f32, now: Instant, reduced: bool) -> f32 {
        advance_spring(&mut self.state, &self.transition, &[target], now, reduced);
        self.state.current()[0]
    }

    pub fn is_moving(&self) -> bool {
        !self.state.settled()
    }

    /// Immediately jump the spring to `value` with zero velocity.
    pub fn snap_to(&mut self, value: f32) {
        let now = Instant::now();
        self.state = MotionState::new(&[value], &[0.]);
        self.sim_now = now;
        self.last_sample = Some(now);
    }
}

pub(super) fn advance_spring(
    state: &mut MotionState,
    transition: &Transition,
    target: &[f32],
    now: Instant,
    reduced: bool,
) {
    // Apply elapsed time to the old target before changing direction.
    state.tick(now, ChannelTransitions::Uniform(transition));
    state.retarget_if_needed(target);
    if reduced {
        state.snap();
    }
}

/// Linear interpolation between two scalars. Shared by the home cover deck
/// and the now-playing cover flight so both use the same arithmetic.
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Smooths the coarse (100 ms) playback status clock into a monotonic
/// wall-clock estimate shared by the now-playing page and the floating
/// desktop lyrics. Both windows must show the *same* syllable at the same
/// instant, so the seek threshold and the extrapolation cap live here rather
/// than being duplicated with subtly different constants.
#[derive(Debug)]
pub struct PlaybackClock {
    status_pos_ms: u64,
    status_at: Instant,
    last_smooth_ms: u64,
    /// Continuous phase-locked estimate in seconds for jitter-free 120+ FPS sweep.
    pll_sec: f64,
    pll_last_tick: Instant,
    pll_initialized: bool,
}

impl Default for PlaybackClock {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            status_pos_ms: 0,
            status_at: now,
            last_smooth_ms: 0,
            pll_sec: 0.0,
            pll_last_tick: now,
            pll_initialized: false,
        }
    }
}

impl PlaybackClock {
    /// Snap to a fresh position (track change or explicit restart).
    pub fn reset(&mut self, pos_ms: u64) {
        let now = Instant::now();
        self.status_pos_ms = pos_ms;
        self.status_at = now;
        self.last_smooth_ms = pos_ms;
        self.pll_sec = pos_ms as f64 / 1000.0;
        self.pll_last_tick = now;
        self.pll_initialized = true;
    }

    /// Continuous phase-locked playback time in seconds. Advances strictly smoothly
    /// by wall-clock delta between audio status polls and gently pulls out drift
    /// without freezing or micro-jumping every 100 ms poll.
    pub fn smooth_position_sec(&mut self, status_pos_ms: u64, playing: bool, speed: f32) -> f64 {
        let now = Instant::now();
        if !playing {
            self.reset(status_pos_ms);
            return self.pll_sec;
        }
        if !self.pll_initialized {
            self.reset(status_pos_ms);
            return self.pll_sec;
        }
        if status_pos_ms != self.status_pos_ms {
            self.status_pos_ms = status_pos_ms;
            self.status_at = now;
        }
        let tick_dt = now
            .duration_since(self.pll_last_tick)
            .as_secs_f64()
            .clamp(0.0, 0.08);
        self.pll_last_tick = now;

        let sp = (speed as f64).clamp(0.25, 4.0);
        let since_poll = now
            .duration_since(self.status_at)
            .as_secs_f64()
            .min(MAX_EXTRAPOLATION_MS as f64 / 1000.0);
        let audio_ref = status_pos_ms as f64 / 1000.0 + since_poll * sp;

        // Advance continuously at playback speed, then softly phase-lock to audio_ref.
        self.pll_sec += tick_dt * sp;
        let err = audio_ref - self.pll_sec;
        if err.abs() > SEEK_THRESHOLD_MS as f64 / 1000.0 {
            self.pll_sec = audio_ref;
        } else if tick_dt > 0.0 {
            // Soft PLL pull (~180ms time constant) prevents 100ms poll micro-stutters.
            let pull = 1.0 - (-tick_dt * 5.5).exp();
            // Never step backwards on tiny audio jitter.
            let next = self.pll_sec + err * pull;
            if next >= self.pll_sec {
                self.pll_sec = next;
            }
        }
        self.last_smooth_ms = (self.pll_sec * 1000.0).round().max(0.0) as u64;
        self.pll_sec
    }

    /// Advance between status polls. A seek/restart larger than 350 ms snaps
    /// immediately; otherwise the estimate is monotonic so jitter never pulls
    /// a karaoke sweep backwards. The 480 ms cap avoids a huge jump when the
    /// app resumes from a suspended window.
    pub fn smooth_position_ms(&mut self, status_pos_ms: u64, playing: bool, speed: f32) -> u64 {
        if !playing {
            self.reset(status_pos_ms);
            return status_pos_ms;
        }
        if status_pos_ms != self.status_pos_ms {
            self.status_pos_ms = status_pos_ms;
            self.status_at = Instant::now();
            if status_pos_ms.abs_diff(self.last_smooth_ms) > SEEK_THRESHOLD_MS {
                self.last_smooth_ms = status_pos_ms;
            }
        }
        let elapsed_ms = (self.status_at.elapsed().as_secs_f64() * speed as f64 * 1000.0) as u64;
        let raw = self
            .status_pos_ms
            .saturating_add(elapsed_ms.min(MAX_EXTRAPOLATION_MS));
        let smooth = if raw.abs_diff(self.last_smooth_ms) > SEEK_THRESHOLD_MS {
            raw
        } else {
            raw.max(self.last_smooth_ms)
        };
        self.last_smooth_ms = smooth;
        smooth
    }
}

const SEEK_THRESHOLD_MS: u64 = 350;
const MAX_EXTRAPOLATION_MS: u64 = 480;

/// Duration actually used for a transition: one frame when the user asked for
/// reduced motion, the requested duration otherwise. Keeping a non-zero
/// duration preserves GPUI's animation lifecycle and completion callbacks.
pub fn motion_duration(requested: Duration) -> Duration {
    if reduced_motion() {
        Duration::from_millis(1)
    } else {
        requested
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Timing tokens
// ─────────────────────────────────────────────────────────────────────────────

/// Named durations. Call sites should use these instead of sprinkling magic
/// millisecond literals; individual properties can still multiply a token by
/// a small factor when they need to lead or trail the main motion.
pub mod duration {
    use super::Duration;

    pub const INSTANT: Duration = Duration::from_millis(90);
    pub const HOVER: Duration = Duration::from_millis(120);
    pub const PRESS: Duration = Duration::from_millis(80);
    pub const RELEASE: Duration = Duration::from_millis(140);
    pub const SELECT: Duration = Duration::from_millis(200);
    pub const LIST: Duration = Duration::from_millis(240);
    pub const PAGE: Duration = Duration::from_millis(160);
    pub const SIDEBAR: Duration = Duration::from_millis(280);
    pub const DIALOG_IN: Duration = Duration::from_millis(200);
    pub const DIALOG_OUT: Duration = Duration::from_millis(140);
    pub const TOOLTIP: Duration = Duration::from_millis(100);
    /// Decorative click halo.
    pub const HALO: Duration = Duration::from_millis(380);
    pub const ROW_ENTER: Duration = Duration::from_millis(280);
}

/// Legacy alias used by the routed page fade.
pub const PAGE_DURATION: Duration = duration::PAGE;

// ─────────────────────────────────────────────────────────────────────────────
// Easing functions — `f32 -> f32` on normalized 0..=1 progress
// ─────────────────────────────────────────────────────────────────────────────

pub type Easing = fn(f32) -> f32;

pub fn linear(t: f32) -> f32 {
    t.clamp(0., 1.)
}

/// `1 - (1-t)^2`. Gentle landing for tiny press feedback.
pub fn out_quad(t: f32) -> f32 {
    let u = 1. - t.clamp(0., 1.);
    1. - u * u
}

/// `1 - (1-t)^3`. The workhorse for hover and short reveal feedback.
pub fn out_cubic(t: f32) -> f32 {
    let u = 1. - t.clamp(0., 1.);
    1. - u * u * u
}

/// `1 - (1-t)^4`. Selection indicators and page entrances.
pub fn out_quart(t: f32) -> f32 {
    let u = 1. - t.clamp(0., 1.);
    1. - u * u * u * u
}

/// Exact osu!lazer `OutQuint`: `1 - (1-t)^5`.
/// Rapid burst at t=0 followed by an ultra-smooth deceleration tail.
pub fn out_quint(t: f32) -> f32 {
    let u = 1. - t.clamp(0., 1.);
    1. - u * u * u * u * u
}

/// Exact osu!lazer `OutExpo`: `1 - 2^(-10t)`.
/// Weightless, instantaneous punch for click halos and micro-transitions.
pub fn out_expo(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t >= 1. {
        1.
    } else {
        1. - 2f32.powf(-10. * t)
    }
}

pub fn in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t < 0.5 {
        4. * t * t * t
    } else {
        let u = -2. * t + 2.;
        1. - u * u * u / 2.
    }
}

/// `6t^5 - 15t^4 + 10t^3`: zero velocity *and* acceleration at both ends.
/// Ideal for large, automatic spatial moves that must not feel mechanical.
pub fn smoother_step(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * t * (t * (t * 6. - 15.) + 10.)
}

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

/// Fast start, long soft landing (an ease-out quint expressed as a bezier).
pub const CURVE: CubicBezier = CubicBezier::new(0.22, 1., 0.36, 1.);

/// [`CURVE`] as a plain easing function (`Animation::with_easing`).
pub fn ease(t: f32) -> f32 {
    CURVE.ease(t)
}

/// A named duration + curve pair, with reduced-motion applied at use time.
#[derive(Debug, Clone, Copy)]
pub struct MotionSpec {
    pub duration: Duration,
    pub easing: Easing,
}

impl MotionSpec {
    pub const fn new(duration: Duration, easing: Easing) -> Self {
        Self { duration, easing }
    }

    /// Effective duration after the accessibility switch.
    pub fn duration(&self) -> Duration {
        motion_duration(self.duration)
    }
}

/// Named motion specs for the most common interactions. Single source of
/// truth for "how a button feels" across the client.
pub mod spec {
    use super::{MotionSpec, duration, out_cubic, out_quad, out_quart, out_quint};

    pub const HOVER: MotionSpec = MotionSpec::new(duration::HOVER, out_cubic);
    pub const PRESS: MotionSpec = MotionSpec::new(duration::PRESS, out_quad);
    pub const RELEASE: MotionSpec = MotionSpec::new(duration::RELEASE, out_cubic);
    pub const SELECT: MotionSpec = MotionSpec::new(duration::SELECT, out_quart);
    pub const LIST: MotionSpec = MotionSpec::new(duration::LIST, out_quint);
    pub const PAGE: MotionSpec = MotionSpec::new(duration::PAGE, out_quart);
    pub const DIALOG_IN: MotionSpec = MotionSpec::new(duration::DIALOG_IN, out_cubic);
    pub const DIALOG_OUT: MotionSpec = MotionSpec::new(duration::DIALOG_OUT, out_quad);
    pub const TOOLTIP: MotionSpec = MotionSpec::new(duration::TOOLTIP, out_quad);
}

// ─────────────────────────────────────────────────────────────────────────────
// Monotonic frame clock with a shared delta-time contract
// ─────────────────────────────────────────────────────────────────────────────

mod pixel_grid;
pub use pixel_grid::PixelGrid;

/// High-resolution monotonic clock for continuous animation. `tick()` returns
/// seconds since the previous tick, clamped so a minimized/stalled window does
/// not inject a multi-second step into a spring on resume.
#[derive(Debug, Clone, Copy)]
pub struct FrameClock {
    last: Option<Instant>,
}

impl Default for FrameClock {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameClock {
    pub const fn new() -> Self {
        Self { last: None }
    }

    /// Seconds elapsed since the last tick. The first tick uses a 60 Hz budget
    /// so a brand-new animation still moves a sensible amount on frame one.
    pub fn tick(&mut self) -> f32 {
        let now = Instant::now();
        let dt = match self.last {
            Some(last) => now.duration_since(last).as_secs_f32(),
            None => 1.0 / 60.0,
        };
        self.last = Some(now);
        // Long stalls (alt-tab, GC, debugging) must not teleport a spring.
        dt.clamp(0.0, 0.05)
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// The frame-rate-independent exponential approach requested by the motion
/// spec: `current += (target - current) * (1 - exp(-k * dt))`.
///
/// `k` is a rate in 1/seconds; larger is snappier. `dt` is seconds.
pub fn exponential_smooth(current: f32, target: f32, k: f32, dt: f32) -> f32 {
    if dt <= 0. {
        return current;
    }
    current + (target - current) * (1.0 - (-k * dt.max(0.)).exp())
}

/// Convert a "smooth time" (seconds to cover most of the distance) into the
/// rate `k` used by [`exponential_smooth`].
pub fn rate_from_smooth_time(seconds: f32) -> f32 {
    1.0 / seconds.max(0.001)
}

/// Convenience wrapper around [`exponential_smooth`] that owns its value and
/// retargets without losing continuity. Used for scroll following and other
/// continuously tracked targets.
#[derive(Debug, Clone, Copy)]
pub struct Smoother {
    value: f32,
    rate: f32,
}

impl Smoother {
    pub fn new(value: f32, rate: f32) -> Self {
        Self { value, rate }
    }

    pub fn retarget(&mut self, value: f32) {
        self.value = value;
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn advance(&mut self, target: f32, dt: f32) -> f32 {
        self.value = exponential_smooth(self.value, target, self.rate, dt);
        self.value
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate.max(0.001);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Critically damped spring (configurable damping), velocity-preserving
// ─────────────────────────────────────────────────────────────────────────────

/// A damped harmonic spring integrated with semi-implicit Euler in bounded
/// sub-steps. Frame-rate independent, naturally interruptible, and it carries
/// velocity across `retarget` — exactly what a fast reversal needs.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
    /// Natural frequency in rad/s. Higher is faster.
    omega: f32,
    /// Damping ratio: 1.0 is critically damped (no overshoot).
    zeta: f32,
}

impl Spring {
    pub fn new(value: f32) -> Self {
        Self::tuned(value, 18.0, 1.0)
    }

    pub fn tuned(value: f32, omega: f32, zeta: f32) -> Self {
        Self {
            value,
            velocity: 0.,
            target: value,
            omega: omega.max(0.001),
            zeta: zeta.max(0.0),
        }
    }

    /// Change the destination without discarding the current position or
    /// velocity: a reversal simply reverses the acceleration, it never snaps.
    pub fn retarget(&mut self, target: f32) {
        if reduced_motion() {
            self.value = target;
            self.velocity = 0.;
        }
        self.target = target;
    }

    pub fn set_target(&mut self, target: f32) {
        self.retarget(target);
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn velocity(&self) -> f32 {
        self.velocity
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// Hard-reset (e.g. when a track changes and the old momentum is stale).
    pub fn snap_to(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.;
    }

    pub fn is_settled(&self, epsilon: f32) -> bool {
        (self.value - self.target).abs() <= epsilon && self.velocity.abs() <= epsilon
    }

    /// Advance by `dt` seconds and return the new value.
    pub fn advance(&mut self, dt: f32) -> f32 {
        if dt <= 0. {
            return self.value;
        }
        if reduced_motion() {
            self.value = self.target;
            self.velocity = 0.;
            return self.value;
        }
        // Bound the sub-step so the explicit integrator stays stable even if
        // a frame is unusually long (the caller already clamps dt to 50 ms).
        let steps = ((dt / 0.004).ceil() as u32).clamp(1, 16);
        let h = dt / steps as f32;
        let omega2 = self.omega * self.omega;
        let damping = 2. * self.zeta * self.omega;
        for _ in 0..steps {
            let accel = omega2 * (self.target - self.value) - damping * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }
        self.value
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Interruptible, absolute-time eased tween
// ─────────────────────────────────────────────────────────────────────────────

/// A fixed-duration tween sampled from a monotonic clock. It can be retargeted
/// at any time: the new run begins at the *currently visible* value and keeps
/// the outgoing velocity, so rapid clicks and reversals read as one continuous
/// motion instead of a stack of restarting animations.
#[derive(Debug, Clone, Copy)]
pub struct Tween {
    from: f32,
    to: f32,
    value: f32,
    /// Velocity at the start of the current run (units / second).
    v0: f32,
    started: Instant,
    duration: Duration,
    easing: Easing,
    finished: bool,
}

impl Tween {
    pub fn new(from: f32, to: f32, duration: Duration, easing: Easing) -> Self {
        Self::with_velocity(from, to, 0., duration, easing)
    }

    pub fn with_velocity(
        from: f32,
        to: f32,
        velocity: f32,
        duration: Duration,
        easing: Easing,
    ) -> Self {
        let duration = motion_duration(duration);
        Self {
            from,
            to,
            value: from,
            v0: velocity,
            started: Instant::now(),
            duration,
            easing,
            finished: false,
        }
    }

    /// Redirect to a new destination from wherever the tween currently is.
    /// The inherited velocity is clamped so a violent reversal cannot fling
    /// the value far past the target (inertia, not a bounce).
    pub fn retarget(&mut self, to: f32, duration: Duration, easing: Easing) {
        let velocity = self.velocity();
        let value = self.value;
        let duration = motion_duration(duration);
        let span = (to - value).abs();
        let max_v = 1.5 * span / duration.as_secs_f32().max(0.001);
        let clamped = velocity.clamp(-max_v, max_v);
        *self = Self::with_velocity(value, to, clamped, duration, easing);
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Current velocity, estimated from the easing curve so a retarget can
    /// inherit the motion that is actually on screen.
    fn velocity(&self) -> f32 {
        if self.finished {
            return 0.;
        }
        let t = (self.started.elapsed().as_secs_f32() / self.duration.as_secs_f32()).min(1.);
        let secs = self.duration.as_secs_f32().max(0.001);
        let h = 1e-3_f32.min(secs * 0.05);
        let d = ((self.easing)(t + h) - (self.easing)(t - h)) / (2. * h);
        (self.to - self.from) * d / secs + self.velocity_bump_derivative(t)
    }

    /// Derivative of the decaying inertia term at normalized time `t`.
    fn velocity_bump_derivative(&self, t: f32) -> f32 {
        if self.v0 == 0. {
            return 0.;
        }
        let base_h = 1e-3_f32.min(1.0);
        let bump = |u: f32| {
            let u = u.clamp(0., 1.);
            u * (1. - u) * (1. - u)
        };
        let slope =
            (bump(t + base_h) - bump(t - base_h)) / (2. * base_h) / self.duration.as_secs_f32();
        self.v0 * slope
    }

    /// Sample at the current instant. Returns `(value, finished)`.
    pub fn sample(&mut self) -> (f32, bool) {
        if self.finished {
            return (self.to, true);
        }
        let elapsed = self.started.elapsed().as_secs_f32();
        let secs = self.duration.as_secs_f32().max(0.000_001);
        let t = (elapsed / secs).min(1.);
        if t >= 1. {
            self.value = self.to;
            self.finished = true;
            return (self.value, true);
        }
        let base = self.from + (self.to - self.from) * (self.easing)(t);
        // Velocity inherited from an interrupted tween is injected as a short
        // decaying bump: it is fully present at t=0 and vanishes (with zero
        // derivative) by t=1, leaving the precise eased landing untouched.
        let bump = t * (1. - t) * (1. - t);
        self.value = base + self.v0 * secs * bump;
        (self.value, false)
    }

    /// Sample using an externally provided `now`. Useful when several tweens
    /// must agree on the same frame time.
    pub fn sample_at(&mut self, now: Instant) -> (f32, bool) {
        let elapsed = now.saturating_duration_since(self.started).as_secs_f32();
        let secs = self.duration.as_secs_f32().max(0.000_001);
        let t = (elapsed / secs).min(1.);
        if t >= 1. {
            self.value = self.to;
            self.finished = true;
            return (self.value, true);
        }
        let base = self.from + (self.to - self.from) * (self.easing)(t);
        let bump = t * (1. - t) * (1. - t);
        self.value = base + self.v0 * secs * bump;
        (self.value, false)
    }

    /// Hard-settle without emitting motion.
    pub fn finish(&mut self) {
        self.value = self.to;
        self.finished = true;
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Frame pacing telemetry (dev: MONO_DEV_PERF=1)
// ─────────────────────────────────────────────────────────────────────────────

/// Rolling frame-interval statistics. Call `record()` once per render pass —
/// it adds no extra frames of its own, so the numbers describe the real
/// pipeline instead of the measurement harness.
#[derive(Debug, Clone)]
pub struct FrameStats {
    /// Last 600 intervals in milliseconds (10 s at 60 Hz).
    samples: Vec<f32>,
    cursor: usize,
    filled: usize,
    last: Option<Instant>,
    report_at: Instant,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FrameSummary {
    pub count: usize,
    pub avg_ms: f32,
    pub p50_ms: f32,
    pub p95_ms: f32,
    pub p99_ms: f32,
    pub max_ms: f32,
    /// Frames slower than each common refresh-rate budget.
    pub over_16_7: usize,
    pub over_8_3: usize,
    pub over_4_2: usize,
}

impl Default for FrameStats {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameStats {
    pub fn new() -> Self {
        Self {
            samples: vec![0.; 600],
            cursor: 0,
            filled: 0,
            last: None,
            report_at: Instant::now(),
        }
    }

    /// Record this frame. Returns a fresh snapshot roughly every 5 seconds so
    /// the caller can log or draw it without doing percentile work per frame.
    pub fn record(&mut self) -> Option<FrameSummary> {
        let now = Instant::now();
        if let Some(last) = self.last {
            let ms = now.duration_since(last).as_secs_f32() * 1000.;
            // Ignore idle gaps: an app that isn't animating doesn't render.
            if ms > 0.05 && ms < 100. {
                self.samples[self.cursor] = ms;
                self.cursor = (self.cursor + 1) % self.samples.len();
                self.filled = (self.filled + 1).min(self.samples.len());
            }
        }
        self.last = Some(now);
        if now.duration_since(self.report_at).as_secs_f32() >= 5. {
            self.report_at = now;
            Some(self.summary())
        } else {
            None
        }
    }

    pub fn summary(&self) -> FrameSummary {
        if self.filled == 0 {
            return FrameSummary::default();
        }
        let mut sorted = Vec::with_capacity(self.filled);
        for &v in &self.samples[..self.filled] {
            if v > 0. {
                sorted.push(v);
            }
        }
        sorted.sort_by(|a, b| a.total_cmp(b));
        if sorted.is_empty() {
            return FrameSummary::default();
        }
        let at = |q: f32| -> f32 {
            let ix = ((sorted.len() - 1) as f32 * q).round() as usize;
            sorted[ix.min(sorted.len() - 1)]
        };
        let sum: f32 = sorted.iter().sum();
        FrameSummary {
            count: sorted.len(),
            avg_ms: sum / sorted.len() as f32,
            p50_ms: at(0.50),
            p95_ms: at(0.95),
            p99_ms: at(0.99),
            max_ms: *sorted.last().unwrap(),
            over_16_7: sorted.iter().filter(|v| **v > 16.67).count(),
            over_8_3: sorted.iter().filter(|v| **v > 8.33).count(),
            over_4_2: sorted.iter().filter(|v| **v > 4.17).count(),
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// GPUI spring presets (used by `SpringAnimation` inside element styles)
// ─────────────────────────────────────────────────────────────────────────────

/// Critically-damped silky glide: fast initial response with zero cartoonish
/// overshoot. Used for hover pills, segmented sliders, switch thumbs, and
/// popover height morphs.
pub const SPRING_SILK: SpringConfig = SpringConfig::new(420., 40., 1.);

/// Slightly softer critically-damped spring for larger spatial moves
/// (scrubber preview pill, rail expansion, cover zoom).
pub const SPRING_GLIDE: SpringConfig = SpringConfig::new(320., 35., 1.);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_value_keeps_momentum_when_reversed_after_idle() {
        let mut spring = SpringValue::critically_damped(30.);
        let start = Instant::now() + Duration::from_secs(5);
        let frame = Duration::from_millis(16);
        assert_eq!(spring.sample_at(1., start, false), 0.);

        let before = spring.sample_at(1., start + frame, false);
        assert!(before > 0. && before < 1.);
        assert_eq!(spring.sample_at(0., start + frame, false), before);
        assert!(spring.sample_at(0., start + frame * 2, false) > before);
        assert_eq!(
            spring.sample_at(0., start + Duration::from_secs(1), false),
            0.
        );
        assert!(!spring.is_moving());

        assert_eq!(
            spring.sample_at(1., start + Duration::from_secs(2), true),
            1.
        );
        assert!(!spring.is_moving());
    }

    #[test]
    fn spring_value_clamps_single_frame_hitch() {
        let mut spring = SpringValue::critically_damped(23.);
        let start = Instant::now();
        let t0 = spring.advance_sim_now(start);
        assert_eq!(spring.sample_at(1., t0, false), 0.);
        assert!(spring.is_moving());

        // Simulate a 2-second cold-start stall on the first frame after retarget:
        // the spring must step forward smoothly by at most MAX_SPRING_FRAME_DT
        // rather than teleporting straight to 1.0 (hard cut).
        let t1 = spring.advance_sim_now(start + Duration::from_secs(2));
        let v1 = spring.sample_at(1., t1, false);
        assert!(v1 > 0.05 && v1 < 0.6, "expected smooth start after stall, got {v1}");
        assert!(spring.is_moving());
    }

    #[test]
    fn curves_hit_endpoints_and_are_monotonic() {
        let curves: [Easing; 8] = [
            linear,
            out_quad,
            out_cubic,
            out_quart,
            out_quint,
            out_expo,
            in_out_cubic,
            smoother_step,
        ];
        for curve in curves {
            assert!((curve(0.)).abs() < 1e-3);
            assert!((curve(1.) - 1.).abs() < 1e-3);
            let mut last = curve(0.);
            for i in 1..=100 {
                let v = curve(i as f32 / 100.);
                assert!(v >= last - 1e-4, "not monotonic at {i}");
                last = v;
            }
        }
        // Decelerating curves are well past halfway at the midpoint.
        assert!(ease(0.5) > 0.85);
        assert!(out_quint(0.5) > 0.95);
        assert!(out_expo(0.3) > 0.85);
        assert!((smoother_step(0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn cubic_bezier_linear_is_identity() {
        let linear_curve = CubicBezier::new(1. / 3., 1. / 3., 2. / 3., 2. / 3.);
        for i in 0..=10 {
            let x = i as f32 / 10.;
            assert!((linear_curve.ease(x) - x).abs() < 1e-3);
        }
    }

    #[test]
    fn exponential_smooth_is_frame_rate_independent() {
        // Simulate 1 second at 60 Hz and at 240 Hz: both must land within
        // a fraction of a percent of the analytic solution.
        let run = |dt: f32| {
            let mut value = 0f32;
            for _ in 0..(1.0 / dt).round() as usize {
                value = exponential_smooth(value, 1., 8., dt);
            }
            value
        };
        let at_60 = run(1.0 / 60.0);
        let at_240 = run(1.0 / 240.0);
        assert!((at_60 - at_240).abs() < 0.01, "{at_60} vs {at_240}");
        assert!((at_60 - (1.0 - (-8f32).exp())).abs() < 0.01);
    }

    #[test]
    fn critically_damped_spring_converges_without_overshoot() {
        let mut spring = Spring::new(0.);
        spring.retarget(1.);
        let mut max = 0f32;
        for _ in 0..240 {
            max = max.max(spring.advance(1.0 / 60.0));
        }
        assert!(spring.is_settled(1e-3));
        assert!(max <= 1.0 + 1e-3, "overshot to {max}");
    }

    #[test]
    fn spring_frame_rate_independent_and_velocity_preserving() {
        // Same target, same elapsed wall time, two refresh rates.
        let mut a = Spring::new(0.);
        let mut b = Spring::new(0.);
        a.retarget(1.);
        b.retarget(1.);
        for _ in 0..240 {
            a.advance(1.0 / 60.0);
            b.advance(1.0 / 240.0);
        }
        assert!((a.value() - b.value()).abs() < 1e-2);
        assert!((a.value() - 1.).abs() < 1e-2);

        // Reverse while still moving: retarget keeps the value and velocity,
        // so the spring passes through the old value before settling at -1.
        let mut reversed = Spring::new(0.);
        reversed.retarget(1.);
        for _ in 0..3 {
            reversed.advance(1.0 / 60.0);
        }
        let before = reversed.value();
        reversed.retarget(-1.);
        assert_eq!(reversed.value(), before);
        assert!(reversed.velocity() > 0., "outgoing velocity was discarded");
        for _ in 0..240 {
            reversed.advance(1.0 / 60.0);
        }
        assert!((reversed.value() + 1.).abs() < 1e-2);
    }

    #[test]
    fn tween_never_jumps_on_retarget_and_inherits_velocity() {
        let mut tween = Tween::new(0., 1., Duration::from_millis(400), out_quint);
        std::thread::sleep(Duration::from_millis(80));
        let (mid, done) = tween.sample();
        assert!(!done && mid > 0. && mid < 1.);
        tween.retarget(0., Duration::from_millis(400), out_quint);
        // The very next sample must still be at the visible position.
        let (after, _) = tween.sample();
        assert!((after - mid).abs() < 1e-3, "jumped {mid} -> {after}");
        assert!(tween.velocity() < 0., "reversal lost incoming velocity");
        std::thread::sleep(Duration::from_millis(420));
        let (end, done) = tween.sample();
        assert!(done && end == 0.);
    }

    #[test]
    fn playback_clock_is_monotonic_and_snaps_on_seek() {
        let mut clock = PlaybackClock::default();
        clock.reset(1_000);
        // Simulated stall: the estimate must stay close to the status clock.
        let first = clock.smooth_position_ms(1_100, true, 1.0);
        assert!((1_100..1_600).contains(&first), "unexpected {first}");
        // A small backward jitter from the polled clock must not move back.
        let second = clock.smooth_position_ms(1_090, true, 1.0);
        assert!(second >= first, "clock went backwards: {first} -> {second}");
        // A seek jumps to the new position immediately.
        let seek = clock.smooth_position_ms(50_000, true, 1.0);
        assert_eq!(seek, 50_000);
        // Pausing pins the clock to the reported position.
        assert_eq!(clock.smooth_position_ms(50_000, false, 1.0), 50_000);
    }

    #[test]
    fn reduced_motion_collapses_duration_and_springs() {
        set_reduced_motion(true);
        assert_eq!(motion_duration(duration::PAGE), Duration::from_millis(1));
        let mut spring = Spring::new(0.);
        spring.retarget(1.);
        assert_eq!(spring.value(), 1.);
        let tween = Tween::new(0., 1., duration::PAGE, out_quint);
        assert_eq!(tween.duration, Duration::from_millis(1));
        set_reduced_motion(false);
    }
}
