//! Application controller: owns the provider, the audio player, the play
//! queue and all loaded data. Views read it and call its methods; every
//! user-visible change is applied optimistically before any I/O finishes.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use gpui_kit::*;
use mono_audio::{LoadRequest, PlaybackState, Player, Status};
use mono_core::{
    HomeSection, Lyrics, MusicProvider, PlayMode, PlayQueue, PlaylistSummary, Quality, Track,
    UserProfile, storage,
};
use mono_provider_netease::NetEaseProvider;
use serde::{Deserialize, Serialize};

use crate::runtime;

const SESSION_FILE: &str = "netease-session.json";
const SETTINGS_FILE: &str = "settings.json";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    Home,
    Daily,
    Playlist(String),
    Search(String),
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
    pub tracks: Arc<Vec<Track>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub volume: f32,
    pub quality: Quality,
    pub mode: PlayMode,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 0.8,
            quality: Quality::Higher,
            mode: PlayMode::RepeatAll,
        }
    }
}

pub enum AppEvent {
    Notify(String),
    Error(String),
    /// The route changed; views reset scroll positions.
    Navigated,
}

pub struct AppState {
    provider: Arc<NetEaseProvider>,
    player: Player,

    pub user: Option<UserProfile>,
    pub home: Load<Vec<HomeSection>>,
    pub my_playlists: Vec<PlaylistSummary>,
    pub liked: HashSet<String>,
    pages: HashMap<Route, Load<TrackPage>>,

    pub route: Route,
    back_stack: Vec<Route>,

    pub queue: PlayQueue,
    pub status: Status,
    pub lyrics: Load<Lyrics>,
    pub settings: Settings,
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
}

impl EventEmitter<AppEvent> for AppState {}

impl AppState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let provider = Arc::new(NetEaseProvider::new());
        if let Some(session) = storage::load::<String>(SESSION_FILE) {
            provider.import_session(&session);
        }
        let settings: Settings = storage::load(SETTINGS_FILE).unwrap_or_default();
        let player = Player::new();
        player.set_volume(settings.volume);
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

        let mut this = Self {
            provider,
            player,
            user: None,
            home: Load::Idle,
            my_playlists: Vec::new(),
            liked: HashSet::new(),
            pages: HashMap::new(),
            route: Route::Home,
            back_stack: Vec::new(),
            queue,
            status: Status::default(),
            lyrics: Load::Idle,
            settings,
            show_lyrics: false,
            show_queue: false,
            play_token: 0,
            loaded_generation: None,
            failures: 0,
            autoplay_route: None,
            _ticker: ticker,
        };
        this.bootstrap(cx);
        this.apply_dev_start(cx);
        this
    }

    /// Developer shortcut to land directly on a page after a rebuild:
    /// `MONO_DEV_ROUTE=playlist:<id> | daily | search:<keyword>`,
    /// `MONO_DEV_PLAY=1` starts playing it, `MONO_DEV_LYRICS=1` opens lyrics.
    fn apply_dev_start(&mut self, cx: &mut Context<Self>) {
        let Ok(spec) = std::env::var("MONO_DEV_ROUTE") else {
            return;
        };
        let route = match spec.split_once(':') {
            Some(("playlist", id)) => Route::Playlist(id.to_string()),
            Some(("search", kw)) => Route::Search(kw.to_string()),
            _ if spec == "daily" => Route::Daily,
            _ => return,
        };
        self.navigate(route.clone(), cx);
        if std::env::var("MONO_DEV_PLAY").is_ok_and(|v| v == "1") {
            self.play_route_when_ready(route, cx);
        }
        self.show_lyrics = std::env::var("MONO_DEV_LYRICS").is_ok_and(|v| v == "1");
    }

    pub fn provider(&self) -> Arc<NetEaseProvider> {
        self.provider.clone()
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
        if self.provider.is_logged_in() {
            let p = self.provider.clone();
            self.io(
                cx,
                async move { p.current_user().await },
                |this, res, cx| match res {
                    Ok(Some(user)) => this.on_user(user, cx),
                    Ok(None) => this.load_home(cx),
                    Err(e) => {
                        cx.emit(AppEvent::Error(format!("登录状态校验失败: {e}")));
                        this.load_home(cx);
                    }
                },
            );
        } else {
            self.load_home(cx);
        }
    }

    // ---------------------------------------------------------------- account

    pub fn is_logged_in(&self) -> bool {
        self.user.is_some()
    }

    /// Called by the login dialog once the QR code was confirmed.
    pub fn on_login_confirmed(&mut self, cx: &mut Context<Self>) {
        self.persist_session();
        let p = self.provider.clone();
        self.io(
            cx,
            async move { p.current_user().await },
            |this, res, cx| match res {
                Ok(Some(user)) => {
                    cx.emit(AppEvent::Notify(format!("欢迎回来，{}", user.nickname)));
                    this.on_user(user, cx);
                }
                Ok(None) => cx.emit(AppEvent::Error("登录失败：未获取到账号信息".into())),
                Err(e) => cx.emit(AppEvent::Error(format!("登录失败: {e}"))),
            },
        );
    }

    fn on_user(&mut self, user: UserProfile, cx: &mut Context<Self>) {
        let uid = user.id.clone();
        self.user = Some(user);
        self.persist_session();
        self.pages.clear();
        self.load_home(cx);

        let p = self.provider.clone();
        let id = uid.clone();
        self.io(
            cx,
            async move { p.user_playlists(&id).await },
            |this, res, cx| match res {
                Ok(list) => this.my_playlists = list,
                Err(e) => cx.emit(AppEvent::Error(format!("歌单加载失败: {e}"))),
            },
        );
        let p = self.provider.clone();
        self.io(
            cx,
            async move { p.liked_track_ids(&uid).await },
            |this, res, _| {
                if let Ok(ids) = res {
                    this.liked = ids.into_iter().collect();
                }
            },
        );
        cx.notify();
    }

    pub fn logout(&mut self, cx: &mut Context<Self>) {
        self.provider.logout();
        storage::remove(SESSION_FILE);
        self.user = None;
        self.my_playlists.clear();
        self.liked.clear();
        self.pages.clear();
        self.route = Route::Home;
        self.back_stack.clear();
        self.load_home(cx);
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    fn persist_session(&self) {
        if let Some(s) = self.provider.export_session() {
            let _ = storage::save(SESSION_FILE, &s);
        }
    }

    fn save_settings(&self) {
        let _ = storage::save(SETTINGS_FILE, &self.settings);
    }

    pub fn liked_playlist(&self) -> Option<&PlaylistSummary> {
        self.my_playlists.iter().find(|p| p.is_liked)
    }

    /// Playlists created by the user (excluding "liked") and ones they subscribed to.
    pub fn split_playlists(&self) -> (Vec<&PlaylistSummary>, Vec<&PlaylistSummary>) {
        let uid = self.user.as_ref().map(|u| u.id.as_str());
        self.my_playlists
            .iter()
            .filter(|p| !p.is_liked)
            .partition(|p| p.creator.as_ref().map(|c| c.id.as_str()) == uid)
    }

    // ------------------------------------------------------------- navigation

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if route == self.route {
            return;
        }
        let prev = std::mem::replace(&mut self.route, route.clone());
        self.back_stack.push(prev);
        if self.back_stack.len() > 50 {
            self.back_stack.remove(0);
        }
        self.show_lyrics = false;
        self.ensure_loaded(&route, false, cx);
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    pub fn can_go_back(&self) -> bool {
        !self.back_stack.is_empty()
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.back_stack.pop() {
            self.route = r.clone();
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
        self.pages.get(route).cloned().unwrap_or(Load::Idle)
    }

    fn load_home(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.home, Load::Ready(_)) {
            self.home = Load::Loading;
        }
        let p = self.provider.clone();
        self.io(cx, async move { p.home().await }, |this, res, _| {
            this.home = match res {
                Ok(s) => Load::Ready(s),
                Err(e) => Load::Failed(e.to_string()),
            };
        });
    }

    fn ensure_loaded(&mut self, route: &Route, force: bool, cx: &mut Context<Self>) {
        if route == &Route::Home {
            if matches!(self.home, Load::Idle | Load::Failed(_)) {
                self.load_home(cx);
            }
            return;
        }
        if !force && matches!(self.pages.get(route), Some(Load::Ready(_) | Load::Loading)) {
            return;
        }
        self.pages.insert(route.clone(), Load::Loading);
        let p = self.provider.clone();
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
            Route::Home => {}
            Route::Daily => self.io(
                cx,
                async move {
                    let tracks = p.daily_tracks().await?;
                    Ok(TrackPage {
                        title: "每日推荐".into(),
                        subtitle: format!("根据你的音乐口味生成 · {} 首", tracks.len()),
                        cover_url: tracks.first().and_then(|t| t.album.cover_url.clone()),
                        is_liked_list: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Playlist(id) => self.io(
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
                        tracks: Arc::new(pl.tracks),
                    })
                },
                done,
            ),
            Route::Search(keyword) => self.io(
                cx,
                async move {
                    let tracks = p.search_tracks(&keyword, 0, 100).await?;
                    Ok(TrackPage {
                        title: format!("“{keyword}”"),
                        subtitle: format!("搜索结果 · {} 首单曲", tracks.len()),
                        cover_url: None,
                        is_liked_list: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
        }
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
        if let Some(cur) = self.current_track()
            && tracks.get(start).is_some_and(|t| t.key == cur.key)
            && self.queue.len() == tracks.len()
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
                self.player.stop();
                self.status = Status::default();
                self.lyrics = Load::Idle;
            }
        }
        cx.notify();
    }

    pub fn clear_queue(&mut self, cx: &mut Context<Self>) {
        self.queue.clear();
        self.player.stop();
        self.play_token += 1;
        self.status = Status::default();
        self.lyrics = Load::Idle;
        cx.notify();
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

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        match self.status.state {
            PlaybackState::Playing | PlaybackState::Loading => {
                self.player.pause();
                self.status.state = PlaybackState::Paused;
            }
            PlaybackState::Paused => {
                self.player.play();
                self.status.state = PlaybackState::Playing;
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
        self.player.seek(to);
        self.status.position = to;
        cx.notify();
    }

    pub fn set_volume(&mut self, v: f32, cx: &mut Context<Self>) {
        self.settings.volume = v.clamp(0.0, 1.0);
        self.player.set_volume(self.settings.volume);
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

    pub fn set_quality(&mut self, q: Quality, cx: &mut Context<Self>) {
        self.settings.quality = q;
        self.save_settings();
        cx.emit(AppEvent::Notify(format!(
            "音质：{}（下一首生效）",
            q.label()
        )));
        cx.notify();
    }

    fn start_current(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        self.play_token += 1;
        let token = self.play_token;
        self.loaded_generation = None;
        // Optimistic: show the new track immediately.
        self.status = Status {
            state: PlaybackState::Loading,
            duration: Duration::from_millis(track.duration_ms),
            ..Default::default()
        };
        self.lyrics = Load::Loading;
        cx.notify();

        let p = self.provider.clone();
        let id = track.id().to_string();
        let quality = self.settings.quality;
        let track_meta = track.clone();
        self.io(
            cx,
            async move { p.stream(&id, quality).await },
            move |this, res, cx| {
                let track = track_meta;
                if this.play_token != token {
                    return;
                }
                match res {
                    Ok(info) => {
                        if info.trial {
                            cx.emit(AppEvent::Notify("该歌曲仅可试听片段".into()));
                        }
                        let generation = this.player.load(LoadRequest {
                            url: info.url,
                            size: (info.size > 0).then_some(info.size),
                            format: Some(info.format),
                            duration: Duration::from_millis(track.duration_ms),
                            autoplay: true,
                        });
                        this.loaded_generation = Some(generation);
                        this.failures = 0;
                    }
                    Err(e) => {
                        this.status.state = PlaybackState::Error(e.to_string());
                        cx.emit(AppEvent::Error(format!("《{}》无法播放：{e}", track.name)));
                        this.failures += 1;
                        if this.failures < 3 && this.queue.len() > 1 {
                            this.next(cx);
                        }
                    }
                }
            },
        );

        let p = self.provider.clone();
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
                    Err(e) => Load::Failed(e.to_string()),
                };
            },
        );
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.loaded_generation else {
            return;
        };
        let s = self.player.status();
        if s.generation != generation {
            return;
        }
        let changed = s.state != self.status.state
            || s.position.as_millis() / 100 != self.status.position.as_millis() / 100
            || (s.buffered - self.status.buffered).abs() > 0.01;
        if !changed {
            return;
        }
        let ended = s.state == PlaybackState::Ended && self.status.state != PlaybackState::Ended;
        // Keep the metadata duration if the decoder doesn't know it.
        let duration = self.status.duration;
        self.status = s;
        if self.status.duration.is_zero() {
            self.status.duration = duration;
        }
        if let PlaybackState::Error(e) = &self.status.state {
            cx.emit(AppEvent::Error(e.clone()));
            self.loaded_generation = None;
        }
        if ended && self.queue.advance(true).is_some() {
            self.start_current(cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ likes

    pub fn is_liked(&self, track: &Track) -> bool {
        self.liked.contains(track.id())
    }

    pub fn toggle_like(&mut self, track: &Track, cx: &mut Context<Self>) {
        if !self.is_logged_in() {
            cx.emit(AppEvent::Error("请先登录".into()));
            return;
        }
        let id = track.id().to_string();
        let like = !self.liked.contains(&id);
        // Optimistic update.
        if like {
            self.liked.insert(id.clone());
        } else {
            self.liked.remove(&id);
        }
        // Keep the "liked songs" page in sync without a refetch.
        if let Some(liked) = self.liked_playlist().map(|p| Route::Playlist(p.id.clone()))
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

        let p = self.provider.clone();
        let track = track.clone();
        self.io(
            cx,
            async move { p.set_liked(&id, like).await },
            move |this, res, cx| {
                if let Err(e) = res {
                    if like {
                        this.liked.remove(track.id());
                    } else {
                        this.liked.insert(track.id().to_string());
                    }
                    cx.emit(AppEvent::Error(format!("操作失败: {e}")));
                }
            },
        );
    }
}
