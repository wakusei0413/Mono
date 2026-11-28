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

mod stream;

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

pub use mono_core::BackendKind;
use parking_lot::Mutex;
use rodio::{Decoder, OutputStreamBuilder, Sink};

use stream::{Shared, StreamReader};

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
    fn play(&self);
    fn pause(&self);
    fn seek(&self, to: Duration);
    /// 0.0 ..= 1.0
    fn set_volume(&self, v: f32);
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
    Ready {
        generation: u64,
        decoder: Decoder<AudioReader>,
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
    Stop,
}

/// The rodio/symphonia backend.
#[derive(Clone)]
pub struct Player {
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
    generation: Arc<Mutex<u64>>,
}

impl Player {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (s, e) = (status.clone(), events.clone());
        let loop_tx = tx.clone();
        std::thread::Builder::new()
            .name("mono-audio".into())
            .spawn(move || audio_thread(rx, loop_tx, s, e))
            .expect("spawn audio thread");
        Self {
            tx,
            status,
            events,
            generation: Arc::new(Mutex::new(0)),
        }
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
        let is_local = local_file_path(&req.url).is_some();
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
    pub fn set_volume(&self, v: f32) {
        let _ = self.tx.send(Command::Volume(v.clamp(0.0, 1.0)));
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

fn audio_thread(
    rx: Receiver<Command>,
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    events: Arc<Mutex<Vec<PlaybackEvent>>>,
) {
    let mut stream = match OutputStreamBuilder::open_default_stream() {
        Ok(s) => s,
        Err(e) => {
            status.lock().state = PlaybackState::Error(format!("无法打开音频设备: {e}"));
            // Keep draining so senders never block or error.
            while rx.recv().is_ok() {}
            return;
        }
    };
    stream.log_on_drop(false);
    let sink = Sink::connect_new(stream.mixer());

    let mut current: Option<Arc<Shared>> = None;
    let mut active_gen = 0u64;
    let mut source_loaded = false;
    let mut want_playing = false;
    let mut range_start = Duration::ZERO;
    let mut range_end: Option<Duration> = None;
    // Whether the active generation already reported Ended / Failed.
    let mut reported = false;
    let emit = |e: PlaybackEvent| events.lock().push(e);

    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(cmd) => match cmd {
                Command::Load(req, generation) => {
                    if let Some(old) = current.take() {
                        old.cancel();
                    }
                    sink.clear();
                    active_gen = generation;
                    source_loaded = false;
                    reported = false;
                    want_playing = req.autoplay;
                    range_start = req.range_start;
                    range_end = req.range_end;

                    let tx = tx.clone();
                    if let Some(path) = local_file_path(&req.url) {
                        std::thread::Builder::new()
                            .name("mono-audio-probe".into())
                            .spawn(move || {
                                let file = match File::open(&path) {
                                    Ok(f) => f,
                                    Err(e) => {
                                        let _ = tx.send(Command::Failed {
                                            generation,
                                            error: format!("无法打开本地文件: {e}"),
                                            expired: false,
                                        });
                                        return;
                                    }
                                };
                                let file_len = file.metadata().ok().map(|m| m.len());
                                let reader = AudioReader::File(BufReader::new(file));
                                let mut b = Decoder::builder().with_data(reader).with_gapless(true);
                                if let Some(len) = file_len.filter(|&l| l > 0) {
                                    b = b.with_byte_len(len);
                                } else {
                                    b = b.with_seekable(true);
                                }
                                if let Some(f) = &req.format {
                                    b = b.with_hint(f);
                                }
                                let _ = match b.build() {
                                    Ok(decoder) => tx.send(Command::Ready {
                                        generation,
                                        decoder,
                                        range_start: req.range_start,
                                        range_end: req.range_end,
                                    }),
                                    Err(e) => tx.send(Command::Failed {
                                        generation,
                                        error: format!("无法解码音频: {e}"),
                                        expired: false,
                                    }),
                                };
                            })
                            .expect("spawn probe thread");
                    } else {
                        let shared = stream::spawn_download(req.url, req.size, req.headers);
                        current = Some(shared.clone());
                        std::thread::Builder::new()
                            .name("mono-audio-probe".into())
                            .spawn(move || {
                                let reader = AudioReader::Http(StreamReader::new(shared.clone()));
                                let mut b = Decoder::builder().with_data(reader).with_gapless(true);
                                if let Some(len) =
                                    req.size.filter(|&l| l > 0).or_else(|| shared.total())
                                {
                                    b = b.with_byte_len(len);
                                } else {
                                    b = b.with_seekable(true);
                                }
                                if let Some(f) = &req.format {
                                    b = b.with_hint(f);
                                }
                                let _ = match b.build() {
                                    Ok(decoder) => tx.send(Command::Ready {
                                        generation,
                                        decoder,
                                        range_start: req.range_start,
                                        range_end: req.range_end,
                                    }),
                                    // A rejected download surfaces here as a decode error;
                                    // report the real cause.
                                    Err(e) => tx.send(Command::Failed {
                                        generation,
                                        error: match shared.error() {
                                            Some(http) if shared.failed() => {
                                                format!("音频下载失败: {http}")
                                            }
                                            _ => format!("无法解码音频: {e}"),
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
                    decoder,
                    range_start: rs,
                    range_end: re,
                } => {
                    if generation != active_gen {
                        continue;
                    }
                    range_start = rs;
                    range_end = re;
                    sink.append(decoder);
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
                Command::Volume(v) => sink.set_volume(v * v), // perceptual curve
                Command::Stop => {
                    if let Some(old) = current.take() {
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
            let abs_pos = sink.get_pos();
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
                        let error = format!(
                            "音频下载中断: {}",
                            cur.error().unwrap_or_default()
                        );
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
