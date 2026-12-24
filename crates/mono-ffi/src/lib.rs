//! UniFFI bindings of the Mono core for the native mobile apps.
//!
//! [`AppState`] is not `Send`, so one `mono-core` thread owns it: calls from the
//! app are queued to that thread, and every visible change comes back through
//! [`CoreListener`]. Nothing here blocks the caller.

#[cfg(target_os = "android")]
mod android;
pub mod contract;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod crystal;
mod login;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod lyrics;
mod models;
mod pages;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use mono_core::{MusicProvider, PlayMode, ProviderId, SearchResults, Track};
use mono_runtime::state::{AppEvent, AppState, Events, Route, SleepTimer};

pub use login::{LoginState, QrCode};
pub use models::*;
pub use pages::*;

uniffi::setup_scaffolding!();

/// Poll interval while audio is playing or loading.
const ACTIVE_TICK: Duration = Duration::from_millis(100);
/// Poll interval while nothing plays; finished I/O wakes the thread earlier.
const IDLE_TICK: Duration = Duration::from_millis(1000);
/// Position error (against steady playback) that is worth reporting.
const POSITION_DRIFT_MS: i64 = 400;

type Job = Box<dyn FnOnce(&mut Session, &mut Events) + Send>;

enum Message {
    Run(Job),
    /// An asynchronous request finished.
    Wake,
    Quit,
}

/// Receives state from the core, always on the core's own thread.
#[uniffi::export(with_foreign)]
pub trait CoreListener: Send + Sync {
    /// Sent on every change except steady progress: between two calls the
    /// position advances by itself while `state` is `Playing`.
    fn on_player(&self, player: PlayerState);
    /// The page opened last, whenever it changes.
    fn on_page(&self, page: PageState);
    fn on_home(&self, home: HomeState);
    fn on_library(&self, library: LibraryState);
    /// Ids of every liked song.
    fn on_liked(&self, ids: Vec<String>);
    fn on_charts(&self, charts: ChartsState);
    fn on_search(&self, search: SearchState);
    /// Hot searches for an empty `keyword`, else completions of it.
    fn on_suggestions(&self, keyword: String, items: Vec<String>);
    fn on_queue(&self, tracks: Vec<TrackItem>, index: u32);
    fn on_lyrics(&self, lyrics: LyricsState);
    fn on_comments(&self, comments: CommentsState);
    fn on_settings(&self, settings: SettingsState);
    /// The signed-in NetEase account, `None` when signed out.
    fn on_account(&self, user: Option<UserItem>);
    fn on_login(&self, state: LoginState);
    /// NetEase rejected the saved session: ask to sign in again.
    fn on_session_expired(&self);
    fn on_message(&self, text: String, is_error: bool);
}

#[uniffi::export(with_foreign)]
pub trait CacheSizeListener: Send + Sync {
    fn on_cache_size(&self, bytes: u64);
}

#[derive(uniffi::Object)]
pub struct MonoCore {
    tx: Sender<Message>,
}

#[uniffi::export]
impl MonoCore {
    /// Start the core with its files under `data_dir`. Only one per process.
    #[uniffi::constructor]
    pub fn new(data_dir: String, listener: Arc<dyn CoreListener>) -> Arc<Self> {
        static DATA_DIR: Once = Once::new();
        // SAFETY: the first core sets it before any Mono thread exists.
        DATA_DIR.call_once(|| unsafe { std::env::set_var("MONO_DATA_DIR", data_dir) });
        let (tx, rx) = mpsc::channel();
        let waker = tx.clone();
        std::thread::Builder::new()
            .name("mono-core".into())
            .spawn(move || run(rx, waker, listener))
            .expect("spawn core thread");
        Arc::new(Self { tx })
    }

    /// Show a page: it loads if needed and is sent through `on_page` and its
    /// siblings until another one opens. Opening a failed page retries it.
    pub fn open(&self, route: PageRoute) {
        self.run(move |s, cx| s.open(route, cx));
    }

    /// Reload the open page from the server.
    pub fn refresh(&self) {
        self.run(|s, cx| s.app.refresh(cx));
    }

    pub fn set_search_tab(&self, tab: SearchTab) {
        self.run(move |s, cx| s.app.set_search_kind(tab.into(), cx));
    }

    pub fn load_more_search(&self) {
        self.run(|s, cx| {
            if let Route::Search(keyword) = s.app.route.clone() {
                let kind = s.app.search_kind;
                s.app.load_more_search(SOURCE, keyword, kind, cx);
            }
        });
    }

    /// Ask for completions of `keyword`, or hot searches when it is empty.
    pub fn suggest(&self, keyword: String) {
        self.run(move |s, cx| {
            let keyword = keyword.trim().to_string();
            s.app.request_suggestions(&keyword, cx);
            s.sent.suggestions_for = Some(keyword);
            s.publish_pages();
        });
    }

    /// Queue every track of a loaded page and start at `track_id`, or at the top.
    pub fn play_page(&self, route: PageRoute, track_id: Option<String>) {
        self.run(move |s, cx| {
            let tracks = s.tracks_of(&route);
            let start = match &track_id {
                Some(id) => tracks.iter().position(|t| t.id() == id),
                None => Some(0),
            };
            if let Some(start) = start {
                s.app.play_list(&tracks, start, cx);
            }
        });
    }

    pub fn shuffle_page(&self, route: PageRoute) {
        self.run(move |s, cx| {
            let tracks = s.tracks_of(&route);
            s.app.play_shuffled(&tracks, cx);
        });
    }

    /// Play a page as soon as it has loaded, without showing it.
    pub fn play_when_ready(&self, route: PageRoute) {
        self.run(move |s, cx| {
            if let Some(route) = route.resolve(&s.app) {
                s.app.play_route_when_ready(route, cx);
            }
        });
    }

    pub fn play_tracks(&self, tracks: Vec<TrackItem>, start: u32) {
        self.run(move |s, cx| {
            let tracks: Vec<Track> = tracks.into_iter().map(Track::from).collect();
            s.app.play_list(&tracks, start as usize, cx);
        });
    }

    pub fn play_next(&self, track: TrackItem) {
        self.run(move |s, cx| s.app.play_next(track.into(), cx));
    }

    /// Start a station of songs similar to `track`.
    pub fn play_similar(&self, track: TrackItem) {
        self.run(move |s, cx| s.app.start_similar_radio(track.into(), cx));
    }

    pub fn play_queue_index(&self, index: u32) {
        self.run(move |s, cx| s.app.play_queue_index(index as usize, cx));
    }

    pub fn remove_from_queue(&self, index: u32) {
        self.run(move |s, cx| s.app.remove_from_queue(index as usize, cx));
    }

    pub fn clear_queue(&self) {
        self.run(|s, cx| s.app.clear_queue(cx));
    }

    pub fn toggle_like(&self, track: TrackItem) {
        self.run(move |s, cx| s.app.toggle_like(&track.into(), cx));
    }

    /// Collect or follow what a loaded page shows, or undo it.
    pub fn toggle_collect(&self, route: PageRoute) {
        self.run(move |s, cx| {
            if let Some((route, page)) = s.shown_page(&route) {
                s.app.toggle_collect(&route, &page, cx);
            }
        });
    }

    pub fn add_to_playlist(&self, playlist_id: String, track: TrackItem) {
        self.run(move |s, cx| {
            s.app
                .add_track_to_playlist(SOURCE, playlist_id, track.into(), cx)
        });
    }

    pub fn remove_from_playlist(&self, playlist_id: String, track_id: String) {
        self.run(move |s, cx| {
            s.app
                .remove_track_from_playlist(SOURCE, playlist_id, track_id, cx)
        });
    }

    pub fn create_playlist(&self, name: String, track: Option<TrackItem>) {
        self.run(move |s, cx| {
            s.app
                .create_playlist(SOURCE, name, track.map(Track::from), cx);
        });
    }

    pub fn clear_recent(&self) {
        self.run(|s, cx| s.app.clear_recent(cx));
    }

    pub fn load_more_comments(&self) {
        self.run(|s, cx| s.app.load_more_comments(cx));
    }

    pub fn toggle_comment_like(&self, comment_id: String) {
        self.run(move |s, cx| s.app.toggle_comment_like(&comment_id, cx));
    }

    pub fn post_comment(&self, content: String) {
        self.run(move |s, cx| {
            s.app.post_comment(content, cx);
        });
    }

    pub fn adjust_lyric_offset(&self, delta_ms: i64) {
        self.run(move |s, cx| s.app.adjust_lyric_offset(delta_ms, cx));
    }

    pub fn toggle_translation(&self) {
        self.run(|s, cx| s.app.toggle_lyric_translation(cx));
    }

    pub fn toggle_romaji(&self) {
        self.run(|s, cx| s.app.toggle_lyric_romaji(cx));
    }

    pub fn set_quality(&self, quality: AudioQuality) {
        self.run(move |s, cx| s.app.set_quality(quality.into(), cx));
    }

    pub fn set_autoplay(&self, on: bool) {
        self.run(move |s, cx| s.app.set_autoplay(on, cx));
    }

    /// Stop the music after `minutes`; 0 turns the timer off.
    pub fn set_sleep_minutes(&self, minutes: u32) {
        self.run(move |s, cx| {
            let timer = match minutes {
                0 => SleepTimer::Off,
                m => SleepTimer::At(Instant::now() + Duration::from_secs(u64::from(m) * 60)),
            };
            s.app.set_sleep_timer(timer, cx);
        });
    }

    pub fn sleep_after_track(&self) {
        self.run(|s, cx| s.app.set_sleep_timer(SleepTimer::AfterTrack, cx));
    }

    pub fn set_cache_limit_mb(&self, mb: u64) {
        self.run(move |s, cx| s.app.set_audio_cache_mb(mb, cx));
    }

    pub fn clear_cache(&self) {
        self.run(|s, cx| s.app.clear_audio_cache(cx));
    }

    /// Bytes of cached audio on disk, sent to `listener`.
    pub fn read_cache_size(&self, listener: Arc<dyn CacheSizeListener>) {
        self.run(move |s, _| listener.on_cache_size(s.app.audio_cache_stats().bytes));
    }

    pub fn play(&self) {
        self.run(|s, cx| s.app.play(cx));
    }

    pub fn pause(&self) {
        self.run(|s, cx| s.app.pause(cx));
    }

    pub fn next(&self) {
        self.run(|s, cx| s.app.next(cx));
    }

    pub fn previous(&self) {
        self.run(|s, cx| s.app.previous(cx));
    }

    pub fn seek(&self, position_ms: u64) {
        self.run(move |s, cx| s.app.seek(Duration::from_millis(position_ms), cx));
    }

    pub fn set_repeat_mode(&self, mode: RepeatMode) {
        self.run(move |s, cx| s.app.set_mode(mode.into(), cx));
    }

    /// Save the queue and position; call when the app goes to the background.
    pub fn save(&self) {
        self.run(|s, _| s.app.save_playback());
    }
}

pub(crate) const SOURCE: ProviderId = ProviderId::NetEase;

impl MonoCore {
    fn run(&self, job: impl FnOnce(&mut Session, &mut Events) + Send + 'static) {
        let _ = self.tx.send(Message::Run(Box::new(job)));
    }
}

impl Drop for MonoCore {
    fn drop(&mut self) {
        let _ = self.tx.send(Message::Quit);
    }
}

struct Session {
    app: AppState,
    listener: Arc<dyn CoreListener>,
    sent_player: Option<(PlayerState, Instant)>,
    sent: pages::Sent,
    sent_user: Option<UserItem>,
    tx: Sender<Message>,
    login: login::Login,
    /// `verify_login` runs; its error or the new account ends the sign-in.
    verifying: Option<Arc<dyn MusicProvider>>,
}

fn run(rx: mpsc::Receiver<Message>, waker: Sender<Message>, listener: Arc<dyn CoreListener>) {
    let on_panic = listener.clone();
    let outcome = catch_unwind(AssertUnwindSafe(move || {
        let mut cx = Events::default();
        let tx = waker.clone();
        let mut app = AppState::new(&mut cx, None);
        app.set_io_waker(move || {
            let _ = waker.send(Message::Wake);
        });
        // The phone's volume keys control the level.
        app.set_volume(1.0, &mut cx);
        let mut session = Session {
            app,
            listener,
            sent_player: None,
            sent: Default::default(),
            sent_user: None,
            tx,
            login: Default::default(),
            verifying: None,
        };
        session.publish(cx);
        loop {
            let tick = if session.app.is_playing() {
                ACTIVE_TICK
            } else {
                IDLE_TICK
            };
            let mut cx = Events::default();
            match rx.recv_timeout(tick) {
                Ok(Message::Run(job)) => job(&mut session, &mut cx),
                Ok(Message::Wake) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Message::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            }
            session.app.pump(None, &mut cx);
            session.publish(cx);
        }
        session.app.prepare_for_quit();
    }));
    if outcome.is_err() {
        log::error!("the core thread panicked");
        on_panic.on_message("Mono core crashed".into(), true);
    }
}

impl Session {
    fn publish(&mut self, events: Events) {
        for event in events.messages {
            match event {
                AppEvent::Notify(text) => {
                    // `verify_login` announces success, also for the same user again.
                    if self.verifying.take().is_some() {
                        self.set_login(LoginState::Done);
                        self.reload_search();
                    }
                    self.listener.on_message(text, false);
                }
                AppEvent::Error(error) => match self.verifying.take() {
                    Some(client) => self.set_login(login::failed(client.as_ref(), error)),
                    None => self.listener.on_message(error, true),
                },
                AppEvent::SessionExpired(id) => {
                    log::warn!("{} session expired", id.key());
                    self.listener.on_session_expired();
                }
                // The app navigates by itself and has no updater yet.
                AppEvent::Navigated | AppEvent::LanguageChanged | AppEvent::QuitForUpdate => {}
            }
        }
        if events.changed || self.sent_player.is_none() {
            self.publish_account();
            self.publish_player();
            self.publish_pages();
        }
    }

    fn publish_account(&mut self) {
        let user = UserItem::of(&self.app);
        if user == self.sent_user {
            return;
        }
        self.listener.on_account(user.clone());
        self.sent_user = user;
        self.reload_search();
    }

    /// Results depend on the account and are dropped when it changes.
    fn reload_search(&mut self) {
        if let Route::Search(keyword) = self.app.route.clone() {
            let kind = self.app.search_kind;
            self.app
                .load_search_from(SOURCE, keyword, kind, false, &mut Events::default());
        }
    }

    fn tracks_of(&self, route: &PageRoute) -> Vec<Track> {
        if let PageRoute::Search { keyword } = route {
            let page = self
                .app
                .search_result_for(SOURCE, keyword, mono_core::SearchKind::Tracks);
            return match page.ready().map(|p| &p.results) {
                Some(SearchResults::Tracks(tracks)) => tracks.clone(),
                _ => Vec::new(),
            };
        }
        self.shown_page(route)
            .map(|(_, page)| page.tracks.to_vec())
            .unwrap_or_default()
    }

    fn publish_player(&mut self) {
        let now = PlayerState::of(&self.app);
        let at = Instant::now();
        if let Some((sent, sent_at)) = &self.sent_player
            && !now.differs_from(sent, at - *sent_at, POSITION_DRIFT_MS)
        {
            return;
        }
        self.listener.on_player(now.clone());
        self.sent_player = Some((now, at));
    }
}

/// `url` resized by the platform's image CDN to about `px` physical pixels.
#[uniffi::export]
pub fn cover_url(url: String, px: u32) -> String {
    let n = [128, 256, 512, 800, 1024]
        .into_iter()
        .find(|&b| b >= px)
        .unwrap_or(1024);
    if url.contains("music.126.net") || url.contains("music.163.com") {
        let sep = if url.contains('?') { '&' } else { '?' };
        // Android blocks cleartext HTTP; the CDN serves the same path over TLS.
        let url = url.replacen("http://", "https://", 1);
        return format!("{url}{sep}param={n}y{n}");
    }
    if url.contains("hdslb.com") && !url.contains('?') {
        let base = url.split('@').next().unwrap_or(&url);
        let base = base.replacen("http://", "https://", 1);
        return format!("{base}@{n}w_{n}h_1c.webp");
    }
    url
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RepeatMode {
    All,
    One,
    Shuffle,
}

impl From<RepeatMode> for PlayMode {
    fn from(mode: RepeatMode) -> Self {
        match mode {
            RepeatMode::All => PlayMode::RepeatAll,
            RepeatMode::One => PlayMode::RepeatOne,
            RepeatMode::Shuffle => PlayMode::Shuffle,
        }
    }
}

impl From<PlayMode> for RepeatMode {
    fn from(mode: PlayMode) -> Self {
        match mode {
            PlayMode::RepeatAll => RepeatMode::All,
            PlayMode::RepeatOne => RepeatMode::One,
            PlayMode::Shuffle => RepeatMode::Shuffle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_use_https_and_a_cdn_size() {
        assert_eq!(
            cover_url("http://p1.music.126.net/a.jpg".into(), 300),
            "https://p1.music.126.net/a.jpg?param=512y512"
        );
        assert_eq!(
            cover_url("https://i0.hdslb.com/b.jpg@100w".into(), 100),
            "https://i0.hdslb.com/b.jpg@128w_128h_1c.webp"
        );
    }

    #[test]
    fn steady_progress_is_not_reported() {
        let sent = PlayerState {
            track: None,
            state: PlayState::Playing,
            position_ms: 1_000,
            duration_ms: 60_000,
            repeat_mode: RepeatMode::All,
            queue_index: 0,
            queue_len: 1,
            quality: None,
            substitute: None,
            like_count: None,
        };
        let mut now = sent.clone();
        now.position_ms = 6_100;
        assert!(!now.differs_from(&sent, Duration::from_secs(5), 400));
        now.position_ms = 30_000;
        assert!(now.differs_from(&sent, Duration::from_secs(5), 400));
        let mut paused = sent.clone();
        paused.state = PlayState::Paused;
        assert!(paused.differs_from(&sent, Duration::ZERO, 400));
    }
}
