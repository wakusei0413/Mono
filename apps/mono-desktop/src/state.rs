//! Application controller: owns the music providers, the audio player, the
//! play queue and all loaded data. Views read it and call its methods; every
//! user-visible change is applied optimistically before any I/O finishes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use gpui_kit::*;
use mono_audio::{LoadRequest, PlaybackBackend, PlaybackEvent, PlaybackState, Player, Status};
use mono_core::{
    AlbumSummary, ArtistSummary, BackendKind, Capability, CommentPage, HomeSection, Lyrics,
    MusicProvider, PlayMode, PlayQueue, PlaybackRoute, PlaylistSummary, ProviderCapabilities,
    ProviderId, Quality, SearchKind, SearchPage, SearchResults, StreamSource, Track, UserProfile,
    is_unsupported, storage,
};
use mono_provider_local::{LOCAL_ALL_ID, LOCAL_LIKED_ID, LocalPlaylist, LocalProvider};
use mono_provider_netease::NetEaseProvider;
use mono_provider_qqmusic::QqMusicProvider;
use serde::{Deserialize, Serialize};

use crate::runtime;

const SETTINGS_FILE: &str = "settings.json";
const RECENT_FILE: &str = "recent.json";
const RECENT_MAX: usize = 300;
/// What the UI calls "100%": the user found 90% of the raw layout the right
/// size, so all zoom steps are relative to that.
pub const UI_BASE: f32 = 0.9;

fn session_file(id: ProviderId) -> String {
    format!("{}-session.json", id.key())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    Home,
    Daily(ProviderId),
    Playlist(ProviderId, String),
    Search(String),
    Album(ProviderId, String),
    Artist(ProviderId, String),
    /// The user's saved albums / followed artists on a platform.
    SavedAlbums(ProviderId),
    FollowedArtists(ProviderId),
    /// Locally recorded play history.
    Recent,
    /// Settings and music source (account) management.
    Settings,
}

#[derive(Debug, Clone, Default)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }
}

/// A page that shows a list of tracks (playlist, daily, search results).
#[derive(Debug, Clone)]
pub struct TrackPage {
    pub title: String,
    pub subtitle: String,
    pub cover_url: Option<String>,
    pub is_liked_list: bool,
    /// Draw the cover as a circle (artist pages).
    pub round_cover: bool,
    pub tracks: Arc<Vec<Track>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub volume: f32,
    pub quality: Quality,
    pub mode: PlayMode,
    /// Optional whole-UI zoom (1.0 = 100%), from Settings → 界面大小.
    #[serde(rename = "zoom")]
    pub ui_scale: f32,
    /// Platform used for the home page and search.
    pub primary: ProviderId,
    /// Sidebar nodes whose open state differs from their default.
    pub sidebar_toggled: BTreeSet<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 0.8,
            quality: Quality::Higher,
            mode: PlayMode::RepeatAll,
            ui_scale: 1.0,
            primary: ProviderId::NetEase,
            sidebar_toggled: BTreeSet::new(),
        }
    }
}

/// Right-hand column of the now-playing page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NowTab {
    #[default]
    Lyrics,
    Comments,
}

/// Which comments the now-playing page lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommentView {
    /// Highlighted ("精彩") comments.
    #[default]
    Hot,
    Latest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArtistTab {
    #[default]
    Songs,
    Albums,
}

pub enum AppEvent {
    Notify(String),
    Error(String),
    /// The route changed; views reset scroll positions.
    Navigated,
}

/// One connected music platform and the user's data on it.
pub struct Account {
    pub provider: Arc<dyn MusicProvider>,
    pub user: Option<UserProfile>,
    pub playlists: Vec<PlaylistSummary>,
    pub liked: HashSet<String>,
    pub saved_albums: Vec<AlbumSummary>,
    pub followed_artists: Vec<ArtistSummary>,
    /// A saved session is being verified on startup.
    pub restoring: bool,
}

impl Account {
    fn new(provider: Arc<dyn MusicProvider>) -> Self {
        Self {
            provider,
            user: None,
            playlists: Vec::new(),
            liked: HashSet::new(),
            saved_albums: Vec::new(),
            followed_artists: Vec::new(),
            restoring: false,
        }
    }

    pub fn liked_playlist(&self) -> Option<&PlaylistSummary> {
        self.playlists.iter().find(|p| p.is_liked)
    }

    /// Playlist created by this user (cannot be subscribed to).
    pub fn owns_playlist(&self, id: &str) -> bool {
        let uid = self.user.as_ref().map(|u| u.id.as_str());
        self.playlists
            .iter()
            .any(|p| p.id == id && (p.is_liked || p.creator.as_ref().map(|c| c.id.as_str()) == uid))
    }

    pub fn has_playlist(&self, id: &str) -> bool {
        self.playlists.iter().any(|p| p.id == id)
    }

    pub fn has_album(&self, id: &str) -> bool {
        self.saved_albums.iter().any(|a| a.id == id)
    }

    pub fn follows(&self, id: &str) -> bool {
        self.followed_artists.iter().any(|a| a.id == id)
    }

    /// Playlists created by the user (excluding "liked") and ones they subscribed to.
    pub fn split_playlists(&self) -> (Vec<&PlaylistSummary>, Vec<&PlaylistSummary>) {
        let uid = self.user.as_ref().map(|u| u.id.as_str());
        self.playlists
            .iter()
            .filter(|p| !p.is_liked)
            .partition(|p| p.creator.as_ref().map(|c| c.id.as_str()) == uid)
    }
}

/// Why the current track is being (re)loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadKind {
    /// A new track: reset lyrics, qualities, comments.
    Fresh,
    /// Same track at another quality.
    QualitySwitch,
    /// Same track and quality with a fresh URL (the old one expired).
    Refresh,
}

pub struct AppState {
    /// Implemented providers. Platforms in `ProviderId::ALL` that are
    /// missing here are shown as "coming soon" in settings.
    accounts: BTreeMap<ProviderId, Account>,
    local: Arc<LocalProvider>,
    /// Playback engines; the player bar and SMTC only see `backend()`.
    backends: Vec<Arc<dyn PlaybackBackend>>,
    active_backend: BackendKind,
    /// Stream behind the current generation (for expiry checks).
    current_stream: Option<StreamSource>,
    /// Whether the current track already got one fresh URL after expiring.
    stream_refreshed: bool,

    pub home: Load<Vec<HomeSection>>,
    pages: HashMap<Route, Load<TrackPage>>,
    searches: HashMap<(ProviderId, String, SearchKind), Load<SearchPage>>,
    /// Active tab on the search page.
    pub search_kind: SearchKind,
    /// Active source on the search page (independent of `settings.primary`).
    pub search_provider: ProviderId,

    pub local_folders: Vec<PathBuf>,
    pub local_track_count: usize,
    pub local_playlists: Vec<LocalPlaylist>,
    pub local_scanning: bool,
    pub local_enriching: bool,

    pub route: Route,
    back_stack: Vec<Route>,

    pub queue: PlayQueue,
    pub status: Status,
    pub lyrics: Load<Lyrics>,
    pub settings: Settings,
    /// Quality actually delivered for the current track.
    pub stream_quality: Option<Quality>,
    /// Qualities the account can play for the current track (`None` = unknown).
    pub track_qualities: Option<Vec<Quality>>,
    /// "100w+": how many people red-hearted the current track.
    pub like_count: Option<String>,
    pub comments: Load<CommentPage>,
    pub comments_loading_more: bool,
    pub now_tab: NowTab,
    pub comment_view: CommentView,
    /// Play history, most recent first.
    pub recent: Vec<Track>,
    pub artist_tab: ArtistTab,
    artist_albums: HashMap<(ProviderId, String), Load<Vec<AlbumSummary>>>,
    pub show_lyrics: bool,
    pub show_queue: bool,

    /// Bumped on every new track so stale async results are dropped.
    play_token: u64,
    /// Player generation belonging to `play_token`.
    loaded_generation: Option<u64>,
    /// Consecutive tracks that failed to resolve; stops auto-skip loops.
    failures: u32,
    /// Start playing this route as soon as its tracks are loaded.
    autoplay_route: Option<Route>,
    _ticker: Task<()>,
    _local_watcher: Task<()>,
}

impl EventEmitter<AppEvent> for AppState {}

impl AppState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut accounts = BTreeMap::new();
        let netease: Arc<dyn MusicProvider> = Arc::new(NetEaseProvider::new());
        let qqmusic: Arc<dyn MusicProvider> = Arc::new(QqMusicProvider::new());
        let local = Arc::new(LocalProvider::new());
        let local_provider: Arc<dyn MusicProvider> = local.clone();
        accounts.insert(ProviderId::NetEase, Account::new(netease));
        accounts.insert(ProviderId::QqMusic, Account::new(qqmusic));
        accounts.insert(ProviderId::Local, Account::new(local_provider));
        for (id, account) in &accounts {
            if account.provider.capabilities().requires_login
                && let Some(session) = storage::load::<String>(&session_file(*id))
            {
                account.provider.import_session(&session);
            }
        }

        let mut settings: Settings = storage::load(SETTINGS_FILE).unwrap_or_default();
        if !accounts
            .get(&settings.primary)
            .is_some_and(|a| a.provider.capabilities().has(Capability::Home))
        {
            settings.primary = ProviderId::NetEase;
        }
        let search_provider = settings.primary;
        let local_folders = local.folders();
        let local_playlists = local.custom_playlists();
        crate::ui::widgets::set_scale(settings.ui_scale * UI_BASE);
        crate::theme::reapply(cx);
        let engine: Arc<dyn PlaybackBackend> = Arc::new(Player::new());
        engine.set_volume(settings.volume);
        let mut queue = PlayQueue::default();
        queue.set_mode(settings.mode);

        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });

        let local_for_watch = local.clone();
        let local_watcher = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(800))
                    .await;
                if local_for_watch.take_watch_dirty()
                    && this
                        .update(cx, |this, cx| {
                            if !this.local_scanning {
                                log::info!("local folder change detected, rescanning");
                                this.rescan_local(cx);
                            }
                        })
                        .is_err()
                {
                    break;
                }
            }
        });

        let mut this = Self {
            accounts,
            local,
            backends: vec![engine],
            active_backend: BackendKind::Engine,
            current_stream: None,
            stream_refreshed: false,
            home: Load::Idle,
            pages: HashMap::new(),
            searches: HashMap::new(),
            search_kind: SearchKind::Tracks,
            search_provider,
            local_folders,
            local_track_count: 0,
            local_playlists,
            local_scanning: false,
            local_enriching: false,
            route: Route::Home,
            back_stack: Vec::new(),
            queue,
            status: Status::default(),
            lyrics: Load::Idle,
            settings,
            stream_quality: None,
            track_qualities: None,
            like_count: None,
            comments: Load::Idle,
            comments_loading_more: false,
            now_tab: NowTab::Lyrics,
            comment_view: CommentView::Hot,
            recent: storage::load(RECENT_FILE).unwrap_or_default(),
            artist_tab: ArtistTab::Songs,
            artist_albums: HashMap::new(),
            show_lyrics: false,
            show_queue: false,
            play_token: 0,
            loaded_generation: None,
            failures: 0,
            autoplay_route: None,
            _ticker: ticker,
            _local_watcher: local_watcher,
        };
        this.bootstrap(cx);
        this.apply_dev_start(cx);
        this
    }

    /// Developer shortcut to land directly on a page after a rebuild:
    /// `MONO_DEV_ROUTE=playlist:<id> | daily | search:<keyword> | settings`,
    /// `MONO_DEV_PLAY=1` starts playing it, `MONO_DEV_LYRICS=1` opens lyrics.
    fn apply_dev_start(&mut self, cx: &mut Context<Self>) {
        let Ok(spec) = std::env::var("MONO_DEV_ROUTE") else {
            return;
        };
        let primary = self.settings.primary;
        let route = match spec.split_once(':') {
            Some(("playlist", id)) => Route::Playlist(primary, id.to_string()),
            Some(("search", rest)) => {
                // `search:<keyword>[:tracks|playlists|albums|artists]`
                let (kw, kind) = match rest.rsplit_once(':') {
                    Some((kw, "playlists")) => (kw, SearchKind::Playlists),
                    Some((kw, "albums")) => (kw, SearchKind::Albums),
                    Some((kw, "artists")) => (kw, SearchKind::Artists),
                    Some((kw, "tracks")) => (kw, SearchKind::Tracks),
                    _ => (rest, SearchKind::Tracks),
                };
                let route = Route::Search(kw.to_string());
                self.navigate(route.clone(), cx);
                self.set_search_kind(kind, cx);
                if std::env::var("MONO_DEV_PLAY").is_ok_and(|v| v == "1") {
                    self.play_route_when_ready(route, cx);
                }
                return;
            }
            _ if spec == "daily" => Route::Daily(primary),
            _ if spec == "settings" => Route::Settings,
            _ => return,
        };
        self.navigate(route.clone(), cx);
        if std::env::var("MONO_DEV_PLAY").is_ok_and(|v| v == "1") {
            self.play_route_when_ready(route, cx);
        }
        self.show_lyrics = std::env::var("MONO_DEV_LYRICS").is_ok_and(|v| v == "1");
    }

    /// Run `fut` on the I/O runtime and apply its result on the UI thread.
    fn io<T, F>(
        &self,
        cx: &mut Context<Self>,
        fut: F,
        done: impl FnOnce(&mut Self, Result<T>, &mut Context<Self>) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let handle = runtime::handle().spawn(fut);
        cx.spawn(async move |this, cx| {
            let res = handle.await.unwrap_or_else(|e| Err(anyhow!(e)));
            if let Err(e) = &res {
                log::warn!("{e:#}");
            }
            let _ = this.update(cx, |this, cx| {
                done(this, res, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn bootstrap(&mut self, cx: &mut Context<Self>) {
        let restoring: Vec<ProviderId> = self
            .accounts
            .iter()
            .filter(|(_, a)| a.provider.capabilities().requires_login && a.provider.is_logged_in())
            .map(|(id, _)| *id)
            .collect();
        for id in restoring {
            self.restore_account(id, cx);
        }
        // Initialize local account immediately (no login required).
        if let Some(a) = self.accounts.get_mut(&ProviderId::Local) {
            a.user = Some(UserProfile {
                id: "local".into(),
                nickname: "本地音乐".into(),
                avatar_url: None,
            });
        }
        self.sync_local_account(cx);
        if !self.local_folders.is_empty() {
            self.rescan_local(cx);
        }
        self.load_home(cx);
    }

    // --------------------------------------------------------------- accounts

    /// Providers that have an implementation, in display order.
    pub fn available_providers(&self) -> Vec<ProviderId> {
        self.accounts.keys().copied().collect()
    }

    pub fn provider_caps(&self, id: ProviderId) -> ProviderCapabilities {
        self.accounts
            .get(&id)
            .map(|a| a.provider.capabilities())
            .unwrap_or_default()
    }

    pub fn account(&self, id: ProviderId) -> Option<&Account> {
        self.accounts.get(&id)
    }

    pub fn provider(&self, id: ProviderId) -> Option<Arc<dyn MusicProvider>> {
        self.accounts.get(&id).map(|a| a.provider.clone())
    }

    /// Logged-in online accounts, in display order (Local has its own sidebar group).
    pub fn signed_in(&self) -> Vec<(ProviderId, &Account)> {
        self.accounts
            .iter()
            .filter(|(_, a)| a.provider.capabilities().requires_login && a.user.is_some())
            .map(|(id, a)| (*id, a))
            .collect()
    }

    pub fn primary(&self) -> ProviderId {
        self.settings.primary
    }

    /// Whether a sidebar category / platform node is expanded.
    pub fn sidebar_node_open(&self, key: &str, default: bool) -> bool {
        default != self.settings.sidebar_toggled.contains(key)
    }

    pub fn toggle_sidebar_node(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.settings.sidebar_toggled.remove(key) {
            self.settings.sidebar_toggled.insert(key.to_string());
        }
        self.save_settings();
        cx.notify();
    }

    pub fn primary_user(&self) -> Option<&UserProfile> {
        self.account(self.primary()).and_then(|a| a.user.as_ref())
    }

    fn restore_account(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        account.restoring = true;
        let p = account.provider.clone();
        self.io(
            cx,
            async move { p.current_user().await },
            move |this, res, cx| {
                if let Some(a) = this.accounts.get_mut(&id) {
                    a.restoring = false;
                }
                match res {
                    Ok(Some(user)) => this.on_user(id, user, cx),
                    Ok(None) => {}
                    Err(e) => cx.emit(AppEvent::Error(format!(
                        "{} 登录状态校验失败: {e}",
                        id.name()
                    ))),
                }
            },
        );
    }

    /// Called by the login dialog once the QR code was confirmed.
    pub fn on_login_confirmed(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        self.persist_session(id);
        let Some(p) = self.provider(id) else { return };
        self.io(
            cx,
            async move { p.current_user().await },
            move |this, res, cx| match res {
                Ok(Some(user)) => {
                    cx.emit(AppEvent::Notify(format!(
                        "{} 已登录：{}",
                        id.name(),
                        user.nickname
                    )));
                    this.on_user(id, user, cx);
                }
                Ok(None) => cx.emit(AppEvent::Error("登录失败：未获取到账号信息".into())),
                Err(e) => cx.emit(AppEvent::Error(format!("登录失败: {e}"))),
            },
        );
    }

    fn on_user(&mut self, id: ProviderId, user: UserProfile, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        let uid = user.id.clone();
        account.user = Some(user);
        let p = account.provider.clone();
        self.persist_session(id);
        self.pages.clear();
        if id == self.primary() {
            self.load_home(cx);
        }

        let p2 = p.clone();
        let user_id = uid.clone();
        self.io(
            cx,
            async move { p2.user_playlists(&user_id).await },
            move |this, res, cx| match res {
                Ok(list) => {
                    if let Some(a) = this.accounts.get_mut(&id) {
                        a.playlists = list;
                    }
                }
                Err(e) => cx.emit(AppEvent::Error(format!("歌单加载失败: {e}"))),
            },
        );
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.liked_track_ids(&uid).await },
            move |this, res, _| {
                if let (Ok(ids), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    a.liked = ids.into_iter().collect();
                }
            },
        );
        self.reload_collections(id, p, cx);
        cx.notify();
    }

    fn reload_collections(
        &mut self,
        id: ProviderId,
        p: Arc<dyn MusicProvider>,
        cx: &mut Context<Self>,
    ) {
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.saved_albums().await },
            move |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    a.saved_albums = list;
                }
            },
        );
        self.io(
            cx,
            async move { p.followed_artists().await },
            move |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    a.followed_artists = list;
                }
            },
        );
    }

    fn reload_playlists(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get(&id) else {
            return;
        };
        let (Some(p), Some(uid)) = (
            Some(account.provider.clone()),
            account.user.as_ref().map(|u| u.id.clone()),
        ) else {
            return;
        };
        self.io(
            cx,
            async move { p.user_playlists(&uid).await },
            move |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    a.playlists = list;
                }
            },
        );
    }

    // ------------------------------------------------------------ collecting

    /// Collect / un-collect the playlist, album or artist a page shows.
    /// Optimistic: the button flips immediately and rolls back on failure.
    pub fn toggle_collect(&mut self, route: &Route, page: &TrackPage, cx: &mut Context<Self>) {
        let (pid, id) = match route {
            Route::Playlist(p, id) | Route::Album(p, id) | Route::Artist(p, id) => (*p, id.clone()),
            _ => return,
        };
        let Some(account) = self.accounts.get_mut(&pid).filter(|a| a.user.is_some()) else {
            cx.emit(AppEvent::Error(format!("请先登录{}", pid.name())));
            return;
        };
        let p = account.provider.clone();
        let route_kind = route.clone();
        let (on, verb_on, verb_off) = match route {
            Route::Playlist(..) => {
                let on = !account.has_playlist(&id);
                if on {
                    account.playlists.push(PlaylistSummary {
                        id: id.clone(),
                        name: page.title.clone(),
                        cover_url: page.cover_url.clone(),
                        play_count: 0,
                        track_count: page.tracks.len() as u64,
                        creator: None,
                        is_liked: false,
                    });
                } else {
                    account.playlists.retain(|x| x.id != id);
                }
                (on, "已收藏歌单", "已取消收藏")
            }
            Route::Album(..) => {
                let on = !account.has_album(&id);
                if on {
                    account.saved_albums.insert(
                        0,
                        AlbumSummary {
                            id: id.clone(),
                            name: page.title.clone(),
                            cover_url: page.cover_url.clone(),
                            artist_name: page
                                .tracks
                                .first()
                                .map(|t| t.artist_names())
                                .unwrap_or_default(),
                            track_count: page.tracks.len() as u64,
                        },
                    );
                } else {
                    account.saved_albums.retain(|x| x.id != id);
                }
                (on, "已收藏专辑", "已取消收藏")
            }
            _ => {
                let on = !account.follows(&id);
                if on {
                    account.followed_artists.insert(
                        0,
                        ArtistSummary {
                            id: id.clone(),
                            name: page.title.clone(),
                            avatar_url: page.cover_url.clone(),
                            album_count: 0,
                            description: None,
                        },
                    );
                } else {
                    account.followed_artists.retain(|x| x.id != id);
                }
                (on, "已关注", "已取消关注")
            }
        };
        cx.notify();

        let call_id = id.clone();
        self.io(
            cx,
            async move {
                match route_kind {
                    Route::Playlist(..) => p.set_playlist_subscribed(&call_id, on).await,
                    Route::Album(..) => p.set_album_saved(&call_id, on).await,
                    _ => p.set_artist_followed(&call_id, on).await,
                }
            },
            {
                let route = route.clone();
                move |this, res, cx| match res {
                    Ok(()) => {
                        cx.emit(AppEvent::Notify(
                            (if on { verb_on } else { verb_off }).into(),
                        ));
                        // Refresh from the server so counts / covers are exact.
                        match route {
                            Route::Playlist(..) => this.reload_playlists(pid, cx),
                            _ => {
                                if let Some(p) = this.provider(pid) {
                                    this.reload_collections(pid, p, cx);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        cx.emit(AppEvent::Error(format!("操作失败: {e}")));
                        match route {
                            Route::Playlist(..) => this.reload_playlists(pid, cx),
                            _ => {
                                if let Some(p) = this.provider(pid) {
                                    this.reload_collections(pid, p, cx);
                                }
                            }
                        }
                    }
                }
            },
        );
    }

    pub fn logout(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        account.provider.logout();
        account.user = None;
        account.playlists.clear();
        account.liked.clear();
        account.saved_albums.clear();
        account.followed_artists.clear();
        storage::remove(&session_file(id));
        self.pages.clear();
        // Leave pages that belong to the signed-out account.
        let stale = |r: &Route| matches!(r, Route::Daily(p) | Route::Playlist(p, _) | Route::SavedAlbums(p) | Route::FollowedArtists(p) if *p == id);
        self.searches.clear();
        self.back_stack.retain(|r| !stale(r));
        if stale(&self.route) {
            self.route = Route::Home;
            cx.emit(AppEvent::Navigated);
        }
        if id == self.primary() {
            self.load_home(cx);
        }
        cx.emit(AppEvent::Notify(format!("已退出 {}", id.name())));
        cx.notify();
    }

    fn persist_session(&self, id: ProviderId) {
        if let Some(s) = self
            .accounts
            .get(&id)
            .and_then(|a| a.provider.export_session())
        {
            let _ = storage::save(&session_file(id), &s);
        }
    }

    fn save_settings(&self) {
        let _ = storage::save(SETTINGS_FILE, &self.settings);
    }

    // ------------------------------------------------------------- navigation

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        self.show_lyrics = false;
        if route == self.route {
            cx.notify();
            return;
        }
        if matches!(route, Route::Search(_)) {
            self.search_kind = SearchKind::Tracks;
        }
        if matches!(route, Route::Artist(..)) {
            self.artist_tab = ArtistTab::Songs;
        }
        let prev = std::mem::replace(&mut self.route, route.clone());
        self.back_stack.push(prev);
        if self.back_stack.len() > 50 {
            self.back_stack.remove(0);
        }
        self.ensure_loaded(&route, false, cx);
        self.prefetch_artist_albums(cx);
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    pub fn can_go_back(&self) -> bool {
        !self.back_stack.is_empty()
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.back_stack.pop() {
            self.route = r.clone();
            self.show_lyrics = false;
            self.ensure_loaded(&r, false, cx);
            cx.emit(AppEvent::Navigated);
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let route = self.route.clone();
        match route {
            Route::Home => self.load_home(cx),
            r => self.ensure_loaded(&r, true, cx),
        }
    }

    pub fn page(&self, route: &Route) -> Load<TrackPage> {
        if route == &Route::Recent {
            return Load::Ready(TrackPage {
                title: "最近播放".into(),
                subtitle: format!("本机记录 · {} 首", self.recent.len()),
                cover_url: self.recent.first().and_then(|t| t.album.cover_url.clone()),
                is_liked_list: false,
                round_cover: false,
                tracks: Arc::new(self.recent.clone()),
            });
        }
        self.pages.get(route).cloned().unwrap_or(Load::Idle)
    }

    pub fn clear_recent(&mut self, cx: &mut Context<Self>) {
        self.recent.clear();
        storage::remove(RECENT_FILE);
        cx.notify();
    }

    fn record_recent(&mut self, track: &Track) {
        self.recent.retain(|t| t.key != track.key);
        self.recent.insert(0, track.clone());
        self.recent.truncate(RECENT_MAX);
        let _ = storage::save(RECENT_FILE, &self.recent);
    }

    // ----------------------------------------------------------- artist tabs

    pub fn artist_albums(&self, pid: ProviderId, id: &str) -> Load<Vec<AlbumSummary>> {
        self.artist_albums
            .get(&(pid, id.to_string()))
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn set_artist_tab(&mut self, tab: ArtistTab, cx: &mut Context<Self>) {
        self.artist_tab = tab;
        self.prefetch_artist_albums(cx);
        cx.notify();
    }

    /// Load the current artist's albums (also used to show the tab count).
    fn prefetch_artist_albums(&mut self, cx: &mut Context<Self>) {
        if let Route::Artist(pid, id) = self.route.clone() {
            let key = (pid, id.clone());
            if !matches!(
                self.artist_albums.get(&key),
                Some(Load::Ready(_) | Load::Loading)
            ) && let Some(p) = self.provider(pid)
            {
                self.artist_albums.insert(key.clone(), Load::Loading);
                self.io(
                    cx,
                    async move { p.artist_albums(&id).await },
                    move |this, res, _| {
                        this.artist_albums.insert(
                            key,
                            match res {
                                Ok(list) => Load::Ready(list),
                                Err(e) => Load::Failed(e.to_string()),
                            },
                        );
                    },
                );
            }
        }
    }

    // -------------------------------------------------------------- comments

    /// Comments live on the now-playing page: open it on the 评论 tab, or
    /// close it when that is already what is showing.
    pub fn toggle_comments(&mut self, cx: &mut Context<Self>) {
        if self.current_track().is_none() {
            return;
        }
        if self.show_lyrics && self.now_tab == NowTab::Comments {
            self.show_lyrics = false;
        } else {
            self.show_lyrics = true;
            self.now_tab = NowTab::Comments;
            self.show_queue = false;
        }
        cx.notify();
    }

    pub fn set_now_tab(&mut self, tab: NowTab, cx: &mut Context<Self>) {
        self.now_tab = tab;
        cx.notify();
    }

    pub fn set_comment_view(&mut self, view: CommentView, cx: &mut Context<Self>) {
        self.comment_view = view;
        cx.notify();
    }

    pub fn toggle_queue(&mut self, cx: &mut Context<Self>) {
        self.show_queue = !self.show_queue;
        cx.notify();
    }

    /// Esc: close the top-most overlay (queue drawer, then now-playing page).
    pub fn close_overlay(&mut self, cx: &mut Context<Self>) {
        if self.show_queue {
            self.show_queue = false;
        } else if self.show_lyrics {
            self.show_lyrics = false;
        }
        cx.notify();
    }

    fn load_track_social(&mut self, token: u64, track: &Track, cx: &mut Context<Self>) {
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        self.like_count = None;
        let caps = p.capabilities();
        if caps.has(Capability::LikeCount) {
            let id = track.id().to_string();
            let p2 = p.clone();
            self.io(
                cx,
                async move { p2.track_like_count(&id).await },
                move |this, res, _| {
                    if this.play_token == token {
                        this.like_count = res.ok().map(|(_, desc)| desc);
                    }
                },
            );
        }
        if !caps.has(Capability::Comments) {
            self.comments = Load::Idle;
            if self.now_tab == NowTab::Comments {
                self.now_tab = NowTab::Lyrics;
            }
            return;
        }
        self.comments = Load::Loading;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.comments(&id, 0, 30).await },
            move |this, res, _| {
                if this.play_token == token {
                    this.comments = match res {
                        Ok(page) => Load::Ready(page),
                        Err(e) => Load::Failed(e.to_string()),
                    };
                }
            },
        );
    }

    pub fn load_more_comments(&mut self, cx: &mut Context<Self>) {
        let (Some(track), Load::Ready(page)) = (self.current_track().cloned(), &self.comments)
        else {
            return;
        };
        if self.comments_loading_more || !page.has_more {
            return;
        }
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        self.comments_loading_more = true;
        let offset = page.comments.len() as u32;
        let token = self.play_token;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.comments(&id, offset, 30).await },
            move |this, res, cx| {
                this.comments_loading_more = false;
                if this.play_token != token {
                    return;
                }
                match (res, &mut this.comments) {
                    (Ok(more), Load::Ready(page)) => {
                        page.comments.extend(more.comments);
                        page.has_more = more.has_more;
                    }
                    (Err(e), _) => cx.emit(AppEvent::Error(format!("评论加载失败: {e}"))),
                    _ => {}
                }
            },
        );
    }

    pub fn toggle_comment_like(&mut self, comment_id: &str, cx: &mut Context<Self>) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };
        if !self
            .provider_caps(track.key.provider)
            .has(Capability::CommentWrite)
        {
            return;
        }
        if self
            .account(track.key.provider)
            .is_none_or(|a| a.user.is_none())
        {
            cx.emit(AppEvent::Error("请先登录".into()));
            return;
        }
        let Load::Ready(page) = &mut self.comments else {
            return;
        };
        let mut liked = None;
        for c in page.hot.iter_mut().chain(page.comments.iter_mut()) {
            if c.id == comment_id {
                c.liked = !c.liked;
                c.liked_count = if c.liked {
                    c.liked_count + 1
                } else {
                    c.liked_count.saturating_sub(1)
                };
                liked = Some(c.liked);
            }
        }
        let Some(liked) = liked else { return };
        cx.notify();
        let Some(p) = self.provider(track.key.provider) else {
            return;
        };
        let (tid, cid) = (track.id().to_string(), comment_id.to_string());
        let rollback = cid.clone();
        self.io(
            cx,
            async move { p.set_comment_liked(&tid, &cid, liked).await },
            move |this, res, cx| {
                if let Err(e) = res {
                    if let Load::Ready(page) = &mut this.comments {
                        for c in page.hot.iter_mut().chain(page.comments.iter_mut()) {
                            if c.id == rollback {
                                c.liked = !liked;
                                c.liked_count = if liked {
                                    c.liked_count.saturating_sub(1)
                                } else {
                                    c.liked_count + 1
                                };
                            }
                        }
                    }
                    cx.emit(AppEvent::Error(format!("点赞失败: {e}")));
                }
            },
        );
    }

    /// Returns false when nothing was sent (empty text / signed out).
    pub fn post_comment(&mut self, content: String, cx: &mut Context<Self>) -> bool {
        let content = content.trim().to_string();
        let Some(track) = self.current_track().cloned() else {
            return false;
        };
        if !self
            .provider_caps(track.key.provider)
            .has(Capability::CommentWrite)
        {
            return false;
        }
        if content.is_empty() {
            return false;
        }
        if self
            .account(track.key.provider)
            .is_none_or(|a| a.user.is_none())
        {
            cx.emit(AppEvent::Error("请先登录".into()));
            return false;
        }
        let Some(p) = self.provider(track.key.provider) else {
            return false;
        };
        let token = self.play_token;
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.post_comment(&id, &content).await },
            move |this, res, cx| match res {
                Ok(comment) => {
                    if this.play_token == token
                        && let Load::Ready(page) = &mut this.comments
                    {
                        page.comments.insert(0, comment);
                        page.total += 1;
                    }
                    cx.emit(AppEvent::Notify("评论已发布".into()));
                }
                Err(e) => cx.emit(AppEvent::Error(format!("评论发布失败: {e}"))),
            },
        );
        true
    }

    fn load_home(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.provider(self.primary()) else {
            return;
        };
        if !matches!(self.home, Load::Ready(_)) {
            self.home = Load::Loading;
        }
        self.io(cx, async move { p.home().await }, |this, res, _| {
            this.home = match res {
                Ok(s) => Load::Ready(s),
                Err(e) => Load::Failed(e.to_string()),
            };
        });
    }

    fn ensure_loaded(&mut self, route: &Route, force: bool, cx: &mut Context<Self>) {
        match route {
            Route::Home => {
                if force || matches!(self.home, Load::Idle | Load::Failed(_)) {
                    self.load_home(cx);
                }
                return;
            }
            Route::Settings | Route::SavedAlbums(_) | Route::FollowedArtists(_) | Route::Recent => {
                return;
            }
            _ => {}
        }
        if !force && matches!(self.pages.get(route), Some(Load::Ready(_) | Load::Loading)) {
            return;
        }
        let provider_id = match route {
            Route::Daily(p) | Route::Playlist(p, _) | Route::Album(p, _) | Route::Artist(p, _) => {
                *p
            }
            _ => self.primary(),
        };
        let Some(p) = self.provider(provider_id) else {
            self.pages.insert(
                route.clone(),
                Load::Failed(format!("{} 暂未支持", provider_id.name())),
            );
            return;
        };
        self.pages.insert(route.clone(), Load::Loading);
        let key = route.clone();
        let done = move |this: &mut Self, res: Result<TrackPage>, cx: &mut Context<Self>| {
            let autoplay = res.is_ok() && this.autoplay_route.as_ref() == Some(&key);
            if this.autoplay_route.as_ref() == Some(&key) {
                this.autoplay_route = None;
            }
            match res {
                Ok(page) => {
                    let tracks = page.tracks.clone();
                    this.pages.insert(key, Load::Ready(page));
                    if autoplay {
                        this.play_list(&tracks, 0, cx);
                    }
                }
                Err(e) => {
                    this.pages.insert(key, Load::Failed(e.to_string()));
                }
            }
        };
        match route.clone() {
            Route::Home
            | Route::Settings
            | Route::SavedAlbums(_)
            | Route::FollowedArtists(_)
            | Route::Recent => {}
            Route::Daily(_) => self.io(
                cx,
                async move {
                    let tracks = p.daily_tracks().await?;
                    Ok(TrackPage {
                        title: "每日推荐".into(),
                        subtitle: format!("根据你的音乐口味生成 · {} 首", tracks.len()),
                        cover_url: tracks.first().and_then(|t| t.album.cover_url.clone()),
                        is_liked_list: false,
                        round_cover: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Playlist(_, id) => self.io(
                cx,
                async move {
                    let pl = p.playlist(&id).await?;
                    let creator = pl.summary.creator.as_ref().map(|c| c.nickname.clone());
                    let mut subtitle = format!("{} 首", pl.tracks.len());
                    if let Some(c) = creator {
                        subtitle = format!("{c} · {subtitle}");
                    }
                    if pl.summary.play_count > 0 {
                        subtitle.push_str(&format!(
                            " · 播放 {}",
                            mono_core::format_count(pl.summary.play_count)
                        ));
                    }
                    Ok(TrackPage {
                        title: pl.summary.name,
                        subtitle,
                        cover_url: pl.summary.cover_url,
                        is_liked_list: pl.summary.is_liked,
                        round_cover: false,
                        tracks: Arc::new(pl.tracks),
                    })
                },
                done,
            ),
            Route::Search(keyword) => {
                // Search results live in `searches`, keyed by tab.
                self.pages.remove(route);
                let kind = self.search_kind;
                self.load_search(keyword, kind, force, cx);
            }
            Route::Album(_, id) => self.io(
                cx,
                async move {
                    let (album, tracks) = p.album(&id).await?;
                    Ok(TrackPage {
                        title: album.name,
                        subtitle: format!("专辑 · {} · {} 首", album.artist_name, tracks.len()),
                        cover_url: album.cover_url,
                        is_liked_list: false,
                        round_cover: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Artist(_, id) => self.io(
                cx,
                async move {
                    let (artist, tracks) = p.artist(&id).await?;
                    Ok(TrackPage {
                        title: artist.name,
                        subtitle: format!(
                            "歌手 · 热门 {} 首 · {} 张专辑",
                            tracks.len(),
                            artist.album_count
                        ),
                        cover_url: artist.avatar_url,
                        is_liked_list: false,
                        round_cover: true,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
        }
    }

    // ----------------------------------------------------------------- search

    pub fn search_result(&self, keyword: &str, kind: SearchKind) -> Load<SearchPage> {
        self.searches
            .get(&(self.search_provider, keyword.to_string(), kind))
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn set_search_kind(&mut self, kind: SearchKind, cx: &mut Context<Self>) {
        self.search_kind = kind;
        if let Route::Search(keyword) = self.route.clone() {
            self.load_search(keyword, kind, false, cx);
        }
        cx.notify();
    }

    pub fn set_search_provider(&mut self, pid: ProviderId, cx: &mut Context<Self>) {
        if !self.accounts.contains_key(&pid) || self.search_provider == pid {
            return;
        }
        self.search_provider = pid;
        let kind = self.search_kind;
        if let Route::Search(keyword) = self.route.clone() {
            self.load_search(keyword, kind, false, cx);
        }
        cx.notify();
    }

    fn load_search(
        &mut self,
        keyword: String,
        kind: SearchKind,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let pid = self.search_provider;
        let key = (pid, keyword.clone(), kind);
        if !force
            && matches!(
                self.searches.get(&key),
                Some(Load::Ready(_) | Load::Loading)
            )
        {
            return;
        }
        let Some(p) = self.provider(pid) else {
            return;
        };
        self.searches.insert(key.clone(), Load::Loading);
        let limit = if kind == SearchKind::Tracks { 100 } else { 60 };
        self.io(
            cx,
            async move { p.search(&keyword, kind, 0, limit).await },
            move |this, res, cx| {
                let autoplay = kind == SearchKind::Tracks
                    && this.autoplay_route == Some(Route::Search(key.1.clone()));
                if let (
                    true,
                    Ok(SearchPage {
                        results: SearchResults::Tracks(tracks),
                        ..
                    }),
                ) = (autoplay, &res)
                {
                    this.autoplay_route = None;
                    let tracks = tracks.clone();
                    this.play_list(&tracks, 0, cx);
                }
                this.searches.insert(
                    key,
                    match res {
                        Ok(page) => Load::Ready(page),
                        Err(e) => Load::Failed(e.to_string()),
                    },
                );
            },
        );
    }

    // --------------------------------------------------------------- settings

    /// Choose which platform drives the home page (and default search).
    pub fn set_primary(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        if !self.accounts.contains_key(&id)
            || !self.provider_caps(id).has(Capability::Home)
            || self.settings.primary == id
        {
            return;
        }
        self.settings.primary = id;
        self.search_provider = id;
        self.save_settings();
        self.home = Load::Idle;
        self.load_home(cx);
        cx.emit(AppEvent::Notify(format!("首页来源改用 {}", id.name())));
        cx.notify();
    }

    pub fn set_ui_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        self.settings.ui_scale = scale.clamp(0.8, 1.6);
        crate::ui::widgets::set_scale(self.settings.ui_scale * UI_BASE);
        crate::theme::reapply(cx);
        self.save_settings();
        cx.notify();
    }

    /// Change quality and re-load the current song at the same position.
    pub fn set_quality(&mut self, q: Quality, cx: &mut Context<Self>) {
        if self.settings.quality == q {
            return;
        }
        self.settings.quality = q;
        self.save_settings();
        let resume = !matches!(
            self.status.state,
            PlaybackState::Idle | PlaybackState::Error(_)
        );
        if resume && self.queue.current().is_some() {
            let at = self.status.position;
            let autoplay = self.is_playing();
            self.load_current(at, autoplay, LoadKind::QualitySwitch, cx);
        } else {
            cx.emit(AppEvent::Notify(format!("音质：{}", q.label())));
        }
        cx.notify();
    }

    // --------------------------------------------------------------- playback

    pub fn current_track(&self) -> Option<&Track> {
        self.queue.current()
    }

    pub fn is_playing(&self) -> bool {
        matches!(
            self.status.state,
            PlaybackState::Playing | PlaybackState::Loading
        )
    }

    /// Play a route's tracks now, or as soon as they finish loading.
    pub fn play_route_when_ready(&mut self, route: Route, cx: &mut Context<Self>) {
        if let Route::Search(keyword) = &route {
            if let Load::Ready(SearchPage {
                results: SearchResults::Tracks(tracks),
                ..
            }) = self.search_result(keyword, SearchKind::Tracks)
            {
                self.play_list(&tracks, 0, cx);
            } else {
                self.autoplay_route = Some(route.clone());
            }
            return;
        }
        if let Some(Load::Ready(page)) = self.pages.get(&route).cloned() {
            self.play_list(&page.tracks, 0, cx);
        } else {
            self.autoplay_route = Some(route.clone());
            self.ensure_loaded(&route, false, cx);
        }
    }

    pub fn play_list(&mut self, tracks: &[Track], start: usize, cx: &mut Context<Self>) {
        if tracks.is_empty() {
            return;
        }
        // Clicking the track that is already playing just resumes it.
        // (The queue keeps only the clicked track's platform, so compare that.)
        if let Some(cur) = self.current_track()
            && tracks.get(start).is_some_and(|t| t.key == cur.key)
            && self.queue.len()
                == tracks
                    .iter()
                    .filter(|t| t.key.provider == cur.key.provider)
                    .count()
        {
            if !self.is_playing() {
                self.toggle_play(cx);
            }
            return;
        }
        self.queue
            .replace(tracks.to_vec(), start.min(tracks.len() - 1));
        self.failures = 0;
        self.start_current(cx);
    }

    pub fn play_shuffled(&mut self, tracks: &[Track], cx: &mut Context<Self>) {
        if tracks.is_empty() {
            return;
        }
        self.set_mode(PlayMode::Shuffle, cx);
        let start = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0))
            % tracks.len();
        self.queue.replace(tracks.to_vec(), start);
        self.failures = 0;
        self.start_current(cx);
    }

    pub fn play_queue_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.queue.jump_to(index).is_some() {
            self.failures = 0;
            self.start_current(cx);
        }
    }

    pub fn remove_from_queue(&mut self, index: usize, cx: &mut Context<Self>) {
        let was_current = self.queue.current_index() == Some(index);
        self.queue.remove(index);
        if was_current {
            if self.queue.current().is_some() {
                self.start_current(cx);
            } else {
                self.stop_playback();
            }
        }
        cx.notify();
    }

    pub fn clear_queue(&mut self, cx: &mut Context<Self>) {
        self.queue.clear();
        self.stop_playback();
        cx.notify();
    }

    /// The engine playing the current track.
    fn backend(&self) -> &dyn PlaybackBackend {
        self.backends
            .iter()
            .find(|b| b.kind() == self.active_backend)
            .unwrap_or(&self.backends[0])
            .as_ref()
    }

    fn backend_for(&self, kind: BackendKind) -> Option<Arc<dyn PlaybackBackend>> {
        self.backends.iter().find(|b| b.kind() == kind).cloned()
    }

    fn stop_playback(&mut self) {
        self.backend().stop();
        self.current_stream = None;
        self.play_token += 1;
        self.loaded_generation = None;
        self.status = Status::default();
        self.lyrics = Load::Idle;
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        if self.queue.advance(false).is_some() {
            self.start_current(cx);
        }
    }

    pub fn previous(&mut self, cx: &mut Context<Self>) {
        // Like most players: restart the song if we are a few seconds in.
        if self.status.position > Duration::from_secs(5) {
            self.seek(Duration::ZERO, cx);
            return;
        }
        if self.queue.back().is_some() {
            self.start_current(cx);
        }
    }

    pub fn play(&mut self, cx: &mut Context<Self>) {
        if !self.is_playing() {
            self.toggle_play(cx);
        }
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        if self.is_playing() {
            self.toggle_play(cx);
        }
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        match self.status.state {
            PlaybackState::Playing | PlaybackState::Loading => {
                self.backend().pause();
                self.status.state = PlaybackState::Paused;
            }
            PlaybackState::Paused => {
                // After a long pause the signed URL may be dead before the
                // download finished: fetch a fresh one and resume in place.
                if self.status.buffered < 0.999
                    && self
                        .current_stream
                        .as_ref()
                        .is_some_and(|st| st.expires_within(60_000))
                {
                    let at = self.status.position;
                    self.load_current(at, true, LoadKind::Refresh, cx);
                } else {
                    self.backend().play();
                    self.status.state = PlaybackState::Playing;
                }
            }
            PlaybackState::Idle | PlaybackState::Ended | PlaybackState::Error(_) => {
                if self.queue.current().is_some() {
                    self.start_current(cx);
                } else if let Some(Load::Ready(page)) = self.pages.get(&self.route).cloned() {
                    self.play_list(&page.tracks, 0, cx);
                }
            }
        }
        cx.notify();
    }

    pub fn seek(&mut self, to: Duration, cx: &mut Context<Self>) {
        self.backend().seek(to);
        self.status.position = to;
        cx.notify();
    }

    pub fn set_volume(&mut self, v: f32, cx: &mut Context<Self>) {
        self.settings.volume = v.clamp(0.0, 1.0);
        for b in &self.backends {
            b.set_volume(self.settings.volume);
        }
        self.save_settings();
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: PlayMode, cx: &mut Context<Self>) {
        self.settings.mode = mode;
        self.queue.set_mode(mode);
        self.save_settings();
        cx.notify();
    }

    pub fn cycle_mode(&mut self, cx: &mut Context<Self>) {
        let next = self.settings.mode.next();
        self.set_mode(next, cx);
        cx.emit(AppEvent::Notify(next.label().into()));
    }

    fn start_current(&mut self, cx: &mut Context<Self>) {
        self.load_current(Duration::ZERO, true, LoadKind::Fresh, cx);
    }

    /// Resolve and load the current track. `QualitySwitch` and `Refresh`
    /// keep lyrics / comments and continue from `start_at`.
    fn load_current(
        &mut self,
        start_at: Duration,
        autoplay: bool,
        kind: LoadKind,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        self.play_token += 1;
        let token = self.play_token;
        self.loaded_generation = None;
        // Optimistic: show the new track immediately.
        self.status = Status {
            state: PlaybackState::Loading,
            position: start_at,
            duration: Duration::from_millis(track.duration_ms),
            ..Default::default()
        };
        if kind == LoadKind::Fresh {
            self.stream_refreshed = false;
            self.lyrics = Load::Loading;
            self.stream_quality = None;
            self.track_qualities = None;
            self.record_recent(&track);
            self.comment_view = CommentView::Hot;
            self.load_track_social(token, &track, cx);
        }
        cx.notify();

        let Some(p) = self.provider(track.key.provider) else {
            self.status.state = PlaybackState::Error("音源不可用".into());
            cx.emit(AppEvent::Error(format!(
                "{} 暂未支持播放",
                track.key.provider.name()
            )));
            return;
        };
        let caps = p.capabilities();
        let id = track.id().to_string();
        let quality = self.settings.quality;
        let track_meta = track.clone();
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.stream(&id, quality).await },
            move |this, res, cx| {
                let track = track_meta;
                if this.play_token != token {
                    return;
                }
                let info = match res {
                    Ok(PlaybackRoute::Stream(info)) => info,
                    Ok(PlaybackRoute::Delegated(d)) => {
                        // Official-SDK playback isn't wired up yet.
                        let msg = format!("{} 播放暂未支持", d.backend.name());
                        this.status.state = PlaybackState::Error(msg.clone());
                        cx.emit(AppEvent::Error(format!(
                            "《{}》无法播放：{msg}",
                            track.name
                        )));
                        return;
                    }
                    Err(e) => {
                        this.status.state = PlaybackState::Error(e.to_string());
                        cx.emit(AppEvent::Error(format!("《{}》无法播放：{e}", track.name)));
                        this.failures += 1;
                        if kind == LoadKind::Fresh && this.failures < 3 && this.queue.len() > 1 {
                            this.next(cx);
                        }
                        return;
                    }
                };
                if info.trial && kind != LoadKind::Refresh {
                    cx.emit(AppEvent::Notify("该歌曲仅可试听片段".into()));
                }
                let wanted = this.settings.quality;
                this.stream_quality = info.quality;
                if kind == LoadKind::QualitySwitch {
                    match info.quality {
                        Some(got) if got != wanted => cx.emit(AppEvent::Notify(format!(
                            "这首歌暂无{}音质，已使用{}",
                            wanted.label(),
                            got.label()
                        ))),
                        _ => cx.emit(AppEvent::Notify(format!("已切换到{}音质", wanted.label()))),
                    }
                }
                let Some(backend) = this.backend_for(BackendKind::Engine) else {
                    return;
                };
                if this.active_backend != BackendKind::Engine {
                    this.backend().stop();
                    this.active_backend = BackendKind::Engine;
                }
                let generation = backend.load(LoadRequest {
                    url: info.url.clone(),
                    size: (info.size > 0).then_some(info.size),
                    format: Some(info.format.clone()),
                    duration: Duration::from_millis(track.duration_ms),
                    autoplay,
                    start_at,
                    headers: info.headers.clone(),
                    range_start: Duration::from_millis(info.range_start_ms.unwrap_or(0)),
                    range_end: info.range_end_ms.map(Duration::from_millis),
                });
                this.current_stream = Some(info);
                this.loaded_generation = Some(generation);
                this.failures = 0;
            },
        );

        if kind != LoadKind::Fresh {
            return;
        }
        if caps.has(Capability::Qualities) {
            let id = track.id().to_string();
            let p_q = p.clone();
            self.io(
                cx,
                async move { p_q.track_qualities(&id).await },
                move |this, res, _| {
                    if this.play_token == token {
                        this.track_qualities = res.ok();
                    }
                },
            );
        }
        if !caps.has(Capability::Lyrics) {
            self.lyrics = Load::Ready(Lyrics::default());
            return;
        }
        let id = track.id().to_string();
        self.io(
            cx,
            async move { p.lyrics(&id).await },
            move |this, res, _| {
                if this.play_token != token {
                    return;
                }
                this.lyrics = match res {
                    Ok(l) => Load::Ready(l),
                    Err(e) if is_unsupported(&e) => Load::Ready(Lyrics::default()),
                    Err(e) => Load::Failed(e.to_string()),
                };
            },
        );
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.loaded_generation else {
            return;
        };
        // Events first: they decide auto-advance and URL refresh.
        let mut ended = false;
        for event in self.backend().drain_events() {
            match event {
                PlaybackEvent::Ended(g) if g == generation => ended = true,
                PlaybackEvent::Failed {
                    generation: g,
                    error,
                    expired,
                } if g == generation => {
                    let stale = expired
                        || self
                            .current_stream
                            .as_ref()
                            .is_some_and(|st| st.expires_within(0));
                    if stale && !self.stream_refreshed {
                        // Signed URL expired: get a new one, keep the position.
                        log::info!("stream URL expired, refreshing: {error}");
                        self.stream_refreshed = true;
                        let at = self.status.position;
                        let autoplay = self.status.state != PlaybackState::Paused;
                        self.load_current(at, autoplay, LoadKind::Refresh, cx);
                        return;
                    }
                    self.status.state = PlaybackState::Error(error.clone());
                    self.loaded_generation = None;
                    cx.emit(AppEvent::Error(error));
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        if ended {
            if self.queue.advance(true).is_some() {
                self.start_current(cx);
            } else {
                self.status.state = PlaybackState::Ended;
            }
            cx.notify();
            return;
        }

        let s = self.backend().status();
        if s.generation != generation {
            return;
        }
        let changed = s.state != self.status.state
            || s.position.as_millis() / 100 != self.status.position.as_millis() / 100
            || (s.buffered - self.status.buffered).abs() > 0.01;
        if !changed {
            return;
        }
        // Keep the metadata duration if the decoder doesn't know it.
        let duration = self.status.duration;
        self.status = s;
        if self.status.duration.is_zero() {
            self.status.duration = duration;
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ likes

    pub fn is_liked(&self, track: &Track) -> bool {
        self.accounts
            .get(&track.key.provider)
            .is_some_and(|a| a.liked.contains(track.id()))
    }

    pub fn toggle_like(&mut self, track: &Track, cx: &mut Context<Self>) {
        let pid = track.key.provider;
        let requires_login = self.provider_caps(pid).requires_login;
        let Some(account) = self
            .accounts
            .get_mut(&pid)
            .filter(|a| !requires_login || a.user.is_some())
        else {
            cx.emit(AppEvent::Error(format!("请先登录{}", pid.name())));
            return;
        };
        let id = track.id().to_string();
        let like = !account.liked.contains(&id);
        // Optimistic update.
        if like {
            account.liked.insert(id.clone());
        } else {
            account.liked.remove(&id);
        }
        let p = account.provider.clone();
        // Keep the "liked songs" page in sync without a refetch.
        if let Some(liked) = account
            .liked_playlist()
            .map(|p| Route::Playlist(pid, p.id.clone()))
            && let Some(Load::Ready(page)) = self.pages.get_mut(&liked)
        {
            let mut tracks = (*page.tracks).clone();
            if like {
                tracks.insert(0, track.clone());
            } else {
                tracks.retain(|t| t.id() != id);
            }
            page.tracks = Arc::new(tracks);
        }
        cx.notify();

        let rollback_id = id.clone();
        self.io(
            cx,
            async move { p.set_liked(&id, like).await },
            move |this, res, cx| {
                if let Err(e) = res {
                    if let Some(a) = this.accounts.get_mut(&pid) {
                        if like {
                            a.liked.remove(&rollback_id);
                        } else {
                            a.liked.insert(rollback_id);
                        }
                    }
                    cx.emit(AppEvent::Error(format!("操作失败: {e}")));
                }
            },
        );
    }

    // ---------------------------------------------------------- local library

    pub fn add_local_folders(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) {
        if folders.is_empty() {
            return;
        }
        self.local_folders = self.local.add_folders(folders);
        cx.emit(AppEvent::Notify("已添加本地音乐文件夹，正在扫描…".into()));
        self.rescan_local(cx);
        cx.notify();
    }

    pub fn remove_local_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.local_folders = self.local.remove_folder(&folder);
        cx.emit(AppEvent::Notify("已移除文件夹，正在刷新本地曲库…".into()));
        self.rescan_local(cx);
        cx.notify();
    }

    pub fn rescan_local(&mut self, cx: &mut Context<Self>) {
        if self.local_scanning {
            return;
        }
        self.local_scanning = true;
        let local = self.local.clone();
        self.io(
            cx,
            async move {
                let count = tokio::task::spawn_blocking(move || local.rescan_blocking()).await?;
                Ok(count)
            },
            |this, res, cx| {
                this.local_scanning = false;
                match res {
                    Ok(count) => {
                        this.local_track_count = count;
                        this.invalidate_local_pages(cx);
                        this.sync_local_account(cx);
                        this.start_local_enrichment(cx);
                    }
                    Err(e) => cx.emit(AppEvent::Error(format!("本地扫描失败: {e}"))),
                }
            },
        );
        cx.notify();
    }

    fn invalidate_local_pages(&mut self, cx: &mut Context<Self>) {
        self.pages.retain(|r, _| {
            !matches!(
                r,
                Route::Playlist(ProviderId::Local, _)
                    | Route::Album(ProviderId::Local, _)
                    | Route::Artist(ProviderId::Local, _)
            )
        });
        self.searches
            .retain(|(pid, _, _), _| *pid != ProviderId::Local);
        self.artist_albums
            .retain(|(pid, _), _| *pid != ProviderId::Local);
        let cur = self.route.clone();
        if matches!(
            cur,
            Route::Playlist(ProviderId::Local, _)
                | Route::Album(ProviderId::Local, _)
                | Route::Artist(ProviderId::Local, _)
        ) {
            self.ensure_loaded(&cur, true, cx);
        }
    }

    fn sync_local_account(&mut self, cx: &mut Context<Self>) {
        self.local_playlists = self.local.custom_playlists();
        let Some(p) = self.provider(ProviderId::Local) else {
            return;
        };
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.user_playlists("local").await },
            |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&ProviderId::Local)) {
                    a.playlists = list;
                }
            },
        );
        let p3 = p.clone();
        self.io(
            cx,
            async move { p3.liked_track_ids("local").await },
            |this, res, _| {
                if let (Ok(ids), Some(a)) = (res, this.accounts.get_mut(&ProviderId::Local)) {
                    a.liked = ids.into_iter().collect();
                }
            },
        );
        self.reload_collections(ProviderId::Local, p, cx);
    }

    /// Background online enrichment for local tracks missing cover or lyrics.
    /// Results are cached in Mono's data directory; user music files are never modified.
    fn start_local_enrichment(&mut self, cx: &mut Context<Self>) {
        if self.local_enriching {
            return;
        }
        let missing = self.local.tracks_needing_enrichment();
        if missing.is_empty() {
            return;
        }
        // Order online providers: primary online provider first, then others.
        let mut online: Vec<Arc<dyn MusicProvider>> = Vec::new();
        if let Some(p) = self.provider(self.primary())
            && p.capabilities().requires_login
        {
            online.push(p);
        }
        for (&pid, acc) in &self.accounts {
            if pid != self.primary() && acc.provider.capabilities().requires_login {
                online.push(acc.provider.clone());
            }
        }
        if online.is_empty() {
            return;
        }

        self.local_enriching = true;
        let local = self.local.clone();
        self.io(
            cx,
            async move {
                let mut enriched_count = 0usize;
                for (track, need_cover, need_lyrics) in missing {
                    let artist = track.artist_names();
                    let query = if artist.is_empty() || artist == "未知歌手" {
                        track.name.clone()
                    } else {
                        format!("{} {}", track.name, artist)
                    };
                    let mut matched_cover: Option<String> = None;
                    let mut matched_lrc: Option<String> = None;
                    let mut matched_tr: Option<String> = None;

                    for provider in &online {
                        let Ok(page) = provider.search(&query, SearchKind::Tracks, 0, 5).await
                        else {
                            continue;
                        };
                        let SearchResults::Tracks(candidates) = page.results else {
                            continue;
                        };
                        let Some(best) = pick_best_online_match(&track, &candidates) else {
                            continue;
                        };
                        if need_cover && matched_cover.is_none() {
                            matched_cover = best.album.cover_url.clone();
                        }
                        if need_lyrics
                            && matched_lrc.is_none()
                            && let Ok(lyrics) = provider.lyrics(best.id()).await
                            && !lyrics.is_empty()
                        {
                            let (lrc, tr) = serialize_lyrics_lrc(&lyrics);
                            matched_lrc = Some(lrc);
                            matched_tr = tr;
                        }
                        if (!need_cover || matched_cover.is_some())
                            && (!need_lyrics || matched_lrc.is_some())
                        {
                            break;
                        }
                    }

                    if matched_cover.is_some() || matched_lrc.is_some() {
                        enriched_count += 1;
                    }
                    local.save_enrichment(track.id(), matched_cover, matched_lrc, matched_tr);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Ok(enriched_count)
            },
            |this, res, cx| {
                this.local_enriching = false;
                if let Ok(n) = res
                    && n > 0
                {
                    this.invalidate_local_pages(cx);
                    this.sync_local_account(cx);
                    cx.emit(AppEvent::Notify(format!(
                        "已为 {n} 首本地歌曲补全封面或歌词"
                    )));
                }
            },
        );
    }

    pub fn create_local_playlist(&mut self, name: String, cx: &mut Context<Self>) -> Result<()> {
        let pl = self.local.create_playlist(&name)?;
        self.sync_local_account(cx);
        cx.emit(AppEvent::Notify(format!("已创建本地歌单「{}」", pl.name)));
        cx.notify();
        Ok(())
    }

    pub fn rename_local_playlist(
        &mut self,
        id: String,
        new_name: String,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.local.rename_playlist(&id, &new_name)?;
        self.invalidate_local_pages(cx);
        self.sync_local_account(cx);
        cx.emit(AppEvent::Notify(format!(
            "歌单已重命名为「{}」",
            new_name.trim()
        )));
        cx.notify();
        Ok(())
    }

    pub fn delete_local_playlist(&mut self, id: String, cx: &mut Context<Self>) {
        if let Err(e) = self.local.delete_playlist(&id) {
            cx.emit(AppEvent::Error(format!("删除失败: {e}")));
            return;
        }
        if self.route == Route::Playlist(ProviderId::Local, id.clone()) {
            self.route = Route::Playlist(ProviderId::Local, LOCAL_ALL_ID.into());
            self.ensure_loaded(&self.route.clone(), true, cx);
            cx.emit(AppEvent::Navigated);
        }
        self.invalidate_local_pages(cx);
        self.sync_local_account(cx);
        cx.emit(AppEvent::Notify("已删除本地歌单".into()));
        cx.notify();
    }

    pub fn add_track_to_local_playlist(
        &mut self,
        playlist_id: &str,
        track_id: &str,
        cx: &mut Context<Self>,
    ) {
        match self.local.add_track_to_playlist(playlist_id, track_id) {
            Ok(true) => {
                self.invalidate_local_pages(cx);
                self.sync_local_account(cx);
                cx.emit(AppEvent::Notify("已添加到本地歌单".into()));
            }
            Ok(false) => {
                cx.emit(AppEvent::Notify("歌曲已在歌单中".into()));
            }
            Err(e) => cx.emit(AppEvent::Error(format!("添加失败: {e}"))),
        }
        cx.notify();
    }

    pub fn remove_track_from_local_playlist(
        &mut self,
        playlist_id: &str,
        track_id: &str,
        cx: &mut Context<Self>,
    ) {
        match self.local.remove_track_from_playlist(playlist_id, track_id) {
            Ok(()) => {
                self.invalidate_local_pages(cx);
                self.sync_local_account(cx);
                cx.emit(AppEvent::Notify("已从本地歌单移除".into()));
            }
            Err(e) => cx.emit(AppEvent::Error(format!("移除失败: {e}"))),
        }
        cx.notify();
    }

    pub fn is_custom_local_playlist(id: &str) -> bool {
        id != LOCAL_ALL_ID && id != LOCAL_LIKED_ID
    }
}

fn pick_best_online_match<'a>(local: &Track, candidates: &'a [Track]) -> Option<&'a Track> {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let target_name = norm(&local.name);
    candidates
        .iter()
        .max_by_key(|c| {
            let mut score = 0i32;
            let cname = norm(&c.name);
            if cname == target_name {
                score += 50;
            } else if cname.contains(&target_name) || target_name.contains(&cname) {
                score += 20;
            }
            let local_artist = norm(&local.artist_names());
            let cand_artist = norm(&c.artist_names());
            if !local_artist.is_empty()
                && local_artist != "未知歌手"
                && (cand_artist.contains(&local_artist) || local_artist.contains(&cand_artist))
            {
                score += 30;
            }
            if local.duration_ms > 0 && c.duration_ms > 0 {
                let diff = local.duration_ms.abs_diff(c.duration_ms);
                if diff <= 3_000 {
                    score += 20;
                } else if diff <= 12_000 {
                    score += 8;
                } else if diff > 45_000 {
                    score -= 25;
                }
            }
            score
        })
        .filter(|c| {
            let cname = norm(&c.name);
            cname == target_name || cname.contains(&target_name) || target_name.contains(&cname)
        })
}

fn serialize_lyrics_lrc(lyrics: &Lyrics) -> (String, Option<String>) {
    let fmt_stamp = |ms: u64| {
        let mins = ms / 60_000;
        let secs = (ms % 60_000) / 1000;
        let centis = (ms % 1000) / 10;
        format!("[{mins:02}:{secs:02}.{centis:02}]")
    };
    let mut lrc = String::new();
    let mut tr = String::new();
    for line in &lyrics.lines {
        let stamp = fmt_stamp(line.time_ms);
        lrc.push_str(&stamp);
        lrc.push_str(&line.text);
        lrc.push('\n');
        if let Some(t) = &line.translation {
            tr.push_str(&stamp);
            tr.push_str(t);
            tr.push('\n');
        }
    }
    let tr_opt = (!tr.is_empty()).then_some(tr);
    (lrc, tr_opt)
}
