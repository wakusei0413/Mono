//! True sample-accurate Gapless playback and equal-power Crossfade source.
//!
//! Wraps the active track and an optional pre-decoded upcoming track inside a
//! single `rodio::Source`, so:
//! - With `crossfade_ms == 0`: the exact sample the active track finishes (or
//!   reaches its CUE `range_end`), sample 0 of the next track is pulled inside
//!   the same audio callback — zero silence gap, zero UI-thread round-trip.
//! - With `crossfade_ms > 0`: equal-power `cos`/`sin` crossfade blends the
//!   tail of the current track with the opening of the next track, seamlessly
//!   handing off once the fade completes.

use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use rodio::Source;
use rodio::source::{SeekError, UniformSourceIterator};

use crate::speed::{Clock, Stretch};

/// Metadata describing a single decoded track stream inside `SeamlessSource`.
#[derive(Debug, Clone, Default)]
pub struct TrackAudioMeta {
    pub generation: u64,
    pub format: Option<String>,
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_depth: Option<u8>,
    pub bitrate_kbps: Option<u32>,
    pub duration: Duration,
    pub range_start: Duration,
    pub range_end: Option<Duration>,
    /// Linear amplitude factor for this track's ReplayGain (1.0 = untouched).
    pub gain: f32,
    /// ReplayGain value in dB for signal-path display (`None` when off / absent).
    pub replay_gain_db: Option<f32>,
}

/// A decoded track ready to play immediately or seamlessly after the current track.
pub struct PreparedTrack {
    pub meta: TrackAudioMeta,
    pub clock: Arc<Clock>,
    pub source: Stretch<Box<dyn Source<Item = f32> + Send>>,
}

/// Recorded when `SeamlessSource` transitions internally from one track to the next.
#[derive(Debug, Clone)]
pub struct SeamlessTransition {
    pub from: u64,
    pub to: u64,
    pub meta: TrackAudioMeta,
}

/// Shared state between the audio thread (`Player`) and the live `SeamlessSource`.
pub struct SeamlessShared {
    pending_next: Mutex<Option<PreparedTrack>>,
    crossfade_ms: AtomicU32,
    /// When `true` (e.g. WASAPI Exclusive mode), only transition internally if
    /// the next track has the exact same sample rate and channel count so the
    /// audio thread can reopen hardware at the new native sample rate otherwise.
    lock_stream_format: AtomicBool,
    current_gain: AtomicU32,
    current_meta: Mutex<TrackAudioMeta>,
    current_clock: Mutex<Arc<Clock>>,
    transitions: Mutex<Vec<SeamlessTransition>>,
    /// Generation currently audible (updated atomically on handoff).
    active_gen: AtomicU64,
    /// Whether the active track reached its end naturally without a queued successor.
    finished_gen: AtomicU64,
}

impl SeamlessShared {
    pub fn new(initial: &PreparedTrack, crossfade_ms: u32, lock_stream_format: bool) -> Self {
        Self {
            pending_next: Mutex::new(None),
            crossfade_ms: AtomicU32::new(crossfade_ms),
            lock_stream_format: AtomicBool::new(lock_stream_format),
            current_gain: AtomicU32::new(initial.meta.gain.to_bits()),
            current_meta: Mutex::new(initial.meta.clone()),
            current_clock: Mutex::new(initial.clock.clone()),
            transitions: Mutex::new(Vec::new()),
            active_gen: AtomicU64::new(initial.meta.generation),
            finished_gen: AtomicU64::new(0),
        }
    }

    pub fn set_next(&self, next: Option<PreparedTrack>) {
        *self.pending_next.lock() = next;
    }

    pub fn set_crossfade_ms(&self, ms: u32) {
        self.crossfade_ms.store(ms.min(12_000), Ordering::Relaxed);
    }

    pub fn set_lock_stream_format(&self, lock: bool) {
        self.lock_stream_format.store(lock, Ordering::Relaxed);
    }

    pub fn set_current_gain(&self, gain: f32, replay_gain_db: Option<f32>) {
        self.current_gain.store(gain.to_bits(), Ordering::Relaxed);
        let mut meta = self.current_meta.lock();
        meta.gain = gain;
        meta.replay_gain_db = replay_gain_db;
    }

    pub fn set_speed(&self, speed: f32) {
        self.current_clock.lock().set_speed(speed);
        if let Some(next) = self.pending_next.lock().as_ref() {
            next.clock.set_speed(speed);
        }
    }

    pub fn position(&self) -> Duration {
        let meta = self.current_meta.lock();
        let abs = self.current_clock.lock().position();
        abs.saturating_sub(meta.range_start)
    }

    pub fn active_generation(&self) -> u64 {
        self.active_gen.load(Ordering::Acquire)
    }

    pub fn current_meta(&self) -> TrackAudioMeta {
        self.current_meta.lock().clone()
    }

    pub fn drain_transitions(&self) -> Vec<SeamlessTransition> {
        std::mem::take(&mut *self.transitions.lock())
    }

    pub fn finished_generation(&self) -> u64 {
        self.finished_gen.load(Ordering::Acquire)
    }
}

struct CrossfadeState {
    next_source: UniformSourceIterator<Stretch<Box<dyn Source<Item = f32> + Send>>>,
    next_clock: Arc<Clock>,
    next_meta: TrackAudioMeta,
    total_samples: u64,
    elapsed_samples: u64,
    /// True once `from -> to` transition event has been emitted (at midpoint).
    notified: bool,
}

enum ActiveStream {
    Direct(Stretch<Box<dyn Source<Item = f32> + Send>>),
    /// After a crossfade/gapless handoff whose next track had a different rate/channels.
    Adapted(UniformSourceIterator<Stretch<Box<dyn Source<Item = f32> + Send>>>),
}

impl ActiveStream {
    fn next_sample(&mut self) -> Option<f32> {
        match self {
            ActiveStream::Direct(s) => s.next(),
            ActiveStream::Adapted(s) => s.next(),
        }
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        match self {
            ActiveStream::Direct(s) => s.try_seek(pos),
            ActiveStream::Adapted(s) => s.try_seek(pos),
        }
    }
}

/// Sample-accurate Gapless + Crossfade `rodio::Source`.
pub struct SeamlessSource {
    shared: Arc<SeamlessShared>,
    channels: u16,
    sample_rate: u32,
    current: ActiveStream,
    current_clock: Arc<Clock>,
    current_meta: TrackAudioMeta,
    fading: Option<CrossfadeState>,
    sample_in_frame: usize,
    done: bool,
}

impl SeamlessSource {
    pub fn new(initial: PreparedTrack, shared: Arc<SeamlessShared>) -> Self {
        let channels = initial.meta.channels.max(1);
        let sample_rate = initial.meta.sample_rate.max(1);
        Self {
            shared,
            channels,
            sample_rate,
            current: ActiveStream::Direct(initial.source),
            current_clock: initial.clock,
            current_meta: initial.meta,
            fading: None,
            sample_in_frame: 0,
            done: false,
        }
    }

    fn current_gain(&self) -> f32 {
        f32::from_bits(self.shared.current_gain.load(Ordering::Relaxed))
    }

    fn current_reached_range_end(&self) -> bool {
        self.current_meta.range_end.is_some_and(|end| {
            self.sample_in_frame == 0
                && match &self.current {
                    ActiveStream::Direct(s) => s.reached(end),
                    ActiveStream::Adapted(_) => self.current_clock.position() >= end,
                }
        })
    }

    fn current_remaining(&self) -> Option<Duration> {
        let pos = self.current_clock.position();
        if let Some(end) = self.current_meta.range_end {
            return Some(end.saturating_sub(pos));
        }
        let dur = self.current_meta.duration;
        if dur.is_zero() {
            return None;
        }
        let rel = pos.saturating_sub(self.current_meta.range_start);
        Some(dur.saturating_sub(rel))
    }

    fn take_compatible_next(&self) -> Option<PreparedTrack> {
        let mut slot = self.shared.pending_next.lock();
        let next = slot.as_ref()?;
        if self.shared.lock_stream_format.load(Ordering::Relaxed)
            && (next.meta.sample_rate != self.sample_rate || next.meta.channels != self.channels)
        {
            return None;
        }
        slot.take()
    }

    fn promote_meta(&mut self, next_meta: TrackAudioMeta, next_clock: Arc<Clock>) {
        let from = self.current_meta.generation;
        let to = next_meta.generation;
        let speed = self.current_clock.speed();
        next_clock.set_speed(speed);
        self.shared
            .current_gain
            .store(next_meta.gain.to_bits(), Ordering::Relaxed);
        *self.shared.current_meta.lock() = next_meta.clone();
        *self.shared.current_clock.lock() = next_clock.clone();
        self.shared.active_gen.store(to, Ordering::Release);
        self.shared.transitions.lock().push(SeamlessTransition {
            from,
            to,
            meta: next_meta.clone(),
        });
        self.current_meta = next_meta;
        self.current_clock = next_clock;
    }

    fn maybe_start_crossfade(&mut self) {
        if self.fading.is_some() || self.sample_in_frame != 0 {
            return;
        }
        let cf_ms = self.shared.crossfade_ms.load(Ordering::Relaxed);
        if cf_ms == 0 || self.shared.lock_stream_format.load(Ordering::Relaxed) {
            return;
        }
        let Some(rem) = self.current_remaining() else {
            return;
        };
        let cf_dur = Duration::from_millis(cf_ms as u64);
        // Avoid crossfading very short tracks (clips shorter than 2x crossfade).
        if rem > cf_dur || self.current_meta.duration < cf_dur.saturating_mul(2) {
            return;
        }
        let Some(next) = self.take_compatible_next() else {
            return;
        };
        next.clock.set_speed(self.current_clock.speed());
        let adapted = UniformSourceIterator::new(next.source, self.channels, self.sample_rate);
        let fade_dur = rem.min(cf_dur).max(Duration::from_millis(200));
        let total_samples = ((fade_dur.as_secs_f64() * self.sample_rate as f64) as u64)
            .saturating_mul(self.channels as u64)
            .max(self.channels as u64);
        self.fading = Some(CrossfadeState {
            next_source: adapted,
            next_clock: next.clock,
            next_meta: next.meta,
            total_samples,
            elapsed_samples: 0,
            notified: false,
        });
    }

    fn try_gapless_handoff(&mut self) -> Option<f32> {
        let next = self.take_compatible_next()?;
        let same_fmt =
            next.meta.sample_rate == self.sample_rate && next.meta.channels == self.channels;
        self.promote_meta(next.meta, next.clock);
        self.current = if same_fmt {
            ActiveStream::Direct(next.source)
        } else {
            ActiveStream::Adapted(UniformSourceIterator::new(
                next.source,
                self.channels,
                self.sample_rate,
            ))
        };
        self.sample_in_frame = 0;
        let sample = self.current.next_sample()?;
        self.sample_in_frame = (self.sample_in_frame + 1) % self.channels as usize;
        Some(sample * self.current_gain())
    }
}

impl Iterator for SeamlessSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.done {
            return None;
        }

        // 1. Active equal-power crossfade between current and next track.
        if let Some(mut fade) = self.fading.take() {
            let t =
                (fade.elapsed_samples as f32 / fade.total_samples.max(1) as f32).clamp(0.0, 1.0);
            let cur_sample = if self.current_reached_range_end() {
                None
            } else {
                self.current.next_sample()
            };
            let next_sample = fade.next_source.next();
            fade.elapsed_samples += 1;

            // Announce track change at fade midpoint so UI follows smoothly.
            if !fade.notified && t >= 0.5 {
                fade.notified = true;
                self.promote_meta(fade.next_meta.clone(), fade.next_clock.clone());
            }

            let finished = cur_sample.is_none() || fade.elapsed_samples >= fade.total_samples;
            if finished {
                if !fade.notified {
                    self.promote_meta(fade.next_meta.clone(), fade.next_clock.clone());
                }
                self.current = ActiveStream::Adapted(fade.next_source);
                self.sample_in_frame = (self.sample_in_frame + 1) % self.channels as usize;
                let g = self.current_gain();
                return next_sample.map(|s| s * g).or_else(|| {
                    self.done = true;
                    self.shared
                        .finished_gen
                        .store(self.current_meta.generation, Ordering::Release);
                    None
                });
            }

            let cur_gain = if fade.notified {
                // Current meta was already promoted to next; use 1.0 or fade curve cleanly.
                (t * FRAC_PI_2).cos()
            } else {
                (t * FRAC_PI_2).cos() * self.current_gain()
            };
            let next_gain = (t * FRAC_PI_2).sin() * fade.next_meta.gain;
            let mixed =
                cur_sample.unwrap_or(0.0) * cur_gain + next_sample.unwrap_or(0.0) * next_gain;
            self.fading = Some(fade);
            self.sample_in_frame = (self.sample_in_frame + 1) % self.channels as usize;
            return Some(mixed);
        }

        // 2. Check if we should begin crossfading into a pre-queued next track.
        self.maybe_start_crossfade();
        if self.fading.is_some() {
            return self.next();
        }

        // 3. Normal sample pull from active track.
        let sample = if self.current_reached_range_end() {
            None
        } else {
            self.current.next_sample()
        };
        if let Some(s) = sample {
            self.sample_in_frame = (self.sample_in_frame + 1) % self.channels as usize;
            return Some(s * self.current_gain());
        }

        // 4. Current track ended: attempt sample-accurate gapless handoff!
        if let Some(s) = self.try_gapless_handoff() {
            return Some(s);
        }

        self.done = true;
        self.shared
            .finished_gen
            .store(self.current_meta.generation, Ordering::Release);
        None
    }
}

impl Source for SeamlessSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        // Seeking cancels any in-progress crossfade.
        self.fading = None;
        self.sample_in_frame = 0;
        self.done = false;
        self.current.try_seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ConstSource {
        value: f32,
        rate: u32,
        channels: u16,
        total: usize,
        pos: usize,
    }

    impl Iterator for ConstSource {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            if self.pos >= self.total {
                return None;
            }
            self.pos += 1;
            Some(self.value)
        }
    }

    impl Source for ConstSource {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> u16 {
            self.channels
        }
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn total_duration(&self) -> Option<Duration> {
            Some(Duration::from_secs_f64(
                (self.total / self.channels as usize) as f64 / self.rate as f64,
            ))
        }
    }

    fn make_prepared(gen_id: u64, val: f32, frames: usize, rate: u32) -> PreparedTrack {
        let clock = Arc::new(Clock::default());
        let src: Box<dyn Source<Item = f32> + Send> = Box::new(ConstSource {
            value: val,
            rate,
            channels: 2,
            total: frames * 2,
            pos: 0,
        });
        PreparedTrack {
            meta: TrackAudioMeta {
                generation: gen_id,
                format: Some("flac".into()),
                sample_rate: rate,
                channels: 2,
                bit_depth: Some(16),
                bitrate_kbps: Some(900),
                duration: Duration::from_secs_f64(frames as f64 / rate as f64),
                range_start: Duration::ZERO,
                range_end: None,
                gain: 1.0,
                replay_gain_db: None,
            },
            clock: clock.clone(),
            source: Stretch::new(src, clock, Duration::ZERO),
        }
    }

    #[test]
    fn cue_handoff_preserves_stereo_frames_and_switches_gain() {
        let mut first = make_prepared(1, 0.25, 1024, 44100);
        first.meta.range_end = Some(Duration::from_millis(10));
        let mut second = make_prepared(2, 0.0, 3, 44100);
        second.meta.gain = 0.5;
        second.meta.range_start = Duration::from_millis(10);
        second.meta.range_end = Some(Duration::from_millis(20));
        let samples: Vec<f32> = (0..1200).map(|i| (i as f32 - 600.0) / 1024.0).collect();
        second.source = Stretch::new(
            Box::new(rodio::buffer::SamplesBuffer::new(2, 44100, samples.clone())),
            second.clock.clone(),
            second.meta.range_start,
        );
        let shared = Arc::new(SeamlessShared::new(&first, 0, true));
        shared.set_next(Some(second));
        let out: Vec<_> = SeamlessSource::new(first, shared).collect();
        assert_eq!(out.len(), 1764);
        assert_eq!(&out[..882], &[0.25; 882]);
        assert!(out[882..].iter().zip(samples).all(|(a, b)| *a == b * 0.5));
    }

    #[test]
    fn gapless_transition_emits_zero_silence_samples() {
        let first = make_prepared(1, 0.25, 100, 44_100);
        let second = make_prepared(2, 0.75, 100, 44_100);
        let shared = Arc::new(SeamlessShared::new(&first, 0, false));
        shared.set_next(Some(second));

        let out: Vec<f32> = SeamlessSource::new(first, shared.clone()).collect();
        assert_eq!(out.len(), 400); // 200 stereo frames = 400 samples, zero dropped or zero-padded!
        assert!(out[..200].iter().all(|&s| (s - 0.25).abs() < 1e-6));
        assert!(out[200..].iter().all(|&s| (s - 0.75).abs() < 1e-6));

        let transitions = shared.drain_transitions();
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].from, 1);
        assert_eq!(transitions[0].to, 2);
        assert_eq!(shared.active_generation(), 2);
    }

    #[test]
    fn exclusive_format_lock_blocks_mismatched_rate_handoff() {
        let first = make_prepared(1, 0.25, 50, 44_100);
        let second = make_prepared(2, 0.75, 50, 96_000);
        let shared = Arc::new(SeamlessShared::new(&first, 0, true));
        shared.set_next(Some(second));

        let out: Vec<f32> = SeamlessSource::new(first, shared.clone()).collect();
        // Stops cleanly after track 1 so audio thread can reopen hardware at 96 kHz.
        assert_eq!(out.len(), 100);
        assert!(shared.drain_transitions().is_empty());
        assert_eq!(shared.finished_generation(), 1);
    }
}
