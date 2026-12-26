//! Mono audio engine.
//!
//! [`PlaybackBackend`] is what the UI drives: load / play / pause / seek,
//! a polled [`Status`] (including live [`AudioSignalPath`] telemetry), and
//! [`PlaybackEvent`]s for "ended", "transitioned" (gapless/crossfade), and
//! "failed".
//! [`Player`] is the backend for every platform whose audio we can fetch
//! ourselves (NetEase, QQ Music, Bilibili, local files). DRM platforms
//! (Spotify, Apple Music) slot in via their own [`PlaybackBackend`]s.
//!
//! A dedicated audio thread owns the output device (`rodio::OutputStream` /
//! native Windows WASAPI Exclusive / ASIO stream); [`Player`] is a cheap,
//! cloneable handle to it.

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod asio;
pub mod cache;
mod contain;
mod decode;
mod decrypt;
mod engine;
pub mod eq;
mod ffmpeg;
mod fmp4;
mod heard;
pub mod loudness;
pub mod meter;
mod output;
mod resample;
pub mod seamless;
pub mod speed;
mod stream;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub mod usb_dac;
#[cfg(target_os = "windows")]
mod wasapi_exclusive;

rust_i18n::i18n!("locales", fallback = "en");

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};

pub use cache::{
    AudioCache, CacheStats, CachedAudio, CachedAudioMeta, DEFAULT_CACHE_LIMIT_MB, cache_key,
};
pub use eq::{
    DEFAULT_EQ_FREQS, EQ_PRESETS, EqBand, EqConfig, EqFilterKind, EqPresetMeta, MAX_GAIN_DB,
    MIN_GAIN_DB,
};
pub use meter::{AudioEnergy, live_audio_energy, reset_live_audio_energy};
pub use mono_core::{BackendKind, StreamDecrypt};
pub use speed::{MAX_SPEED, MIN_SPEED};

use decode::{AudioReader, BoxedSource, local_file_path, open_source};
use engine::{AudioEngine, Command, EngineHandles};
use eq::SharedEq;
use output::{OutputResult, open_output};

// PCM decoders normalize by 2^(bits-1). Saturate the positive endpoint
// before packing so +1.0 cannot wrap around to negative full scale.
#[cfg(any(windows, test))]
#[inline]
fn pcm(sample: f64, bits: u8) -> i32 {
    let scale = (1_u64 << (bits - 1)) as f64;
    (sample * scale).round().clamp(-scale, scale - 1.0) as i32
}

#[test]
fn pcm_roundtrip_and_saturation() {
    for bits in [16, 18, 20, 24, 32] {
        let scale = 1_i64 << (bits - 1);
        assert_eq!(pcm(1.0, bits) as i64, scale - 1);
        assert_eq!(pcm(-1.0, bits) as i64, -scale);
        if bits <= 24 {
            for n in (-scale..scale)
                .step_by(if bits == 16 { 1 } else { 97 })
                .chain([scale - 1, -scale + 1])
            {
                let decoded = n as f32 / scale as f32;
                assert_eq!(pcm(decoded as f64, bits) as i64, n);
            }
        }
    }
}

/// Default opening segment prefetched for the next track (~2 MiB).
pub const DEFAULT_PREFETCH_BYTES: u64 = 2 * 1024 * 1024;

/// Active audio driver delivery mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    #[default]
    Shared,
    WasapiExclusive,
    Asio,
}

impl OutputMode {
    /// Whether this mode bypasses the OS mixer for direct hardware / Bit-Perfect delivery.
    pub fn is_exclusive(self) -> bool {
        matches!(self, Self::WasapiExclusive | Self::Asio)
    }

    pub(crate) fn to_u8(self) -> u8 {
        match self {
            Self::Shared => 0,
            Self::WasapiExclusive => 1,
            Self::Asio => 2,
        }
    }

    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::WasapiExclusive,
            2 => Self::Asio,
            _ => Self::Shared,
        }
    }
}

/// Live audio signal path telemetry (for the audiophile Signal Path Inspector).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioSignalPath {
    pub source_format: Option<String>,
    pub source_sample_rate: Option<u32>,
    pub source_channels: Option<u16>,
    pub source_bit_depth: Option<u8>,
    pub source_bitrate_kbps: Option<u32>,
    pub output_device: Option<String>,
    pub output_mode: OutputMode,
    pub output_sample_rate: Option<u32>,
    pub output_channels: Option<u16>,
    pub output_bit_depth: Option<u8>,
    pub output_sample_format: Option<String>,
    pub resampled: bool,
    pub replay_gain_db: Option<f32>,
    pub eq_active: bool,
    pub speed_active: bool,
    pub crossfade_ms: u32,
    pub bit_perfect: bool,
    /// Present when WASAPI Exclusive was requested but fell back to Shared mode.
    pub exclusive_fallback: Option<String>,
}

/// An audio output device reported by the host audio backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    pub name: String,
    pub is_default: bool,
}

/// Name of the system's current default audio output device, if any.
pub fn default_output_device_name() -> Option<String> {
    rodio::cpal::default_host()
        .default_output_device()
        .and_then(|d| d.name().ok())
}

/// Available audio output devices, with the system default listed first.
pub fn list_output_devices() -> Vec<OutputDevice> {
    let host = rodio::cpal::default_host();
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let mut devices: Vec<OutputDevice> = Vec::new();
    if let Ok(iter) = host.output_devices() {
        for dev in iter {
            let Ok(name) = dev.name() else { continue };
            if name.is_empty() {
                continue;
            }
            let is_default = default_name.as_deref() == Some(name.as_str());
            if let Some(existing) = devices.iter_mut().find(|d| d.name == name) {
                existing.is_default |= is_default;
            } else {
                devices.push(OutputDevice { name, is_default });
            }
        }
    }
    devices.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.cmp(&b.name))
    });
    devices
}

/// Whether this platform supports native WASAPI Exclusive (Bit-Perfect) output.
pub fn supports_wasapi_exclusive() -> bool {
    cfg!(target_os = "windows")
}

/// Whether this platform supports native ASIO (Audio Stream Input/Output) output.
pub fn supports_asio() -> bool {
    cfg!(all(target_os = "windows", target_arch = "x86_64"))
}

/// Installed ASIO drivers on this machine (Windows x64 only).
pub fn list_asio_devices() -> Vec<OutputDevice> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        asio::list_drivers()
            .into_iter()
            .enumerate()
            .map(|(i, d)| OutputDevice {
                name: d.name,
                is_default: i == 0,
            })
            .collect()
    }
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    {
        Vec::new()
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum PlaybackState {
    #[default]
    Idle,
    Loading,
    Playing,
    Paused,
    /// The current source finished playing by itself.
    Ended,
    Error(String),
}

/// Where the music is at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Playhead {
    pub position: Duration,
    /// It stays there until the first sound from there is heard.
    pub starts_in: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub state: PlaybackState,
    pub position: Duration,
    /// When the music is at `position`: ahead while its sound is still on the way.
    pub measured_at: Option<Instant>,
    pub duration: Duration,
    /// Download progress of the current source, 0..=1.
    pub buffered: f32,
    /// Increments for every `load`, so callers can tell sources apart.
    pub generation: u64,
    /// Name of the currently active audio output device, if known.
    pub output_device: Option<String>,
    /// Live signal path telemetry for the currently playing audio chain.
    pub signal_path: AudioSignalPath,
}

/// Something the UI must react to (as opposed to [`Status`], which it polls).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackEvent {
    /// The source of `generation` played to its end.
    Ended(u64),
    /// The engine seamlessly advanced (gapless or crossfade) from `from` to `to`.
    Transitioned { from: u64, to: u64 },
    /// The source of `generation` could not be played. `expired` means the
    /// server rejected the URL (403/410): resolve a fresh one and retry.
    Failed {
        generation: u64,
        error: String,
        expired: bool,
    },
}

/// A playback engine. The player bar, SMTC and auto-advance only talk to
/// this trait, so a delegated (SDK) backend can slot in next to [`Player`].
pub trait PlaybackBackend: Send + Sync {
    fn kind(&self) -> BackendKind;
    /// Replace the current source. Returns the new generation.
    fn load(&self, req: LoadRequest) -> u64;
    /// Pre-decode and queue the next track for sample-accurate Gapless or
    /// Crossfade handoff. Returns the reserved generation if supported.
    fn queue_next(&self, _req: LoadRequest) -> Option<u64> {
        None
    }
    /// Drop any pre-queued next track.
    fn clear_next(&self) {}
    /// Warm the opening segment of the upcoming track in the background.
    fn prefetch(&self, _req: PrefetchRequest) {}
    /// Cancel any in-flight next-track prefetch.
    fn cancel_prefetch(&self) {}
    fn play(&self);
    fn pause(&self);
    fn seek(&self, to: Duration);
    /// 0.0 ..= 1.0
    fn set_volume(&self, v: f32);
    /// Loudness normalization factor for the loaded track (1.0 = off).
    /// Backends that can't change it ignore this.
    fn set_gain(&self, _gain: f32) {}
    /// Loudness normalization factor along with display dB for signal-path telemetry.
    fn set_gain_with_db(&self, gain: f32, _replay_gain_db: Option<f32>) {
        self.set_gain(gain);
    }
    /// Playback speed multiplier (1.0 = normal, pitch-preserving).
    /// Backends that can't change it ignore this.
    fn set_speed(&self, _speed: f32) {}
    /// Switch audio output device (`None` = follow system default / first ASIO driver).
    /// Backends that don't own audio output ignore this.
    fn set_output_device(&self, _name: Option<String>) {}
    /// Switch audio driver delivery mode (`Shared`, `WasapiExclusive`, or `Asio`).
    fn set_output_mode(&self, mode: OutputMode) {
        self.set_exclusive_mode(mode == OutputMode::WasapiExclusive);
    }
    /// Atomically switch both output mode and target device (avoids double reopen
    /// when toggling between WASAPI/Shared devices and ASIO drivers).
    fn set_output_mode_and_device(&self, mode: OutputMode, device: Option<String>) {
        self.set_output_device(device);
        self.set_output_mode(mode);
    }
    /// Toggle native WASAPI Exclusive (Bit-Perfect) output mode.
    fn set_exclusive_mode(&self, _exclusive: bool) {}
    /// Open the active ASIO driver's native control panel dialog, if available.
    fn open_asio_control_panel(&self) {}
    /// Set crossfade duration in milliseconds (`0` = true Gapless).
    fn set_crossfade_ms(&self, _ms: u32) {}
    /// Update the live Parametric EQ configuration.
    fn set_eq(&self, _config: EqConfig) {}
    fn stop(&self);
    fn status(&self) -> Status;
    /// Where the music is at this moment; [`Status::position`] can be a poll old.
    fn playhead(&self) -> Playhead {
        Playhead {
            position: self.status().position,
            starts_in: Duration::ZERO,
        }
    }
    /// Events since the last call, oldest first.
    fn drain_events(&self) -> Vec<PlaybackEvent>;
    /// Synchronously stop playback and release hardware audio outputs (ASIO /
    /// WASAPI Exclusive / WebView hosts) before process exit or update restart.
    fn shutdown(&self) {
        self.stop();
    }
}

#[derive(Clone)]
pub struct LoadRequest {
    /// Either an HTTP(S) URL or a local file path (or `file://` URI).
    pub url: String,
    /// Content length if already known (enables seeking right away).
    pub size: Option<u64>,
    /// Container hint, e.g. `"mp3"` or `"flac"`.
    pub format: Option<String>,
    /// Duration from metadata; used for the progress bar.
    pub duration: Duration,
    pub autoplay: bool,
    /// Resume from here relative to `range_start` (e.g. after switching quality mid-song).
    pub start_at: Duration,
    /// Optional HTTP headers (for authenticated / Referer-checked CDNs).
    pub headers: Vec<(String, String)>,
    /// Optional segment start offset (for CUE sheet tracks).
    pub range_start: Duration,
    /// Optional segment end offset (for CUE sheet tracks).
    pub range_end: Option<Duration>,
    /// Optional disk-cache / prefetch key (omitted for local files & trial clips).
    pub cache_key: Option<String>,
    /// Metadata saved alongside the cached audio bytes when download completes.
    pub cache_meta: Option<CachedAudioMeta>,
    /// Loudness normalization factor for this track (1.0 = unchanged).
    pub gain: f32,
    /// Optional ReplayGain adjustment in dB for signal-path telemetry.
    pub replay_gain_db: Option<f32>,
    /// Optional known bit depth (e.g. 16 / 24) from local file metadata.
    pub bit_depth: Option<u8>,
    /// Optional known bitrate in kbps from metadata.
    pub bitrate_kbps: Option<u32>,
    /// Optional on-the-fly decryption applied while reading/seeking.
    pub decrypt: Option<StreamDecrypt>,
    /// Byte offset where the audio container starts (e.g. Spotify's 167-byte Ogg header).
    pub body_offset: u64,
}

pub struct PrefetchRequest {
    pub cache_key: String,
    pub url: String,
    pub size: Option<u64>,
    pub headers: Vec<(String, String)>,
    pub cache_meta: Option<CachedAudioMeta>,
    /// Stop downloading after this many bytes until promoted to active playback.
    pub limit_bytes: u64,
}

/// The rodio/symphonia + optional WASAPI Exclusive / ASIO backend.
#[derive(Clone)]
pub struct Player {
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
    generation: Arc<Mutex<u64>>,
    speed_bits: Arc<AtomicU32>,
    eq: Arc<SharedEq>,
    crossfade_ms: Arc<AtomicU32>,
    output_mode_requested: Arc<AtomicU8>,
    cache: Arc<AudioCache>,
}

impl Player {
    pub fn new() -> Self {
        Self::with_cache(Arc::new(AudioCache::new(DEFAULT_CACHE_LIMIT_MB)))
    }

    pub fn with_cache(cache: Arc<AudioCache>) -> Self {
        Self::spawn(cache, || open_output(None, OutputMode::Shared, None))
    }

    fn spawn(
        cache: Arc<AudioCache>,
        open_initial_output: impl FnOnce() -> OutputResult + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let speed_bits = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let eq = Arc::new(SharedEq::default());
        let crossfade_ms = Arc::new(AtomicU32::new(0));
        let output_mode_requested = Arc::new(AtomicU8::new(OutputMode::Shared.to_u8()));
        let handles = EngineHandles {
            rx,
            tx: tx.clone(),
            status: status.clone(),
            events: events.clone(),
            speed_bits: speed_bits.clone(),
            eq: eq.clone(),
            crossfade_ms: crossfade_ms.clone(),
            output_mode_requested: output_mode_requested.clone(),
            cache: cache.clone(),
        };
        if let Err(e) = std::thread::Builder::new()
            .name("mono-audio".into())
            .spawn(move || AudioEngine::new(handles, open_initial_output).run())
        {
            log::error!("failed to spawn audio thread: {e}");
            status.lock().state = PlaybackState::Error(format!("audio thread spawn failed: {e}"));
        }
        Self {
            tx,
            status,
            events,
            generation: Arc::new(Mutex::new(0)),
            speed_bits,
            eq,
            crossfade_ms,
            output_mode_requested,
            cache,
        }
    }

    pub fn cache(&self) -> &Arc<AudioCache> {
        &self.cache
    }

    pub fn status(&self) -> Status {
        self.status.lock().clone()
    }

    pub fn playhead(&self) -> Playhead {
        self.playhead_of(&self.status.lock())
    }

    fn playhead_of(&self, status: &Status) -> Playhead {
        match status.measured_at {
            Some(at) if status.state == PlaybackState::Playing => {
                let speed = f32::from_bits(self.speed_bits.load(Ordering::Relaxed));
                let now = Instant::now();
                // The engine measures again long before this limit.
                let since = now
                    .saturating_duration_since(at)
                    .min(Duration::from_millis(250));
                Playhead {
                    position: status.position + since.mul_f32(speed),
                    starts_in: at.saturating_duration_since(now),
                }
            }
            _ => Playhead {
                position: status.position,
                starts_in: Duration::ZERO,
            },
        }
    }

    /// Show the outcome of a command at once: whoever polls before the engine
    /// has run it would take the old state for an answer.
    fn expect(&self, state: PlaybackState) {
        let mut s = self.status.lock();
        s.position = self.playhead_of(&s).position;
        s.measured_at = Some(Instant::now() + heard::latency());
        s.state = state;
    }

    fn next_generation(&self) -> u64 {
        let mut g = self.generation.lock();
        *g += 1;
        *g
    }

    /// Replace the current source. Returns the new generation.
    pub fn load(&self, req: LoadRequest) -> u64 {
        let generation = self.next_generation();
        let is_local = local_file_path(&req.url).is_some()
            || req
                .cache_key
                .as_deref()
                .is_some_and(|k| self.cache.lookup(k).is_some());
        {
            let mut s = self.status.lock();
            s.state = PlaybackState::Loading;
            s.position = req.start_at;
            s.measured_at = None;
            s.duration = req.duration;
            s.buffered = if is_local { 1.0 } else { 0.0 };
            s.generation = generation;
        }
        let _ = self.tx.send(Command::Load(req, generation));
        generation
    }

    /// Pre-decode and attach the upcoming track for sample-accurate Gapless / Crossfade.
    pub fn queue_next(&self, req: LoadRequest) -> u64 {
        let generation = self.next_generation();
        let _ = self.tx.send(Command::QueueNext(req, generation));
        generation
    }

    pub fn clear_next(&self) {
        let _ = self.tx.send(Command::ClearNext);
    }

    pub fn prefetch(&self, req: PrefetchRequest) {
        let _ = self.tx.send(Command::Prefetch(req));
    }

    pub fn cancel_prefetch(&self) {
        let _ = self.tx.send(Command::CancelPrefetch);
    }

    pub fn play(&self) {
        let paused = self.status.lock().state == PlaybackState::Paused;
        if paused {
            self.expect(PlaybackState::Playing);
        }
        let _ = self.tx.send(Command::Play);
    }

    pub fn pause(&self) {
        let active = matches!(
            self.status.lock().state,
            PlaybackState::Playing | PlaybackState::Loading
        );
        if active {
            self.expect(PlaybackState::Paused);
        }
        let _ = self.tx.send(Command::Pause);
    }

    pub fn seek(&self, to: Duration) {
        {
            let mut s = self.status.lock();
            s.position = to;
            s.measured_at = Some(Instant::now() + heard::latency());
        }
        let _ = self.tx.send(Command::Seek(to));
    }

    pub fn set_gain(&self, gain: f32) {
        self.set_gain_with_db(gain, None);
    }

    pub fn set_gain_with_db(&self, gain: f32, replay_gain_db: Option<f32>) {
        let _ = self
            .tx
            .send(Command::Gain(gain.clamp(0.0, 4.0), replay_gain_db));
    }

    pub fn set_volume(&self, v: f32) {
        let _ = self.tx.send(Command::Volume(v.clamp(0.0, 1.0)));
    }

    pub fn set_speed(&self, speed: f32) {
        let clamped = speed.clamp(MIN_SPEED, MAX_SPEED);
        self.speed_bits.store(clamped.to_bits(), Ordering::Relaxed);
        let _ = self.tx.send(Command::Speed(clamped));
    }

    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed_bits.load(Ordering::Relaxed))
    }

    /// Switch audio output device (`None` = follow system default).
    pub fn set_output_device(&self, name: Option<String>) {
        let _ = self.tx.send(Command::SetOutputDevice(name));
    }

    pub fn set_output_mode(&self, mode: OutputMode) {
        self.output_mode_requested
            .store(mode.to_u8(), Ordering::Relaxed);
        let _ = self.tx.send(Command::SetOutputMode(mode));
    }

    pub fn set_output_mode_and_device(&self, mode: OutputMode, device: Option<String>) {
        self.output_mode_requested
            .store(mode.to_u8(), Ordering::Relaxed);
        let _ = self.tx.send(Command::SetOutputTarget { mode, device });
    }

    pub fn set_exclusive_mode(&self, exclusive: bool) {
        let mode = if exclusive {
            OutputMode::WasapiExclusive
        } else {
            OutputMode::Shared
        };
        self.set_output_mode(mode);
    }

    pub fn open_asio_control_panel(&self) {
        let _ = self.tx.send(Command::OpenAsioControlPanel);
    }

    pub fn set_crossfade_ms(&self, ms: u32) {
        let clamped = ms.min(12_000);
        self.crossfade_ms.store(clamped, Ordering::Relaxed);
        let _ = self.tx.send(Command::SetCrossfadeMs(clamped));
    }

    pub fn set_eq(&self, config: EqConfig) {
        self.eq.set(config);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Command::Stop);
    }

    /// Gracefully shut down the audio thread and release any active hardware
    /// output stream (ASIO / WASAPI Exclusive / Shared) before process exit.
    pub fn shutdown(&self) {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.tx.send(Command::Shutdown(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(2));
        }
    }
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackBackend for Player {
    fn kind(&self) -> BackendKind {
        BackendKind::Engine
    }
    fn load(&self, req: LoadRequest) -> u64 {
        Player::load(self, req)
    }
    fn queue_next(&self, req: LoadRequest) -> Option<u64> {
        Some(Player::queue_next(self, req))
    }
    fn clear_next(&self) {
        Player::clear_next(self)
    }
    fn prefetch(&self, req: PrefetchRequest) {
        Player::prefetch(self, req)
    }
    fn cancel_prefetch(&self) {
        Player::cancel_prefetch(self)
    }
    fn play(&self) {
        Player::play(self)
    }
    fn pause(&self) {
        Player::pause(self)
    }
    fn seek(&self, to: Duration) {
        Player::seek(self, to)
    }
    fn set_volume(&self, v: f32) {
        Player::set_volume(self, v)
    }
    fn set_gain(&self, gain: f32) {
        Player::set_gain(self, gain)
    }
    fn set_gain_with_db(&self, gain: f32, replay_gain_db: Option<f32>) {
        Player::set_gain_with_db(self, gain, replay_gain_db)
    }
    fn set_speed(&self, speed: f32) {
        Player::set_speed(self, speed)
    }
    fn set_output_device(&self, name: Option<String>) {
        Player::set_output_device(self, name)
    }
    fn set_output_mode(&self, mode: OutputMode) {
        Player::set_output_mode(self, mode)
    }
    fn set_output_mode_and_device(&self, mode: OutputMode, device: Option<String>) {
        Player::set_output_mode_and_device(self, mode, device)
    }
    fn set_exclusive_mode(&self, exclusive: bool) {
        Player::set_exclusive_mode(self, exclusive)
    }
    fn open_asio_control_panel(&self) {
        Player::open_asio_control_panel(self)
    }
    fn set_crossfade_ms(&self, ms: u32) {
        Player::set_crossfade_ms(self, ms)
    }
    fn set_eq(&self, config: EqConfig) {
        Player::set_eq(self, config)
    }
    fn stop(&self) {
        Player::stop(self)
    }
    fn status(&self) -> Status {
        Player::status(self)
    }
    fn playhead(&self) -> Playhead {
        Player::playhead(self)
    }
    fn drain_events(&self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut *self.events.lock())
    }
    fn shutdown(&self) {
        Player::shutdown(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_output_devices_does_not_panic() {
        let devices = list_output_devices();
        if let Some(pos) = devices.iter().position(|d| d.is_default) {
            assert_eq!(pos, 0);
        }
    }

    #[test]
    fn player_shutdown_exits_cleanly_without_audio_output() {
        // The shutdown contract does not depend on opening a real audio endpoint.
        let player = Player::spawn(Arc::new(AudioCache::new(DEFAULT_CACHE_LIMIT_MB)), || {
            Err("no audio output available".into())
        });
        player.status.lock().state = PlaybackState::Paused;
        player.shutdown();
        assert_eq!(player.status().state, PlaybackState::Idle);
    }
}
