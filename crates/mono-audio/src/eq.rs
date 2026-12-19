//! Real-time Parametric Equalizer (PEQ) using double-precision RBJ biquad
//! filters, built-in presets, and EqualizerAPO / AutoEQ text profile import.

use std::f64::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use rodio::Source;
use rodio::source::SeekError;
use serde::{Deserialize, Serialize};

/// Standard 10-band ISO center frequencies (Hz).
pub const DEFAULT_EQ_FREQS: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

pub const MIN_GAIN_DB: f32 = -12.0;
pub const MAX_GAIN_DB: f32 = 12.0;
pub const MIN_FREQ_HZ: f32 = 20.0;
pub const MAX_FREQ_HZ: f32 = 20_000.0;
pub const MIN_Q: f32 = 0.2;
pub const MAX_Q: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EqFilterKind {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    #[serde(default)]
    pub kind: EqFilterKind,
}

impl EqBand {
    pub fn peaking(freq_hz: f32, gain_db: f32, q: f32) -> Self {
        Self {
            freq_hz: freq_hz.clamp(MIN_FREQ_HZ, MAX_FREQ_HZ),
            gain_db: gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB),
            q: q.clamp(MIN_Q, MAX_Q),
            kind: EqFilterKind::Peaking,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqConfig {
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands: Vec<EqBand>,
    pub preset: Option<String>,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self::flat()
    }
}

/// Metadata for a built-in EQ preset.
#[derive(Debug, Clone, Copy)]
pub struct EqPresetMeta {
    pub id: &'static str,
    pub preamp_db: f32,
    pub gains_db: [f32; 10],
}

pub const EQ_PRESETS: &[EqPresetMeta] = &[
    EqPresetMeta {
        id: "flat",
        preamp_db: 0.0,
        gains_db: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    },
    EqPresetMeta {
        id: "harman",
        preamp_db: -3.5,
        gains_db: [3.5, 3.0, 1.5, -0.5, -0.5, 0.0, 1.5, 2.5, 1.5, 0.5],
    },
    EqPresetMeta {
        id: "vocal",
        preamp_db: -3.0,
        gains_db: [-1.5, -1.0, -0.5, 1.0, 2.5, 3.5, 3.0, 1.5, 0.0, -1.0],
    },
    EqPresetMeta {
        id: "bass",
        preamp_db: -4.5,
        gains_db: [5.0, 4.5, 3.0, 1.0, 0.0, 0.0, 0.5, 1.0, 1.0, 0.5],
    },
    EqPresetMeta {
        id: "acg",
        preamp_db: -3.0,
        gains_db: [2.0, 1.5, 0.0, -0.5, 0.5, 2.0, 3.0, 2.5, 2.0, 1.5],
    },
    EqPresetMeta {
        id: "classical",
        preamp_db: -2.5,
        gains_db: [2.5, 2.0, 1.0, 0.0, -0.5, -0.5, 0.5, 1.5, 2.5, 2.0],
    },
    EqPresetMeta {
        id: "late_night",
        preamp_db: -2.0,
        gains_db: [2.5, 1.5, 0.5, 0.0, 0.5, 1.0, 0.5, -1.0, -2.5, -3.5],
    },
];

impl EqConfig {
    pub fn flat() -> Self {
        Self {
            enabled: false,
            preamp_db: 0.0,
            bands: DEFAULT_EQ_FREQS
                .iter()
                .map(|&f| EqBand::peaking(f, 0.0, 1.41))
                .collect(),
            preset: Some("flat".into()),
        }
    }

    pub fn from_preset(id: &str) -> Option<Self> {
        let meta = EQ_PRESETS.iter().find(|p| p.id == id)?;
        let bands = DEFAULT_EQ_FREQS
            .iter()
            .zip(meta.gains_db)
            .map(|(&f, g)| EqBand::peaking(f, g, 1.41))
            .collect();
        Some(Self {
            enabled: id != "flat",
            preamp_db: meta.preamp_db,
            bands,
            preset: Some(id.to_string()),
        })
    }

    /// Whether the EQ actively modifies samples (used for Bit-Perfect detection
    /// and zero-cost bypass).
    pub fn is_active(&self) -> bool {
        if !self.enabled {
            return false;
        }
        (self.preamp_db.is_finite() && self.preamp_db.abs() >= 0.05)
            || self
                .bands
                .iter()
                .any(|b| b.gain_db.is_finite() && b.gain_db.abs() >= 0.05)
    }

    /// Parse an EqualizerAPO / AutoEQ ParametricEQ text file.
    ///
    /// Example lines:
    /// ```text
    /// Preamp: -6.2 dB
    /// Filter 1: ON PK Fc 105 Hz Gain 5.5 dB Q 0.71
    /// Filter 2: ON LSC Fc 105 Hz Gain 3.0 dB Q 0.70
    /// ```
    pub fn parse_autoeq(text: &str) -> Result<Self, String> {
        let mut preamp_db = 0.0f32;
        let mut bands = Vec::new();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("preamp:") {
                let num = rest
                    .trim()
                    .trim_end_matches("db")
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| format!("invalid Preamp line: {line}"))?;
                preamp_db = num.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
                continue;
            }
            if !lower.starts_with("filter") {
                continue;
            }
            let Some((_, body)) = line.split_once(':') else {
                continue;
            };
            let tokens: Vec<&str> = body.split_whitespace().collect();
            if tokens.len() < 4 || !tokens[0].eq_ignore_ascii_case("ON") {
                continue;
            }
            let kind = match tokens[1].to_ascii_uppercase().as_str() {
                "PK" | "PEAKING" => EqFilterKind::Peaking,
                "LS" | "LSC" | "LOWSHELF" => EqFilterKind::LowShelf,
                "HS" | "HSC" | "HIGHSHELF" => EqFilterKind::HighShelf,
                _ => continue,
            };
            let mut freq_hz = None;
            let mut gain_db = None;
            let mut q = Some(1.41f32);
            let mut i = 2;
            while i + 1 < tokens.len() {
                let key = tokens[i].to_ascii_uppercase();
                let val = tokens[i + 1];
                match key.as_str() {
                    "FC" => {
                        freq_hz = val.parse::<f32>().ok();
                        i += 2;
                    }
                    "GAIN" => {
                        gain_db = val.parse::<f32>().ok();
                        i += 2;
                    }
                    "Q" => {
                        q = val.parse::<f32>().ok();
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            if let (Some(f), Some(g)) = (freq_hz, gain_db)
                && f.is_finite()
                && g.is_finite()
            {
                let safe_q = q.filter(|v| v.is_finite()).unwrap_or(1.41);
                bands.push(EqBand {
                    freq_hz: f.clamp(MIN_FREQ_HZ, MAX_FREQ_HZ),
                    gain_db: g.clamp(MIN_GAIN_DB, MAX_GAIN_DB),
                    q: safe_q.clamp(MIN_Q, MAX_Q),
                    kind,
                });
            }
        }
        if bands.is_empty() {
            return Err("no valid Filter lines found".into());
        }
        Ok(Self {
            enabled: true,
            preamp_db,
            bands,
            preset: Some("autoeq".into()),
        })
    }
}

/// Thread-safe handle shared between `Player` and the active audio source.
pub struct SharedEq {
    config: Mutex<EqConfig>,
    revision: AtomicU64,
}

impl Default for SharedEq {
    fn default() -> Self {
        Self::new(EqConfig::default())
    }
}

impl SharedEq {
    pub fn new(config: EqConfig) -> Self {
        Self {
            config: Mutex::new(config),
            revision: AtomicU64::new(1),
        }
    }

    pub fn set(&self, config: EqConfig) {
        *self.config.lock() = config;
        self.revision.fetch_add(1, Ordering::Release);
    }

    pub fn get(&self) -> EqConfig {
        self.config.lock().clone()
    }

    pub fn is_active(&self) -> bool {
        self.config.lock().is_active()
    }

    fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl BiquadCoeffs {
    fn compute(band: &EqBand, sample_rate: f64) -> Option<Self> {
        if band.gain_db.abs() < 0.05 || sample_rate <= 0.0 {
            return None;
        }
        let nyquist = sample_rate * 0.49;
        let f0 = (band.freq_hz as f64).clamp(MIN_FREQ_HZ as f64, nyquist);
        let q = (band.q as f64).clamp(MIN_Q as f64, MAX_Q as f64);
        let a = 10f64.powf(band.gain_db as f64 / 40.0);
        let w0 = 2.0 * PI * f0 / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let (b0, b1, b2, a0, a1, a2) = match band.kind {
            EqFilterKind::Peaking => (
                1.0 + alpha * a,
                -2.0 * cos_w0,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w0,
                1.0 - alpha / a,
            ),
            EqFilterKind::LowShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            EqFilterKind::HighShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
        };
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return None;
        }
        Some(Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        })
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

const EQ_BLOCK_FRAMES: usize = 64;

unsafe extern "C" {
    fn mono_biquad_process_block(
        interleaved: *mut f32,
        frames: usize,
        channels: usize,
        preamp: f64,
        stages: *const BiquadCoeffs,
        states: *mut BiquadState,
        stage_count: usize,
    );
}

/// Real-time parametric EQ `rodio::Source` wrapper backed by the C++ double-precision
/// biquad cascade in `native/mono_dsp.cpp`.
pub struct EqSource<S: Source<Item = f32>> {
    inner: S,
    shared: Arc<SharedEq>,
    seen_revision: u64,
    active: bool,
    preamp: f64,
    stage_coeffs: Vec<BiquadCoeffs>,
    /// Flat row-major delay lines: `stage_idx * channels + ch_idx`.
    stage_states: Vec<BiquadState>,
    sample_rate: u32,
    channels: usize,
    samples_until_check: usize,
    /// Interleaved batch buffer used only while EQ is active.
    block: Vec<f32>,
    block_cursor: usize,
    block_len: usize,
}

impl<S: Source<Item = f32>> EqSource<S> {
    pub fn new(inner: S, shared: Arc<SharedEq>) -> Self {
        let sample_rate = inner.sample_rate().max(1);
        let channels = inner.channels().max(1) as usize;
        let mut this = Self {
            inner,
            shared,
            seen_revision: 0,
            active: false,
            preamp: 1.0,
            stage_coeffs: Vec::new(),
            stage_states: Vec::new(),
            sample_rate,
            channels,
            samples_until_check: 0,
            block: Vec::new(),
            block_cursor: 0,
            block_len: 0,
        };
        this.sync_config();
        this
    }

    fn sync_config(&mut self) {
        let rev = self.shared.revision();
        let sr = self.inner.sample_rate().max(1);
        let ch = self.inner.channels().max(1) as usize;
        if rev == self.seen_revision && sr == self.sample_rate && ch == self.channels {
            return;
        }
        let cfg = self.shared.get();
        let rate_or_ch_changed = sr != self.sample_rate || ch != self.channels;
        let prev_stage_count = self.stage_coeffs.len();
        self.sample_rate = sr;
        self.channels = ch;
        self.seen_revision = rev;

        if !cfg.is_active() {
            self.active = false;
            self.preamp = 1.0;
            self.stage_coeffs.clear();
            self.stage_states.clear();
            return;
        }

        self.active = true;
        self.preamp = if cfg.preamp_db.is_finite() {
            10f64.powf(cfg.preamp_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB) as f64 / 20.0)
        } else {
            1.0
        };
        let mut next_coeffs = Vec::with_capacity(cfg.bands.len());
        let mut next_states = Vec::with_capacity(cfg.bands.len() * ch);
        let mut prev_active_idx = 0usize;
        for band in &cfg.bands {
            if let Some(coeffs) = BiquadCoeffs::compute(band, sr as f64) {
                next_coeffs.push(coeffs);
                // Preserve delay lines aligned by active stage order to avoid zipper clicks
                // and state misalignment when earlier bands are bypassed.
                if !rate_or_ch_changed && prev_active_idx < prev_stage_count {
                    let start = prev_active_idx * ch;
                    next_states.extend_from_slice(&self.stage_states[start..start + ch]);
                } else {
                    next_states.extend(std::iter::repeat_n(BiquadState::default(), ch));
                }
                prev_active_idx += 1;
            }
        }
        self.stage_coeffs = next_coeffs;
        self.stage_states = next_states;
    }

    fn refill_block(&mut self) -> bool {
        self.sync_config();
        if !self.active {
            return false;
        }
        let ch = self.channels.max(1);
        let target_samples = EQ_BLOCK_FRAMES * ch;
        self.block.clear();
        self.block.reserve(target_samples);
        let mut frames = 0usize;
        'pull: for _ in 0..EQ_BLOCK_FRAMES {
            let start_len = self.block.len();
            for _ in 0..ch {
                match self.inner.next() {
                    Some(s) => self.block.push(s),
                    None => {
                        self.block.truncate(start_len);
                        break 'pull;
                    }
                }
            }
            frames += 1;
        }
        if frames == 0 {
            self.block_cursor = 0;
            self.block_len = 0;
            return false;
        }
        unsafe {
            mono_biquad_process_block(
                self.block.as_mut_ptr(),
                frames,
                ch,
                self.preamp,
                self.stage_coeffs.as_ptr(),
                self.stage_states.as_mut_ptr(),
                self.stage_coeffs.len(),
            );
        }
        self.block_cursor = 0;
        self.block_len = frames * ch;
        true
    }
}

impl<S: Source<Item = f32>> Iterator for EqSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.block_cursor < self.block_len {
            let s = self.block[self.block_cursor];
            self.block_cursor += 1;
            return Some(s);
        }

        if self.active {
            if self.refill_block() {
                let s = self.block[self.block_cursor];
                self.block_cursor += 1;
                return Some(s);
            }
            if self.active {
                return None;
            }
        }

        if self.samples_until_check == 0 {
            self.samples_until_check = EQ_BLOCK_FRAMES * self.channels.max(1);
            self.sync_config();
            if self.active {
                if self.refill_block() {
                    let s = self.block[self.block_cursor];
                    self.block_cursor += 1;
                    return Some(s);
                }
                return None;
            }
        } else {
            self.samples_until_check -= 1;
        }

        self.inner.next()
    }
}

impl<S: Source<Item = f32>> Source for EqSource<S> {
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

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.block_cursor = 0;
        self.block_len = 0;
        self.samples_until_check = 0;
        self.stage_states.fill(BiquadState::default());
        self.inner.try_seek(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SineSource {
        freq: f32,
        rate: u32,
        total: usize,
        pos: usize,
    }

    impl Iterator for SineSource {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            if self.pos >= self.total {
                return None;
            }
            let t = self.pos as f32 / self.rate as f32;
            self.pos += 1;
            Some(0.25 * (2.0 * std::f32::consts::PI * self.freq * t).sin())
        }
    }

    impl Source for SineSource {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> u16 {
            1
        }
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn total_duration(&self) -> Option<Duration> {
            Some(Duration::from_secs_f64(
                self.total as f64 / self.rate as f64,
            ))
        }
    }

    fn rms(samples: &[f32]) -> f32 {
        let sum: f32 = samples.iter().map(|s| s * s).sum();
        (sum / samples.len().max(1) as f32).sqrt()
    }

    #[test]
    fn bypass_is_bit_exact() {
        let shared = Arc::new(SharedEq::new(EqConfig::flat()));
        let raw: Vec<f32> = SineSource {
            freq: 1000.0,
            rate: 48_000,
            total: 2048,
            pos: 0,
        }
        .collect();
        let processed: Vec<f32> = EqSource::new(
            SineSource {
                freq: 1000.0,
                rate: 48_000,
                total: 2048,
                pos: 0,
            },
            shared,
        )
        .collect();
        assert_eq!(raw, processed);
    }

    #[test]
    fn peaking_filter_boosts_target_frequency() {
        let mut cfg = EqConfig::flat();
        cfg.enabled = true;
        cfg.bands[5].gain_db = 6.0; // 1000 Hz +6 dB (~2x amplitude)
        let shared = Arc::new(SharedEq::new(cfg));

        let dry: Vec<f32> = SineSource {
            freq: 1000.0,
            rate: 48_000,
            total: 4800,
            pos: 0,
        }
        .collect();
        let wet: Vec<f32> = EqSource::new(
            SineSource {
                freq: 1000.0,
                rate: 48_000,
                total: 4800,
                pos: 0,
            },
            shared,
        )
        .collect();

        // Measure steady-state second half.
        let ratio = rms(&wet[2400..]) / rms(&dry[2400..]);
        assert!(
            (ratio - 2.0).abs() < 0.08,
            "expected ~2.0x gain, got {ratio}"
        );
    }

    #[test]
    fn autoeq_parser_reads_preamp_and_filters() {
        let sample = r#"
            Preamp: -6.2 dB
            Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.71
            Filter 2: ON PK Fc 240 Hz Gain -2.3 dB Q 1.40
            Filter 3: OFF PK Fc 500 Hz Gain 4.0 dB Q 1.00
            Filter 4: ON HSC Fc 10000 Hz Gain -1.8 dB Q 0.70
        "#;
        let cfg = EqConfig::parse_autoeq(sample).unwrap();
        assert!(cfg.enabled);
        assert!((cfg.preamp_db - (-6.2)).abs() < 0.01);
        assert_eq!(cfg.bands.len(), 3);
        assert_eq!(cfg.bands[0].kind, EqFilterKind::LowShelf);
        assert_eq!(cfg.bands[1].kind, EqFilterKind::Peaking);
        assert_eq!(cfg.bands[2].kind, EqFilterKind::HighShelf);
    }

    #[test]
    fn nan_preamp_and_filters_are_rejected_and_biquad_recovers() {
        let bad = "Preamp: NaN dB\nFilter 1: ON PK Fc 1000 Hz Gain 3.0 dB Q 1.0";
        assert!(EqConfig::parse_autoeq(bad).is_err());

        let mut cfg = EqConfig::flat();
        cfg.enabled = true;
        cfg.bands[5].gain_db = 6.0;
        let shared = Arc::new(SharedEq::new(cfg));
        let mut samples = vec![f32::NAN, f32::INFINITY];
        samples.extend(std::iter::repeat_n(0.25f32, 256));
        let out: Vec<f32> = EqSource::new(
            SineSource {
                freq: 1000.0,
                rate: 48_000,
                total: 0,
                pos: 0,
            },
            shared.clone(),
        )
        .collect();
        assert!(out.is_empty());

        struct VecSource(Vec<f32>, usize);
        impl Iterator for VecSource {
            type Item = f32;
            fn next(&mut self) -> Option<f32> {
                let v = *self.0.get(self.1)?;
                self.1 += 1;
                Some(v)
            }
        }
        impl Source for VecSource {
            fn current_span_len(&self) -> Option<usize> {
                None
            }
            fn channels(&self) -> u16 {
                1
            }
            fn sample_rate(&self) -> u32 {
                48_000
            }
            fn total_duration(&self) -> Option<Duration> {
                None
            }
        }
        let processed: Vec<f32> = EqSource::new(VecSource(samples, 0), shared).collect();
        assert!(processed.iter().all(|s| s.is_finite()));
        assert!(processed[128..].iter().any(|s| s.abs() > 0.01));
    }
}
