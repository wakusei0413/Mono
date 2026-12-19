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
mod decrypt;
pub mod eq;
mod fmp4;
pub mod loudness;
pub mod meter;
mod resample;
pub mod seamless;

pub use meter::{AudioEnergy, live_audio_energy, reset_live_audio_energy};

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
pub mod speed;
mod stream;
#[cfg(target_os = "windows")]
mod wasapi_exclusive;
rust_i18n::i18n!("locales", fallback = "en");

use rust_i18n::t;

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

pub use cache::{
    AudioCache, CacheStats, CachedAudio, CachedAudioMeta, DEFAULT_CACHE_LIMIT_MB, cache_key,
};
pub use eq::{
    DEFAULT_EQ_FREQS, EQ_PRESETS, EqBand, EqConfig, EqFilterKind, EqPresetMeta, MAX_GAIN_DB,
    MIN_GAIN_DB,
};
pub use mono_core::{BackendKind, StreamDecrypt};
use parking_lot::Mutex;
use rodio::cpal::SampleFormat;
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::mixer::Mixer;
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};
mod ffmpeg;
use serde::{Deserialize, Serialize};

use eq::{EqSource, SharedEq};
use seamless::{PreparedTrack, SeamlessShared, SeamlessSource, TrackAudioMeta};
use speed::{Clock, Stretch};
pub use speed::{MAX_SPEED, MIN_SPEED};
use stream::{CacheTarget, Shared, StreamReader};

type BoxedSource = Box<dyn Source<Item = f32> + Send>;

/// Default opening segment prefetched for the next track (~2 MiB).
pub const DEFAULT_PREFETCH_BYTES: u64 = 2 * 1024 * 1024;

/// How often (in 50ms ticks) the audio thread polls for default/plugged output device changes.
const HOTPLUG_POLL_TICKS: u32 = 30;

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

    fn to_u8(self) -> u8 {
        match self {
            Self::Shared => 0,
            Self::WasapiExclusive => 1,
            Self::Asio => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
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

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub state: PlaybackState,
    pub position: Duration,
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

enum AudioReader {
    Http(StreamReader),
    File(BufReader<File>),
    Decrypt(Box<decrypt::DecryptSubfile<AudioReader>>),
}

impl Read for AudioReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            AudioReader::Http(r) => r.read(buf),
            AudioReader::File(r) => r.read(buf),
            AudioReader::Decrypt(r) => r.read(buf),
        }
    }
}

impl Seek for AudioReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            AudioReader::Http(r) => r.seek(pos),
            AudioReader::File(r) => r.seek(pos),
            AudioReader::Decrypt(r) => r.seek(pos),
        }
    }
}

enum Command {
    Load(LoadRequest, u64),
    QueueNext(LoadRequest, u64),
    ClearNext,
    Prefetch(PrefetchRequest),
    CancelPrefetch,
    Ready {
        generation: u64,
        source: BoxedSource,
        meta: TrackAudioMeta,
    },
    NextReady {
        generation: u64,
        source: BoxedSource,
        meta: TrackAudioMeta,
    },
    Failed {
        generation: u64,
        error: String,
        expired: bool,
    },
    Play,
    Pause,
    Seek(Duration),
    Volume(f32),
    Gain(f32, Option<f32>),
    Speed(f32),
    SetOutputDevice(Option<String>),
    SetOutputMode(OutputMode),
    SetOutputTarget {
        mode: OutputMode,
        device: Option<String>,
    },
    OpenAsioControlPanel,
    SetCrossfadeMs(u32),
    Stop,
    Shutdown(mpsc::SyncSender<()>),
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
        let (s, e, sp, eq_ref, cf, om, c) = (
            status.clone(),
            events.clone(),
            speed_bits.clone(),
            eq.clone(),
            crossfade_ms.clone(),
            output_mode_requested.clone(),
            cache.clone(),
        );
        let loop_tx = tx.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("mono-audio".into())
            .spawn(move || audio_thread(rx, loop_tx, s, e, sp, eq_ref, cf, om, c, open_initial_output))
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
        let _ = self.tx.send(Command::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Command::Pause);
    }

    pub fn seek(&self, to: Duration) {
        self.status.lock().position = to;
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
    fn drain_events(&self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut *self.events.lock())
    }
    fn shutdown(&self) {
        Player::shutdown(self)
    }
}

// ------------------------------------------------------------------ outputs

enum ActiveOutput {
    Shared(OutputStream),
    #[cfg(target_os = "windows")]
    WasapiExclusive(wasapi_exclusive::WasapiExclusiveStream),
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    Asio(asio::AsioStream),
}

impl ActiveOutput {
    fn mixer(&self) -> &Mixer {
        match self {
            ActiveOutput::Shared(s) => s.mixer(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.mixer(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.mixer(),
        }
    }

    fn mode(&self) -> OutputMode {
        match self {
            ActiveOutput::Shared(_) => OutputMode::Shared,
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(_) => OutputMode::WasapiExclusive,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(_) => OutputMode::Asio,
        }
    }

    fn sample_rate(&self) -> u32 {
        match self {
            ActiveOutput::Shared(s) => s.config().sample_rate(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.sample_rate,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.sample_rate,
        }
    }

    fn channels(&self) -> u16 {
        match self {
            ActiveOutput::Shared(s) => s.config().channel_count(),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.channels,
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.channels,
        }
    }

    fn bit_depth(&self) -> u8 {
        match self {
            ActiveOutput::Shared(s) => sample_format_bits(s.config().sample_format()),
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.wire_format.bit_depth(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => s.sample_type.bit_depth(),
        }
    }

    fn sample_format_label(&self) -> String {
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
    fn is_dead(&self) -> bool {
        match self {
            ActiveOutput::Shared(_) => false,
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => !s.is_alive(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(s) => !s.is_alive(),
        }
    }

    fn death_reason(&self) -> Option<String> {
        match self {
            ActiveOutput::Shared(_) => None,
            #[cfg(target_os = "windows")]
            ActiveOutput::WasapiExclusive(s) => s.last_error(),
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            ActiveOutput::Asio(_) => Some("ASIO output thread exited unexpectedly".into()),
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
    let open = || OutputStreamBuilder::from_default_device().and_then(|b| b.open_stream_or_fallback());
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

type OutputResult = Result<(ActiveOutput, Option<String>, Option<String>), String>;

fn open_output(
    wanted: Option<&str>,
    mode: OutputMode,
    preferred_format: Option<(u32, u16)>,
) -> OutputResult {
    match mode {
        OutputMode::WasapiExclusive => {
            #[cfg(target_os = "windows")]
            {
                let (rate, ch) = preferred_format.unwrap_or((44_100, 2));
                match wasapi_exclusive::WasapiExclusiveStream::open(wanted, rate, ch) {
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
                match asio::AsioStream::open(wanted, rate, ch) {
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
fn should_reopen_device(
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

// ------------------------------------------------------------------ probing

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn local_file_path(url: &str) -> Option<PathBuf> {
    if let Some(rest) = url.strip_prefix("file:///") {
        let decoded = percent_decode_utf8(rest);
        #[cfg(target_os = "windows")]
        return Some(PathBuf::from(decoded.replace('/', "\\")));
        #[cfg(not(target_os = "windows"))]
        return Some(PathBuf::from(format!("/{decoded}")));
    }
    if let Some(rest) = url.strip_prefix("file://") {
        let decoded = percent_decode_utf8(rest);
        return Some(PathBuf::from(decoded));
    }
    // Reject any other explicit URL scheme (http://, https://, data:, etc.).
    if url.contains("://") {
        return None;
    }
    Some(PathBuf::from(url))
}

fn open_source(
    mut reader: AudioReader,
    mut byte_len: Option<u64>,
    format: Option<&str>,
    decrypt: Option<StreamDecrypt>,
    body_offset: u64,
) -> Result<BoxedSource, String> {
    if decrypt.is_some() || body_offset > 0 {
        let wrapped = decrypt::DecryptSubfile::new(reader, decrypt, body_offset)
            .map_err(|e| e.to_string())?;
        reader = AudioReader::Decrypt(Box::new(wrapped));
        byte_len = byte_len.map(|l| l.saturating_sub(body_offset));
    }
    if fmp4::is_fmp4(&mut reader) {
        return fmp4::Fmp4Source::new(reader)
            .map(|s| Box::new(s) as BoxedSource)
            .map_err(|e| e.to_string());
    }
    let mut b = Decoder::builder().with_data(reader).with_gapless(true);
    if let Some(len) = byte_len.filter(|&l| l > 0) {
        b = b.with_byte_len(len);
    } else {
        b = b.with_seekable(true);
    }
    if let Some(f) = format {
        b = b.with_hint(f);
    }
    b.build()
        .map(|d| Box::new(d) as BoxedSource)
        .map_err(|e| e.to_string())
}

fn build_meta(req: &LoadRequest, generation: u64, source: &BoxedSource) -> TrackAudioMeta {
    let dur = if !req.duration.is_zero() {
        req.duration
    } else if let Some(d) = source.total_duration() {
        req.range_end
            .map(|end| end.saturating_sub(req.range_start))
            .unwrap_or_else(|| d.saturating_sub(req.range_start))
    } else {
        Duration::ZERO
    };
    TrackAudioMeta {
        generation,
        format: req.format.as_ref().map(|f| f.to_ascii_uppercase()),
        sample_rate: source.sample_rate().max(1),
        channels: source.channels().max(1),
        bit_depth: req.bit_depth,
        bitrate_kbps: req.bitrate_kbps,
        duration: dur,
        range_start: req.range_start,
        range_end: req.range_end,
        gain: req.gain,
        replay_gain_db: req.replay_gain_db,
    }
}

fn spawn_file_probe(
    path: PathBuf,
    req: LoadRequest,
    generation: u64,
    for_next: bool,
    tx: Sender<Command>,
) {
    let tx_err = tx.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("mono-audio-probe".into())
        .spawn(move || {
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    if !for_next {
                        let _ = tx.send(Command::Failed {
                            generation,
                            error: t!("playback.open_local_failed", error = e).into_owned(),
                            expired: false,
                        });
                    }
                    return;
                }
            };
            let file_len = file.metadata().ok().map(|m| m.len());
            let reader = AudioReader::File(BufReader::new(file));
            let native = || {
                open_source(
                    reader,
                    file_len,
                    req.format.as_deref(),
                    req.decrypt,
                    req.body_offset,
                )
            };
            let extended = || {
                let dir = mono_core::ffmpeg::tools_dir()
                    .ok_or_else(|| t!("playback.ffmpeg_missing").into_owned())?;
                ffmpeg::FfmpegSource::open(dir, &path)
                    .map(|source| Box::new(source) as BoxedSource)
                    .map_err(|error| format!("FFmpeg: {error}"))
            };
            let source = if req.decrypt.is_some() || req.body_offset > 0 {
                native()
            } else if mono_core::ffmpeg::handles(&path) {
                extended()
            } else {
                native().or_else(|error| extended().map_err(|_| error))
            };
            match source {
                Ok(mut source) => {
                    let meta = build_meta(&req, generation, &source);
                    let cmd = if for_next {
                        // Seek while preloading, never in the device callback.
                        if !meta.range_start.is_zero()
                            && let Err(err) = source.try_seek(meta.range_start)
                        {
                            log::warn!("Cannot preload segment: {err}");
                            return;
                        }
                        Command::NextReady {
                            generation,
                            source,
                            meta,
                        }
                    } else {
                        Command::Ready {
                            generation,
                            source,
                            meta,
                        }
                    };
                    let _ = tx.send(cmd);
                }
                Err(e) => {
                    if !for_next {
                        let _ = tx.send(Command::Failed {
                            generation,
                            error: t!("playback.decode_failed", error = e).into_owned(),
                            expired: false,
                        });
                    }
                }
            }
        })
    {
        log::error!("failed to spawn file probe thread: {e}");
        if !for_next {
            let _ = tx_err.send(Command::Failed {
                generation,
                error: t!("playback.decode_failed", error = e).into_owned(),
                expired: false,
            });
        }
    }
}

fn spawn_http_probe(
    shared: Arc<Shared>,
    req: LoadRequest,
    generation: u64,
    for_next: bool,
    tx: Sender<Command>,
) {
    let tx_err = tx.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("mono-audio-probe".into())
        .spawn(move || {
            let reader = AudioReader::Http(StreamReader::new(shared.clone()));
            let byte_len = req.size.filter(|&l| l > 0).or_else(|| shared.total());
            match open_source(
                reader,
                byte_len,
                req.format.as_deref(),
                req.decrypt,
                req.body_offset,
            ) {
                Ok(mut source) => {
                    let meta = build_meta(&req, generation, &source);
                    let cmd = if for_next {
                        // Seek while preloading, never in the device callback.
                        if !meta.range_start.is_zero()
                            && let Err(err) = source.try_seek(meta.range_start)
                        {
                            log::warn!("Cannot preload segment: {err}");
                            return;
                        }
                        Command::NextReady {
                            generation,
                            source,
                            meta,
                        }
                    } else {
                        Command::Ready {
                            generation,
                            source,
                            meta,
                        }
                    };
                    let _ = tx.send(cmd);
                }
                Err(e) => {
                    if !for_next {
                        let _ = tx.send(Command::Failed {
                            generation,
                            error: match shared.error() {
                                Some(http) if shared.failed() => {
                                    t!("playback.download_failed", error = http).into_owned()
                                }
                                _ => t!("playback.decode_failed", error = e).into_owned(),
                            },
                            expired: shared.url_expired(),
                        });
                    }
                }
            }
        })
    {
        log::error!("failed to spawn HTTP probe thread: {e}");
        if !for_next {
            let _ = tx_err.send(Command::Failed {
                generation,
                error: t!("playback.decode_failed", error = e).into_owned(),
                expired: false,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_probe(
    req: &LoadRequest,
    generation: u64,
    for_next: bool,
    cache: &Arc<AudioCache>,
    stream_slot: &mut Option<Arc<Shared>>,
    prefetched: &mut Option<(String, Arc<Shared>)>,
    reuse_slot: bool,
    tx: Sender<Command>,
) {
    if let Some(path) = local_file_path(&req.url) {
        spawn_file_probe(path, req.clone(), generation, for_next, tx);
    } else if let Some(key) = req.cache_key.as_deref()
        && let Some(hit) = cache.lookup(key)
    {
        log::debug!("audio cache hit: {key}");
        let mut req = req.clone();
        if req.format.is_none() {
            req.format = Some(hit.meta.format);
        }
        if req.decrypt.is_none() {
            req.decrypt = hit.meta.decrypt;
        }
        if req.body_offset == 0 {
            req.body_offset = hit.meta.body_offset;
        }
        spawn_file_probe(hit.path, req, generation, for_next, tx);
    } else {
        let shared = if reuse_slot && let Some(cur) = stream_slot.as_ref().filter(|s| s.is_usable())
        {
            cur.clone()
        } else {
            // Reuse an in-flight prefetch when it matches this track.
            let promoted = req.cache_key.as_deref().and_then(|key| {
                if prefetched
                    .as_ref()
                    .is_some_and(|(k, s)| k == key && s.is_usable())
                {
                    let (_, s) = prefetched.take()?;
                    s.promote();
                    log::debug!("promoted prefetched stream: {key}");
                    Some(s)
                } else {
                    None
                }
            });
            let shared = promoted.unwrap_or_else(|| {
                let target =
                    req.cache_key
                        .clone()
                        .zip(req.cache_meta.clone())
                        .map(|(key, meta)| CacheTarget {
                            cache: cache.clone(),
                            key,
                            meta,
                        });
                stream::spawn_download(req.url.clone(), req.size, req.headers.clone(), None, target)
            });
            *stream_slot = Some(shared.clone());
            shared
        };
        spawn_http_probe(shared, req.clone(), generation, for_next, tx);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_signal_path(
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

#[allow(clippy::too_many_arguments)]
fn audio_thread(
    rx: Receiver<Command>,
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
    speed_bits: Arc<AtomicU32>,
    eq: Arc<SharedEq>,
    crossfade_ms_atomic: Arc<AtomicU32>,
    output_mode_atomic: Arc<AtomicU8>,
    cache: Arc<AudioCache>,
    open_initial_output: impl FnOnce() -> OutputResult,
) {
    let mut selected_device: Option<String> = None;
    let mut active_device: Option<String> = None;
    let mut output_mode_requested = OutputMode::from_u8(output_mode_atomic.load(Ordering::Relaxed));
    let mut exclusive_fallback: Option<String> = None;
    let mut output: Option<(ActiveOutput, Sink)> = match open_initial_output() {
        Ok((out, name, fb)) => {
            let sink = Sink::connect_new(out.mixer());
            active_device = name.clone();
            exclusive_fallback = fb;
            status.lock().output_device = name;
            Some((out, sink))
        }
        Err(e) => {
            log::warn!("initial audio output open failed: {e}");
            None
        }
    };

    let mut current: Option<Arc<Shared>> = None;
    let mut next_stream: Option<Arc<Shared>> = None;
    let mut prefetched: Option<(String, Arc<Shared>)> = None;
    let mut last_load: Option<(LoadRequest, u64)> = None;
    let mut next_load: Option<(LoadRequest, u64)> = None;
    let mut pending_seek: Option<Duration> = None;
    let mut active_gen = 0u64;
    let mut seamless_ctrl: Option<Arc<SeamlessShared>> = None;
    let mut source_loaded = false;
    let mut want_playing = false;
    let mut volume: f32 = 1.0;
    let mut reported = false;
    let mut hotplug_ticks = 0u32;
    let mut last_dead_reopen: Option<Instant> = None;
    let emit = |e: PlaybackEvent| events.lock().push(e);

    macro_rules! reopen_output {
        ($preferred_fmt:expr) => {{
            let had_output = output.is_some();
            let resume_pos = if source_loaded {
                seamless_ctrl
                    .as_ref()
                    .map(|c| c.position())
                    .unwrap_or_else(|| status.lock().position)
            } else {
                pending_seek.unwrap_or_else(|| status.lock().position)
            };
            // Drop old stream before opening the new one so WASAPI exclusive / ASIO drivers release cleanly.
            output = None;
            seamless_ctrl = None;
            match open_output(
                selected_device.as_deref(),
                output_mode_requested,
                $preferred_fmt,
            ) {
                Ok((out, name, fb)) => {
                    let sink = Sink::connect_new(out.mixer());
                    sink.set_volume(volume * volume);
                    output = Some((out, sink));
                    active_device = name.clone();
                    exclusive_fallback = fb;
                    status.lock().output_device = name.clone();
                    log::info!(
                        "audio output switched -> {:?} (selected: {:?}, mode: {:?})",
                        name,
                        selected_device,
                        output_mode_requested
                    );

                    if let Some((req, load_gen)) = last_load.clone()
                        && load_gen == active_gen
                        && !reported
                    {
                        if source_loaded || !had_output {
                            source_loaded = false;
                            pending_seek = Some(resume_pos);
                            status.lock().position = resume_pos;
                            spawn_probe(
                                &req,
                                load_gen,
                                false,
                                &cache,
                                &mut current,
                                &mut prefetched,
                                true,
                                tx.clone(),
                            );
                        }
                    }
                }
                Err(e) => {
                    log::warn!("audio output open failed: {e}");
                    active_device = None;
                    exclusive_fallback = None;
                    source_loaded = false;
                    let mut s = status.lock();
                    s.output_device = None;
                    if last_load.as_ref().is_some_and(|(_, g)| *g == active_gen) && !reported {
                        s.state = PlaybackState::Paused;
                    }
                }
            }
        }};
    }

    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(cmd) => match cmd {
                Command::Prefetch(req) => {
                    if cache.lookup(&req.cache_key).is_some() {
                        continue;
                    }
                    if let Some((k, s)) = &prefetched
                        && k == &req.cache_key
                        && s.is_usable()
                    {
                        continue;
                    }
                    if let Some((_, old)) = prefetched.take() {
                        old.cancel();
                    }
                    let target = req.cache_meta.map(|meta| CacheTarget {
                        cache: cache.clone(),
                        key: req.cache_key.clone(),
                        meta,
                    });
                    let shared = stream::spawn_download(
                        req.url,
                        req.size,
                        req.headers,
                        Some(req.limit_bytes.max(256 * 1024)),
                        target,
                    );
                    prefetched = Some((req.cache_key, shared));
                }
                Command::CancelPrefetch => {
                    if let Some((_, old)) = prefetched.take() {
                        old.cancel();
                    }
                }
                Command::ClearNext => {
                    next_load = None;
                    if let Some(old) = next_stream.take() {
                        old.cancel();
                    }
                    if let Some(ctrl) = &seamless_ctrl {
                        ctrl.set_next(None);
                    }
                }
                Command::QueueNext(req, generation) => {
                    if let Some(old) = next_stream.take() {
                        old.cancel();
                    }
                    if let Some(ctrl) = &seamless_ctrl {
                        ctrl.set_next(None);
                    }
                    next_load = Some((req.clone(), generation));
                    spawn_probe(
                        &req,
                        generation,
                        true,
                        &cache,
                        &mut next_stream,
                        &mut prefetched,
                        false,
                        tx.clone(),
                    );
                }
                Command::Load(req, generation) => {
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    if let Some(old) = next_stream.take() {
                        old.cancel();
                    }
                    next_load = None;
                    seamless_ctrl = None;
                    if let Some((_, sink)) = &output {
                        // clear() waits for the render callback, which may be blocked in I/O.
                        sink.stop();
                    }
                    active_gen = generation;
                    source_loaded = false;
                    reported = false;
                    want_playing = req.autoplay;
                    pending_seek = Some(req.start_at);
                    last_load = Some((req.clone(), generation));

                    if output.is_none() {
                        match open_output(selected_device.as_deref(), output_mode_requested, None) {
                            Ok((out, name, fb)) => {
                                let sink = Sink::connect_new(out.mixer());
                                active_device = name.clone();
                                exclusive_fallback = fb;
                                status.lock().output_device = name;
                                output = Some((out, sink));
                            }
                            Err(e) => {
                                let error = t!("playback.device_failed", error = e).into_owned();
                                reported = true;
                                status.lock().state = PlaybackState::Error(error.clone());
                                emit(PlaybackEvent::Failed {
                                    generation,
                                    error,
                                    expired: false,
                                });
                                continue;
                            }
                        }
                    }
                    if let Some((_, sink)) = &output {
                        sink.set_volume(volume * volume);
                    }

                    spawn_probe(
                        &req,
                        generation,
                        false,
                        &cache,
                        &mut current,
                        &mut prefetched,
                        false,
                        tx.clone(),
                    );
                }
                Command::Ready {
                    generation,
                    source,
                    meta,
                } => {
                    if generation != active_gen {
                        continue;
                    }
                    // In direct hardware modes (WASAPI Exclusive / ASIO), match hardware sample rate & channels to the track!
                    let need_exclusive_reopen = output_mode_requested.is_exclusive()
                        && output.as_ref().is_none_or(|(out, _)| {
                            out.mode() != output_mode_requested
                                || out.sample_rate() != meta.sample_rate
                                || out.channels() != meta.channels
                        });
                    if need_exclusive_reopen {
                        output = None;
                        match open_output(
                            selected_device.as_deref(),
                            output_mode_requested,
                            Some((meta.sample_rate, meta.channels)),
                        ) {
                            Ok((out, name, fb)) => {
                                let sink = Sink::connect_new(out.mixer());
                                sink.set_volume(volume * volume);
                                active_device = name.clone();
                                exclusive_fallback = fb;
                                status.lock().output_device = name;
                                output = Some((out, sink));
                            }
                            Err(e) => {
                                let error = t!("playback.device_failed", error = e).into_owned();
                                reported = true;
                                status.lock().state = PlaybackState::Error(error.clone());
                                emit(PlaybackEvent::Failed {
                                    generation,
                                    error,
                                    expired: false,
                                });
                                continue;
                            }
                        }
                    }

                    let Some((out, sink)) = &mut output else {
                        continue;
                    };
                    // Appending to a stopped sink would also wait for the old queue.
                    *sink = Sink::connect_new(out.mixer());
                    sink.pause();
                    sink.set_volume(volume * volume);

                    {
                        let mut s = status.lock();
                        if s.duration.is_zero() && !meta.duration.is_zero() {
                            s.duration = meta.duration;
                        }
                    }

                    let speed = f32::from_bits(speed_bits.load(Ordering::Relaxed));
                    let clock = Arc::new(Clock::default());
                    clock.set_speed(speed);
                    let stretched = Stretch::new(source, clock.clone(), Duration::ZERO);
                    let prepared = PreparedTrack {
                        meta: meta.clone(),
                        clock,
                        source: stretched,
                    };
                    let lock_fmt = out.mode().is_exclusive();
                    let cf_ms = crossfade_ms_atomic.load(Ordering::Relaxed);
                    let shared_ctrl = Arc::new(SeamlessShared::new(&prepared, cf_ms, lock_fmt));
                    let seamless_src = SeamlessSource::new(prepared, shared_ctrl.clone());
                    let eq_src = EqSource::new(seamless_src, eq.clone());
                    let metered_src = meter::MeterSource::new(eq_src);
                    if metered_src.sample_rate() == out.sample_rate() {
                        sink.append(metered_src);
                    } else {
                        match resample::DeviceResampler::new(metered_src, out.sample_rate()) {
                            Ok(source) => sink.append(source),
                            Err(source) => {
                                log::warn!("Sinc resampler unavailable; using mixer conversion");
                                sink.append(source);
                            }
                        }
                    }
                    seamless_ctrl = Some(shared_ctrl);
                    source_loaded = true;

                    let rel_pos = pending_seek
                        .take()
                        .unwrap_or_else(|| status.lock().position);
                    let abs_pos = meta.range_start + rel_pos;
                    if !abs_pos.is_zero()
                        && let Err(e) = sink.try_seek(abs_pos)
                    {
                        log::warn!("initial seek to {abs_pos:?} failed: {e}");
                    }
                    if want_playing {
                        sink.play();
                    } else {
                        sink.pause();
                    }
                }
                Command::NextReady {
                    generation,
                    source,
                    meta,
                } => {
                    if next_load.as_ref().is_none_or(|(_, g)| *g != generation) {
                        continue;
                    }
                    let Some(ctrl) = &seamless_ctrl else {
                        continue;
                    };
                    let speed = f32::from_bits(speed_bits.load(Ordering::Relaxed));
                    let clock = Arc::new(Clock::default());
                    clock.set_speed(speed);
                    let stretched = Stretch::new(source, clock.clone(), meta.range_start);
                    ctrl.set_next(Some(PreparedTrack {
                        meta,
                        clock,
                        source: stretched,
                    }));
                }
                Command::Failed {
                    generation,
                    error,
                    expired,
                } => {
                    if generation == active_gen && !reported {
                        reported = true;
                        status.lock().state = PlaybackState::Error(error.clone());
                        emit(PlaybackEvent::Failed {
                            generation,
                            error,
                            expired,
                        });
                    }
                }
                Command::Play => {
                    want_playing = true;
                    if output.is_none() {
                        let fmt = seamless_ctrl.as_ref().map(|c| {
                            let m = c.current_meta();
                            (m.sample_rate, m.channels)
                        });
                        reopen_output!(fmt);
                    }
                    if let Some((_, sink)) = &output {
                        sink.play();
                    }
                }
                Command::Pause => {
                    want_playing = false;
                    meter::reset_live_audio_energy();
                    if let Some((_, sink)) = &output {
                        sink.pause();
                    }
                }
                Command::Seek(to) => {
                    if source_loaded {
                        if let (Some((_, sink)), Some(ctrl)) = (&output, &seamless_ctrl) {
                            let abs = ctrl.current_meta().range_start + to;
                            if let Err(e) = sink.try_seek(abs) {
                                log::warn!("seek failed: {e}");
                            }
                        }
                    } else {
                        pending_seek = Some(to);
                    }
                }
                Command::Volume(v) => {
                    volume = v;
                    if let Some((_, sink)) = &output {
                        sink.set_volume(volume * volume); // perceptual curve
                    }
                }
                Command::Gain(g, rg_db) => {
                    if let Some(ctrl) = &seamless_ctrl {
                        ctrl.set_current_gain(g, rg_db);
                    }
                    if let Some((req, _)) = &mut last_load {
                        req.gain = g;
                        req.replay_gain_db = rg_db;
                    }
                }
                Command::Speed(sp) => {
                    if let Some(ctrl) = &seamless_ctrl {
                        ctrl.set_speed(sp);
                    }
                }
                Command::SetOutputDevice(name) => {
                    let normalized = name.filter(|s| !s.is_empty());
                    let target_changed = selected_device != normalized;
                    selected_device = normalized;
                    let need_reopen = match selected_device.as_deref() {
                        Some(want) => output.is_none() || active_device.as_deref() != Some(want),
                        None => {
                            if output_mode_requested == OutputMode::Asio {
                                let first = list_asio_devices().into_iter().next().map(|d| d.name);
                                output.is_none() || active_device != first
                            } else {
                                let def = default_output_device_name();
                                output.is_none() || active_device != def
                            }
                        }
                    };
                    if target_changed || need_reopen {
                        let fmt = seamless_ctrl.as_ref().map(|c| {
                            let m = c.current_meta();
                            (m.sample_rate, m.channels)
                        });
                        reopen_output!(fmt);
                    }
                }
                Command::SetOutputMode(mode) => {
                    let mode_changed = output_mode_requested != mode;
                    let needs_retry = output.as_ref().is_none_or(|(o, _)| o.mode() != mode);
                    if mode_changed || needs_retry {
                        output_mode_requested = mode;
                        let fmt = seamless_ctrl.as_ref().map(|c| {
                            let m = c.current_meta();
                            (m.sample_rate, m.channels)
                        });
                        reopen_output!(fmt);
                    }
                }
                Command::SetOutputTarget { mode, device } => {
                    let normalized = device.filter(|s| !s.is_empty());
                    let mode_changed = output_mode_requested != mode;
                    let dev_changed = selected_device != normalized;
                    let needs_retry = output.as_ref().is_none_or(|(o, _)| o.mode() != mode);
                    output_mode_requested = mode;
                    selected_device = normalized;
                    if mode_changed || dev_changed || needs_retry {
                        let fmt = seamless_ctrl.as_ref().map(|c| {
                            let m = c.current_meta();
                            (m.sample_rate, m.channels)
                        });
                        reopen_output!(fmt);
                    }
                }
                Command::OpenAsioControlPanel => {
                    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                    if let Some((ActiveOutput::Asio(stream), _)) = &output {
                        stream.open_control_panel();
                    }
                }
                Command::SetCrossfadeMs(ms) => {
                    if let Some(ctrl) = &seamless_ctrl {
                        ctrl.set_crossfade_ms(ms);
                    }
                }
                Command::Stop => {
                    meter::reset_live_audio_energy();
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    if let Some(old) = next_stream.take() {
                        old.cancel();
                    }
                    if let Some((_, old)) = prefetched.take() {
                        old.cancel();
                    }
                    if let Some((_, sink)) = &output {
                        sink.stop();
                    }
                    seamless_ctrl = None;
                    last_load = None;
                    next_load = None;
                    pending_seek = None;
                    source_loaded = false;
                    want_playing = false;
                    status.lock().state = PlaybackState::Idle;
                }
                Command::Shutdown(ack) => {
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    if let Some(old) = next_stream.take() {
                        old.cancel();
                    }
                    if let Some((_, old)) = prefetched.take() {
                        old.cancel();
                    }
                    if let Some((_, sink)) = &output {
                        sink.stop();
                    }
                    drop(seamless_ctrl.take());
                    // Explicitly drop the hardware output stream (ASIO / WASAPI Exclusive / Shared)
                    // before acknowledging shutdown so drivers release cleanly prior to exit.
                    drop(output.take());
                    status.lock().state = PlaybackState::Idle;
                    let _ = ack.send(());
                    return;
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        // Handle any sample-accurate gapless / crossfade transitions that occurred inside the audio callback.
        if let Some(ctrl) = &seamless_ctrl {
            for tr in ctrl.drain_transitions() {
                active_gen = tr.to;
                reported = false;
                if let Some((next_req, g)) = next_load.take()
                    && g == tr.to
                {
                    last_load = Some((next_req, g));
                }
                if let Some(old) = current.take() {
                    old.cancel();
                }
                current = next_stream.take();
                {
                    let mut s = status.lock();
                    s.generation = tr.to;
                    s.duration = tr.meta.duration;
                    s.position = ctrl.position();
                    s.buffered = if current.is_some() {
                        current.as_ref().map_or(1.0, |c| c.progress())
                    } else {
                        1.0
                    };
                }
                emit(PlaybackEvent::Transitioned {
                    from: tr.from,
                    to: tr.to,
                });
            }
        }

        // Recover immediately if a WASAPI Exclusive or ASIO render thread exited
        // unexpectedly (e.g. USB DAC unplugged or exclusive session preempted).
        if let Some((out, _)) = &output
            && out.is_dead()
            && last_dead_reopen.is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            last_dead_reopen = Some(Instant::now());
            let reason = out
                .death_reason()
                .unwrap_or_else(|| "audio output stream lost".into());
            log::warn!("active audio output died ({reason}); reopening output");
            let fmt = seamless_ctrl.as_ref().map(|c| {
                let m = c.current_meta();
                (m.sample_rate, m.channels)
            });
            reopen_output!(fmt);
            if exclusive_fallback.is_none()
                && output
                    .as_ref()
                    .is_some_and(|(o, _)| o.mode() == OutputMode::Shared)
                && output_mode_requested.is_exclusive()
            {
                exclusive_fallback = Some(reason);
            }
        }

        // Honor ASIO driver reset requests (e.g. buffer size or clock changed in driver control panel).
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        if let Some((ActiveOutput::Asio(stream), _)) = &output
            && stream.take_reset_request()
        {
            log::info!("ASIO driver requested reset; reopening stream");
            let fmt = seamless_ctrl.as_ref().map(|c| {
                let m = c.current_meta();
                (m.sample_rate, m.channels)
            });
            reopen_output!(fmt);
        }

        // Poll periodically for hot-plugged or default-changed audio output devices.
        // Skip WASAPI hotplug polling when ASIO mode is requested, or when active device
        // uses the synthetic fallback label "Default Audio Device", to avoid reopen loops.
        hotplug_ticks = hotplug_ticks.wrapping_add(1);
        if hotplug_ticks >= HOTPLUG_POLL_TICKS {
            hotplug_ticks = 0;
            let using_synthetic_default = active_device.as_deref() == Some("Default Audio Device");
            if output_mode_requested != OutputMode::Asio && !using_synthetic_default {
                let sys_default = default_output_device_name();
                let avail_names: Option<Vec<String>> = selected_device
                    .as_ref()
                    .map(|_| list_output_devices().into_iter().map(|d| d.name).collect());
                if should_reopen_device(
                    output.is_some(),
                    selected_device.as_deref(),
                    active_device.as_deref(),
                    sys_default.as_deref(),
                    avail_names.as_deref(),
                ) {
                    let fmt = seamless_ctrl.as_ref().map(|c| {
                        let m = c.current_meta();
                        (m.sample_rate, m.channels)
                    });
                    reopen_output!(fmt);
                }
            }
        }

        // Publish status + live signal path telemetry.
        let cur_meta = seamless_ctrl.as_ref().map(|c| c.current_meta());
        let speed = f32::from_bits(speed_bits.load(Ordering::Relaxed));
        let signal_path = build_signal_path(
            cur_meta.as_ref(),
            output.as_ref().map(|(o, _)| o),
            active_device.as_ref(),
            exclusive_fallback.as_ref(),
            eq.is_active(),
            speed,
            crossfade_ms_atomic.load(Ordering::Relaxed),
            volume,
        );

        let mut s = status.lock();
        s.output_device = active_device.clone();
        s.signal_path = signal_path;
        if s.generation != active_gen {
            continue;
        }
        if let Some(cur) = &current {
            s.buffered = cur.progress();
        } else if source_loaded {
            s.buffered = 1.0;
        }
        if matches!(s.state, PlaybackState::Error(_) | PlaybackState::Idle) {
            continue;
        }
        if source_loaded && let (Some((_, sink)), Some(ctrl)) = (&output, &seamless_ctrl) {
            s.position = ctrl.position();
            let finished_naturally = ctrl.finished_generation() == active_gen;
            if (sink.empty() || finished_naturally) && !reported {
                reported = true;
                match current.as_ref().filter(|c| c.failed()) {
                    Some(cur) => {
                        let error = t!(
                            "playback.download_interrupted",
                            error = cur.error().unwrap_or_default()
                        )
                        .into_owned();
                        s.state = PlaybackState::Error(error.clone());
                        emit(PlaybackEvent::Failed {
                            generation: active_gen,
                            error,
                            expired: cur.url_expired(),
                        });
                        continue;
                    }
                    None => emit(PlaybackEvent::Ended(active_gen)),
                }
            }
            s.state = if sink.empty() || finished_naturally {
                PlaybackState::Ended
            } else if sink.is_paused() {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
        } else if output.is_some() {
            s.state = PlaybackState::Loading;
        }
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
    fn player_shutdown_exits_cleanly_without_audio_output() {
        // The shutdown contract does not depend on opening a real audio endpoint.
        let player = Player::spawn(Arc::new(AudioCache::new(DEFAULT_CACHE_LIMIT_MB)), || {
            Err("no audio output available".into())
        });
        player.status.lock().state = PlaybackState::Paused;
        player.shutdown();
        assert_eq!(player.status().state, PlaybackState::Idle);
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
