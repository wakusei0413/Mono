//! Playback speed without changing pitch (WSOLA time stretching), plus the
//! media clock the player reads its position from.
//!
//! rodio's own speed control resamples (higher speed = higher pitch), which
//! is useless for spoken audio. WSOLA cuts the input into overlapping
//! windows, places them `speed` times further apart in the input than in the
//! output, and nudges each window to where it lines up best with the
//! previous one, so voices keep their pitch.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use rodio::Source;
use rodio::source::SeekError;

/// Slowest / fastest supported speed.
pub const MIN_SPEED: f32 = 0.5;
pub const MAX_SPEED: f32 = 3.0;

/// Shared between the audio thread and the source: the speed to play at
/// and how far into the media the output has got.
#[derive(Debug)]
pub struct Clock {
    speed: AtomicU32,
    /// Media position in microseconds.
    pos_us: AtomicU64,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            speed: AtomicU32::new(1f32.to_bits()),
            pos_us: AtomicU64::new(0),
        }
    }
}

impl Clock {
    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed.load(Ordering::Relaxed))
    }

    pub fn set_speed(&self, s: f32) {
        self.speed
            .store(s.clamp(MIN_SPEED, MAX_SPEED).to_bits(), Ordering::Relaxed);
    }

    pub fn position(&self) -> Duration {
        Duration::from_micros(self.pos_us.load(Ordering::Relaxed))
    }

    fn set_position(&self, d: Duration) {
        self.pos_us.store(d.as_micros() as u64, Ordering::Relaxed);
    }
}

/// Window length, search range and correlation stride.
const WINDOW_SECS: f64 = 0.030;
const SEARCH_SECS: f64 = 0.012;
const COARSE: usize = 4;

pub struct Stretch<S: Source<Item = f32>> {
    inner: S,
    clock: Arc<Clock>,
    channels: usize,
    rate: u32,
    /// Window length `N` and output hop `N / 2`, in frames.
    window: usize,
    hop: usize,
    search: usize,
    hann: Vec<f32>,
    /// Pass-through: count frames for the clock.
    frames_out: u64,
    sample_in_frame: usize,
    /// Media frame of the clock's zero (where the last seek landed).
    base_frame: u64,
    // ---- WSOLA state (absolute frame indices from `base_frame`)
    input: VecDeque<f32>,
    input_start: u64,
    inner_done: bool,
    next_pos: f64,
    natural: Option<u64>,
    ola: Vec<f32>,
    out: VecDeque<f32>,
    active: bool,
}

impl<S: Source<Item = f32>> Stretch<S> {
    pub fn new(inner: S, clock: Arc<Clock>, start: Duration) -> Self {
        let channels = inner.channels().max(1) as usize;
        let rate = inner.sample_rate().max(1);
        let window = ((rate as f64 * WINDOW_SECS) as usize).max(64) & !1;
        let hop = window / 2;
        let hann = (0..window)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / window as f32).cos())
            .collect();
        clock.set_position(start);
        Self {
            inner,
            clock,
            channels,
            rate,
            window,
            hop,
            search: (rate as f64 * SEARCH_SECS) as usize,
            hann,
            frames_out: 0,
            sample_in_frame: 0,
            base_frame: (start.as_secs_f64() * rate as f64).round() as u64,
            input: VecDeque::new(),
            input_start: 0,
            inner_done: false,
            next_pos: 0.0,
            natural: None,
            ola: Vec::new(),
            out: VecDeque::new(),
            active: false,
        }
    }

    // The UI clock is only published every 256 frames. CUE boundaries
    // must use the exact count of completed frames at normal speed.
    pub(crate) fn reached(&self, end: Duration) -> bool {
        if self.active {
            return self.clock.position() >= end;
        }
        self.base_frame + self.frames_out >= (end.as_secs_f64() * self.rate as f64).round() as u64
    }

    fn publish(&self, frame: u64) {
        let abs = self.base_frame + frame;
        self.clock
            .set_position(Duration::from_secs_f64(abs as f64 / self.rate as f64));
    }

    fn reset(&mut self, at_frame: u64) {
        self.base_frame = at_frame;
        self.frames_out = 0;
        self.sample_in_frame = 0;
        self.input.clear();
        self.input_start = 0;
        self.inner_done = false;
        self.next_pos = 0.0;
        self.natural = None;
        self.ola.clear();
        self.out.clear();
        self.active = false;
        self.publish(0);
    }

    /// Switch to WSOLA at the current pass-through position.
    fn start_wsola(&mut self) {
        self.active = true;
        self.input.clear();
        self.input_start = self.frames_out;
        self.next_pos = self.frames_out as f64;
        self.natural = None;
        self.ola = vec![0.0; self.window * self.channels];
    }

    /// Back to pass-through once the buffered output has played: the inner
    /// source continues where the WSOLA input buffer started.
    fn stop_wsola(&mut self) -> bool {
        if !self.out.is_empty() {
            return false;
        }
        // Frames already pulled from the inner source but not played are
        // dropped; the jump is a few milliseconds.
        self.active = false;
        self.frames_out = self.input_start + (self.input.len() / self.channels) as u64;
        self.sample_in_frame = 0;
        self.input.clear();
        self.ola.clear();
        self.natural = None;
        true
    }

    fn input_end(&self) -> u64 {
        self.input_start + (self.input.len() / self.channels) as u64
    }

    fn fill_to(&mut self, frame: u64) {
        while !self.inner_done && self.input_end() < frame {
            for _ in 0..self.channels {
                match self.inner.next() {
                    Some(s) => self.input.push_back(s),
                    None => {
                        self.inner_done = true;
                        // Drop a partial frame.
                        let extra = self.input.len() % self.channels;
                        for _ in 0..extra {
                            self.input.pop_back();
                        }
                        break;
                    }
                }
            }
        }
    }

    #[inline]
    fn frame_mono(&self, frame: u64) -> f32 {
        let i = ((frame - self.input_start) as usize) * self.channels;
        let mut sum = 0.0;
        for c in 0..self.channels {
            sum += self.input.get(i + c).copied().unwrap_or(0.0);
        }
        sum
    }

    fn correlation(&self, cand: u64, target: u64, len: usize, step: usize) -> f32 {
        let (mut xy, mut xx) = (0.0f32, 1e-9f32);
        let mut k = 0;
        while k < len {
            let x = self.frame_mono(cand + k as u64);
            let y = self.frame_mono(target + k as u64);
            xy += x * y;
            xx += x * x;
            k += step;
        }
        xy / xx.sqrt()
    }

    /// Produce one output hop. Returns false at the end of the input.
    fn wsola_hop(&mut self, speed: f32) -> bool {
        let n = self.window as u64;
        let nominal = self.next_pos.round() as u64;
        self.fill_to(nominal + self.search as u64 + n);
        let end = self.input_end();
        if nominal >= end {
            if self.ola.is_empty() {
                return false;
            }
            // Flush what is left in the overlap buffer.
            let tail = self.ola.len() - self.hop * self.channels;
            if self.ola.iter().take(tail).any(|s| *s != 0.0) {
                self.out.extend(self.ola.drain(..tail));
                self.ola.clear();
                return true;
            }
            return false;
        }
        let lo = nominal
            .saturating_sub(self.search as u64)
            .max(self.input_start);
        let hi = (nominal + self.search as u64).min(end.saturating_sub(n).max(lo));
        let pos = match self.natural {
            Some(target) if target + self.hop as u64 <= end && hi > lo => {
                let len = self.hop;
                let mut best = (f32::MIN, nominal.clamp(lo, hi));
                let mut c = lo;
                while c <= hi {
                    let score = self.correlation(c, target, len, COARSE);
                    if score > best.0 {
                        best = (score, c);
                    }
                    c += 2;
                }
                let (from, to) = (best.1.saturating_sub(2).max(lo), (best.1 + 2).min(hi));
                for c in from..=to {
                    let score = self.correlation(c, target, len, 1);
                    if score > best.0 {
                        best = (score, c);
                    }
                }
                best.1
            }
            _ => nominal.clamp(lo, end.saturating_sub(1).max(lo)),
        };
        // Overlap-add the windowed segment.
        let base = ((pos - self.input_start) as usize) * self.channels;
        for i in 0..self.window {
            let w = self.hann[i];
            for c in 0..self.channels {
                let s = self
                    .input
                    .get(base + i * self.channels + c)
                    .copied()
                    .unwrap_or(0.0);
                self.ola[i * self.channels + c] += w * s;
            }
        }
        let emit = self.hop * self.channels;
        self.out.extend(self.ola.drain(..emit));
        self.ola.extend(std::iter::repeat_n(0.0, emit));
        self.publish(nominal);
        self.natural = Some(pos + self.hop as u64);
        self.next_pos += self.hop as f64 * speed as f64;
        // Forget input nobody can reach any more.
        let keep_from = (self.next_pos as u64)
            .saturating_sub(self.search as u64)
            .min(self.natural.unwrap_or(u64::MAX))
            .min(pos);
        if keep_from > self.input_start {
            let drop =
                ((keep_from - self.input_start) as usize * self.channels).min(self.input.len());
            self.input.drain(..drop);
            self.input_start += (drop / self.channels) as u64;
        }
        true
    }
}

impl<S: Source<Item = f32>> Iterator for Stretch<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        let speed = self.clock.speed();
        let normal = (speed - 1.0).abs() < 0.01;
        if self.active {
            if let Some(s) = self.out.pop_front() {
                return Some(s);
            }
            if !(normal && self.stop_wsola()) {
                if !self.wsola_hop(speed) {
                    return None;
                }
                return self.out.pop_front();
            }
        } else if !normal && self.sample_in_frame == 0 {
            self.start_wsola();
            if !self.wsola_hop(speed) {
                return None;
            }
            return self.out.pop_front();
        }
        let s = self.inner.next()?;
        self.sample_in_frame += 1;
        if self.sample_in_frame >= self.channels {
            self.sample_in_frame = 0;
            self.frames_out += 1;
            if self.frames_out.is_multiple_of(256) {
                self.publish(self.frames_out);
            }
        }
        Some(s)
    }
}

impl<S: Source<Item = f32>> Source for Stretch<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels as u16
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        self.reset((pos.as_secs_f64() * self.rate as f64).round() as u64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    fn sine(secs: f32, rate: u32) -> SamplesBuffer {
        let n = (secs * rate as f32) as usize;
        let data: Vec<f32> = (0..n)
            .flat_map(|i| {
                let s = (i as f32 * 440.0 * 2.0 * std::f32::consts::PI / rate as f32).sin();
                [s, s]
            })
            .collect();
        SamplesBuffer::new(2, rate, data)
    }

    #[test]
    fn normal_speed_is_bit_exact() {
        let clock = Arc::new(Clock::default());
        let out: Vec<f32> = Stretch::new(sine(0.1, 8000), clock, Duration::ZERO).collect();
        let want: Vec<f32> = sine(0.1, 8000).collect();
        assert_eq!(out, want);
    }

    #[test]
    fn double_speed_halves_length_and_moves_clock() {
        let clock = Arc::new(Clock::default());
        clock.set_speed(2.0);
        let out: Vec<f32> = Stretch::new(sine(2.0, 8000), clock.clone(), Duration::ZERO).collect();
        let frames = out.len() / 2;
        assert!((7000..=9000).contains(&frames), "{frames} frames");
        assert!(clock.position() > Duration::from_millis(1800));
        // Same pitch: the zero crossings stay ~880 per second of output.
        let crossings = out
            .chunks(2)
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|w| (w[0][0] < 0.0) != (w[1][0] < 0.0))
            .count() as f32;
        let per_sec = crossings / (frames as f32 / 8000.0);
        assert!((800.0..960.0).contains(&per_sec), "{per_sec} crossings/s");
    }

    #[test]
    fn speed_switch_and_seek_preserve_clock() {
        let clock = Arc::new(Clock::default());
        let mut s = Stretch::new(sine(4.0, 8000), clock.clone(), Duration::ZERO);
        // Play 0.5s at 1.0x.
        for _ in 0..(4000 * 2) {
            assert!(s.next().is_some());
        }
        assert!((450..=550).contains(&clock.position().as_millis()));
        // Switch to 2.0x and play ~0.5s of output (~1.0s of media).
        clock.set_speed(2.0);
        for _ in 0..(4000 * 2) {
            assert!(s.next().is_some());
        }
        assert!(clock.position() > Duration::from_millis(1200));
        // Seek to 2.0s and switch back to 1.0x.
        s.try_seek(Duration::from_secs(2)).unwrap();
        assert_eq!(clock.position(), Duration::from_secs(2));
        clock.set_speed(1.0);
        for _ in 0..(2000 * 2) {
            assert!(s.next().is_some());
        }
        assert!((2200..=2300).contains(&clock.position().as_millis()));
    }
}
