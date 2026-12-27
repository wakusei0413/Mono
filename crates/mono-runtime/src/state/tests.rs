//! Deterministic unit tests for `AppState` (no network I/O, in-memory SQLite, mock audio backend).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use mono_audio::{AudioCache, LoadRequest, PlaybackBackend, PlaybackEvent, PlaybackState, Status};
use mono_core::db::SavedPosition;
use mono_core::{
    Album, BackendKind, Capabilities, Capability, CommentPage, Database, Lyrics, MusicProvider,
    PlayQueue, PlaybackRoute, Playlist, ProviderCapabilities, ProviderId, Quality, SearchKind,
    SearchPage, StreamSource, Track, TrackKey, now_ms,
};
use mono_provider_local::LocalProvider;

use super::stores::{ChartStore, PageStore, PlaybackRuntime, SearchStore, SessionHousekeeping};
use super::{
    Account, AppEvent, AppState, ArtistTab, CommentView, Events, Load, NowTab, PlaylistTab, Route,
    Settings, SleepTimer, sanitize_speed, sanitize_volume, types::LoadKind,
};
use crate::progress::{RESUME_WINDOW_MS, reached_end};

struct MockBackend {
    next_gen: AtomicU64,
    volume: Mutex<f32>,
    paused: Mutex<bool>,
    stopped: Mutex<bool>,
    status: Mutex<Status>,
    events: Mutex<Vec<PlaybackEvent>>,
}

impl MockBackend {
    fn new() -> Self {
        Self {
            next_gen: AtomicU64::new(1),
            volume: Mutex::new(1.0),
            paused: Mutex::new(false),
            stopped: Mutex::new(false),
            status: Mutex::new(Status::default()),
            events: Mutex::new(Vec::new()),
        }
    }

    fn volume(&self) -> f32 {
        *self.volume.lock().unwrap()
    }

    fn push_event(&self, event: PlaybackEvent) {
        self.events.lock().unwrap().push(event);
    }
}

impl PlaybackBackend for MockBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Engine
    }
    fn load(&self, _req: LoadRequest) -> u64 {
        self.next_gen.fetch_add(1, Ordering::Relaxed)
    }
    fn play(&self) {
        *self.paused.lock().unwrap() = false;
    }
    fn pause(&self) {
        *self.paused.lock().unwrap() = true;
    }
    fn seek(&self, to: Duration) {
        self.status.lock().unwrap().position = to;
    }
    fn set_volume(&self, v: f32) {
        *self.volume.lock().unwrap() = v;
    }
    fn stop(&self) {
        *self.stopped.lock().unwrap() = true;
    }
    fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
    fn drain_events(&self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }
}

fn sample_track(id: &str, duration_ms: u64) -> Track {
    Track {
        key: TrackKey {
            provider: ProviderId::from_static("netease"),
            id: id.into(),
        },
        name: format!("Track {id}"),
        alias: None,
        artists: Vec::new(),
        album: Album {
            id: String::new(),
            name: String::new(),
            cover_url: None,
        },
        duration_ms,
        vip: false,
    }
}

fn test_state() -> (AppState, Arc<MockBackend>) {
    let db = Arc::new(Database::open_in_memory().expect("in-memory sqlite"));
    let local = Arc::new(LocalProvider::with_db(db.clone()));
    let backend = Arc::new(MockBackend::new());
    let engine: Arc<dyn PlaybackBackend> = backend.clone();
    let settings = Settings::default();
    let state = AppState {
        headless: true,
        opening: Default::default(),
        catalog: Default::default(),
        db,
        accounts: BTreeMap::new(),
        profiles: BTreeMap::new(),
        starting: Default::default(),
        starts: 0,
        local,
        audio_cache: Arc::new(AudioCache::new(0)),
        playback: PlaybackRuntime::new(engine, None, 0, false, HashMap::new()),
        charts: ChartStore::default(),
        search: SearchStore::default(),
        pages: PageStore::default(),
        housekeeping: SessionHousekeeping::default(),
        current_takeover: None,
        current_substitute: None,
        home: BTreeMap::new(),
        home_stream: Default::default(),
        chart_provider: ProviderId::from_static("netease"),
        search_kind: mono_core::SearchKind::Tracks,
        search_provider: ProviderId::from_static("netease"),
        search_all: true,
        playlist_tab: PlaylistTab::Created,
        library_source: None,
        local_folders: Vec::new(),
        local_track_count: 0,
        local_playlists: Vec::new(),
        local_scanning: false,
        importing_audio: false,
        local_enriching: false,
        hybrid_playlists: Vec::new(),
        route: Route::Home,
        queue: PlayQueue::default(),
        status: Status::default(),
        lyrics: Load::Idle,
        chorus_ms: Vec::new(),
        lyric_offset_ms: 0,
        chapters: Vec::new(),
        settings,
        pending: Default::default(),
        io_waker: None,
        stream_quality: None,
        track_qualities: None,
        like_count: None,
        comments: Load::Idle,
        comments_loading_more: false,
        now_tab: NowTab::Lyrics,
        comment_view: CommentView::Hot,
        recent: Vec::new(),
        artist_tab: ArtistTab::Songs,
        show_lyrics: false,
        show_queue: false,
        radio: None,
        sleep: SleepTimer::Off,
    };
    (state, backend)
}

#[test]
fn a_platform_that_goes_takes_its_pages_and_tracks_along() {
    let (mut state, backend) = test_state();
    // Never registered, like a platform whose plugin was just deleted.
    let gone = ProviderId::from_static("gone-platform");
    let account = Account::new(state.local.clone());
    state.accounts.insert(gone, account);
    let track = |id: &str, provider| {
        let mut track = sample_track(id, 1000);
        track.key.provider = provider;
        track
    };
    let tracks = vec![track("a", gone), track("b", ProviderId::LOCAL)];
    state.queue.replace(tracks, 0);
    state.route = Route::Album(gone, "x".into());
    state.pages.back_stack = vec![Route::Home, Route::Artist(gone, "y".into())];
    state.search_provider = gone;
    state.chart_provider = gone;

    state.detach_platform(gone, &mut Events::default());

    assert!(!state.accounts.contains_key(&gone));
    let left: Vec<_> = state.queue.tracks().iter().map(|t| t.id()).collect();
    assert_eq!(left, ["b"]);
    assert!(*backend.stopped.lock().unwrap());
    assert_eq!(state.route, Route::Home);
    assert_eq!(state.pages.back_stack, [Route::Home]);
    assert!(state.search_provider != gone && state.chart_provider != gone);
}

#[test]
fn io_waker_fires_immediately_and_pump_runs_completion() {
    let (mut state, _) = test_state();
    let wake_count = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let wake_count = wake_count.clone();
        state.set_io_waker(move || {
            wake_count.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(());
        });
    }

    let mut cx = Events::default();
    let observed = Arc::new(Mutex::new(None));
    let observed_done = observed.clone();
    state.io(&mut cx, async { Ok(42usize) }, move |_this, res, _cx| {
        *observed_done.lock().unwrap() = Some(res.expect("io task ok"));
    });

    rx.recv_timeout(Duration::from_secs(2))
        .expect("io_waker should fire immediately when future completes");
    assert_eq!(wake_count.load(Ordering::SeqCst), 1);

    let mut pump_cx = Events::default();
    state.pump(None, &mut pump_cx);
    assert_eq!(*observed.lock().unwrap(), Some(42));
    assert!(
        pump_cx.changed,
        "completed io task should mark events changed"
    );
    assert!(
        state.pending.borrow().is_empty(),
        "completed task should be drained from pending queue"
    );
}

#[test]
fn io_waker_fires_and_reports_error_when_future_panics() {
    let (mut state, _) = test_state();
    let (tx, rx) = std::sync::mpsc::channel();
    state.set_io_waker(move || {
        let _ = tx.send(());
    });

    let mut cx = Events::default();
    let err_seen = Arc::new(Mutex::new(false));
    let err_done = err_seen.clone();
    state.io(
        &mut cx,
        async {
            panic!("boom");
            #[allow(unreachable_code)]
            Ok(())
        },
        move |_this, res, _cx| {
            *err_done.lock().unwrap() = res.is_err();
        },
    );

    rx.recv_timeout(Duration::from_secs(2))
        .expect("WakeOnDrop must still wake when future panics");

    let mut pump_cx = Events::default();
    state.pump(None, &mut pump_cx);
    assert!(*err_seen.lock().unwrap(), "panicked task should yield Err");
    assert!(state.pending.borrow().is_empty());
}

#[test]
fn track_progress_pct_handles_boundaries() {
    let (mut state, _) = test_state();
    let k = |id: &str| TrackKey {
        provider: ProviderId::from_static("netease"),
        id: id.into(),
    };
    let insert = |state: &mut AppState, id: &str, pos_ms: u64, dur_ms: u64| {
        state.playback.track_positions.insert(
            k(id),
            SavedPosition {
                position_ms: pos_ms,
                duration_ms: dur_ms,
                updated_at_ms: now_ms(),
            },
        );
    };

    assert_eq!(state.track_progress_pct(&k("missing")), None);

    insert(&mut state, "too_short", 4_999, 100_000);
    assert_eq!(state.track_progress_pct(&k("too_short")), None);

    insert(&mut state, "zero_dur", 10_000, 0);
    assert_eq!(state.track_progress_pct(&k("zero_dur")), None);

    insert(&mut state, "rounds_to_zero", 5_000, 1_000_000);
    assert_eq!(state.track_progress_pct(&k("rounds_to_zero")), None);

    insert(&mut state, "min_valid", 5_000, 100_000);
    assert_eq!(state.track_progress_pct(&k("min_valid")), Some(5));

    insert(&mut state, "just_under_done", 94_999, 100_000);
    assert_eq!(state.track_progress_pct(&k("just_under_done")), Some(94));

    insert(&mut state, "done", 95_000, 100_000);
    assert_eq!(state.track_progress_pct(&k("done")), None);
}

#[test]
fn paused_position_expires_only_after_resume_window() {
    let (mut state, _) = test_state();
    let track = sample_track("t1", 200_000);
    state.queue.replace(vec![track.clone()], 0);
    state.status.state = PlaybackState::Paused;
    state.status.duration = Duration::from_millis(200_000);
    state.status.position = Duration::from_millis(60_000);

    // Fresh pause: must NOT expire.
    state.playback.position_updated_at_ms = now_ms();
    state.restore_playback_position();
    assert_eq!(state.status.position, Duration::from_millis(60_000));
    assert_eq!(state.expired_progress_fraction(), None);

    // Stale pause (> RESUME_WINDOW_MS old): resets playhead to 0 and exposes expired marker.
    state.playback.position_updated_at_ms = now_ms().saturating_sub(RESUME_WINDOW_MS + 1_000);
    state.restore_playback_position();
    assert_eq!(state.status.position, Duration::ZERO);
    let frac = state
        .expired_progress_fraction()
        .expect("expired progress marker should be visible");
    assert!((frac - 0.3).abs() < 1e-5, "expected 0.3, got {frac}");

    // Advancing past the expired marker hides it.
    state.status.position = Duration::from_millis(60_000);
    assert_eq!(state.expired_progress_fraction(), None);
}

#[test]
fn reached_end_detects_percent_and_tail_window() {
    assert!(!reached_end(SavedPosition {
        position_ms: 50_000,
        duration_ms: 0,
        updated_at_ms: 1,
    }));
    assert!(!reached_end(SavedPosition {
        position_ms: 94_000,
        duration_ms: 100_000,
        updated_at_ms: 1,
    }));
    assert!(reached_end(SavedPosition {
        position_ms: 95_000,
        duration_ms: 100_000,
        updated_at_ms: 1,
    }));
    // Within final 3s even on a very long track (< 95%).
    assert!(reached_end(SavedPosition {
        position_ms: 997_000,
        duration_ms: 1_000_000,
        updated_at_ms: 1,
    }));
}

#[test]
fn sleep_timer_fades_volume_then_pauses_and_restores_volume() {
    let (mut state, backend) = test_state();
    state.settings.volume = 0.8;
    backend.set_volume(0.8);
    state.status.state = PlaybackState::Playing;

    // Within fade window (5s < 15s): volume fades proportionally.
    let mut cx = Events::default();
    state.sleep = SleepTimer::At(Instant::now() + Duration::from_secs(5));
    state.check_sleep_timer(&mut cx);
    assert!(state.housekeeping.sleep_fading);
    assert!(
        backend.volume() < 0.8 && backend.volume() > 0.0,
        "expected faded volume, got {}",
        backend.volume()
    );

    // Expired: pauses playback, resets sleep timer, restores original volume, emits Notify.
    let mut cx = Events::default();
    state.sleep = SleepTimer::At(Instant::now() - Duration::from_millis(10));
    state.check_sleep_timer(&mut cx);
    assert_eq!(state.sleep, SleepTimer::Off);
    assert_eq!(state.status.state, PlaybackState::Paused);
    assert!(!state.housekeeping.sleep_fading);
    assert!((backend.volume() - 0.8).abs() < 1e-5);
    assert!(
        cx.messages.iter().any(|e| matches!(e, AppEvent::Notify(_))),
        "sleep timer completion should emit Notify"
    );
}

#[test]
fn sleep_timer_after_track_stops_without_advancing() {
    let (mut state, backend) = test_state();
    let t1 = sample_track("t1", 120_000);
    let t2 = sample_track("t2", 120_000);
    state.queue.replace(vec![t1.clone(), t2], 0);
    state.status.state = PlaybackState::Playing;
    state.playback.loaded_generation = Some(7);
    state.sleep = SleepTimer::AfterTrack;

    backend.push_event(PlaybackEvent::Ended(7));
    let mut cx = Events::default();
    state.tick(&mut cx);

    assert_eq!(state.sleep, SleepTimer::Off);
    assert_eq!(state.status.state, PlaybackState::Ended);
    assert_eq!(
        state.current_track().map(|t| t.id()),
        Some(t1.id()),
        "AfterTrack sleep timer must not advance to the next track"
    );
}

#[test]
fn sanitize_volume_and_speed_handle_non_finite_and_bounds() {
    assert_eq!(sanitize_volume(-0.5), 0.0);
    assert_eq!(sanitize_volume(2.5), 1.0);
    assert_eq!(sanitize_volume(f32::NAN), Settings::default().volume);
    assert_eq!(sanitize_volume(f32::INFINITY), Settings::default().volume);

    assert_eq!(sanitize_speed(0.0), mono_audio::MIN_SPEED);
    assert_eq!(sanitize_speed(99.0), mono_audio::MAX_SPEED);
    assert_eq!(sanitize_speed(f32::NAN), 1.0);
    assert_eq!(sanitize_speed(f32::NEG_INFINITY), 1.0);
}

/// Platform whose next-track streams are previews or errors, and whose later
/// comment pages fail. Counts how often it is asked.
struct FlakyProvider {
    trial: bool,
    streams: AtomicUsize,
    comments: AtomicUsize,
    /// Empty = the platform can't be reached.
    lyrics: Mutex<Vec<&'static str>>,
}

#[async_trait::async_trait]
impl MusicProvider for FlakyProvider {
    fn id(&self) -> ProviderId {
        ProviderId::from_static("netease")
    }
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            requires_login: false,
            login_methods: &[],
            features: Capabilities::of(&[Capability::Lyrics]),
        }
    }
    async fn lyrics(&self, _: &str) -> Result<Lyrics> {
        match self.lyrics.lock().unwrap().pop() {
            Some(lrc) => Ok(Lyrics::from_lrc(lrc, None)),
            None => bail!("offline"),
        }
    }
    async fn search(&self, _: &str, _: SearchKind, _: u32, _: u32) -> Result<SearchPage> {
        bail!("unused")
    }
    async fn playlist(&self, _: &str) -> Result<Playlist> {
        bail!("unused")
    }
    async fn stream(&self, _: &str, _: Quality) -> Result<PlaybackRoute> {
        self.streams.fetch_add(1, Ordering::SeqCst);
        if !self.trial {
            bail!("risk control");
        }
        Ok(PlaybackRoute::Stream(StreamSource {
            trial: true,
            ..Default::default()
        }))
    }
    async fn comments(&self, _: &str, _: u32, _: u32) -> Result<CommentPage> {
        self.comments.fetch_add(1, Ordering::SeqCst);
        bail!("offline")
    }
}

fn flaky_state(trial: bool) -> (AppState, Arc<FlakyProvider>, std::sync::mpsc::Receiver<()>) {
    let (mut state, _) = test_state();
    let provider = Arc::new(FlakyProvider {
        trial,
        streams: AtomicUsize::new(0),
        comments: AtomicUsize::new(0),
        lyrics: Mutex::default(),
    });
    state.accounts.insert(
        ProviderId::from_static("netease"),
        Account::new(provider.clone()),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    state.set_io_waker(move || {
        let _ = tx.send(());
    });
    state.queue.replace(
        vec![sample_track("t1", 120_000), sample_track("t2", 120_000)],
        0,
    );
    state.status.state = PlaybackState::Playing;
    state.status.duration = Duration::from_secs(120);
    state.status.position = Duration::from_secs(110);
    (state, provider, rx)
}

#[test]
fn next_track_that_cannot_be_preloaded_is_not_requested_every_tick() {
    for trial in [false, true] {
        let (mut state, provider, done) = flaky_state(trial);
        let calls = || provider.streams.load(Ordering::SeqCst);
        let mut cx = Events::default();

        state.maybe_prefetch_next(&mut cx);
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        state.pump(None, &mut cx);
        for _ in 0..20 {
            state.maybe_prefetch_next(&mut cx);
        }
        assert!(state.pending.borrow().is_empty(), "trial={trial}");
        assert_eq!(calls(), 1, "trial={trial}");

        // An error is worth another try later, a preview is not.
        let (_, retry_at) = state.playback.prefetch_hold.as_mut().unwrap();
        assert_eq!(retry_at.is_none(), trial);
        if let Some(at) = retry_at {
            *at = Instant::now();
            state.maybe_prefetch_next(&mut cx);
            done.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(calls(), 2);
        }
    }
}

#[test]
fn failed_comment_page_is_not_requested_every_redraw() {
    let (mut state, provider, done) = flaky_state(false);
    state.comments = Load::Ready(CommentPage {
        has_more: true,
        ..Default::default()
    });
    let mut cx = Events::default();
    state.load_more_comments(&mut cx);
    done.recv_timeout(Duration::from_secs(5)).unwrap();
    state.pump(None, &mut cx);
    for _ in 0..20 {
        state.load_more_comments(&mut cx);
    }
    assert!(state.pending.borrow().is_empty());
    assert_eq!(provider.comments.load(Ordering::SeqCst), 1);
}

/// Finish everything on its way.
fn settle(state: &mut AppState, done: &std::sync::mpsc::Receiver<()>) {
    while !state.pending.borrow().is_empty() {
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        state.pump(None, &mut Events::default());
    }
}

#[test]
fn lyrics_on_their_way_survive_resuming_the_same_track() {
    let (mut state, provider, done) = flaky_state(false);
    provider.lyrics.lock().unwrap().push("[00:01.00]a");
    let mut cx = Events::default();
    state.restore_track_metadata(&mut cx);
    // Pressing play loads the track again before the lyrics have arrived.
    state.load_current(Duration::ZERO, true, LoadKind::Resume, &mut cx);
    settle(&mut state, &done);
    assert_eq!(state.lyrics.ready().unwrap().lines.len(), 1);

    // Those of the track before are not shown on the next one.
    provider.lyrics.lock().unwrap().push("[00:01.00]late");
    state.queue.replace(vec![sample_track("t3", 120_000)], 0);
    state.restore_track_metadata(&mut cx);
    state.stop_playback();
    settle(&mut state, &done);
    assert!(matches!(state.lyrics, Load::Idle));
}

#[test]
fn failed_lyrics_say_so_and_can_be_loaded_again() {
    let (mut state, provider, done) = flaky_state(false);
    let mut cx = Events::default();
    state.restore_track_metadata(&mut cx);
    settle(&mut state, &done);
    assert!(matches!(state.lyrics, Load::Failed(_)));

    provider.lyrics.lock().unwrap().push("[00:01.00]a");
    state.reload_lyrics(&mut cx);
    assert!(matches!(state.lyrics, Load::Loading));
    settle(&mut state, &done);
    assert!(!state.lyrics.ready().unwrap().is_empty());
}
