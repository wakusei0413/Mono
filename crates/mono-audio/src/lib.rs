//! Mono audio engine.
//!
//! [`PlaybackBackend`] is what the UI drives: load / play / pause / seek,
//! a polled [`Status`], and [`PlaybackEvent`]s for "finished" and "failed".
//! [`Player`] is the backend for every platform whose audio we can fetch
//! ourselves (NetEase, QQ Music, Bilibili, local files). DRM platforms
//! (Spotify, Apple Music) will get their own backends wrapping the official
//! SDKs.
//!
//! A dedicated audio thread owns the output device (`rodio::OutputStream` is
//! not `Send`); [`Player`] is a cheap, cloneable handle to it.

pub mod cache;
mod fmp4;
pub mod speed;
mod stream;
rust_i18n::i18n!("locales", fallback = "en");

use rust_i18n::t;

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

pub use cache::{
    AudioCache, CacheStats, CachedAudio, CachedAudioMeta, DEFAULT_CACHE_LIMIT_MB, cache_key,
};
pub use mono_core::BackendKind;
use parking_lot::Mutex;
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};

pub use speed::{MAX_SPEED, MIN_SPEED};
use speed::{Clock, Stretch};
use stream::{CacheTarget, Shared, StreamReader};

type BoxedSource = Box<dyn Source<Item = f32> + Send>;

/// Default opening segment prefetched for the next track (~2 MiB).
pub const DEFAULT_PREFETCH_BYTES: u64 = 2 * 1024 * 1024;

/// How often (in 50ms ticks) the audio thread polls for default/plugged output device changes.
const HOTPLUG_POLL_TICKS: u32 = 30;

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
}

/// Something the UI must react to (as opposed to [`Status`], which it polls).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackEvent {
    /// The source of `generation` played to its end.
    Ended(u64),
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
    /// Playback speed multiplier (1.0 = normal, pitch-preserving).
    /// Backends that can't change it ignore this.
    fn set_speed(&self, _speed: f32) {}
    /// Switch audio output device (`None` = follow system default).
    /// Backends that don't own audio output ignore this.
    fn set_output_device(&self, _name: Option<String>) {}
    fn stop(&self);
    fn status(&self) -> Status;
    /// Events since the last call, oldest first.
    fn drain_events(&self) -> Vec<PlaybackEvent>;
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
    /// Loudness normalization factor for this track (1.0 = unchanged),
    /// applied on top of the volume.
    pub gain: f32,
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
}

impl Read for AudioReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            AudioReader::Http(r) => r.read(buf),
            AudioReader::File(r) => r.read(buf),
        }
    }
}

impl Seek for AudioReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            AudioReader::Http(r) => r.seek(pos),
            AudioReader::File(r) => r.seek(pos),
        }
    }
}

enum Command {
    Load(LoadRequest, u64),
    Prefetch(PrefetchRequest),
    CancelPrefetch,
    Ready {
        generation: u64,
        source: BoxedSource,
        range_start: Duration,
        range_end: Option<Duration>,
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
    Gain(f32),
    SetOutputDevice(Option<String>),
    Stop,
}

/// The rodio/symphonia backend.
#[derive(Clone)]
pub struct Player {
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
    generation: Arc<Mutex<u64>>,
    clock: Arc<Clock>,
    cache: Arc<AudioCache>,
}

impl Player {
    pub fn new() -> Self {
        Self::with_cache(Arc::new(AudioCache::new(DEFAULT_CACHE_LIMIT_MB)))
    }

    pub fn with_cache(cache: Arc<AudioCache>) -> Self {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(Clock::default());
        let (s, e, cl, c) = (status.clone(), events.clone(), clock.clone(), cache.clone());
        let loop_tx = tx.clone();
        std::thread::Builder::new()
            .name("mono-audio".into())
            .spawn(move || audio_thread(rx, loop_tx, s, e, cl, c))
            .expect("spawn audio thread");
        Self {
            tx,
            status,
            events,
            generation: Arc::new(Mutex::new(0)),
            clock,
            cache,
        }
    }

    pub fn cache(&self) -> &Arc<AudioCache> {
        &self.cache
    }

    pub fn status(&self) -> Status {
        self.status.lock().clone()
    }

    /// Replace the current source. Returns the new generation.
    pub fn load(&self, req: LoadRequest) -> u64 {
        let generation = {
            let mut g = self.generation.lock();
            *g += 1;
            *g
        };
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

    /// 0.0 ..= 1.0
    pub fn set_gain(&self, gain: f32) {
        let _ = self.tx.send(Command::Gain(gain.clamp(0.0, 4.0)));
    }

    pub fn set_volume(&self, v: f32) {
        let _ = self.tx.send(Command::Volume(v.clamp(0.0, 1.0)));
    }

    pub fn set_speed(&self, speed: f32) {
        self.clock.set_speed(speed);
    }

    pub fn speed(&self) -> f32 {
        self.clock.speed()
    }

    /// Switch audio output device (`None` = follow system default).
    pub fn set_output_device(&self, name: Option<String>) {
        let _ = self.tx.send(Command::SetOutputDevice(name));
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Command::Stop);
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
    fn set_speed(&self, speed: f32) {
        Player::set_speed(self, speed)
    }
    fn set_output_device(&self, name: Option<String>) {
        Player::set_output_device(self, name)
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
}

fn local_file_path(url: &str) -> Option<PathBuf> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return None;
    }
    if let Some(rest) = url.strip_prefix("file:///") {
        #[cfg(target_os = "windows")]
        return Some(PathBuf::from(rest.replace('/', "\\")));
        #[cfg(not(target_os = "windows"))]
        return Some(PathBuf::from(format!("/{rest}")));
    }
    if let Some(rest) = url.strip_prefix("file://") {
        return Some(PathBuf::from(rest));
    }
    Some(PathBuf::from(url))
}

fn open_source(
    mut reader: AudioReader,
    byte_len: Option<u64>,
    format: Option<&str>,
) -> Result<BoxedSource, String> {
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

fn spawn_file_probe(
    path: PathBuf,
    format: Option<String>,
    range_start: Duration,
    range_end: Option<Duration>,
    generation: u64,
    tx: Sender<Command>,
) {
    std::thread::Builder::new()
        .name("mono-audio-probe".into())
        .spawn(move || {
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx.send(Command::Failed {
                        generation,
                        error: t!("playback.open_local_failed", error = e).into_owned(),
                        expired: false,
                    });
                    return;
                }
            };
            let file_len = file.metadata().ok().map(|m| m.len());
            let reader = AudioReader::File(BufReader::new(file));
            let _ = match open_source(reader, file_len, format.as_deref()) {
                Ok(source) => tx.send(Command::Ready {
                    generation,
                    source,
                    range_start,
                    range_end,
                }),
                Err(e) => tx.send(Command::Failed {
                    generation,
                    error: t!("playback.decode_failed", error = e).into_owned(),
                    expired: false,
                }),
            };
        })
        .expect("spawn probe thread");
}

fn open_output_stream(wanted: Option<&str>) -> Result<(OutputStream, Option<String>), String> {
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
        return Ok((stream, Some(target.to_string())));
    }
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let mut stream = OutputStreamBuilder::from_default_device()
        .and_then(|b| b.open_stream_or_fallback())
        .map_err(|e| e.to_string())?;
    stream.log_on_drop(false);
    Ok((stream, default_name))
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

fn spawn_http_probe(
    shared: Arc<Shared>,
    size: Option<u64>,
    format: Option<String>,
    range_start: Duration,
    range_end: Option<Duration>,
    generation: u64,
    tx: Sender<Command>,
) {
    std::thread::Builder::new()
        .name("mono-audio-probe".into())
        .spawn(move || {
            let reader = AudioReader::Http(StreamReader::new(shared.clone()));
            let byte_len = size.filter(|&l| l > 0).or_else(|| shared.total());
            let _ = match open_source(reader, byte_len, format.as_deref()) {
                Ok(source) => tx.send(Command::Ready {
                    generation,
                    source,
                    range_start,
                    range_end,
                }),
                // A rejected download surfaces here as a decode error;
                // report the real cause.
                Err(e) => tx.send(Command::Failed {
                    generation,
                    error: match shared.error() {
                        Some(http) if shared.failed() => {
                            t!("playback.download_failed", error = http).into_owned()
                        }
                        _ => t!("playback.decode_failed", error = e).into_owned(),
                    },
                    expired: shared.url_expired(),
                }),
            };
        })
        .expect("spawn probe thread");
}

fn spawn_probe(
    req: &LoadRequest,
    generation: u64,
    cache: &Arc<AudioCache>,
    current: &mut Option<Arc<Shared>>,
    prefetched: &mut Option<(String, Arc<Shared>)>,
    reuse_current: bool,
    tx: Sender<Command>,
) {
    if let Some(path) = local_file_path(&req.url) {
        spawn_file_probe(
            path,
            req.format.clone(),
            req.range_start,
            req.range_end,
            generation,
            tx,
        );
    } else if let Some(key) = req.cache_key.as_deref()
        && let Some(hit) = cache.lookup(key)
    {
        log::debug!("audio cache hit: {key}");
        spawn_file_probe(
            hit.path,
            req.format.clone().or(Some(hit.meta.format)),
            req.range_start,
            req.range_end,
            generation,
            tx,
        );
    } else {
        let shared = if reuse_current
            && let Some(cur) = current.as_ref().filter(|s| s.is_usable())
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
                let target = req.cache_key.clone().zip(req.cache_meta.clone()).map(
                    |(key, meta)| CacheTarget {
                        cache: cache.clone(),
                        key,
                        meta,
                    },
                );
                stream::spawn_download(
                    req.url.clone(),
                    req.size,
                    req.headers.clone(),
                    None,
                    target,
                )
            });
            *current = Some(shared.clone());
            shared
        };
        spawn_http_probe(
            shared,
            req.size,
            req.format.clone(),
            req.range_start,
            req.range_end,
            generation,
            tx,
        );
    }
}

fn audio_thread(
    rx: Receiver<Command>,
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
    clock: Arc<Clock>,
    cache: Arc<AudioCache>,
) {
    let mut selected_device: Option<String> = None;
    let mut active_device: Option<String> = None;
    let mut output: Option<(OutputStream, Sink)> = match open_output_stream(None) {
        Ok((stream, name)) => {
            let sink = Sink::connect_new(stream.mixer());
            active_device = name.clone();
            status.lock().output_device = name;
            Some((stream, sink))
        }
        Err(e) => {
            log::warn!("initial audio output open failed: {e}");
            None
        }
    };

    let mut current: Option<Arc<Shared>> = None;
    let mut prefetched: Option<(String, Arc<Shared>)> = None;
    let mut last_load: Option<(LoadRequest, u64)> = None;
    let mut pending_seek: Option<Duration> = None;
    let mut active_gen = 0u64;
    let mut source_loaded = false;
    let mut want_playing = false;
    let mut volume: f32 = 1.0;
    let mut track_gain: f32 = 1.0;
    let mut range_start = Duration::ZERO;
    let mut range_end: Option<Duration> = None;
    // Whether the active generation already reported Ended / Failed.
    let mut reported = false;
    let mut hotplug_ticks = 0u32;
    let emit = |e: PlaybackEvent| events.lock().push(e);

    // Reopen the output device and seamlessly resume any active track at its
    // current media position without bumping `active_gen` or dropping buffers.
    macro_rules! reopen_output {
        () => {{
            let had_output = output.is_some();
            let resume_pos = if source_loaded {
                clock.position().saturating_sub(range_start)
            } else {
                pending_seek.unwrap_or_else(|| status.lock().position)
            };
            // Drop old stream before opening the new one so exclusive/WASAPI
            // drivers release cleanly.
            output = None;
            match open_output_stream(selected_device.as_deref()) {
                Ok((stream, name)) => {
                    let sink = Sink::connect_new(stream.mixer());
                    sink.set_volume(volume * volume * track_gain);
                    output = Some((stream, sink));
                    active_device = name.clone();
                    status.lock().output_device = name.clone();
                    log::info!(
                        "audio output switched -> {:?} (selected: {:?})",
                        name,
                        selected_device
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
                Command::Load(req, generation) => {
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    if let Some((_, sink)) = &output {
                        sink.clear();
                    }
                    track_gain = req.gain;
                    active_gen = generation;
                    source_loaded = false;
                    reported = false;
                    want_playing = req.autoplay;
                    range_start = req.range_start;
                    range_end = req.range_end;
                    pending_seek = Some(req.start_at);
                    last_load = Some((req.clone(), generation));

                    if output.is_none() {
                        match open_output_stream(selected_device.as_deref()) {
                            Ok((stream, name)) => {
                                let sink = Sink::connect_new(stream.mixer());
                                active_device = name.clone();
                                status.lock().output_device = name;
                                output = Some((stream, sink));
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
                        sink.set_volume(volume * volume * track_gain);
                    }

                    spawn_probe(
                        &req,
                        generation,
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
                    range_start: rs,
                    range_end: re,
                } => {
                    if generation != active_gen {
                        continue;
                    }
                    let Some((_, sink)) = &output else {
                        // Output disappeared while probing; hot-plug will re-probe once back.
                        continue;
                    };
                    range_start = rs;
                    range_end = re;
                    if let Some(d) = source.total_duration() {
                        let mut s = status.lock();
                        if s.duration.is_zero() {
                            s.duration = re
                                .map(|end| end.saturating_sub(rs))
                                .unwrap_or_else(|| d.saturating_sub(rs));
                        }
                    }
                    let stretched = Stretch::new(source, clock.clone(), Duration::ZERO);
                    sink.append(stretched);
                    source_loaded = true;
                    let rel_pos = pending_seek.take().unwrap_or_else(|| status.lock().position);
                    let abs_pos = range_start + rel_pos;
                    if abs_pos > Duration::from_millis(50)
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
                        reopen_output!();
                    }
                    if let Some((_, sink)) = &output {
                        sink.play();
                    }
                }
                Command::Pause => {
                    want_playing = false;
                    if let Some((_, sink)) = &output {
                        sink.pause();
                    }
                }
                Command::Seek(to) => {
                    if source_loaded {
                        if let Some((_, sink)) = &output {
                            let abs = range_start + to;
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
                        sink.set_volume(volume * volume * track_gain); // perceptual curve
                    }
                }
                Command::Gain(g) => {
                    track_gain = g;
                    if let Some((_, sink)) = &output {
                        sink.set_volume(volume * volume * track_gain);
                    }
                }
                Command::SetOutputDevice(name) => {
                    let normalized = name.filter(|s| !s.is_empty());
                    let target_changed = selected_device != normalized;
                    selected_device = normalized;
                    let need_reopen = match selected_device.as_deref() {
                        Some(want) => output.is_none() || active_device.as_deref() != Some(want),
                        None => {
                            let def = default_output_device_name();
                            output.is_none() || active_device != def
                        }
                    };
                    if target_changed || need_reopen {
                        reopen_output!();
                    }
                }
                Command::Stop => {
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    if let Some((_, old)) = prefetched.take() {
                        old.cancel();
                    }
                    if let Some((_, sink)) = &output {
                        sink.clear();
                    }
                    last_load = None;
                    pending_seek = None;
                    source_loaded = false;
                    want_playing = false;
                    range_start = Duration::ZERO;
                    range_end = None;
                    status.lock().state = PlaybackState::Idle;
                }
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        // Poll periodically for hot-plugged or default-changed audio output devices.
        hotplug_ticks = hotplug_ticks.wrapping_add(1);
        if hotplug_ticks >= HOTPLUG_POLL_TICKS {
            hotplug_ticks = 0;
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
                reopen_output!();
            }
        }

        // Publish status.
        let mut s = status.lock();
        s.output_device = active_device.clone();
        if s.generation != active_gen {
            // A newer load was issued but its command is still queued.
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
        if source_loaded
            && let Some((_, sink)) = &output
        {
            let abs_pos = clock.position();
            if let Some(end) = range_end
                && abs_pos >= end
            {
                sink.clear();
                s.position = end.saturating_sub(range_start);
                s.state = PlaybackState::Ended;
                if !reported {
                    reported = true;
                    emit(PlaybackEvent::Ended(active_gen));
                }
                continue;
            }
            s.position = abs_pos.saturating_sub(range_start);
            if sink.empty() && !reported {
                reported = true;
                // The decoder also stops when the download breaks off; that
                // is a failure, not the end of the song.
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
            s.state = if sink.empty() {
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
        // Default device, if present, is listed first.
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
    fn hotplug_pinned_device_fallback_and_reconnect() {
        let avail = vec!["Speakers".to_string(), "USB DAC".to_string()];
        // Already on pinned device.
        assert!(!should_reopen_device(
            true,
            Some("USB DAC"),
            Some("USB DAC"),
            Some("Speakers"),
            Some(&avail),
        ));
        // Pinned device was unplugged -> fall back to system default.
        let unplugged = vec!["Speakers".to_string()];
        assert!(should_reopen_device(
            true,
            Some("USB DAC"),
            Some("USB DAC"),
            Some("Speakers"),
            Some(&unplugged),
        ));
        // Already on fallback while pinned device stays unplugged -> no churn.
        assert!(!should_reopen_device(
            true,
            Some("USB DAC"),
            Some("Speakers"),
            Some("Speakers"),
            Some(&unplugged),
        ));
        // Pinned device reconnected -> automatically switch back!
        assert!(should_reopen_device(
            true,
            Some("USB DAC"),
            Some("Speakers"),
            Some("Speakers"),
            Some(&avail),
        ));
    }
}
