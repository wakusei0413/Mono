//! Offline ReplayGain 2.0 analysis. Keep one histogram per track until album gating.
use super::{AudioReader, BoxedSource, ffmpeg, open_source};
use anyhow::{Result, ensure};
use ebur128::{EbuR128, Mode};
use std::{fs::File, io::BufReader, path::Path};

pub struct Measurement {
    meter: EbuR128,
    peak: f64,
}

/// Return hundredths of a dB relative to -18 LUFS and linear true peak in ppm.
pub fn gain(tracks: &[Measurement]) -> Option<(i32, u32)> {
    if tracks.is_empty() {
        return None;
    }
    let lufs = EbuR128::loudness_global_multiple(tracks.iter().map(|m| &m.meter)).ok()?;
    let peak = tracks.iter().map(|m| m.peak).fold(0.0, f64::max);
    (lufs.is_finite() && peak.is_finite() && peak > 0.0).then(|| {
        (
            ((-18.0 - lufs) * 100.0).round() as i32,
            (peak * 1e6).ceil() as u32,
        )
    })
}

pub fn measure(path: &Path, start_ms: u64, end_ms: Option<u64>) -> Result<Measurement> {
    let native = || -> Result<BoxedSource> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        open_source(
            AudioReader::File(BufReader::new(file)),
            Some(len),
            path.extension().and_then(|s| s.to_str()),
            None,
            0,
        )
        .map_err(anyhow::Error::msg)
    };
    let extended = || -> Result<BoxedSource> {
        let dir =
            mono_core::ffmpeg::tools_dir().ok_or_else(|| anyhow::anyhow!("Missing FFmpeg"))?;
        Ok(Box::new(ffmpeg::FfmpegSource::open(dir, path)?))
    };
    let mut source = if mono_core::ffmpeg::handles(path) {
        extended()?
    } else {
        native().or_else(|_| extended())?
    };
    let rate = source.sample_rate();
    let channels = source.channels() as usize;
    // Multichannel files need an explicit channel layout for BS.1770 weighting.
    ensure!((1..=2).contains(&channels), "Unsupported channel layout");
    if start_ms != 0 {
        source
            .try_seek(std::time::Duration::from_millis(start_ms))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    let frames = |ms: u64| ms.saturating_mul(rate as u64).saturating_add(500) / 1000;
    let limit = end_ms
        .map(|end| {
            frames(end)
                .saturating_sub(frames(start_ms))
                .saturating_mul(channels as u64)
        })
        .unwrap_or(u64::MAX);
    let mut samples = source.take(usize::try_from(limit).unwrap_or(usize::MAX));
    let mut meter = EbuR128::new(
        channels as u32,
        rate,
        Mode::I | Mode::TRUE_PEAK | Mode::HISTOGRAM,
    )?;
    let mut buf = Vec::with_capacity(4096 * channels);
    loop {
        buf.clear();
        buf.extend(samples.by_ref().take(4096 * channels));
        if buf.is_empty() {
            break;
        }
        ensure!(
            buf.len() % channels == 0 && buf.iter().all(|s| s.is_finite()),
            "Invalid PCM"
        );
        meter.add_frames_f32(&buf)?;
    }
    let mut peak = 0.0_f64;
    for ch in 0..channels as u32 {
        peak = peak.max(meter.true_peak(ch)?);
    }
    Ok(Measurement { meter, peak })
}
