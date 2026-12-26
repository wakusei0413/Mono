use mono_audio::CachedAudioMeta;
pub fn load_request(
    track: &Track,
    info: &StreamSource,
    start_at: Duration,
    autoplay: bool,
    cache_key: Option<String>,
    gain: f32,
    replay_gain_db: Option<f32>,
) -> LoadRequest {
    let dur_ms = if track.duration_ms > 0 {
        track.duration_ms
    } else {
        info.duration_ms.unwrap_or(0)
    };
    let duration = Duration::from_millis(dur_ms);
    let cache_meta = cache_key.as_ref().map(|_| CachedAudioMeta {
        format: info.format.clone(),
        quality: info.quality,
        bitrate: info.bitrate,
        size: info.size,
        duration_ms: (dur_ms > 0).then_some(dur_ms),
        gain_mb: info.gain_mb,
        decrypt: info.decrypt,
        body_offset: info.body_offset,
    });
    let bitrate_kbps = (info.bitrate > 0).then_some(if info.bitrate >= 10_000 {
        (info.bitrate / 1000) as u32
    } else {
        info.bitrate as u32
    });
    LoadRequest {
        url: info.url.clone(),
        size: (info.size > 0).then_some(info.size),
        format: Some(info.format.clone()),
        duration,
        autoplay,
        start_at,
        headers: info.headers.clone(),
        range_start: Duration::from_millis(info.range_start_ms.unwrap_or(0)),
        range_end: info.range_end_ms.map(Duration::from_millis),
        cache_key,
        cache_meta,
        gain,
        replay_gain_db,
        bit_depth: info.bit_depth,
        bitrate_kbps,
        decrypt: info.decrypt,
        body_offset: info.body_offset,
    }
}

pub use mono_contract;
pub use mono_contract::CONTRACT_VERSION;
pub mod ipc;
pub mod lyrics_engine;
pub mod preferences;
pub mod runtime;
pub mod state;
rust_i18n::i18n!("locales", fallback = "en");
pub mod matching;
pub mod profiles;
pub mod progress;
pub fn restart_on_previous(position: Duration) -> bool {
    position > Duration::from_secs(5)
}
pub mod insights;
pub mod listening;
pub mod online;
pub mod transfer;
pub mod updates;
use anyhow::{Result, bail, ensure};
use mono_audio::{LoadRequest, PlaybackState, Status};
use mono_core::{Album, PlayQueue, ProviderId, StreamSource, Track, TrackKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Mode(mono_core::PlayMode),
    Jump(usize),
    Clear,
    History,
    Library(String),
    Takeover,
    Search(ProviderId, String, u32),
    Online(TrackKey),
    Status,
    Queue,
    Play(Vec<PathBuf>),
    /// Files, folders, CUE sheets or playlists opened from the system shell.
    Open(Vec<PathBuf>),
    Resume,
    Pause,
    Next,
    Previous,
    Seek(u64),
    Volume(u8),
    Shutdown,
}

impl Command {
    pub fn mode(s: &str) -> Result<Self> {
        use mono_core::PlayMode::*;
        Ok(Self::Mode(match s {
            "all" => RepeatAll,
            "one" => RepeatOne,
            "shuffle" => Shuffle,
            _ => bail!("mode: all, one or shuffle"),
        }))
    }

    pub fn prepare(self, queue: &PlayQueue, status: &Status) -> Result<Self> {
        match self {
            Self::Jump(i) if i >= queue.len() => bail!("queue index out of range"),
            Self::Pause | Self::Resume | Self::Seek(_) | Self::Next | Self::Previous
                if queue.is_empty() =>
            {
                bail!("queue is empty")
            }
            Self::Previous if restart_on_previous(status.position) => Ok(Self::Seek(0)),
            Self::Seek(ms) if !status.duration.is_zero() => {
                Ok(Self::Seek(ms.min(status.duration.as_millis() as u64)))
            }
            other => Ok(other),
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Search(id, q, n) => ensure!(
                *id != ProviderId::LOCAL
                    && !q.trim().is_empty()
                    && q.len() <= 1024
                    && (1..=50).contains(n),
                "expected online provider, query and limit 1..50"
            ),
            Self::Online(k) => ensure!(
                k.provider != ProviderId::LOCAL
                    && !k.id.trim().is_empty()
                    && k.id.len() <= 512
                    && !k.id.contains(char::is_control),
                "invalid track reference"
            ),
            Self::Volume(v) => ensure!(*v <= 100, "volume must be 0..100"),
            Self::Play(paths) => {
                ensure!(
                    !paths.is_empty() && paths.len() <= 512,
                    "expected 1..512 files"
                );
                for path in paths {
                    ensure!(
                        path.is_absolute()
                            && path.is_file()
                            && path.to_str().is_some()
                            && path.extension().is_some(),
                        "invalid local file: {}",
                        path.display()
                    );
                }
            }
            Self::Open(paths) => ensure!(
                !paths.is_empty()
                    && paths.len() <= 4096
                    && paths.iter().all(|path| path.is_absolute()),
                "expected 1..4096 absolute paths"
            ),
            _ => {}
        }
        Ok(())
    }
}

// A separate id namespace keeps transient queue entries out of the library index.
pub fn files(paths: Vec<PathBuf>) -> Vec<Track> {
    paths
        .into_iter()
        .map(|path| Track {
            key: TrackKey {
                provider: ProviderId::LOCAL,
                id: format!("file:{}", path.display()),
            },
            name: path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            alias: None,
            artists: vec![],
            album: Album {
                id: String::new(),
                name: String::new(),
                cover_url: None,
            },
            duration_ms: 0,
            vip: false,
        })
        .collect()
}

pub fn file_source(track: &Track) -> Option<StreamSource> {
    if track.key.provider != ProviderId::LOCAL {
        return None;
    }
    let path = track.id().strip_prefix("file:")?;
    if !std::path::Path::new(path).is_absolute() {
        return None;
    }
    Some(StreamSource {
        url: path.into(),
        format: std::path::Path::new(path)
            .extension()?
            .to_str()?
            .to_ascii_lowercase(),
        ..Default::default()
    })
}

pub fn snapshot(owner: &str, queue: &PlayQueue, status: &Status, volume: f32, list: bool) -> Value {
    let state = match &status.state {
        PlaybackState::Idle => "idle",
        PlaybackState::Loading => "loading",
        PlaybackState::Playing => "playing",
        PlaybackState::Paused => "paused",
        PlaybackState::Ended => "ended",
        PlaybackState::Error(_) => "error",
    };
    let error = if let PlaybackState::Error(e) = &status.state {
        Some(e)
    } else {
        None
    };
    let item = |t: &Track| json!({"key":t.key,"name":t.name,"artist":t.artist_names()});
    let mut out = json!({"owner":owner,"state":state,"error":error,"position_ms":status.position.as_millis(),"duration_ms":status.duration.as_millis(),"volume":(volume*100.).round() as u8,"index":queue.current_index(),"count":queue.len(),"track":queue.current().map(item)});
    if list {
        out["tracks"] = Value::Array(queue.tracks().iter().map(item).collect());
    }
    out["mode"] = json!(queue.mode());
    out
}

#[derive(Serialize, Deserialize)]
pub struct Handoff {
    pub queue: PlayQueue,
    pub position_ms: u64,
    pub playing: bool,
    pub volume: f32,
}

pub fn serve() -> Result<()> {
    use std::sync::mpsc::RecvTimeoutError;
    let host = ipc::Host::start_mode(true)?;
    let mut events = state::Events::default();
    let mut model = state::AppState::open(&mut events, None, true);
    loop {
        let request = match host.requests.recv_timeout(Duration::from_millis(100)) {
            Ok(ipc::Request(Command::Shutdown, reply)) => {
                model.prepare_for_quit();
                let _ = reply.send(Ok(json!({"stopping":true})));
                host.wait_shutdown();
                return Ok(());
            }
            Ok(ipc::Request(Command::Takeover, reply)) => {
                let state = Handoff {
                    queue: model.queue.clone(),
                    position_ms: model.status.position.as_millis() as u64,
                    playing: model.is_playing(),
                    volume: model.settings.volume,
                };
                if reply
                    .send(serde_json::to_value(state).map_err(Into::into))
                    .is_ok()
                    && host.acknowledged()
                {
                    break;
                }
                None
            }
            Ok(request) => Some(request),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        model.pump(request, &mut events);
        events.messages.clear();
        events.changed = false;
    }
    model.prepare_for_quit();
    Ok(())
}
