#[cfg(not(target_os = "android"))]
use std::time::Duration;

use rodio::cpal::SampleFormat;
#[cfg(not(target_os = "android"))]
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::mixer::Mixer;
#[cfg(not(target_os = "android"))]
use rodio::{OutputStream, OutputStreamBuilder};

use crate::seamless::TrackAudioMeta;
use crate::{AudioSignalPath, OutputMode};

pub(crate) type OutputResult = Result<(ActiveOutput, Option<String>, Option<String>), String>;

pub(crate) enum ActiveOutput {
    #[cfg(target_os = "android")]
    Shared(android::Stream),
    /// Straight to a USB DAC, see [`crate::usb_dac`].
    #[cfg(target_os = "android")]
    UsbDac(android::Stream),
    #[cfg(not(target_os = "android"))]
    Shared(OutputStream),
    #[cfg(target_os = "windows")]
    WasapiExclusive(crate::wasapi_exclusive::WasapiExclusiveStream),
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    Asio(crate::asio::AsioStream),
}

impl ActiveOutput {
    pub(crate) fn mixer(&self) -> &Mixer {
        match self {
            #[cfg(target_os = "android")]
            ActiveOutput::Shared(s) | ActiveOutput::UsbDac(s) => &s.mixer,
            #[cfg(not(target_os = "android"))]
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
            #[cfg(target_os = "android")]
            ActiveOutput::UsbDac(_) => OutputMode::WasapiExclusive,
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(_) => OutputMode::WasapiExclusive,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(_) => OutputMode::Asio,
        }
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        match self {
            #[cfg(target_os = "android")]
            ActiveOutput::Shared(s) | ActiveOutput::UsbDac(s) => s.sample_rate,
            #[cfg(not(target_os = "android"))]
            ActiveOutput::Shared(s) => s.config().sample_rate(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.sample_rate,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.sample_rate,
        }
    }

    pub(crate) fn channels(&self) -> u16 {
        match self {
            #[cfg(target_os = "android")]
            ActiveOutput::Shared(_) | ActiveOutput::UsbDac(_) => android::CHANNELS,
            #[cfg(not(target_os = "android"))]
            ActiveOutput::Shared(s) => s.config().channel_count(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.channels,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.channels,
        }
    }

    pub(crate) fn bit_depth(&self) -> u8 {
        match self {
            #[cfg(target_os = "android")]
            ActiveOutput::Shared(s) | ActiveOutput::UsbDac(s) => sample_format_bits(s.format),
            #[cfg(not(target_os = "android"))]
            ActiveOutput::Shared(s) => sample_format_bits(s.config().sample_format()),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.wire_format.bit_depth(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.sample_type.bit_depth(),
        }
    }

    pub(crate) fn sample_format_label(&self) -> String {
        match self {
            #[cfg(target_os = "android")]
            ActiveOutput::Shared(s) | ActiveOutput::UsbDac(s) => {
                sample_format_label(s.format).to_string()
            }
            #[cfg(not(target_os = "android"))]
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
            ActiveOutput::Shared(_) | ActiveOutput::UsbDac(_) => android::stream_lost(),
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
            #[cfg(target_os = "android")]
            ActiveOutput::UsbDac(_) => None,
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

    use ndk::audio::{
        AudioCallbackResult, AudioDirection, AudioError, AudioFormat, AudioStream,
        AudioStreamBuilder, Clockid,
    };
    use rodio::cpal::SampleFormat;
    use rodio::mixer::Mixer;

    use crate::heard;
    use crate::usb_dac::{self, DacFormat};

    const SAMPLE_RATE: u32 = 44_100;
    pub(super) const CHANNELS: u16 = 2;

    /// How much sound waits for Bluetooth, in milliseconds. Left alone, Android
    /// keeps as little as two rounds of its mixer, and everything from reading
    /// the file to the equalizer happens while it waits for more: one late
    /// round and the headphones run dry. Android asks for more when half of it
    /// is played, so rendering may be late by the other half. It is also how
    /// much later a pause is heard, hence not more, and only for Bluetooth.
    const WIRELESS_BUFFER_MS: u32 = 400;

    static LOST: AtomicBool = AtomicBool::new(false);

    /// The default output. Opened without `cpal`, which cannot tell how much
    /// sound is still on its way to the ear.
    pub(crate) struct Stream {
        stream: AudioStream,
        pub(super) mixer: Mixer,
        pub(super) sample_rate: u32,
        pub(super) format: SampleFormat,
        /// Gives the DAC back once the stream is closed.
        _claim: Option<Claim>,
    }

    impl Stream {
        fn start(&self) -> Result<(), AudioError> {
            log::info!(
                "audio stream: device {}, {} Hz, buffer {} of {} frames, burst {}",
                self.stream.device_id(),
                self.sample_rate,
                self.stream.buffer_size_in_frames(),
                self.stream.buffer_capacity_in_frames(),
                self.stream.frames_per_burst(),
            );
            self.stream.request_start()
        }
    }

    struct Claim;

    impl Drop for Claim {
        fn drop(&mut self) {
            usb_dac::release();
        }
    }

    pub(super) fn stream_lost() -> bool {
        LOST.load(Ordering::Acquire)
    }

    pub(super) fn open() -> Result<Stream, AudioError> {
        let open = |buffer_ms| open_as(SAMPLE_RATE, SampleFormat::F32, None, buffer_ms);
        let stream = if usb_dac::wireless(0) {
            open(Some(WIRELESS_BUFFER_MS))?
        } else {
            let stream = open(None)?;
            // While headphones connect, the system may be ahead of its answer.
            if usb_dac::wireless(stream.stream.device_id()) {
                drop(stream);
                open(Some(WIRELESS_BUFFER_MS))?
            } else {
                stream
            }
        };
        stream.start()?;
        Ok(stream)
    }

    /// The DAC alone, as close to the track's own `rate` as it can play.
    pub(super) fn open_dac(rate: u32) -> Result<Stream, String> {
        let DacFormat {
            device,
            sample_rate,
            format,
        } = usb_dac::claim(rate)?;
        // Dropped after the stream, also when it does not open.
        let claim = Claim;
        let mut stream =
            open_as(sample_rate, format, Some(device), None).map_err(|e| format!("aaudio: {e}"))?;
        stream._claim = Some(claim);
        stream.start().map_err(|e| format!("aaudio: {e}"))?;
        Ok(stream)
    }

    fn open_as(
        sample_rate: u32,
        format: SampleFormat,
        device: Option<i32>,
        buffer_ms: Option<u32>,
    ) -> Result<Stream, AudioError> {
        LOST.store(false, Ordering::Release);
        let (mixer, mut source) = rodio::mixer::mixer(CHANNELS, sample_rate);
        let mut clock = StreamClock::new(sample_rate);
        let mut builder = AudioStreamBuilder::new()?
            .direction(AudioDirection::Output)
            .channel_count(i32::from(CHANNELS))
            .format(match format {
                SampleFormat::I16 => AudioFormat::PCM_I16,
                // The two from `AAudio.h` that the crate does not name (Android 12).
                SampleFormat::I24 => AudioFormat::__Unknown(3),
                SampleFormat::I32 => AudioFormat::__Unknown(4),
                _ => AudioFormat::PCM_Float,
            })
            .sample_rate(sample_rate as i32);
        if let Some(device) = device {
            builder = builder.device_id(device);
        }
        if let Some(ms) = buffer_ms {
            builder = builder.buffer_capacity_in_frames((sample_rate * ms / 1000) as i32);
        }
        let stream = builder
            .data_callback(Box::new(move |stream, data, frames| {
                let samples = frames.max(0) as usize * usize::from(CHANNELS);
                heard::begin();
                // SAFETY: AAudio hands over `frames` frames in the format above.
                unsafe { fill(data.cast(), samples, format, &mut source) };
                heard::end(clock.heard_at(stream, frames));
                AudioCallbackResult::Continue
            }))
            .error_callback(Box::new(|_, e| {
                log::warn!("audio stream error: {e}");
                LOST.store(true, Ordering::Release);
            }))
            .open_stream()?;
        Ok(Stream {
            stream,
            mixer,
            sample_rate,
            format,
            _claim: None,
        })
    }

    /// # Safety
    /// `out` must hold `samples` samples of `format`.
    unsafe fn fill(
        out: *mut u8,
        samples: usize,
        format: SampleFormat,
        source: &mut impl Iterator<Item = f32>,
    ) {
        let mut next = || source.next().unwrap_or(0.0);
        // SAFETY: promised by the caller.
        unsafe {
            match format {
                SampleFormat::I16 => std::slice::from_raw_parts_mut(out.cast::<i16>(), samples)
                    .iter_mut()
                    .for_each(|s| *s = usb_dac::to_int(next(), 16) as i16),
                SampleFormat::I24 => std::slice::from_raw_parts_mut(out, samples * 3)
                    .chunks_exact_mut(3)
                    .for_each(|s| {
                        s.copy_from_slice(&usb_dac::to_int(next(), 24).to_le_bytes()[..3])
                    }),
                SampleFormat::I32 => std::slice::from_raw_parts_mut(out.cast::<i32>(), samples)
                    .iter_mut()
                    .for_each(|s| *s = usb_dac::to_int(next(), 32)),
                _ => std::slice::from_raw_parts_mut(out.cast::<f32>(), samples)
                    .iter_mut()
                    .for_each(|s| *s = next()),
            }
        }
    }

    /// Turns the stream's frame count into the time a frame is heard.
    struct StreamClock {
        sample_rate: u32,
        origin: heard::Origin,
        underruns: i32,
    }

    impl StreamClock {
        fn new(sample_rate: u32) -> Self {
            Self {
                sample_rate,
                origin: heard::Origin::new(),
                underruns: 0,
            }
        }

        /// When the last of the `frames` being written now will be heard.
        fn heard_at(&mut self, stream: &AudioStream, frames: i32) -> i64 {
            let rate = i64::from(self.sample_rate);
            let ns = |frames: i64| frames * 1_000_000_000 / rate;
            let underruns = stream.x_run_count();
            if underruns != self.underruns {
                self.underruns = underruns;
                // Ever rarer, so that a bad connection does not flood the log.
                if underruns.count_ones() == 1 {
                    log::warn!("audio buffer ran dry {underruns} times");
                }
                self.origin.restart();
            }
            let written = stream.frames_written();
            if let Ok(t) = stream.timestamp(Clockid::Monotonic)
                && t.time_nanoseconds > 0
                && (1..=written).contains(&t.frame_position)
            {
                self.origin.add(t.time_nanoseconds - ns(t.frame_position));
            }
            let end = written + i64::from(frames);
            match self.origin.value() {
                Some(origin) => origin + ns(end),
                // Not known right after the start: count what waits in the buffer.
                None => heard::now_ns() + ns(end - stream.frames_read()),
            }
        }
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
    let stream = android::open().map_err(|e| e.to_string())?;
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
            #[cfg(target_os = "android")]
            {
                let (rate, _) = preferred_format.unwrap_or((44_100, 2));
                match android::open_dac(rate) {
                    Ok(stream) => {
                        log::info!("USB DAC: {} Hz, {}", stream.sample_rate, stream.format);
                        let name = crate::default_output_device_name();
                        Ok((ActiveOutput::UsbDac(stream), name, None))
                    }
                    Err(reason) => {
                        log::info!("no exclusive USB output: {reason}");
                        let (shared, name) = open_shared_stream(wanted)?;
                        Ok((shared, name, Some(reason)))
                    }
                }
            }
            #[cfg(not(any(target_os = "windows", target_os = "android")))]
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
