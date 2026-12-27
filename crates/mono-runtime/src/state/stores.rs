//! Cohesive internal domain sub-structs owned by [`super::AppState`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use mono_audio::PlaybackBackend;
use mono_core::db::SavedPosition;
use mono_core::{
    AlbumSummary, BackendKind, Chart, ChartSummary, ProviderId, Quality, SearchKind, SearchPage,
    StreamSource, Track, TrackKey,
};
use mono_provider_local::watcher::FolderWatcher;

use super::{Feed, Load, PrefetchedStream, QueuedNextTrack, Route, TrackPage};

/// Runtime playback engine state, stream lifecycle, prefetching, and resume tracking.
pub(super) struct PlaybackRuntime {
    /// Playback engines; the player bar and SMTC only see `backend()`.
    pub(super) backends: Vec<Arc<dyn PlaybackBackend>>,
    pub(super) active_backend: BackendKind,
    /// Stream behind the current generation (for expiry checks).
    pub(super) current_stream: Option<StreamSource>,
    /// Whether the current track already got one fresh URL after expiring.
    pub(super) stream_refreshed: bool,
    /// Pre-resolved stream URL & pre-buffered audio for the upcoming track.
    pub(super) prefetched: Option<PrefetchedStream>,
    /// Upcoming `(track, quality)` whose `stream()` call is currently in flight.
    pub(super) prefetching: Option<(TrackKey, Quality)>,
    /// Upcoming track that could not be pre-loaded, and when to try again
    /// (`None` = not before it is actually played).
    pub(super) prefetch_hold: Option<((TrackKey, Quality), Option<Instant>)>,
    /// Next track already pre-loaded into the audio engine for gapless/crossfade handoff.
    pub(super) queued_next: Option<QueuedNextTrack>,
    /// Substitute track metadata/id kept for stream refresh and quality switching.
    pub(super) current_substitute_track: Option<Track>,
    /// If set to the current track key, skip local lossless auto-takeover for this play.
    pub(super) bypass_local_takeover: Option<TrackKey>,
    /// Last output device name seen by per-device EQ auto-switching.
    pub(super) last_eq_device: Option<String>,
    /// What the platform calls the output in use, where the audio backend
    /// only knows "default" (Android).
    pub(super) output_name: Option<String>,
    /// Last time playback position was written to SQLite (throttles periodic saves).
    pub(super) last_playback_save: Instant,
    pub(super) listening: crate::listening::Recorder,
    /// Time of the last playback activity at the current position.
    pub(super) position_updated_at_ms: u64,
    /// Previous listening position shown on the current track's timeline.
    pub(super) expired_position_ms: Option<u64>,
    /// Queue structure/cursor/mode changed since last full `playback_queue` write.
    pub(super) queue_dirty: bool,
    pub(super) track_positions: HashMap<TrackKey, SavedPosition>,
    /// Bumped on every new track so stale async results are dropped.
    pub(super) play_token: u64,
    /// Invalidates lyrics, comments and the like when the track changes. Unlike
    /// `play_token` it survives loading the same track again (resume, expired
    /// address, other quality), which keeps what is already on its way.
    pub(super) track_token: u64,
    /// Player generation belonging to `play_token`.
    pub(super) loaded_generation: Option<u64>,
    /// Consecutive tracks that failed to resolve; stops auto-skip loops.
    pub(super) failures: u32,
    /// Start playing this route as soon as its tracks are loaded.
    pub(super) autoplay_route: Option<Route>,
}

impl PlaybackRuntime {
    pub(super) fn new(
        engine: Arc<dyn PlaybackBackend>,
        initial_device: Option<String>,
        position_updated_at_ms: u64,
        queue_dirty: bool,
        track_positions: HashMap<TrackKey, SavedPosition>,
    ) -> Self {
        Self {
            backends: vec![engine],
            active_backend: BackendKind::Engine,
            current_stream: None,
            stream_refreshed: false,
            prefetched: None,
            prefetching: None,
            prefetch_hold: None,
            queued_next: None,
            current_substitute_track: None,
            bypass_local_takeover: None,
            last_eq_device: initial_device,
            output_name: None,
            last_playback_save: Instant::now(),
            listening: Default::default(),
            position_updated_at_ms,
            expired_position_ms: None,
            queue_dirty,
            track_positions,
            play_token: 0,
            track_token: 0,
            loaded_generation: None,
            failures: 0,
            autoplay_route: None,
        }
    }
}

/// Official chart listings, per-platform selection, and cached chart details.
#[derive(Default)]
pub(super) struct ChartStore {
    /// Available charts per platform.
    pub(super) lists: HashMap<ProviderId, Load<Vec<ChartSummary>>>,
    pub(super) lists_loaded_at: HashMap<ProviderId, Instant>,
    /// Selected chart id per platform.
    pub(super) selected: HashMap<ProviderId, String>,
    /// Loaded chart entries per `(platform, chart_id)`.
    pub(super) details: HashMap<(ProviderId, String), Load<Arc<Chart>>>,
    pub(super) loaded_at: HashMap<(ProviderId, String), Instant>,
}

/// Multi-platform search results, pagination state, concurrency limiter, and suggestions.
pub(super) struct SearchStore {
    pub(super) results: HashMap<(ProviderId, String, SearchKind), Load<SearchPage>>,
    pub(super) slots: Arc<tokio::sync::Semaphore>,
    pub(super) loading_more: HashSet<(ProviderId, String, SearchKind)>,
    pub(super) exhausted: HashSet<(ProviderId, String, SearchKind)>,
    /// Bumped on logout/login/account reset so stale search and suggestion replies are ignored.
    pub(super) epoch: u64,
    /// Search-box dropdown: suggestions per keyword ("" = hot searches) from
    /// the primary platform.
    pub(super) suggestions: HashMap<String, Load<Vec<String>>>,
}

impl Default for SearchStore {
    fn default() -> Self {
        Self {
            results: HashMap::new(),
            slots: Arc::new(tokio::sync::Semaphore::new(4)),
            loading_more: HashSet::new(),
            exhausted: HashSet::new(),
            epoch: 0,
            suggestions: HashMap::new(),
        }
    }
}

impl SearchStore {
    pub(super) fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.results.clear();
        self.loading_more.clear();
        self.exhausted.clear();
        self.suggestions.clear();
    }
}

/// Cached route pages, LRU timestamps, navigation history, feed selections, and artist pagination.
#[derive(Default)]
pub(super) struct PageStore {
    pub(super) entries: HashMap<Route, Load<TrackPage>>,
    /// When each page in `entries` last finished loading.
    pub(super) loaded_at: HashMap<Route, Instant>,
    /// Last access instant for LRU eviction of in-memory `entries`.
    pub(super) accessed_at: HashMap<Route, Instant>,
    /// Platform last shown for each per-platform entry (我喜欢的音乐 / 每日推荐).
    pub(super) feed_pick: HashMap<Feed, ProviderId>,
    /// Last background sync of the signed-in accounts' libraries.
    pub(super) library_synced_at: Option<Instant>,
    pub(super) back_stack: Vec<Route>,
    pub(super) artist_albums: HashMap<(ProviderId, String), Load<Vec<AlbumSummary>>>,
    pub(super) artist_loading_more: HashSet<(ProviderId, String)>,
    pub(super) artist_exhausted: HashSet<(ProviderId, String)>,
}

/// Periodic timers and background housekeeping flags (local watcher, session health, radio, sleep fade).
pub(super) struct SessionHousekeeping {
    pub(super) plugin_folder: FolderWatcher,
    pub(super) last_watch: Instant,
    pub(super) last_check: Instant,
    pub(super) last_keep: SystemTime,
    pub(super) radio_fetching: bool,
    pub(super) radio_retry_at: Option<Instant>,
    pub(super) comments_retry_at: Option<Instant>,
    pub(super) sleep_fading: bool,
    pub(super) sleep_shown_sec: u64,
}

impl Default for SessionHousekeeping {
    fn default() -> Self {
        let mut plugin_folder = FolderWatcher::new();
        plugin_folder.sync_folders(&[mono_plugin_host::folder()]);
        Self {
            plugin_folder,
            last_watch: Instant::now(),
            last_check: Instant::now(),
            last_keep: SystemTime::now(),
            radio_fetching: false,
            radio_retry_at: None,
            comments_retry_at: None,
            sleep_fading: false,
            sleep_shown_sec: 0,
        }
    }
}
