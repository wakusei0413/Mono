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
use rodio::{Decoder, OutputStreamBuilder, Sink, Source};

pub use speed::{MAX_SPEED, MIN_SPEED};
use speed::{Clock, Stretch};
use stream::{CacheTarget, Shared, StreamReader};

type BoxedSource = Box<dyn Source<Item = f32> + Send>;

/// Default opening segment prefetched for the next track (~2 MiB).
pub const DEFAULT_PREFETCH_BYTES: u64 = 2 * 1024 * 1024;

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
    fn stop(&self);
    fn status(&self) -> Status;
    /// Events since the last call, oldest first.
    fn drain_events(&self) -> Vec<PlaybackEvent>;
}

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

fn audio_thread(
    rx: Receiver<Command>,
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
    clock: Arc<Clock>,
    cache: Arc<AudioCache>,
) {
    let mut stream = match OutputStreamBuilder::open_default_stream() {
        Ok(s) => s,
        Err(e) => {
            status.lock().state =
                PlaybackState::Error(t!("playback.device_failed", error = e).into_owned());
            // Keep draining so senders never block or error.
            while rx.recv().is_ok() {}
            return;
        }
    };
    stream.log_on_drop(false);
    let sink = Sink::connect_new(stream.mixer());

    let mut current: Option<Arc<Shared>> = None;
    let mut prefetched: Option<(String, Arc<Shared>)> = None;
    let mut active_gen = 0u64;
    let mut source_loaded = false;
    let mut want_playing = false;
    let mut volume: f32 = 1.0;
    let mut track_gain: f32 = 1.0;
    let mut range_start = Duration::ZERO;
    let mut range_end: Option<Duration> = None;
    // Whether the active generation already reported Ended / Failed.
    let mut reported = false;
    let emit = |e: PlaybackEvent| events.lock().push(e);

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
                    sink.clear();
                    track_gain = req.gain;
                    sink.set_volume(volume * volume * track_gain);
                    active_gen = generation;
                    source_loaded = false;
                    reported = false;
                    want_playing = req.autoplay;
                    range_start = req.range_start;
                    range_end = req.range_end;

                    let tx = tx.clone();
                    if let Some(path) = local_file_path(&req.url) {
                        spawn_file_probe(
                            path,
                            req.format,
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
                            req.format.or(Some(hit.meta.format)),
                            req.range_start,
                            req.range_end,
                            generation,
                            tx,
                        );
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
                                    .zip(req.cache_meta)
                                    .map(|(key, meta)| CacheTarget {
                                        cache: cache.clone(),
                                        key,
                                        meta,
                                    });
                            stream::spawn_download(req.url, req.size, req.headers, None, target)
                        });
                        current = Some(shared.clone());
                        std::thread::Builder::new()
                            .name("mono-audio-probe".into())
                            .spawn(move || {
                                let reader = AudioReader::Http(StreamReader::new(shared.clone()));
                                let byte_len = req.size.filter(|&l| l > 0).or_else(|| shared.total());
                                let _ = match open_source(reader, byte_len, req.format.as_deref()) {
                                    Ok(source) => tx.send(Command::Ready {
                                        generation,
                                        source,
                                        range_start: req.range_start,
                                        range_end: req.range_end,
                                    }),
                                    // A rejected download surfaces here as a decode error;
                                    // report the real cause.
                                    Err(e) => tx.send(Command::Failed {
                                        generation,
                                        error: match shared.error() {
                                            Some(http) if shared.failed() => {
                                                t!("playback.download_failed", error = http)
                                                    .into_owned()
                                            }
                                            _ => {
                                                t!("playback.decode_failed", error = e).into_owned()
                                            }
                                        },
                                        expired: shared.url_expired(),
                                    }),
                                };
                            })
                            .expect("spawn probe thread");
                    }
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
                    let rel_pos = status.lock().position;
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
                    sink.play();
                }
                Command::Pause => {
                    want_playing = false;
                    sink.pause();
                }
                Command::Seek(to) => {
                    if source_loaded {
                        let abs = range_start + to;
                        if let Err(e) = sink.try_seek(abs) {
                            log::warn!("seek failed: {e}");
                        }
                    }
                }
                Command::Volume(v) => {
                    volume = v;
                    sink.set_volume(volume * volume * track_gain); // perceptual curve
                }
                Command::Gain(g) => {
                    track_gain = g;
                    sink.set_volume(volume * volume * track_gain);
                }
                Command::Stop => {
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    if let Some((_, old)) = prefetched.take() {
                        old.cancel();
                    }
                    sink.clear();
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

        // Publish status.
        let mut s = status.lock();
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
        if source_loaded {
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
        } else {
            s.state = PlaybackState::Loading;
        }
    }
}
