//! Playback speed without changing pitch (C++ SIMD WSOLA time stretching),
//! plus the media clock the player reads its position from.
//!
//! At 1.0x speed, samples pass through bit-exact with zero buffering.
//! When speed differs from 1.0x, audio frames are processed in contiguous
//! blocks through the C++ `mono_dsp` engine (`native/mono_dsp.cpp`) using
//! SSE2-accelerated normalized cross-correlation WSOLA and Hann overlap-add.

use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use rodio::Source;
use rodio::source::SeekError;

/// Slowest / fastest supported speed.
pub const MIN_SPEED: f32 = 0.5;
pub const MAX_SPEED: f32 = 3.0;

/// Number of frames processed per FFI batch when time-stretching is active.
const PROCESS_BLOCK_FRAMES: usize = 512;

#[repr(C)]
struct MonoStretcher {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn mono_dsp_has_simd() -> i32;
    fn mono_stretch_create(sample_rate: u32, channels: u32) -> *mut MonoStretcher;
    fn mono_stretch_destroy(handle: *mut MonoStretcher);
    fn mono_stretch_reset(handle: *mut MonoStretcher, start_frame: u64);
    fn mono_stretch_set_speed(handle: *mut MonoStretcher, speed: f32);
    fn mono_stretch_push_input(handle: *mut MonoStretcher, interleaved: *const f32, frames: usize);
    fn mono_stretch_mark_eof(handle: *mut MonoStretcher);
    fn mono_stretch_input_needed(handle: *const MonoStretcher) -> usize;
    fn mono_stretch_process(
        handle: *mut MonoStretcher,
        out_interleaved: *mut f32,
        max_out_frames: usize,
        out_media_frame: *mut u64,
    ) -> usize;
    fn mono_stretch_input_end(handle: *const MonoStretcher) -> u64;
}

/// Returns whether the native C++ DSP backend was compiled with SIMD acceleration.
pub fn dsp_has_simd() -> bool {
    unsafe { mono_dsp_has_simd() != 0 }
}

struct NativeStretcher(NonNull<MonoStretcher>);

// SAFETY: `MonoStretcher` has no thread-local state and is only accessed via `&mut self`.
unsafe impl Send for NativeStretcher {}

impl NativeStretcher {
    fn new(sample_rate: u32, channels: u32) -> Option<Self> {
        let ptr = unsafe { mono_stretch_create(sample_rate, channels) };
        NonNull::new(ptr).map(Self)
    }

    fn reset(&mut self, start_frame: u64) {
        unsafe { mono_stretch_reset(self.0.as_ptr(), start_frame) };
    }

    fn set_speed(&mut self, speed: f32) {
        unsafe { mono_stretch_set_speed(self.0.as_ptr(), speed) };
    }

    fn push_input(&mut self, interleaved: &[f32], frames: usize) {
        if frames == 0 {
            return;
        }
        unsafe { mono_stretch_push_input(self.0.as_ptr(), interleaved.as_ptr(), frames) };
    }

    fn mark_eof(&mut self) {
        unsafe { mono_stretch_mark_eof(self.0.as_ptr()) };
    }

    fn input_needed(&self) -> usize {
        unsafe { mono_stretch_input_needed(self.0.as_ptr()) }
    }

    fn process(&mut self, out: &mut [f32], max_frames: usize) -> (usize, u64) {
        let mut media_frame = 0u64;
        let written = unsafe {
            mono_stretch_process(
                self.0.as_ptr(),
                out.as_mut_ptr(),
                max_frames,
                &mut media_frame,
            )
        };
        (written, media_frame)
    }

    fn input_end(&self) -> u64 {
        unsafe { mono_stretch_input_end(self.0.as_ptr()) }
    }
}

impl Drop for NativeStretcher {
    fn drop(&mut self) {
        unsafe { mono_stretch_destroy(self.0.as_ptr()) };
    }
}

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
        let safe = if s.is_finite() {
            s.clamp(MIN_SPEED, MAX_SPEED)
        } else {
            1.0
        };
        self.speed.store(safe.to_bits(), Ordering::Relaxed);
    }

    pub fn position(&self) -> Duration {
        Duration::from_micros(self.pos_us.load(Ordering::Relaxed))
    }

    fn set_position(&self, d: Duration) {
        self.pos_us.store(
            d.as_micros().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }
}

pub struct Stretch<S: Source<Item = f32>> {
    inner: S,
    clock: Arc<Clock>,
    channels: usize,
    rate: u32,
    /// Pass-through: count frames for the clock.
    frames_out: u64,
    sample_in_frame: usize,
    /// Media frame of the clock's zero (where the last seek landed).
    base_frame: u64,
    // ---- Native C++ WSOLA engine (lazily created when speed != 1.0x)
    native: Option<NativeStretcher>,
    active: bool,
    inner_done: bool,
    staging_in: Vec<f32>,
    staging_out: Vec<f32>,
    out_cursor: usize,
    out_len: usize,
}

impl<S: Source<Item = f32>> Stretch<S> {
    pub fn new(inner: S, clock: Arc<Clock>, start: Duration) -> Self {
        let channels = inner.channels().max(1) as usize;
        let rate = inner.sample_rate().max(1);
        clock.set_position(start);
        Self {
            inner,
            clock,
            channels,
            rate,
            frames_out: 0,
            sample_in_frame: 0,
            base_frame: (start.as_secs_f64() * rate as f64).round() as u64,
            native: None,
            active: false,
            inner_done: false,
            staging_in: Vec::new(),
            staging_out: Vec::new(),
            out_cursor: 0,
            out_len: 0,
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
        self.inner_done = false;
        self.active = false;
        self.out_cursor = 0;
        self.out_len = 0;
        if let Some(native) = &mut self.native {
            native.reset(0);
        }
        self.publish(0);
    }

    /// Switch to the C++ WSOLA engine at the current pass-through position.
    /// Returns `false` if native stretcher allocation failed (stay in pass-through).
    fn start_wsola(&mut self, speed: f32) -> bool {
        let rate = self.rate;
        let channels = self.channels as u32;
        if self.native.is_none() {
            let Some(created) = NativeStretcher::new(rate, channels) else {
                return false;
            };
            self.native = Some(created);
        }
        let Some(native) = self.native.as_mut() else {
            return false;
        };
        native.reset(self.frames_out);
        native.set_speed(speed);
        if self.staging_out.len() != PROCESS_BLOCK_FRAMES * self.channels {
            self.staging_out
                .resize(PROCESS_BLOCK_FRAMES * self.channels, 0.0);
        }
        self.out_cursor = 0;
        self.out_len = 0;
        self.active = true;
        true
    }

    /// Return to 1.0x pass-through once buffered output has finished playing.
    fn stop_wsola(&mut self) -> bool {
        if self.out_cursor < self.out_len {
            return false;
        }
        if let Some(native) = &self.native {
            self.frames_out = native.input_end();
        }
        self.active = false;
        self.sample_in_frame = 0;
        self.out_cursor = 0;
        self.out_len = 0;
        true
    }

    fn refill_native(&mut self, speed: f32) -> bool {
        let Some(native) = &mut self.native else {
            return false;
        };
        native.set_speed(speed);

        loop {
            if !self.inner_done {
                let needed = native.input_needed().min(65_536);
                if needed > 0 {
                    let pull_frames = needed.max(PROCESS_BLOCK_FRAMES);
                    self.staging_in.clear();
                    self.staging_in.reserve(pull_frames * self.channels);
                    let mut pulled_frames = 0usize;
                    'pull: for _ in 0..pull_frames {
                        let start_len = self.staging_in.len();
                        for _ in 0..self.channels {
                            match self.inner.next() {
                                Some(s) => self.staging_in.push(s),
                                None => {
                                    self.staging_in.truncate(start_len);
                                    self.inner_done = true;
                                    break 'pull;
                                }
                            }
                        }
                        pulled_frames += 1;
                    }
                    if pulled_frames > 0 {
                        native.push_input(&self.staging_in, pulled_frames);
                    }
                    if self.inner_done {
                        native.mark_eof();
                    }
                }
            }

            let (written_frames, media_frame) =
                native.process(&mut self.staging_out, PROCESS_BLOCK_FRAMES);
            if written_frames > 0 {
                self.out_cursor = 0;
                self.out_len = written_frames * self.channels;
                self.publish(media_frame);
                return true;
            }
            if self.inner_done {
                return false;
            }
        }
    }
}

impl<S: Source<Item = f32>> Iterator for Stretch<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        let raw_speed = self.clock.speed();
        let speed = if raw_speed.is_finite() {
            raw_speed.clamp(MIN_SPEED, MAX_SPEED)
        } else {
            1.0
        };
        let normal = (speed - 1.0).abs() < 0.01;
        if self.active {
            if self.out_cursor < self.out_len {
                let s = self.staging_out[self.out_cursor];
                self.out_cursor += 1;
                return Some(s);
            }
            if !(normal && self.stop_wsola()) {
                if !self.refill_native(speed) {
                    return None;
                }
                let s = self.staging_out[self.out_cursor];
                self.out_cursor += 1;
                return Some(s);
            }
        } else if !normal && self.sample_in_frame == 0 && self.start_wsola(speed) {
            if !self.refill_native(speed) {
                return None;
            }
            let s = self.staging_out[self.out_cursor];
            self.out_cursor += 1;
            return Some(s);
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
    fn half_speed_doubles_length_and_preserves_pitch() {
        let clock = Arc::new(Clock::default());
        clock.set_speed(0.5);
        let out: Vec<f32> = Stretch::new(sine(1.0, 8000), clock.clone(), Duration::ZERO).collect();
        let frames = out.len() / 2;
        assert!((14_500..=17_500).contains(&frames), "{frames} frames");
        assert!(clock.position() > Duration::from_millis(850));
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

    #[test]
    fn simd_flag_matches_x86_64_target() {
        #[cfg(target_arch = "x86_64")]
        assert!(dsp_has_simd());
        #[cfg(not(target_arch = "x86_64"))]
        let _ = dsp_has_simd();
    }

    #[test]
    fn nan_and_inf_speed_fall_back_safely_to_normal() {
        let clock = Arc::new(Clock::default());
        clock.set_speed(f32::NAN);
        assert_eq!(clock.speed(), 1.0);
        clock.set_speed(f32::INFINITY);
        assert_eq!(clock.speed(), 1.0);
        clock.set_speed(f32::NEG_INFINITY);
        assert_eq!(clock.speed(), 1.0);
    }
}
