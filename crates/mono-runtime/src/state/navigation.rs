//! Routing, back stack, feed switching, now-playing overlays, and track-page loading.
use anyhow::Result;

use std::sync::Arc;
use std::time::Instant;

use super::Events;
use mono_core::{
    AlbumSummary, Capability, HomeSection, ProviderId, SearchKind, Track, is_unsupported,
};
use rust_i18n::t;

use super::{
    Account, AppEvent, AppState, ArtistTab, CachedTrackPage, CommentView, Feed, Load, NowTab,
    PAGE_FRESH, PageSubtitle, PageTitle, RECENT_DISPLAY_LIMIT, Route, TrackPage, route_cache_key,
};

impl AppState {
    /// Platforms with data in the sidebar's per-platform entries: signed-in
    /// online accounts (primary first), then the local library.
    fn feed_platforms(&self) -> Vec<(ProviderId, &Account)> {
        let primary = self.primary();
        let mut platforms = self.signed_in();
        platforms.sort_by_key(|(pid, _)| *pid != primary);
        if let Some(local) = self.account(ProviderId::Local) {
            platforms.push((ProviderId::Local, local));
        }
        platforms
    }

    /// One route per platform for a per-platform entry (我喜欢的音乐 /
    /// 每日推荐), in display order. The page switches between them with
    /// platform pills; there is deliberately no merged "all" view.
    pub fn feed_routes(&self, feed: Feed) -> Vec<(ProviderId, Route)> {
        self.feed_platforms()
            .into_iter()
            .filter(|(pid, _)| self.provider_caps(*pid).has(feed.capability()))
            .filter_map(|(pid, a)| {
                let route = match feed {
                    Feed::Liked if pid == ProviderId::Local => (!a.liked.is_empty())
                        .then(|| Route::Playlist(pid, mono_provider_local::LOCAL_LIKED_ID.into())),
                    Feed::Liked => a
                        .liked_playlist()
                        .map(|p| Route::Playlist(pid, p.id.clone())),
                    Feed::Daily => Some(Route::Daily(pid)),
                    Feed::Radio if pid == ProviderId::Local => None,
                    Feed::Radio => Some(Route::Radio(pid)),
                };
                route.map(|r| (pid, r))
            })
            .collect()
    }

    /// Which per-platform entry a route belongs to, if any.
    pub fn feed_of(&self, route: &Route) -> Option<Feed> {
        [Feed::Liked, Feed::Daily, Feed::Radio]
            .into_iter()
            .find(|&f| self.feed_routes(f).iter().any(|(_, r)| r == route))
    }

    /// Where the sidebar entry leads: the platform last shown for it, else
    /// the first one.
    pub fn feed_entry(&self, feed: Feed) -> Option<Route> {
        let routes = self.feed_routes(feed);
        let last = self.pages.feed_pick.get(&feed).copied();
        routes
            .iter()
            .find(|(pid, _)| Some(*pid) == last)
            .or(routes.first())
            .map(|(_, r)| r.clone())
    }

    /// Switch a per-platform page to another platform in place, like a tab:
    /// the back stack is left alone.
    pub fn switch_feed(&mut self, route: Route, cx: &mut Events) {
        if route == self.route {
            return;
        }
        self.route = route.clone();
        self.remember_feed(&route);
        self.open_route(&route, cx);
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    fn remember_feed(&mut self, route: &Route) {
        let pid = match route {
            Route::Playlist(pid, _) | Route::Daily(pid) | Route::Radio(pid) => *pid,
            _ => return,
        };
        if let Some(feed) = self.feed_of(route) {
            self.pages.feed_pick.insert(feed, pid);
        }
    }

    // ------------------------------------------------------------- navigation

    pub fn navigate(&mut self, route: Route, cx: &mut Events) {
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
        if matches!(
            route,
            Route::Playlists | Route::SavedAlbums | Route::FollowedArtists
        ) {
            self.library_source = None;
        }
        self.remember_feed(&route);
        let prev = std::mem::replace(&mut self.route, route.clone());
        self.pages.back_stack.push(prev);
        if self.pages.back_stack.len() > 50 {
            self.pages.back_stack.remove(0);
        }
        self.open_route(&route, cx);
        self.prefetch_artist_albums(cx);
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    /// Load a route being shown, refreshing stale data in the background so
    /// changes made on other devices / clients appear without a restart.
    pub(super) fn open_route(&mut self, route: &Route, cx: &mut Events) {
        match route {
            Route::Playlists | Route::SavedAlbums | Route::FollowedArtists => {
                self.sync_library(false, cx);
            }
            Route::Charts => {
                self.load_charts(self.chart_provider, false, cx);
            }
            Route::HybridPlaylist(_) => {}
            Route::Playlist(..)
            | Route::Album(..)
            | Route::Artist(..)
            | Route::Daily(_)
            | Route::Radio(_) => {
                let stale = matches!(self.pages.entries.get(route), Some(Load::Ready(_)))
                    && self
                        .pages
                        .loaded_at
                        .get(route)
                        .is_none_or(|t| t.elapsed() > PAGE_FRESH);
                // The liked list and the user's own playlists also refresh the
                // library (likes, track counts, covers).
                if let Route::Playlist(pid, id) = route
                    && self.account(*pid).is_some_and(|a| a.has_playlist(id))
                {
                    self.sync_library(false, cx);
                }
                self.ensure_loaded(route, stale, cx);
            }
            _ => self.ensure_loaded(route, false, cx),
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.pages.back_stack.is_empty()
    }

    pub fn go_back(&mut self, cx: &mut Events) {
        if let Some(r) = self.pages.back_stack.pop() {
            self.route = r.clone();
            self.show_lyrics = false;
            self.open_route(&r, cx);
            cx.emit(AppEvent::Navigated);
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Events) {
        let route = self.route.clone();
        match route {
            Route::Home => self.load_home(cx),
            Route::Charts => self.refresh_active_chart(cx),
            Route::Playlists | Route::SavedAlbums | Route::FollowedArtists => {
                self.sync_library(true, cx);
            }
            r => self.ensure_loaded(&r, true, cx),
        }
    }

    pub fn page(&self, route: &Route) -> Load<TrackPage> {
        if route == &Route::Recent {
            return Load::Ready(TrackPage {
                title: PageTitle::Recent,
                subtitle: PageSubtitle::Recent {
                    count: self.recent.len(),
                },
                cover_url: self.recent.first().and_then(|t| t.album.cover_url.clone()),
                is_liked_list: false,
                round_cover: false,
                tracks: Arc::new(self.recent.clone()),
            });
        }
        if let Route::HybridPlaylist(id) = route {
            return match self.hybrid_playlist(id) {
                Some(pl) => Load::Ready(TrackPage {
                    title: PageTitle::Text(pl.name.clone()),
                    subtitle: PageSubtitle::Hybrid {
                        count: pl.tracks.len(),
                    },
                    cover_url: pl.tracks.iter().find_map(|t| t.album.cover_url.clone()),
                    is_liked_list: false,
                    round_cover: false,
                    tracks: Arc::new(pl.tracks.clone()),
                }),
                None => Load::Failed(t!("state.playlist_not_found").into_owned()),
            };
        }
        self.pages.entries.get(route).cloned().unwrap_or(Load::Idle)
    }

    pub fn clear_recent(&mut self, cx: &mut Events) {
        self.recent.clear();
        if let Err(e) = self.db.clear_play_history() {
            cx.emit(AppEvent::Error(e.to_string()));
        } else {
            self.playback.listening = Default::default();
        }
        cx.notify();
    }

    pub(super) fn record_recent(&mut self, track: &Track) {
        self.recent.retain(|t| t.key != track.key);
        self.recent.insert(0, track.clone());
        self.recent.truncate(RECENT_DISPLAY_LIMIT);
        if let Err(e) = self.db.record_play(track) {
            log::warn!("record play history failed: {e}");
        }
    }

    // ----------------------------------------------------------- artist tabs

    pub fn artist_albums(&self, pid: ProviderId, id: &str) -> Load<Vec<AlbumSummary>> {
        self.pages
            .artist_albums
            .get(&(pid, id.to_string()))
            .cloned()
            .unwrap_or(Load::Idle)
    }

    pub fn can_load_more_artist(&self, pid: ProviderId, id: &str) -> bool {
        if pid != ProviderId::Bilibili {
            return false;
        }
        let key = (pid, id.to_string());
        if self.pages.artist_exhausted.contains(&key) {
            return false;
        }
        let route = Route::Artist(pid, id.to_string());
        match self.pages.entries.get(&route) {
            Some(Load::Ready(page)) => match page.subtitle {
                PageSubtitle::Artist { albums, .. } => {
                    !page.tracks.is_empty() && (page.tracks.len() as u64) < albums
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub fn is_loading_more_artist(&self, pid: ProviderId, id: &str) -> bool {
        self.pages
            .artist_loading_more
            .contains(&(pid, id.to_string()))
    }

    pub fn load_more_artist_tracks(&mut self, pid: ProviderId, id: String, cx: &mut Events) {
        if !self.can_load_more_artist(pid, &id) {
            return;
        }
        let key = (pid, id.clone());
        if !self.pages.artist_loading_more.insert(key.clone()) {
            return;
        }
        let route = Route::Artist(pid, id.clone());
        let offset = match self.pages.entries.get(&route) {
            Some(Load::Ready(p)) => p.tracks.len() as u32,
            _ => {
                self.pages.artist_loading_more.remove(&key);
                return;
            }
        };
        let Some(p) = self.provider(pid) else {
            self.pages.artist_loading_more.remove(&key);
            return;
        };
        cx.notify();
        self.account_io(
            pid,
            cx,
            async move { p.artist_tracks(&id, offset, 50).await },
            move |this, res, cx| {
                this.pages.artist_loading_more.remove(&key);
                match res {
                    Ok(more) => {
                        let mut added = 0usize;
                        if let Some(Load::Ready(page)) = this.pages.entries.get_mut(&route) {
                            let mut tracks = (*page.tracks).clone();
                            for t in more {
                                if !tracks.iter().any(|old| old.key == t.key) {
                                    tracks.push(t);
                                    added += 1;
                                }
                            }
                            if added > 0 {
                                let new_count = tracks.len();
                                page.tracks = Arc::new(tracks);
                                if let PageSubtitle::Artist { count, .. } = &mut page.subtitle {
                                    *count = new_count;
                                }
                                if let Some((cp, ck)) = route_cache_key(&route) {
                                    let _ = this.db.save_page(
                                        &ck,
                                        cp,
                                        &CachedTrackPage::from(page as &TrackPage),
                                    );
                                }
                            }
                        }
                        if added == 0 {
                            this.pages.artist_exhausted.insert(key);
                        }
                    }
                    Err(e) if is_unsupported(&e) => {
                        this.pages.artist_exhausted.insert(key);
                    }
                    Err(e) => {
                        cx.emit(AppEvent::Error(e.to_string()));
                    }
                }
            },
        );
    }

    pub fn set_artist_tab(&mut self, tab: ArtistTab, cx: &mut Events) {
        self.artist_tab = tab;
        self.prefetch_artist_albums(cx);
        cx.notify();
    }

    /// Load the current artist's albums (also used to show the tab count).
    fn prefetch_artist_albums(&mut self, cx: &mut Events) {
        if let Route::Artist(pid, id) = self.route.clone() {
            let key = (pid, id.clone());
            if !matches!(
                self.pages.artist_albums.get(&key),
                Some(Load::Ready(_) | Load::Loading)
            ) && let Some(p) = self.provider(pid)
            {
                self.pages.artist_albums.insert(key.clone(), Load::Loading);
                self.account_io(
                    pid,
                    cx,
                    async move { p.artist_albums(&id).await },
                    move |this, res, _| {
                        this.pages.artist_albums.insert(
                            key,
                            match res {
                                Ok(list) => Load::Ready(list),
                                Err(e) => Load::Failed(e.to_string()),
                            },
                        );
                        this.prune_artist_albums();
                    },
                );
            }
        }
    }

    pub(super) fn load_home(&mut self, cx: &mut Events) {
        let primary = self.primary();
        let Some(p) = self.provider(primary) else {
            return;
        };
        // The home hero shows today's daily picks as a cover deck.
        if self.provider_caps(primary).has(Capability::Daily) {
            self.ensure_loaded(&Route::Daily(primary), false, cx);
        }
        if !matches!(self.home, Load::Ready(_)) {
            if let Some(cached) = self.db.load_collection::<Vec<HomeSection>>(primary, "home") {
                self.home = Load::Ready(cached);
            } else {
                self.home = Load::Loading;
            }
        }
        let had_home = matches!(self.home, Load::Ready(_));
        self.account_io(
            primary,
            cx,
            async move { p.home().await },
            move |this, res, _| {
                if this.primary() != primary {
                    return;
                }
                match res {
                    Ok(s) => {
                        let _ = this.db.save_collection(primary, "home", &s);
                        this.home = Load::Ready(s);
                    }
                    Err(_) if had_home && matches!(this.home, Load::Ready(_)) => {}
                    Err(e) => {
                        this.home = Load::Failed(e.to_string());
                    }
                }
            },
        );
    }

    pub(super) fn ensure_loaded(&mut self, route: &Route, force: bool, cx: &mut Events) {
        match route {
            Route::Home => {
                if force || matches!(self.home, Load::Idle | Load::Failed(_)) {
                    self.load_home(cx);
                }
                return;
            }
            Route::Charts => {
                self.load_charts(self.chart_provider, force, cx);
                return;
            }
            Route::Playlists | Route::SavedAlbums | Route::FollowedArtists | Route::Recent => {
                return;
            }
            _ => {}
        }
        self.pages.accessed_at.insert(route.clone(), Instant::now());
        if !force
            && matches!(
                self.pages.entries.get(route),
                Some(Load::Ready(_) | Load::Loading)
            )
        {
            return;
        }
        // Hydrate from SQLite page cache so navigating to a previously visited
        // playlist/album/artist shows instantly while refreshing in the background.
        if !self.pages.entries.contains_key(route)
            && let Some((_, cache_key)) = route_cache_key(route)
            && let Some((cached, _)) = self.db.load_page::<CachedTrackPage>(&cache_key)
        {
            self.pages
                .entries
                .insert(route.clone(), Load::Ready(cached.into()));
            self.prune_pages();
        }
        // A forced reload of a shown page keeps the old content on screen
        // (stale-while-revalidate) instead of flashing a spinner.
        let revalidating = matches!(self.pages.entries.get(route), Some(Load::Ready(_)));
        let provider_id = match route {
            Route::Daily(p)
            | Route::Radio(p)
            | Route::Playlist(p, _)
            | Route::Album(p, _)
            | Route::Artist(p, _) => *p,
            _ => self.primary(),
        };
        let Some(p) = self.provider(provider_id) else {
            self.pages.entries.insert(
                route.clone(),
                Load::Failed(
                    t!("state.provider_unsupported", provider = provider_id.name()).into_owned(),
                ),
            );
            return;
        };
        if !revalidating {
            self.pages.entries.insert(route.clone(), Load::Loading);
        }
        let key = route.clone();
        let done = move |this: &mut Self, res: Result<TrackPage>, cx: &mut Events| {
            let autoplay = res.is_ok() && this.playback.autoplay_route.as_ref() == Some(&key);
            if this.playback.autoplay_route.as_ref() == Some(&key) {
                this.playback.autoplay_route = None;
            }
            match res {
                Ok(page) => {
                    if let Some((pid, cache_key)) = route_cache_key(&key) {
                        let _ = this
                            .db
                            .save_page(&cache_key, pid, &CachedTrackPage::from(&page));
                    }
                    let tracks = page.tracks.clone();
                    let now = Instant::now();
                    this.pages.loaded_at.insert(key.clone(), now);
                    this.pages.accessed_at.insert(key.clone(), now);
                    this.pages.entries.insert(key, Load::Ready(page));
                    this.prune_pages();
                    if autoplay {
                        this.play_list(&tracks, 0, cx);
                    }
                }
                // A failed background refresh keeps what is already shown.
                Err(_)
                    if revalidating
                        && matches!(this.pages.entries.get(&key), Some(Load::Ready(_))) => {}
                Err(e) => {
                    this.pages.entries.insert(key, Load::Failed(e.to_string()));
                }
            }
        };
        match route.clone() {
            Route::Home
            | Route::Charts
            | Route::Playlists
            | Route::SavedAlbums
            | Route::FollowedArtists
            | Route::HybridPlaylist(_)
            | Route::Recent => {}
            Route::Daily(_) => self.account_io(
                provider_id,
                cx,
                async move {
                    let tracks = p.daily_tracks().await?;
                    Ok(TrackPage {
                        title: PageTitle::Daily,
                        subtitle: PageSubtitle::Daily {
                            count: tracks.len(),
                        },
                        cover_url: tracks.first().and_then(|t| t.album.cover_url.clone()),
                        is_liked_list: false,
                        round_cover: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Radio(_) => self.account_io(
                provider_id,
                cx,
                async move {
                    // Stations hand out a few tracks per call: fill a screen.
                    let mut tracks: Vec<Track> = Vec::new();
                    for _ in 0..4 {
                        for t in p.radio(None).await? {
                            if !tracks.iter().any(|q| q.key == t.key) {
                                tracks.push(t);
                            }
                        }
                        if tracks.len() >= 9 {
                            break;
                        }
                    }
                    Ok(TrackPage {
                        title: PageTitle::Radio,
                        subtitle: PageSubtitle::Radio {
                            count: tracks.len(),
                        },
                        cover_url: tracks.first().and_then(|t| t.album.cover_url.clone()),
                        is_liked_list: false,
                        round_cover: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Playlist(pid, id) => self.account_io(
                provider_id,
                cx,
                async move {
                    let pl = p.playlist(&id).await?;
                    let creator = pl.summary.creator.as_ref().map(|c| c.nickname.clone());
                    let title = if pl.summary.is_liked && pid != ProviderId::Local {
                        PageTitle::Liked
                    } else {
                        PageTitle::Text(pl.summary.name)
                    };
                    Ok(TrackPage {
                        title,
                        subtitle: PageSubtitle::Playlist {
                            creator,
                            count: pl.tracks.len(),
                            plays: pl.summary.play_count,
                        },
                        cover_url: pl.summary.cover_url,
                        is_liked_list: pl.summary.is_liked,
                        round_cover: false,
                        tracks: Arc::new(pl.tracks),
                    })
                },
                done,
            ),
            Route::Search(keyword) => {
                // Search results live in `search.results`, keyed by tab.
                self.pages.entries.remove(route);
                let kind = self.search_kind;
                self.load_search(keyword, kind, force, cx);
            }
            Route::Album(_, id) => self.account_io(
                provider_id,
                cx,
                async move {
                    let (album, tracks) = p.album(&id).await?;
                    Ok(TrackPage {
                        title: PageTitle::Text(album.name),
                        subtitle: PageSubtitle::Album {
                            artist: album.artist_name,
                            count: tracks.len(),
                        },
                        cover_url: album.cover_url,
                        is_liked_list: false,
                        round_cover: false,
                        tracks: Arc::new(tracks),
                    })
                },
                done,
            ),
            Route::Artist(pid, id) => {
                self.pages.artist_loading_more.remove(&(pid, id.clone()));
                self.pages.artist_exhausted.remove(&(pid, id.clone()));
                self.account_io(
                    provider_id,
                    cx,
                    async move {
                        let (artist, tracks) = p.artist(&id).await?;
                        Ok(TrackPage {
                            title: PageTitle::Text(artist.name),
                            subtitle: PageSubtitle::Artist {
                                count: tracks.len(),
                                albums: artist.album_count,
                            },
                            cover_url: artist.avatar_url,
                            is_liked_list: false,
                            round_cover: true,
                            tracks: Arc::new(tracks),
                        })
                    },
                    done,
                )
            }
        }
    }

    // -------------------------------------------------------------- comments

    /// Comments live on the now-playing page: open it on the 评论 tab, or
    /// close it when that is already what is showing.
    pub fn toggle_comments(&mut self, cx: &mut Events) {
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

    pub fn set_now_tab(&mut self, tab: NowTab, cx: &mut Events) {
        self.now_tab = tab;
        cx.notify();
    }

    pub fn set_comment_view(&mut self, view: CommentView, cx: &mut Events) {
        self.comment_view = view;
        cx.notify();
    }

    pub fn toggle_queue(&mut self, cx: &mut Events) {
        self.show_queue = !self.show_queue;
        cx.notify();
    }

    /// Esc: close the top-most overlay (queue drawer, then now-playing page).
    pub fn close_overlay(&mut self, cx: &mut Events) {
        if self.show_queue {
            self.show_queue = false;
        } else if self.show_lyrics {
            self.show_lyrics = false;
        }
        cx.notify();
    }
}
