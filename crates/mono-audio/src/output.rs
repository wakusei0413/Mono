#[cfg(not(target_os = "android"))]
use std::time::Duration;

use rodio::OutputStream;
#[cfg(not(target_os = "android"))]
use rodio::OutputStreamBuilder;
use rodio::cpal::SampleFormat;
#[cfg(not(target_os = "android"))]
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::mixer::Mixer;

use crate::seamless::TrackAudioMeta;
use crate::{AudioSignalPath, OutputMode};

pub(crate) type OutputResult = Result<(ActiveOutput, Option<String>, Option<String>), String>;

pub(crate) enum ActiveOutput {
    Shared(OutputStream),
    #[cfg(target_os = "windows")]
    WasapiExclusive(crate::wasapi_exclusive::WasapiExclusiveStream),
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    Asio(crate::asio::AsioStream),
}

impl ActiveOutput {
    pub(crate) fn mixer(&self) -> &Mixer {
        match self {
            ActiveOutput::Shared(s) => s.mixer(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.mixer(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.mixer(),
        }
    }

    pub(crate) fn mode(&self) -> OutputMode {
        match self {
            ActiveOutput::Shared(_) => OutputMode::Shared,
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(_) => OutputMode::WasapiExclusive,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(_) => OutputMode::Asio,
        }
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        match self {
            ActiveOutput::Shared(s) => s.config().sample_rate(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.sample_rate,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.sample_rate,
        }
    }

    pub(crate) fn channels(&self) -> u16 {
        match self {
            ActiveOutput::Shared(s) => s.config().channel_count(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.channels,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.channels,
        }
    }

    pub(crate) fn bit_depth(&self) -> u8 {
        match self {
            ActiveOutput::Shared(s) => sample_format_bits(s.config().sample_format()),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.wire_format.bit_depth(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.sample_type.bit_depth(),
        }
    }

    pub(crate) fn sample_format_label(&self) -> String {
        match self {
            ActiveOutput::Shared(s) => sample_format_label(s.config().sample_format()).to_string(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.wire_format.label().to_string(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.sample_type.label().to_string(),
        }
    }

    /// `true` when the underlying hardware render thread exited unexpectedly
    /// (e.g. DAC unplugged or WASAPI exclusive session invalidated).
    pub(crate) fn is_dead(&self) -> bool {
        match self {
            #[cfg(target_os = "android")]
            ActiveOutput::Shared(_) => android::stream_lost(),
            #[cfg(not(target_os = "android"))]
            ActiveOutput::Shared(_) => false,
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => !s.is_alive(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => !s.is_alive(),
        }
    }

    pub(crate) fn death_reason(&self) -> Option<String> {
        match self {
            ActiveOutput::Shared(_) => None,
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.last_error(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(_) => Some("ASIO output thread exited unexpectedly".into()),
        }
    }
}

/// AAudio closes a stream for good when the route changes (headphones, a
/// Bluetooth device…). Remember it so the engine reopens the output.
#[cfg(target_os = "android")]
mod android {
    use std::sync::atomic::{AtomicBool, Ordering};

    static LOST: AtomicBool = AtomicBool::new(false);

    pub(super) fn stream_lost() -> bool {
        LOST.load(Ordering::Acquire)
    }

    pub(super) fn open() -> Result<rodio::OutputStream, rodio::StreamError> {
        LOST.store(false, Ordering::Release);
        rodio::OutputStreamBuilder::from_default_device()?
            .with_error_callback(|e| {
                log::warn!("audio stream error: {e}");
                LOST.store(true, Ordering::Release);
            })
            .open_stream()
    }
}

fn sample_format_bits(fmt: SampleFormat) -> u8 {
    match fmt {
        SampleFormat::I8 | SampleFormat::U8 => 8,
        SampleFormat::I16 | SampleFormat::U16 => 16,
        SampleFormat::I24 => 24,
        SampleFormat::I32 | SampleFormat::U32 | SampleFormat::F32 => 32,
        SampleFormat::I64 | SampleFormat::U64 | SampleFormat::F64 => 64,
        _ => 32,
    }
}

fn sample_format_label(fmt: SampleFormat) -> &'static str {
    match fmt {
        SampleFormat::F32 => "Float 32-bit",
        SampleFormat::F64 => "Float 64-bit",
        SampleFormat::I32 => "PCM 32-bit",
        SampleFormat::I24 => "PCM 24-bit",
        SampleFormat::I16 => "PCM 16-bit",
        _ => "PCM",
    }
}

/// Android routes audio itself, so there is only the default output.
#[cfg(target_os = "android")]
fn open_shared_stream(_wanted: Option<&str>) -> Result<(ActiveOutput, Option<String>), String> {
    let mut stream = android::open().map_err(|e| e.to_string())?;
    stream.log_on_drop(false);
    let name = crate::default_output_device_name();
    Ok((ActiveOutput::Shared(stream), name))
}

#[cfg(not(target_os = "android"))]
fn open_shared_stream(wanted: Option<&str>) -> Result<(ActiveOutput, Option<String>), String> {
    let host = rodio::cpal::default_host();
    if let Some(target) = wanted
        && let Ok(iter) = host.output_devices()
        && let Some(dev) = iter
            .into_iter()
            .find(|d| d.name().ok().as_deref() == Some(target))
    {
        let mut stream = OutputStreamBuilder::from_device(dev)
            .and_then(|b| b.open_stream_or_fallback())
            .map_err(|e| e.to_string())?;
        stream.log_on_drop(false);
        return Ok((ActiveOutput::Shared(stream), Some(target.to_string())));
    }
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let open =
        || OutputStreamBuilder::from_default_device().and_then(|b| b.open_stream_or_fallback());
    let mut stream = match open() {
        Ok(stream) => stream,
        Err(first) => {
            std::thread::sleep(Duration::from_millis(100));
            if let Ok(stream) = open() {
                stream
            } else {
                for dev in host.output_devices().into_iter().flatten() {
                    let name = dev.name().ok();
                    if let Ok(mut stream) = OutputStreamBuilder::from_device(dev)
                        .and_then(|b| b.open_stream_or_fallback())
                    {
                        log::warn!("Default output unavailable: {first}; using {name:?}");
                        stream.log_on_drop(false);
                        return Ok((ActiveOutput::Shared(stream), name));
                    }
                }
                return Err(first.to_string());
            }
        }
    };
    stream.log_on_drop(false);
    Ok((ActiveOutput::Shared(stream), default_name))
}

pub(crate) fn open_output(
    wanted: Option<&str>,
    mode: OutputMode,
    preferred_format: Option<(u32, u16)>,
) -> OutputResult {
    match mode {
        OutputMode::WasapiExclusive => {
            #[cfg(target_os = "windows")]
            {
                let (rate, ch) = preferred_format.unwrap_or((44_100, 2));
                match crate::wasapi_exclusive::WasapiExclusiveStream::open(wanted, rate, ch) {
                    Ok(stream) => {
                        let name = stream.device_name.clone();
                        log::info!(
                            "opened WASAPI Exclusive output: {} ({} Hz / {}ch / {})",
                            name,
                            stream.sample_rate,
                            stream.channels,
                            stream.wire_format.label()
                        );
                        Ok((ActiveOutput::WasapiExclusive(stream), Some(name), None))
                    }
                    Err(err) => {
                        log::warn!(
                            "WASAPI Exclusive open failed ({err}); falling back to Shared mode"
                        );
                        let (shared, name) = open_shared_stream(wanted)?;
                        Ok((shared, name, Some(err)))
                    }
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = preferred_format;
                let (shared, name) = open_shared_stream(wanted)?;
                Ok((
                    shared,
                    name,
                    Some("WASAPI Exclusive is only supported on Windows".to_string()),
                ))
            }
        }
        OutputMode::Asio => {
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            {
                let (rate, ch) = preferred_format.unwrap_or((44_100, 2));
                match crate::asio::AsioStream::open(wanted, rate, ch) {
                    Ok(stream) => {
                        let name = stream.device_name.clone();
                        log::info!(
                            "opened ASIO output: {} ({} Hz / {}ch / {}, buffer={} frames)",
                            name,
                            stream.sample_rate,
                            stream.channels,
                            stream.sample_type.label(),
                            stream.buffer_size
                        );
                        Ok((ActiveOutput::Asio(stream), Some(name), None))
                    }
                    Err(err) => {
                        log::warn!("ASIO open failed ({err}); falling back to Shared mode");
                        // Pass `None` because `wanted` is an ASIO driver name, not a WASAPI device.
                        let (shared, name) = open_shared_stream(None)?;
                        Ok((shared, name, Some(err)))
                    }
                }
            }
            #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
            {
                let _ = preferred_format;
                let (shared, name) = open_shared_stream(None)?;
                Ok((
                    shared,
                    name,
                    Some("ASIO is only supported on Windows x64".to_string()),
                ))
            }
        }
        OutputMode::Shared => {
            let _ = preferred_format;
            let (shared, name) = open_shared_stream(wanted)?;
            Ok((shared, name, None))
        }
    }
}

/// Decide whether the audio thread should reopen its output stream given the
/// user's selection, the currently open device, and the host's live state.
pub(crate) fn should_reopen_device(
    has_stream: bool,
    selected: Option<&str>,
    active: Option<&str>,
    system_default: Option<&str>,
    available: Option<&[String]>,
) -> bool {
    match selected {
        None => system_default.is_some() && (!has_stream || active != system_default),
        Some(want) => {
            let want_present = available.is_some_and(|list| list.iter().any(|n| n == want));
            if want_present {
                !has_stream || active != Some(want)
            } else {
                system_default.is_some() && (!has_stream || active != system_default)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_signal_path(
    meta: Option<&TrackAudioMeta>,
    output: Option<&ActiveOutput>,
    active_device: Option<&String>,
    exclusive_fallback: Option<&String>,
    eq_active: bool,
    speed: f32,
    crossfade_ms: u32,
    volume: f32,
) -> AudioSignalPath {
    let source_rate = meta.map(|m| m.sample_rate);
    let output_rate = output.map(ActiveOutput::sample_rate);
    let output_mode = output.map(ActiveOutput::mode).unwrap_or(OutputMode::Shared);
    let resampled = match (source_rate, output_rate) {
        (Some(sr), Some(or)) => sr != or,
        _ => false,
    };
    let speed_active = speed != 1.0;
    let replay_gain_db = meta.and_then(|m| m.replay_gain_db);
    let bit_perfect = output_mode.is_exclusive()
        && meta.zip(output).is_some_and(|(m, out)| {
            m.gain == 1.0
                && m.channels == out.channels()
                && m.bit_depth
                    .is_some_and(|bits| matches!(bits, 16 | 24) && bits <= out.bit_depth())
                && m.format.as_deref().is_some_and(|fmt| {
                    matches!(
                        fmt.to_ascii_lowercase().as_str(),
                        "flac" | "wav" | "aiff" | "aif" | "alac" | "ape" | "tak"
                    )
                })
        })
        && !resampled
        && !eq_active
        && !speed_active
        && replay_gain_db.is_none()
        && crossfade_ms == 0
        && volume == 1.0;

    AudioSignalPath {
        source_format: meta.and_then(|m| m.format.clone()),
        source_sample_rate: source_rate,
        source_channels: meta.map(|m| m.channels),
        source_bit_depth: meta.and_then(|m| m.bit_depth),
        source_bitrate_kbps: meta.and_then(|m| m.bitrate_kbps),
        output_device: active_device.cloned(),
        output_mode,
        output_sample_rate: output_rate,
        output_channels: output.map(ActiveOutput::channels),
        output_bit_depth: output.map(ActiveOutput::bit_depth),
        output_sample_format: output.map(ActiveOutput::sample_format_label),
        resampled,
        replay_gain_db,
        eq_active,
        speed_active,
        crossfade_ms,
        bit_perfect,
        exclusive_fallback: exclusive_fallback.cloned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotplug_follow_system_default() {
        assert!(!should_reopen_device(
            true,
            None,
            Some("Speakers"),
            Some("Speakers"),
            None
        ));
        assert!(should_reopen_device(
            true,
            None,
            Some("Speakers"),
            Some("Headphones"),
            None
        ));
        assert!(should_reopen_device(
            false,
            None,
            None,
            Some("Speakers"),
            None
        ));
        assert!(!should_reopen_device(false, None, None, None, None));
    }

    #[test]
    fn hotplug_pinned_device_fallback_and_reconnect() {
        let avail = vec!["Speakers".to_string(), "USB DAC".to_string()];
        assert!(!should_reopen_device(
            true,
            Some("USB DAC"),
            Some("USB DAC"),
            Some("Speakers"),
            Some(&avail),
        ));
        let unplugged = vec!["Speakers".to_string()];
        assert!(should_reopen_device(
            true,
            Some("USB DAC"),
            Some("USB DAC"),
            Some("Speakers"),
            Some(&unplugged),
        ));
        assert!(!should_reopen_device(
            true,
            Some("USB DAC"),
            Some("Speakers"),
            Some("Speakers"),
            Some(&unplugged),
        ));
        assert!(should_reopen_device(
            true,
            Some("USB DAC"),
            Some("Speakers"),
            Some("Speakers"),
            Some(&avail),
        ));
    }
}
