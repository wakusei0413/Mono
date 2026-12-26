//! Lock-free real-time 3-band audio energy & beat-onset analyzer.
//!
//! Sits directly in the `rodio::Source` playback chain with zero heap
//! allocations and zero locks on the audio thread. Publishes perceptual
//! `bass`, `mid`, `high`, and `beat` envelopes into relaxed atomics so UI
//! shaders (such as the 3D optical crystal cover) can dance to the live music
//! at 60–144 FPS with negligible overhead.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use rodio::Source;

/// Snapshot of the currently playing audio's perceptual energy and beat pulse.
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioEnergy {
    /// Sub-bass / kick energy (`< 160 Hz`), normalized `0.0..=1.0`.
    pub bass: f32,
    /// Vocal / body energy (`160 Hz .. 2.2 kHz`), normalized `0.0..=1.0`.
    pub mid: f32,
    /// Air / sparkle energy (`> 2.2 kHz`), normalized `0.0..=1.0`.
    pub high: f32,
    /// Decaying beat-onset impulse (`0.0..=1.0`).
    pub beat: f32,
    /// Monotonic counter incremented on each detected beat transient.
    pub beat_seq: u32,
}

struct LiveMeterAtomics {
    bass: AtomicU32,
    mid: AtomicU32,
    high: AtomicU32,
    beat: AtomicU32,
    beat_seq: AtomicU32,
}

impl LiveMeterAtomics {
    const fn new() -> Self {
        Self {
            bass: AtomicU32::new(0),
            mid: AtomicU32::new(0),
            high: AtomicU32::new(0),
            beat: AtomicU32::new(0),
            beat_seq: AtomicU32::new(0),
        }
    }

    fn store(&self, bass: f32, mid: f32, high: f32, beat: f32, triggered: bool) {
        self.bass.store(bass.to_bits(), Ordering::Relaxed);
        self.mid.store(mid.to_bits(), Ordering::Relaxed);
        self.high.store(high.to_bits(), Ordering::Relaxed);
        self.beat.store(beat.to_bits(), Ordering::Relaxed);
        if triggered {
            self.beat_seq.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn copy(&self, energy: AudioEnergy) {
        self.store(energy.bass, energy.mid, energy.high, energy.beat, false);
        self.beat_seq.store(energy.beat_seq, Ordering::Relaxed);
    }

    fn reset(&self) {
        self.bass.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.mid.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.high.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.beat.store(0.0f32.to_bits(), Ordering::Relaxed);
    }

    fn load(&self) -> AudioEnergy {
        AudioEnergy {
            bass: f32::from_bits(self.bass.load(Ordering::Relaxed)),
            mid: f32::from_bits(self.mid.load(Ordering::Relaxed)),
            high: f32::from_bits(self.high.load(Ordering::Relaxed)),
            beat: f32::from_bits(self.beat.load(Ordering::Relaxed)),
            beat_seq: self.beat_seq.load(Ordering::Relaxed),
        }
    }
}

static LIVE_METER: LiveMeterAtomics = LiveMeterAtomics::new();

/// The latest windows. Android renders up to a few hundred milliseconds at
/// once and plays them much later (see [`crate::heard`]): what is shown must
/// come one window after the other, and with the sound.
struct History {
    windows: [LiveMeterAtomics; History::LEN],
    /// Windows measured so far.
    measured: AtomicUsize,
    /// Those of them in buffers that are complete, whose time is known.
    rendered: AtomicUsize,
}

impl History {
    /// Longer than any plausible delay at [`WINDOWS_PER_SECOND`].
    const LEN: usize = 128;

    const fn new() -> Self {
        Self {
            windows: [const { LiveMeterAtomics::new() }; Self::LEN],
            measured: AtomicUsize::new(0),
            rendered: AtomicUsize::new(0),
        }
    }

    fn push(&self, energy: AudioEnergy) {
        let at = self.measured.load(Ordering::Relaxed);
        self.windows[at % Self::LEN].copy(energy);
        self.measured.store(at + 1, Ordering::Release);
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    fn complete(&self) {
        self.rendered
            .store(self.measured.load(Ordering::Acquire), Ordering::Release);
    }

    /// The window being heard when the last complete one is heard in `delay`.
    fn heard(&self, delay: Duration) -> AudioEnergy {
        let behind = (delay.as_secs_f32() * WINDOWS_PER_SECOND) as usize;
        let last = self.rendered.load(Ordering::Acquire);
        match last.checked_sub(1 + behind.min(Self::LEN - 1)) {
            Some(at) => self.windows[at % Self::LEN].load(),
            None => AudioEnergy::default(),
        }
    }

    fn reset(&self) {
        self.windows.iter().for_each(LiveMeterAtomics::reset);
    }
}

const WINDOWS_PER_SECOND: f32 = 60.0;

static HISTORY: History = History::new();

/// The output has filled a buffer and knows when it will be heard.
#[cfg(target_os = "android")]
pub(crate) fn rendered() {
    HISTORY.complete();
}

/// The audio energy of what is being heard (lock-free).
pub fn live_audio_energy() -> AudioEnergy {
    if cfg!(target_os = "android") {
        HISTORY.heard(crate::heard::latency())
    } else {
        LIVE_METER.load()
    }
}

/// Zero the published energy levels (called when playback pauses or stops).
pub fn reset_live_audio_energy() {
    LIVE_METER.reset();
    HISTORY.reset();
}

/// Transparent `rodio::Source` wrapper that analyzes audio frames in-flight
/// without altering any sample values.
pub struct MeterSource<S> {
    inner: S,
    channels: u16,
    ch_idx: u16,
    frame_sum: f32,
    alpha_bass: f32,
    alpha_mid: f32,
    lp_bass: f32,
    lp_mid: f32,
    sq_bass: f32,
    sq_mid: f32,
    sq_high: f32,
    frames_in_window: u32,
    window_frames: u32,
    bass_avg: f32,
    prev_bass: f32,
    env_bass: f32,
    env_mid: f32,
    env_high: f32,
    env_beat: f32,
    beat_cooldown: u8,
}

impl<S: Source<Item = f32>> MeterSource<S> {
    pub fn new(inner: S) -> Self {
        let sr = inner.sample_rate().max(8_000) as f32;
        let channels = inner.channels().max(1);
        let alpha_bass = one_pole_alpha(160.0, sr);
        let alpha_mid = one_pole_alpha(2200.0, sr);
        let window_frames = (sr / WINDOWS_PER_SECOND).round().clamp(128.0, 4096.0) as u32;
        Self {
            inner,
            channels,
            ch_idx: 0,
            frame_sum: 0.0,
            alpha_bass,
            alpha_mid,
            lp_bass: 0.0,
            lp_mid: 0.0,
            sq_bass: 0.0,
            sq_mid: 0.0,
            sq_high: 0.0,
            frames_in_window: 0,
            window_frames,
            bass_avg: 0.04,
            prev_bass: 0.0,
            env_bass: 0.0,
            env_mid: 0.0,
            env_high: 0.0,
            env_beat: 0.0,
            beat_cooldown: 0,
        }
    }

    #[inline]
    fn process_mono_frame(&mut self, mono: f32) {
        if !mono.is_finite() {
            self.lp_bass = 0.0;
            self.lp_mid = 0.0;
            return;
        }
        self.lp_bass += self.alpha_bass * (mono - self.lp_bass);
        self.lp_mid += self.alpha_mid * (mono - self.lp_mid);

        let b = self.lp_bass;
        let m = self.lp_mid - self.lp_bass;
        let h = mono - self.lp_mid;

        self.sq_bass += b * b;
        self.sq_mid += m * m;
        self.sq_high += h * h;
        self.frames_in_window += 1;

        if self.frames_in_window >= self.window_frames {
            self.flush_window();
        }
    }

    fn flush_window(&mut self) {
        let inv_n = 1.0 / (self.frames_in_window.max(1) as f32);
        let rms_bass = (self.sq_bass * inv_n).sqrt();
        let rms_mid = (self.sq_mid * inv_n).sqrt();
        let rms_high = (self.sq_high * inv_n).sqrt();

        self.sq_bass = 0.0;
        self.sq_mid = 0.0;
        self.sq_high = 0.0;
        self.frames_in_window = 0;

        if !rms_bass.is_finite() || !rms_mid.is_finite() || !rms_high.is_finite() {
            self.lp_bass = 0.0;
            self.lp_mid = 0.0;
            self.bass_avg = 0.04;
            self.prev_bass = 0.0;
            self.env_bass = 0.0;
            self.env_mid = 0.0;
            self.env_high = 0.0;
            self.env_beat = 0.0;
            LIVE_METER.store(0.0, 0.0, 0.0, 0.0, false);
            return;
        }

        // Perceptual compression so quiet acoustic tracks and loud masters both feel alive.
        let norm_bass = (rms_bass * 3.1).powf(0.76).clamp(0.0, 1.0);
        let norm_mid = (rms_mid * 3.4).powf(0.78).clamp(0.0, 1.0);
        let norm_high = (rms_high * 5.2).powf(0.78).clamp(0.0, 1.0);

        // Fast attack, silky musical release.
        self.env_bass = smooth_env(self.env_bass, norm_bass, 0.52, 0.16);
        self.env_mid = smooth_env(self.env_mid, norm_mid, 0.42, 0.14);
        self.env_high = smooth_env(self.env_high, norm_high, 0.50, 0.20);

        // Adaptive bass-transient beat detector (~150 ms refractory window at 60 Hz).
        let flux = (rms_bass - self.prev_bass).max(0.0);
        self.prev_bass = rms_bass;
        let ratio = rms_bass / (self.bass_avg + 0.014);
        self.bass_avg = self.bass_avg * 0.91 + rms_bass * 0.09;

        let mut triggered = false;
        if self.beat_cooldown > 0 {
            self.beat_cooldown -= 1;
        }
        if self.beat_cooldown == 0
            && rms_bass > 0.032
            && (ratio > 1.36 || flux > self.bass_avg * 0.42 + 0.022)
        {
            let strength = ((ratio - 1.12) * 0.85 + flux * 3.2).clamp(0.32, 1.0);
            self.env_beat = self.env_beat.max(strength);
            self.beat_cooldown = 9; // ~150 ms at 60 Hz
            triggered = true;
        } else {
            self.env_beat *= 0.82;
            if self.env_beat < 0.005 {
                self.env_beat = 0.0;
            }
        }

        LIVE_METER.store(
            self.env_bass,
            self.env_mid,
            self.env_high,
            self.env_beat,
            triggered,
        );
        if cfg!(target_os = "android") {
            HISTORY.push(LIVE_METER.load());
        }
    }
}

#[inline]
fn one_pole_alpha(cutoff_hz: f32, sample_rate: f32) -> f32 {
    let rc = 1.0 / (2.0 * std::f32::consts::PI * cutoff_hz);
    let dt = 1.0 / sample_rate;
    (dt / (rc + dt)).clamp(0.0001, 0.999)
}

#[inline]
fn smooth_env(cur: f32, target: f32, attack: f32, release: f32) -> f32 {
    let k = if target > cur { attack } else { release };
    cur + (target - cur) * k
}

impl<S: Source<Item = f32>> Iterator for MeterSource<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let sample = self.inner.next()?;
        self.frame_sum += sample;
        self.ch_idx += 1;
        if self.ch_idx >= self.channels {
            let mono = self.frame_sum / (self.channels as f32);
            self.frame_sum = 0.0;
            self.ch_idx = 0;
            self.process_mono_frame(mono);
        }
        Some(sample)
    }
}

impl<S: Source<Item = f32>> Source for MeterSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.ch_idx = 0;
        self.frame_sum = 0.0;
        self.sq_bass = 0.0;
        self.sq_mid = 0.0;
        self.sq_high = 0.0;
        self.frames_in_window = 0;
        self.inner.try_seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestTone {
        samples: Vec<f32>,
        idx: usize,
        sr: u32,
    }

    impl Iterator for TestTone {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            let s = *self.samples.get(self.idx)?;
            self.idx += 1;
            Some(s)
        }
    }

    impl Source for TestTone {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> u16 {
            1
        }
        fn sample_rate(&self) -> u32 {
            self.sr
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    #[test]
    fn windows_show_when_they_are_heard() {
        let history = History::new();
        let bass = |delay_ms| history.heard(Duration::from_millis(delay_ms)).bass;
        let push = |from: u32, to: u32| {
            for i in from..to {
                history.push(AudioEnergy {
                    bass: i as f32,
                    beat_seq: i,
                    ..Default::default()
                });
            }
        };
        assert_eq!(bass(0), 0.0);
        push(1, 201);
        // The buffer is still being filled: nothing of it counts yet.
        assert_eq!(bass(0), 0.0);
        history.complete();
        push(201, 210);
        assert_eq!(bass(0), 200.0);
        // 60 windows are a second.
        assert_eq!(bass(505), 170.0);
        assert_eq!(history.heard(Duration::from_millis(505)).beat_seq, 170);
        history.reset();
        assert_eq!(bass(505), 0.0);
    }

    #[test]
    fn meter_detects_bass_kick_and_preserves_samples() {
        reset_live_audio_energy();
        let sr = 48_000u32;
        let mut samples = vec![0.0f32; sr as usize / 4]; // 250ms silence
        // Add a strong 70 Hz kick pulse for 100ms
        for i in 0..(sr as usize / 10) {
            let t = i as f32 / sr as f32;
            samples.push((2.0 * std::f32::consts::PI * 70.0 * t).sin() * 0.85);
        }
        let expected = samples.clone();
        let before_seq = live_audio_energy().beat_seq;
        let out: Vec<f32> = MeterSource::new(TestTone {
            samples,
            idx: 0,
            sr,
        })
        .collect();
        assert_eq!(out, expected);
        let energy = live_audio_energy();
        assert!(energy.bass > 0.3, "expected bass > 0.3, got {energy:?}");
        assert!(
            energy.beat_seq > before_seq,
            "expected beat_seq increment, got {energy:?}"
        );
    }
}
