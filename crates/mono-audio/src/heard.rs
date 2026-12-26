//! Android keeps up to a few hundred milliseconds of sound in its own buffers
//! (more over Bluetooth). The output notes when the sound rendered so far will
//! have been heard, so that lyrics follow the ear and not the decoder.

use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Odd while a buffer is being filled.
static ROUND: AtomicU32 = AtomicU32::new(0);
/// When the filling of the latest buffer began, on [`now_ns`]'s clock.
static BEGUN_AT_NS: AtomicI64 = AtomicI64::new(0);
/// When the last rendered frame reaches the ear, on [`now_ns`]'s clock. 0 = unknown.
static HEARD_AT_NS: AtomicI64 = AtomicI64::new(0);

/// More than this is a wrong timestamp, not a slow output.
const MAX_DELAY_NS: i64 = 2_000_000_000;
/// Filling a buffer for longer than this means that it waits for the network.
const STALL_NS: i64 = 150_000_000;

/// The ear reaches `position` at `at`, which can still be ahead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Heard {
    pub position: Duration,
    pub at: Instant,
}

/// What is being heard when `rendered` is the decoder's position. Nothing before
/// `floor`, where playback began or was moved to, is heard again: until the sound
/// from there arrives, the ear waits. `None` when it cannot be told right now.
pub(crate) fn measure(
    rendered: impl Fn() -> Duration,
    floor: Duration,
    speed: f32,
) -> Option<Heard> {
    for _ in 0..20 {
        let round = ROUND.load(Ordering::Acquire);
        if round.is_multiple_of(2) {
            let position = rendered();
            let delay = latency();
            let now = Instant::now();
            if ROUND.load(Ordering::Acquire) == round {
                return Some(heard(position, delay, floor, speed, now));
            }
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    // Half a buffer says nothing. In a stall what was buffered plays out meanwhile.
    (now_ns() - BEGUN_AT_NS.load(Ordering::Acquire) > STALL_NS)
        .then(|| heard(rendered(), latency(), floor, speed, Instant::now()))
}

fn heard(rendered: Duration, delay: Duration, floor: Duration, speed: f32, now: Instant) -> Heard {
    let behind = delay.mul_f64(f64::from(speed));
    let floor = floor.min(rendered);
    if rendered >= floor + behind {
        return Heard {
            position: rendered - behind,
            at: now,
        };
    }
    Heard {
        position: floor,
        at: now + (floor + behind - rendered).div_f64(f64::from(speed.max(0.1))),
    }
}

/// From rendering a sound to hearing it. Zero where it is not known.
pub(crate) fn latency() -> Duration {
    delay(HEARD_AT_NS.load(Ordering::Acquire), now_ns())
}

fn delay(heard_at: i64, now: i64) -> Duration {
    match heard_at - now {
        ns @ 1..MAX_DELAY_NS => Duration::from_nanos(ns as u64),
        _ => Duration::ZERO,
    }
}

/// When frame 0 of a stream was (or would have been) heard. That is a constant
/// as long as no buffer runs dry, but single timestamps are off by up to a
/// hundred milliseconds in either direction: only their median counts.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) struct Origin {
    recent: [i64; Origin::WINDOW],
    len: usize,
    next: usize,
    value: Option<i64>,
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
impl Origin {
    const WINDOW: usize = 63;
    /// Fewer timestamps than this do not overrule what was known.
    const ENOUGH: usize = 7;
    /// The median itself trembles.
    const TREMOR_NS: i64 = 4_000_000;

    pub(crate) fn new() -> Self {
        Self {
            recent: [0; Self::WINDOW],
            len: 0,
            next: 0,
            value: None,
        }
    }

    /// A buffer ran dry: everything since is heard later.
    pub(crate) fn restart(&mut self) {
        self.len = 0;
        self.next = 0;
    }

    pub(crate) fn add(&mut self, origin_ns: i64) {
        self.recent[self.next] = origin_ns;
        self.next = (self.next + 1) % Self::WINDOW;
        self.len = (self.len + 1).min(Self::WINDOW);
        if self.value.is_some() && self.len < Self::ENOUGH {
            return;
        }
        let mut sorted = self.recent;
        let sorted = &mut sorted[..self.len];
        sorted.sort_unstable();
        let median = sorted[self.len / 2];
        // The first few timestamps are all there is to go by.
        let settled = self.len >= Self::ENOUGH;
        if self
            .value
            .is_none_or(|v| !settled || (median - v).abs() > Self::TREMOR_NS)
        {
            self.value = Some(median);
        }
    }

    pub(crate) fn value(&self) -> Option<i64> {
        self.value
    }
}

/// Bracket the filling of one buffer; `end` gets when its last frame is heard.
#[cfg(target_os = "android")]
pub(crate) fn begin() {
    BEGUN_AT_NS.store(now_ns(), Ordering::Release);
    ROUND.fetch_add(1, Ordering::AcqRel);
}

#[cfg(target_os = "android")]
pub(crate) fn end(heard_at_ns: i64) {
    HEARD_AT_NS.store(heard_at_ns, Ordering::Release);
    crate::meter::rendered();
    ROUND.fetch_add(1, Ordering::AcqRel);
}

/// The clock of AAudio's timestamps.
#[cfg(target_os = "android")]
pub(crate) fn now_ns() -> i64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is valid for writing.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    time.tv_sec * 1_000_000_000 + time.tv_nsec
}

/// Other platforms report no latency.
#[cfg(not(target_os = "android"))]
fn now_ns() -> i64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn only_plausible_delays_count() {
        assert_eq!(delay(0, 5), Duration::ZERO);
        assert_eq!(delay(120_000_005, 5), ms(120));
        assert_eq!(delay(9_000_000_000, 5), Duration::ZERO);
        // Nothing is known on this platform: the decoder's position is used.
        let at = Duration::from_secs(3);
        assert_eq!(measure(|| at, Duration::ZERO, 1.0).unwrap().position, at);
    }

    #[test]
    fn the_ear_waits_for_the_first_sound_after_a_seek() {
        let now = Instant::now();
        let after = |rendered| heard(ms(rendered), ms(200), ms(60_000), 1.0, now);
        // Nothing from there is heard for another 200 ms, then 150 ms.
        assert_eq!(after(60_000).position, ms(60_000));
        assert_eq!(after(60_000).at, now + ms(200));
        assert_eq!(after(60_050).at, now + ms(150));
        // Then the ear follows at its distance.
        let later = after(60_500);
        assert_eq!((later.position, later.at), (ms(60_300), now));
    }

    #[test]
    fn stray_timestamps_do_not_move_the_origin() {
        let mut origin = Origin::new();
        for i in 0..200i64 {
            let stray = match i % 5 {
                0 => 90 * MS,
                1 => -70 * MS,
                _ => i % 3 * MS,
            };
            origin.add(1_000 * MS + stray);
            if i > 10 {
                assert!((origin.value().unwrap() - 1_001 * MS).abs() <= 4 * MS);
            }
        }
    }

    #[test]
    fn a_dry_buffer_moves_the_origin_soon() {
        let mut origin = Origin::new();
        (0..100).for_each(|_| origin.add(1_000 * MS));
        origin.restart();
        assert_eq!(origin.value(), Some(1_000 * MS));
        (0..Origin::ENOUGH).for_each(|_| origin.add(1_180 * MS));
        assert_eq!(origin.value(), Some(1_180 * MS));
    }
}
