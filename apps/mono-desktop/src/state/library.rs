//! User library: playlists, collections, likes, and background library sync.

use std::sync::Arc;
use std::time::Instant;

use gpui_kit::*;
use mono_core::{
    AlbumSummary, ArtistSummary, Capability, HybridPlaylistRecord, MusicProvider, PlaylistSummary,
    ProviderId, Track, TrackKey, now_ms,
};
use rust_i18n::t;

use super::{
    AppEvent, AppState, CachedTrackPage, LIBRARY_SYNC_GAP, Load, PlaylistTab, Route, TrackPage,
    route_cache_key,
};

impl AppState {
    pub(super) fn reload_collections(
        &mut self,
        id: ProviderId,
        p: Arc<dyn MusicProvider>,
        cx: &mut Context<Self>,
    ) {
        let caps = p.capabilities();
        if caps.has(Capability::SavedAlbums) {
            let p2 = p.clone();
            self.io(
                cx,
                async move { p2.saved_albums().await },
                move |this, res, _| {
                    if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&id)) {
                        if id != ProviderId::Local {
                            let _ = this.db.save_collection(id, "saved_albums", &list);
                        }
                        a.saved_albums = list;
                    }
                },
            );
        }
        if caps.has(Capability::FollowedArtists) {
            self.io(
                cx,
                async move { p.followed_artists().await },
                move |this, res, _| {
                    if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&id)) {
                        if id != ProviderId::Local {
                            let _ = this.db.save_collection(id, "followed_artists", &list);
                        }
                        a.followed_artists = list;
                    }
                },
            );
        }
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
                    if id != ProviderId::Local {
                        let _ = this.db.save_collection(id, "playlists", &list);
                    }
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
            cx.emit(AppEvent::Error(
                t!("state.login_required_provider", provider = pid.name()).into_owned(),
            ));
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
                        name: page.title.raw().unwrap_or_default().to_string(),
                        cover_url: page.cover_url.clone(),
                        play_count: 0,
                        track_count: page.tracks.len() as u64,
                        creator: None,
                        is_liked: false,
                    });
                } else {
                    account.playlists.retain(|x| x.id != id);
                }
                (on, t!("state.playlist_saved"), t!("state.playlist_unsaved"))
            }
            Route::Album(..) => {
                let on = !account.has_album(&id);
                if on {
                    account.saved_albums.insert(
                        0,
                        AlbumSummary {
                            id: id.clone(),
                            name: page.title.raw().unwrap_or_default().to_string(),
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
                (on, t!("state.album_saved"), t!("state.unsaved"))
            }
            _ => {
                let on = !account.follows(&id);
                if on {
                    account.followed_artists.insert(
                        0,
                        ArtistSummary {
                            id: id.clone(),
                            name: page.title.raw().unwrap_or_default().to_string(),
                            avatar_url: page.cover_url.clone(),
                            album_count: 0,
                            description: None,
                        },
                    );
                } else {
                    account.followed_artists.retain(|x| x.id != id);
                }
                (
                    on,
                    t!("state.artist_followed"),
                    t!("state.artist_unfollowed"),
                )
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
                        cx.emit(AppEvent::Error(
                            t!("state.action_failed", error = e).into_owned(),
                        ));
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

    /// User-owned, non-liked playlists for `pid` (for the "收藏到歌单" menu).
    pub fn owned_playlists(&self, pid: ProviderId) -> Vec<PlaylistSummary> {
        let Some(account) = self.accounts.get(&pid) else {
            return Vec::new();
        };
        if pid == ProviderId::Local {
            return account
                .playlists
                .iter()
                .filter(|p| !p.is_liked)
                .cloned()
                .collect();
        }
        if account.user.is_none() {
            return Vec::new();
        }
        let (mine, _) = account.split_playlists();
        mine.into_iter()
            .filter(|p| {
                !(pid == ProviderId::NetEase
                    && p.id == mono_provider_netease::CLOUD_PLAYLIST_ID)
            })
            .cloned()
            .collect()
    }

    // ------------------------------------------------------- hybrid playlists

    pub fn hybrid_playlist(&self, id: &str) -> Option<&HybridPlaylistRecord> {
        self.hybrid_playlists.iter().find(|p| p.id == id)
    }

    pub fn create_hybrid_playlist(
        &mut self,
        name: String,
        initial_track: Option<Track>,
        cx: &mut Context<Self>,
    ) -> bool {
        let name = name.trim().to_string();
        if name.is_empty() {
            cx.emit(AppEvent::Error(
                t!("state.playlist_name_empty").into_owned(),
            ));
            return false;
        }
        let id = format!("hybrid-{}", now_ms());
        if let Err(e) = self.db.hybrid_create_playlist(&id, &name) {
            cx.emit(AppEvent::Error(
                t!("state.create_failed", error = e).into_owned(),
            ));
            return false;
        }
        if let Some(track) = initial_track {
            let _ = self.db.hybrid_add_track(&id, &track);
            cx.emit(AppEvent::Notify(
                t!("state.added_to_playlist", name = name).into_owned(),
            ));
        } else {
            cx.emit(AppEvent::Notify(
                t!("state.playlist_created", name = name).into_owned(),
            ));
        }
        self.hybrid_playlists = self.db.hybrid_playlists();
        cx.notify();
        true
    }

    pub fn rename_hybrid_playlist(&mut self, id: String, new_name: String, cx: &mut Context<Self>) {
        let trimmed = new_name.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        match self.db.hybrid_rename_playlist(&id, &trimmed) {
            Ok(()) => {
                self.hybrid_playlists = self.db.hybrid_playlists();
                cx.emit(AppEvent::Notify(
                    t!("state.playlist_renamed", name = trimmed).into_owned(),
                ));
            }
            Err(e) => cx.emit(AppEvent::Error(
                t!("state.action_failed", error = e).into_owned(),
            )),
        }
        cx.notify();
    }

    pub fn delete_hybrid_playlist(&mut self, id: String, cx: &mut Context<Self>) {
        match self.db.hybrid_delete_playlist(&id) {
            Ok(()) => {
                self.hybrid_playlists = self.db.hybrid_playlists();
                if self.route == Route::HybridPlaylist(id) {
                    self.navigate(Route::Playlists, cx);
                }
                cx.emit(AppEvent::Notify(
                    t!("state.hybrid_playlist_deleted").into_owned(),
                ));
            }
            Err(e) => cx.emit(AppEvent::Error(
                t!("state.delete_failed", error = e).into_owned(),
            )),
        }
        cx.notify();
    }

    pub fn add_track_to_hybrid_playlist(
        &mut self,
        playlist_id: String,
        track: Track,
        cx: &mut Context<Self>,
    ) {
        let pl_name = self
            .hybrid_playlist(&playlist_id)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        match self.db.hybrid_add_track(&playlist_id, &track) {
            Ok(true) => {
                self.hybrid_playlists = self.db.hybrid_playlists();
                let msg = if pl_name.is_empty() {
                    t!("state.added_to_playlist_generic").into_owned()
                } else {
                    t!("state.added_to_playlist", name = pl_name).into_owned()
                };
                cx.emit(AppEvent::Notify(msg));
            }
            Ok(false) => {
                cx.emit(AppEvent::Notify(
                    t!("state.already_in_playlist").into_owned(),
                ));
            }
            Err(e) => cx.emit(AppEvent::Error(
                t!("state.add_failed", error = e).into_owned(),
            )),
        }
        cx.notify();
    }

    pub fn remove_track_from_hybrid_playlist(
        &mut self,
        playlist_id: String,
        key: TrackKey,
        cx: &mut Context<Self>,
    ) {
        match self.db.hybrid_remove_track(&playlist_id, &key) {
            Ok(true) => {
                self.hybrid_playlists = self.db.hybrid_playlists();
                cx.emit(AppEvent::Notify(
                    t!("state.removed_from_playlist").into_owned(),
                ));
            }
            Ok(false) => {}
            Err(e) => cx.emit(AppEvent::Error(
                t!("state.remove_failed", error = e).into_owned(),
            )),
        }
        cx.notify();
    }

    pub fn create_playlist(
        &mut self,
        pid: ProviderId,
        name: String,
        initial_track: Option<Track>,
        cx: &mut Context<Self>,
    ) -> bool {
        let name = name.trim().to_string();
        if name.is_empty() {
            cx.emit(AppEvent::Error(
                t!("state.playlist_name_empty").into_owned(),
            ));
            return false;
        }
        if !self.provider_caps(pid).has(Capability::PlaylistWrite) {
            cx.emit(AppEvent::Error(
                t!("state.create_playlist_unsupported", provider = pid.name()).into_owned(),
            ));
            return false;
        }
        let requires_login = self.provider_caps(pid).requires_login;
        if requires_login && self.account(pid).is_none_or(|a| a.user.is_none()) {
            cx.emit(AppEvent::Error(
                t!("state.login_required_provider", provider = pid.name()).into_owned(),
            ));
            return false;
        }
        if pid == ProviderId::Local {
            match self.local.create_playlist(&name) {
                Ok(pl) => {
                    self.sync_local_account(cx);
                    if let Some(track) = initial_track {
                        self.add_track_to_playlist(pid, pl.id, track, cx);
                    } else {
                        cx.emit(AppEvent::Notify(
                            t!("state.playlist_created", name = pl.name).into_owned(),
                        ));
                    }
                    cx.notify();
                    return true;
                }
                Err(e) => {
                    cx.emit(AppEvent::Error(
                        t!("state.create_failed", error = e).into_owned(),
                    ));
                    return false;
                }
            }
        }

        let Some(p) = self.provider(pid) else {
            return false;
        };
        let display_name = name.clone();
        self.io(
            cx,
            async move { p.create_playlist(&name).await },
            move |this, res, cx| match res {
                Ok(created) => {
                    let pl_id = created.id.clone();
                    if let Some(acc) = this.accounts.get_mut(&pid)
                        && !pl_id.is_empty()
                        && !acc.playlists.iter().any(|x| x.id == pl_id)
                    {
                        acc.playlists.push(created.clone());
                    }
                    this.reload_playlists(pid, cx);
                    if let Some(track) = initial_track
                        && !pl_id.is_empty()
                    {
                        this.add_track_to_playlist(pid, pl_id, track, cx);
                    } else {
                        cx.emit(AppEvent::Notify(
                            t!("state.playlist_created", name = display_name).into_owned(),
                        ));
                    }
                }
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.create_playlist_failed", error = e).into_owned(),
                )),
            },
        );
        true
    }

    pub fn add_track_to_playlist(
        &mut self,
        pid: ProviderId,
        playlist_id: String,
        track: Track,
        cx: &mut Context<Self>,
    ) {
        if !self.provider_caps(pid).has(Capability::PlaylistWrite) {
            return;
        }
        let requires_login = self.provider_caps(pid).requires_login;
        if requires_login && self.account(pid).is_none_or(|a| a.user.is_none()) {
            cx.emit(AppEvent::Error(
                t!("state.login_required_provider", provider = pid.name()).into_owned(),
            ));
            return;
        }
        if pid == ProviderId::Local {
            self.add_track_to_local_playlist(&playlist_id, track.id(), cx);
            return;
        }
        let Some(p) = self.provider(pid) else {
            return;
        };
        let pl_name = self
            .accounts
            .get(&pid)
            .and_then(|a| a.playlists.iter().find(|pl| pl.id == playlist_id))
            .map(|pl| pl.name.clone());
        let tid = track.id().to_string();
        let pl_id = playlist_id.clone();
        self.io(
            cx,
            async move { p.add_to_playlist(&pl_id, &tid).await },
            move |this, res, cx| match res {
                Ok(()) => {
                    let route = Route::Playlist(pid, playlist_id.clone());
                    this.pages.remove(&route);
                    if let Some((_, cache_key)) = route_cache_key(&route) {
                        let _ = this.db.remove_page(&cache_key);
                    }
                    if this.route == route {
                        this.ensure_loaded(&route, true, cx);
                    }
                    this.reload_playlists(pid, cx);
                    let msg = match &pl_name {
                        Some(name) => t!("state.added_to_playlist", name = name).into_owned(),
                        None => t!("state.added_to_playlist_generic").into_owned(),
                    };
                    cx.emit(AppEvent::Notify(msg));
                }
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.add_failed", error = e).into_owned(),
                )),
            },
        );
    }

    pub fn remove_track_from_playlist(
        &mut self,
        pid: ProviderId,
        playlist_id: String,
        track_id: String,
        cx: &mut Context<Self>,
    ) {
        if !self.provider_caps(pid).has(Capability::PlaylistWrite) {
            return;
        }
        if pid == ProviderId::Local {
            self.remove_track_from_local_playlist(&playlist_id, &track_id, cx);
            return;
        }
        let Some(p) = self.provider(pid) else {
            return;
        };
        let route = Route::Playlist(pid, playlist_id.clone());
        // Optimistically remove from the open page.
        if let Some(Load::Ready(page)) = self.pages.get_mut(&route) {
            let mut tracks = (*page.tracks).clone();
            tracks.retain(|t| t.id() != track_id);
            page.tracks = Arc::new(tracks);
        }
        cx.notify();

        let pl_id = playlist_id.clone();
        let tid = track_id.clone();
        self.io(
            cx,
            async move { p.remove_from_playlist(&pl_id, &tid).await },
            move |this, res, cx| match res {
                Ok(()) => {
                    if let Some(Load::Ready(page)) = this.pages.get(&route)
                        && let Some((p, cache_key)) = route_cache_key(&route)
                    {
                        let _ = this
                            .db
                            .save_page(&cache_key, p, &CachedTrackPage::from(page));
                    }
                    this.reload_playlists(pid, cx);
                    cx.emit(AppEvent::Notify(
                        t!("state.removed_from_playlist").into_owned(),
                    ));
                }
                Err(e) => {
                    this.ensure_loaded(&route, true, cx);
                    cx.emit(AppEvent::Error(
                        t!("state.remove_failed", error = e).into_owned(),
                    ));
                }
            },
        );
    }

    /// Re-fetch playlists, liked tracks, saved albums and followed artists for
    /// every signed-in account. Throttled unless `force`.
    pub fn sync_library(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force
            && self
                .library_synced_at
                .is_some_and(|t| t.elapsed() < LIBRARY_SYNC_GAP)
        {
            return;
        }
        self.library_synced_at = Some(Instant::now());
        let ids: Vec<ProviderId> = self.signed_in().into_iter().map(|(id, _)| id).collect();
        for id in ids {
            self.reload_playlists(id, cx);
            self.reload_liked(id, cx);
            if let Some(p) = self.provider(id) {
                self.reload_collections(id, p, cx);
            }
        }
        if force {
            self.sync_local_account(cx);
        }
    }

    /// Called when the window regains focus: catch up with changes made in
    /// other clients while Mono was in the background.
    pub fn on_window_activated(&mut self, cx: &mut Context<Self>) {
        self.sync_library(false, cx);
        let route = self.route.clone();
        if matches!(route, Route::Playlist(..)) {
            self.open_route(&route, cx);
        }
    }

    fn reload_liked(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.get(&id) else {
            return;
        };
        let Some(uid) = account.user.as_ref().map(|u| u.id.clone()) else {
            return;
        };
        if !account.provider.capabilities().has(Capability::LikedTracks) {
            return;
        }
        let p = account.provider.clone();
        self.io(
            cx,
            async move { p.liked_track_ids(&uid).await },
            move |this, res, _| {
                if let (Ok(ids), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    if id != ProviderId::Local {
                        let _ = this.db.save_collection(id, "liked", &ids);
                    }
                    a.liked = ids.into_iter().collect();
                }
            },
        );
    }

    // ---------------------------------------------------------------- library

    /// Platforms shown on the merged library pages: signed-in accounts
    /// (primary first) and the local library, filtered by `cap`.
    pub fn library_providers(&self, cap: Capability) -> Vec<ProviderId> {
        let primary = self.primary();
        let mut out: Vec<ProviderId> = self
            .signed_in()
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| self.provider_caps(*id).has(cap))
            .collect();
        out.sort_by_key(|id| *id != primary);
        if self.provider_caps(ProviderId::Local).has(cap) {
            out.push(ProviderId::Local);
        }
        out
    }

    /// Playlists on the merged 歌单 page for `tab`, across every platform.
    pub fn library_playlists(&self, tab: PlaylistTab) -> Vec<(ProviderId, PlaylistSummary)> {
        let mut out = Vec::new();
        for pid in self.library_providers(Capability::UserPlaylists) {
            let Some(a) = self.account(pid) else { continue };
            if pid == ProviderId::Local {
                if tab == PlaylistTab::Created {
                    let mut list: Vec<PlaylistSummary> = a
                        .playlists
                        .iter()
                        .filter(|p| !p.is_liked)
                        .cloned()
                        .collect();
                    if list.is_empty() {
                        list = self
                            .local_playlists
                            .iter()
                            .map(|p| PlaylistSummary {
                                id: p.id.clone(),
                                name: p.name.clone(),
                                cover_url: None,
                                play_count: 0,
                                track_count: p.track_ids.len() as u64,
                                creator: None,
                                is_liked: false,
                            })
                            .collect();
                    }
                    out.extend(list.into_iter().map(|p| (pid, p)));
                }
                continue;
            }
            let (mine, theirs) = a.split_playlists();
            let list = match tab {
                PlaylistTab::Created => mine,
                PlaylistTab::Collected => theirs,
            };
            out.extend(list.into_iter().cloned().map(|p| (pid, p)));
        }
        out
    }

    pub fn library_albums(&self) -> Vec<(ProviderId, AlbumSummary)> {
        self.library_providers(Capability::SavedAlbums)
            .into_iter()
            .filter_map(|pid| self.account(pid).map(|a| (pid, a)))
            .flat_map(|(pid, a)| a.saved_albums.iter().cloned().map(move |x| (pid, x)))
            .collect()
    }

    pub fn library_artists(&self) -> Vec<(ProviderId, ArtistSummary)> {
        self.library_providers(Capability::FollowedArtists)
            .into_iter()
            .filter_map(|pid| self.account(pid).map(|a| (pid, a)))
            .flat_map(|(pid, a)| a.followed_artists.iter().cloned().map(move |x| (pid, x)))
            .collect()
    }

    /// Platforms the user can create a playlist on right now.
    pub fn playlist_creators(&self) -> Vec<ProviderId> {
        self.library_providers(Capability::PlaylistWrite)
    }

    pub fn set_playlist_tab(&mut self, tab: PlaylistTab, cx: &mut Context<Self>) {
        self.playlist_tab = tab;
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    pub fn set_library_source(&mut self, source: Option<ProviderId>, cx: &mut Context<Self>) {
        self.library_source = source;
        cx.emit(AppEvent::Navigated);
        cx.notify();
    }

    // ------------------------------------------------------------------ likes

    pub fn is_liked(&self, track: &Track) -> bool {
        self.accounts
            .get(&track.key.provider)
            .is_some_and(|a| a.liked.contains(&a.provider.like_key(track.id())))
    }

    pub fn toggle_like(&mut self, track: &Track, cx: &mut Context<Self>) {
        let pid = track.key.provider;
        let requires_login = self.provider_caps(pid).requires_login;
        let Some(account) = self
            .accounts
            .get_mut(&pid)
            .filter(|a| !requires_login || a.user.is_some())
        else {
            cx.emit(AppEvent::Error(
                t!("state.login_required_provider", provider = pid.name()).into_owned(),
            ));
            return;
        };
        let id = track.id().to_string();
        let like_key = account.provider.like_key(&id);
        let like = !account.liked.contains(&like_key);
        // Optimistic update.
        if like {
            account.liked.insert(like_key.clone());
        } else {
            account.liked.remove(&like_key);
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
                tracks.retain(|t| p.like_key(t.id()) != like_key);
                tracks.insert(0, track.clone());
            } else {
                tracks.retain(|t| p.like_key(t.id()) != like_key);
            }
            page.tracks = Arc::new(tracks);
        }
        cx.notify();

        let rollback_key = like_key;
        self.io(
            cx,
            async move { p.set_liked(&id, like).await },
            move |this, res, cx| match res {
                Ok(()) => {
                    if pid == ProviderId::Bilibili {
                        // Persist the "Mono" folder id when created on first like.
                        this.persist_session(pid);
                    }
                    if pid != ProviderId::Local
                        && let Some(a) = this.accounts.get(&pid)
                    {
                        let liked: Vec<String> = a.liked.iter().cloned().collect();
                        let _ = this.db.save_collection(pid, "liked", &liked);
                        if let Some(liked_route) = a
                            .liked_playlist()
                            .map(|p| Route::Playlist(pid, p.id.clone()))
                            && let Some(Load::Ready(page)) = this.pages.get(&liked_route)
                            && let Some((p, cache_key)) = route_cache_key(&liked_route)
                        {
                            let _ = this
                                .db
                                .save_page(&cache_key, p, &CachedTrackPage::from(page));
                        }
                    }
                }
                Err(e) => {
                    if let Some(a) = this.accounts.get_mut(&pid) {
                        if like {
                            a.liked.remove(&rollback_key);
                        } else {
                            a.liked.insert(rollback_key);
                        }
                    }
                    cx.emit(AppEvent::Error(
                        t!("state.action_failed", error = e).into_owned(),
                    ));
                }
            },
        );
    }
}
