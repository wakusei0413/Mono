//! Mono audio engine.
//!
//! A dedicated audio thread owns the output device (`rodio::OutputStream` is
//! not `Send`). The UI talks to it through a cheap, cloneable [`Player`]
//! handle and polls [`Player::status`] for position / state.

mod stream;

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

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

pub struct LoadRequest {
    pub url: String,
    /// Content length if already known (enables seeking right away).
    pub size: Option<u64>,
    /// Container hint, e.g. `"mp3"` or `"flac"`.
    pub format: Option<String>,
    /// Duration from metadata; used for the progress bar.
    pub duration: Duration,
    pub autoplay: bool,
    /// Resume from here (e.g. after switching quality mid-song).
    pub start_at: Duration,
}

enum Command {
    Load(LoadRequest, u64),
    Ready(u64, Decoder<StreamReader>),
    Failed(u64, String),
    Play,
    Pause,
    Seek(Duration),
    Volume(f32),
    Stop,
}

#[derive(Clone)]
pub struct Player {
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
    generation: Arc<Mutex<u64>>,
}

impl Player {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let s = status.clone();
        let loop_tx = tx.clone();
        std::thread::Builder::new()
            .name("mono-audio".into())
            .spawn(move || audio_thread(rx, loop_tx, s))
            .expect("spawn audio thread");
        Self {
            tx,
            status,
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
        {
            let mut s = self.status.lock();
            s.state = PlaybackState::Loading;
            s.position = req.start_at;
            s.duration = req.duration;
            s.buffered = 0.0;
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

fn audio_thread(rx: Receiver<Command>, tx: Sender<Command>, status: Arc<Mutex<Status>>) {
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
                    want_playing = req.autoplay;
                    let shared = stream::spawn_download(req.url, req.size);
                    current = Some(shared.clone());
                    let tx = tx.clone();
                    std::thread::Builder::new()
                        .name("mono-audio-probe".into())
                        .spawn(move || {
                            let reader = StreamReader::new(shared.clone());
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
                                Ok(d) => tx.send(Command::Ready(generation, d)),
                                Err(e) => tx.send(Command::Failed(
                                    generation,
                                    format!("无法解码音频: {e}"),
                                )),
                            };
                        })
                        .expect("spawn probe thread");
                }
                Command::Ready(generation, decoder) => {
                    if generation != active_gen {
                        continue;
                    }
                    sink.append(decoder);
                    source_loaded = true;
                    if want_playing {
                        sink.play();
                    } else {
                        sink.pause();
                    }
                    let pos = status.lock().position;
                    if pos > Duration::from_millis(500) {
                        let _ = sink.try_seek(pos);
                    }
                }
                Command::Failed(generation, err) => {
                    if generation == active_gen {
                        status.lock().state = PlaybackState::Error(err);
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
                    if source_loaded && let Err(e) = sink.try_seek(to) {
                        log::warn!("seek failed: {e}");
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
        }
        if matches!(s.state, PlaybackState::Error(_) | PlaybackState::Idle) {
            continue;
        }
        if source_loaded {
            s.position = sink.get_pos();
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
