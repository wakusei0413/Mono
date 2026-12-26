//! Bit-perfect output to a USB DAC on Android 14 and later: the system hands
//! the device to one app and leaves its samples alone. Only Java can ask for
//! that, so the app installs the calls here ([`install`]), with one that tells
//! where the music goes otherwise.

use std::sync::OnceLock;

use rodio::cpal::SampleFormat;

/// Why there is no exclusive output, as the reason of the fallback.
pub const NO_DAC: &str = "no-dac";
pub const OLD_SYSTEM: &str = "old-system";
pub const UNSUPPORTED: &str = "unsupported";

/// What the DAC was switched to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DacFormat {
    /// Android's id of the device.
    pub device: i32,
    pub sample_rate: u32,
    pub format: SampleFormat,
}

impl DacFormat {
    /// `encoding` is one of `AudioFormat.ENCODING_*`.
    pub fn new(device: i32, sample_rate: u32, encoding: i32) -> Option<Self> {
        let format = match encoding {
            2 => SampleFormat::I16,
            4 => SampleFormat::F32,
            21 => SampleFormat::I24,
            22 => SampleFormat::I32,
            _ => return None,
        };
        Some(Self {
            device,
            sample_rate,
            format,
        })
    }
}

struct Hooks {
    claim: fn(u32) -> Result<DacFormat, String>,
    release: fn(),
    wireless: fn(i32) -> bool,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// `claim` takes the DAC for a sample rate, or one near it that it supports.
/// `wireless` tells whether a device is a Bluetooth one, by its id; 0 is the
/// one that music goes to.
pub fn install(
    claim: fn(u32) -> Result<DacFormat, String>,
    release: fn(),
    wireless: fn(i32) -> bool,
) {
    let _ = HOOKS.set(Hooks {
        claim,
        release,
        wireless,
    });
}

pub(crate) fn claim(sample_rate: u32) -> Result<DacFormat, String> {
    match HOOKS.get() {
        Some(hooks) => (hooks.claim)(sample_rate),
        None => Err(UNSUPPORTED.into()),
    }
}

pub(crate) fn release() {
    if let Some(hooks) = HOOKS.get() {
        (hooks.release)();
    }
}

/// Only Android's side can tell. `false` when it is not there.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn wireless(device: i32) -> bool {
    HOOKS.get().is_some_and(|hooks| (hooks.wireless)(device))
}

/// The inverse of how the decoder turned integers into floats, so that a
/// 16 or 24 bit sample arrives unchanged.
pub(crate) fn to_int(sample: f32, bits: u32) -> i32 {
    let full = (1i64 << (bits - 1)) as f64;
    (f64::from(sample) * full).round().clamp(-full, full - 1.0) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_samples_survive_the_float_pipeline() {
        for bits in [16u32, 24] {
            let full = 1i32 << (bits - 1);
            for value in [-full, -full + 1, -12_345, -1, 0, 1, 777, full - 1] {
                let float = value as f32 / full as f32;
                assert_eq!(to_int(float, bits), value);
                // Wider formats carry the same value, shifted.
                assert_eq!(to_int(float, 32), value << (32 - bits));
            }
        }
        assert_eq!(to_int(1.5, 16), 32_767);
        assert_eq!(to_int(-1.5, 32), i32::MIN);
    }

    #[test]
    fn only_pcm_encodings_are_accepted() {
        assert_eq!(
            DacFormat::new(7, 96_000, 21).unwrap().format,
            SampleFormat::I24
        );
        assert_eq!(DacFormat::new(7, 96_000, 5), None);
    }
}
