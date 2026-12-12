use std::time::Duration;

use rodio::Source;
use rodio::source::SeekError;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

/// A fixed-rate source for the device mixer. Buffer allocation and filter setup
/// happen when the audio thread attaches a track, not on the device callback.
pub(crate) struct DeviceResampler<S> {
    source: S,
    filter: SincFixedIn<f32>,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    source_rate: u32,
    rate: u32,
    channels: u16,
    input_frames: u64,
    output_frames: u64,
    delay: usize,
    cursor: usize,
    end: usize,
    eof: bool,
}

impl<S: Source<Item = f32>> DeviceResampler<S> {
    pub(crate) fn new(source: S, rate: u32) -> Result<Self, S> {
        let source_rate = source.sample_rate();
        let channels = source.channels();
        let ratio = f64::from(rate) / f64::from(source_rate);
        if channels == 0 || !(1.0 / 64.0..=64.0).contains(&ratio) {
            return Err(source);
        }
        let params = SincInterpolationParameters {
            sinc_len: 256,
            f_cutoff: rubato::calculate_cutoff(256, WindowFunction::BlackmanHarris2),
            interpolation: SincInterpolationType::Cubic,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let Ok(filter) = SincFixedIn::new(ratio, 1.0, params, 256, channels.into()) else {
            return Err(source);
        };
        Ok(Self {
            input: filter.input_buffer_allocate(true),
            output: filter.output_buffer_allocate(true),
            delay: filter.output_delay(),
            filter,
            source,
            source_rate,
            rate,
            channels,
            input_frames: 0,
            output_frames: 0,
            cursor: 0,
            end: 0,
            eof: false,
        })
    }

    fn target_frames(&self) -> u64 {
        ((u128::from(self.input_frames) * u128::from(self.rate))
            .div_ceil(u128::from(self.source_rate))) as u64
    }

    fn refill(&mut self) -> bool {
        let channels = usize::from(self.channels);
        loop {
            if self.eof && self.output_frames >= self.target_frames() {
                return false;
            }
            let mut filled = 0;
            if !self.eof {
                'frames: for frame in 0..self.filter.input_frames_next() {
                    for channel in &mut self.input {
                        let Some(sample) = self.source.next() else {
                            self.eof = true;
                            break 'frames;
                        };
                        channel[frame] = sample;
                    }
                    filled += 1;
                }
                self.input_frames += filled as u64;
            }
            for channel in &mut self.input {
                channel[filled..].fill(0.0);
            }
            let Ok((_, written)) =
                self.filter
                    .process_into_buffer(&self.input, &mut self.output, None)
            else {
                return false;
            };
            let skip = written.min(self.delay);
            self.delay -= skip;
            let ready = (written - skip)
                .min(self.target_frames().saturating_sub(self.output_frames) as usize);
            self.cursor = skip * channels;
            self.end = self.cursor + ready * channels;
            self.output_frames += ready as u64;
            if ready != 0 {
                return true;
            }
        }
    }
}

impl<S: Source<Item = f32>> Iterator for DeviceResampler<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.cursor == self.end && !self.refill() {
            return None;
        }
        let channels = usize::from(self.channels);
        let sample = self.output[self.cursor % channels][self.cursor / channels];
        self.cursor += 1;
        Some(sample)
    }
}

impl<S: Source<Item = f32>> Source for DeviceResampler<S> {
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
        self.source.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.source.try_seek(pos)?;
        self.filter.reset();
        self.delay = self.filter.output_delay();
        self.cursor = 0;
        self.end = 0;
        self.input_frames = 0;
        self.output_frames = 0;
        self.eof = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    fn sine(frequency: f32, frames: usize) -> SamplesBuffer {
        let samples = (0..frames).flat_map(|frame| {
            let sample = (std::f32::consts::TAU * frequency * frame as f32 / 96_000.0).sin();
            [sample, -sample]
        });
        SamplesBuffer::new(2, 96_000, samples.collect::<Vec<_>>())
    }

    #[test]
    fn downsampling_rejects_aliases_and_preserves_stereo_and_length() {
        let rms = |frequency| {
            let source = sine(frequency, 9_601);
            let out: Vec<_> = DeviceResampler::new(source, 48_000).ok().unwrap().collect();
            assert_eq!(out.len(), 4_801 * 2);
            let interior = &out[512..out.len() - 512];
            for pair in interior.chunks_exact(2) {
                assert!((pair[0] + pair[1]).abs() < 1e-6);
            }
            (interior.iter().map(|x| x * x).sum::<f32>() / interior.len() as f32).sqrt()
        };
        assert!((rms(1_000.0) - 0.707).abs() < 0.01);
        assert!(rms(30_000.0) < 0.001);
    }

    #[test]
    fn seek_discards_previous_buffer_and_handles_short_tail() {
        let source = sine(1_000.0, 101);
        let mut resampled = DeviceResampler::new(source.clone(), 192_000).ok().unwrap();
        let fresh: Vec<_> = DeviceResampler::new(source, 192_000)
            .ok()
            .unwrap()
            .collect();
        assert_eq!(fresh.len(), 202 * 2);
        assert!(resampled.by_ref().take(16).count() == 16);
        resampled.try_seek(Duration::ZERO).unwrap();
        assert_eq!(resampled.collect::<Vec<_>>(), fresh);
    }
}
