//! Local music folders, incremental scanning, online cover/lyrics enrichment, and local playlists.
use anyhow::Result;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Events;
use mono_core::{MusicProvider, ProviderId, SearchKind, SearchResults};
use mono_provider_local::{LOCAL_ALL_ID, LOCAL_LIKED_ID};
use rust_i18n::t;

use super::matching::{pick_best_online_match, serialize_lyrics_lrc};
use super::{AppEvent, AppState, Route};

/// Explorer starts one process per selected file; requests this close together
/// belong to the same selection.
const SHELL_BATCH_GAP: Duration = Duration::from_millis(1000);

/// Files waiting to be opened, handled strictly in order.
#[derive(Default)]
pub(super) struct OpenRequests {
    /// Paths, and whether they continue the previous request.
    waiting: VecDeque<(Vec<PathBuf>, bool)>,
    busy: bool,
    last_shell: Option<Instant>,
    /// The current batch is playing, so continuations can be appended.
    started: bool,
}

impl AppState {
    // ---------------------------------------------------------- opening files

    /// Play files, folders, CUE sheets or playlists without adding them to the
    /// library.
    pub fn open_files(&mut self, paths: Vec<PathBuf>, cx: &mut Events) {
        self.opening.last_shell = None;
        self.request_open(paths, false, cx);
    }

    /// Like [`Self::open_files`], merging the burst of requests Explorer sends
    /// for a multi-file selection into one queue.
    pub fn open_from_shell(&mut self, paths: Vec<PathBuf>, cx: &mut Events) {
        let now = Instant::now();
        let more = self
            .opening
            .last_shell
            .replace(now)
            .is_some_and(|last| now.duration_since(last) < SHELL_BATCH_GAP);
        self.request_open(paths, more, cx);
    }

    fn request_open(&mut self, paths: Vec<PathBuf>, more: bool, cx: &mut Events) {
        if paths.is_empty() {
            return;
        }
        self.opening.waiting.push_back((paths, more));
        self.open_next(cx);
    }

    fn open_next(&mut self, cx: &mut Events) {
        if self.opening.busy {
            return;
        }
        let Some((paths, more)) = self.opening.waiting.pop_front() else {
            return;
        };
        self.opening.busy = true;
        self.opening.started &= more;
        let local = self.local.clone();
        self.io(
            cx,
            async move { Ok(tokio::task::spawn_blocking(move || local.open_paths(&paths)).await?) },
            |this, result, cx| {
                this.opening.busy = false;
                match result {
                    Ok(tracks) if tracks.is_empty() => {
                        cx.emit(AppEvent::Error(t!("state.open_nothing").into_owned()));
                    }
                    Ok(tracks) if this.opening.started => this.append_opened(tracks, cx),
                    Ok(tracks) => {
                        this.opening.started = true;
                        if tracks.len() > 1 {
                            cx.emit(AppEvent::Notify(
                                t!("state.files_opened", count = tracks.len()).into_owned(),
                            ));
                        }
                        this.play_opened(tracks, cx);
                    }
                    Err(e) => cx.emit(AppEvent::Error(e.to_string())),
                }
                this.open_next(cx);
            },
        );
    }

    // ---------------------------------------------------------- local library

    pub fn save_smart_playlist(&mut self, name: &str, query: &str, cx: &mut Events) -> bool {
        match self.local.create_smart_playlist(name, query) {
            Ok(pl) => {
                self.sync_local_account(cx);
                self.navigate(Route::Playlist(ProviderId::LOCAL, pl.id), cx);
                true
            }
            Err(e) => {
                cx.emit(AppEvent::Error(e.to_string()));
                false
            }
        }
    }

    pub fn local_query_ids(&self, input: &str) -> Result<std::collections::HashSet<String>> {
        let query = mono_provider_local::LibraryQuery::parse(input)?;
        Ok(self.local.query_track_ids(&query))
    }

    pub fn import_local_playlist(&mut self, path: PathBuf, cx: &mut Events) {
        let local = self.local.clone();
        self.io(
            cx,
            async move { tokio::task::spawn_blocking(move || local.import_playlist(&path)).await? },
            |this, result, cx| match result {
                Ok((pl, skipped)) => {
                    cx.emit(AppEvent::Notify(
                        t!(
                            "tracks.playlist_transferred",
                            count = pl.track_ids.len(),
                            skipped = skipped
                        )
                        .into_owned(),
                    ));
                    this.sync_local_account(cx);
                    this.navigate(Route::Playlist(ProviderId::LOCAL, pl.id), cx);
                }
                Err(e) => cx.emit(AppEvent::Error(e.to_string())),
            },
        );
    }

    pub fn edit_local_tags(
        &mut self,
        ids: Vec<String>,
        patch: mono_provider_local::TagPatch,
        cx: &mut Events,
    ) -> bool {
        if self.local_scanning {
            return false;
        }
        self.local_scanning = true;
        let local = self.local.clone();
        self.io(cx, async move { Ok(tokio::task::spawn_blocking(move || local.edit_tags(&ids, &patch)).await?) }, |this, result, cx| {
            this.local_scanning = false;
            match result {
                Ok((count, skipped, error)) => {
                    cx.emit(AppEvent::Notify(t!("tracks.playlist_transferred", count = count, skipped = skipped).into_owned()));
                    if let Some(error) = error { cx.emit(AppEvent::Error(error)); }
                    if count > 0 { this.rescan_local(cx); }
                }
                Err(e) => cx.emit(AppEvent::Error(e.to_string())),
            }
            cx.notify();
        });
        cx.notify();
        true
    }

    pub fn export_local_playlist(&mut self, id: String, mut path: PathBuf, cx: &mut Events) {
        if path.extension().is_none() {
            path.set_extension("m3u8");
        }
        let local = self.local.clone();
        self.io(cx, async move { tokio::task::spawn_blocking(move || local.export_playlist(&id, &path)).await? }, |_, result, cx| {
            match result {
                Ok((count, skipped)) => cx.emit(AppEvent::Notify(t!("tracks.playlist_transferred", count = count, skipped = skipped).into_owned())),
                Err(e) => cx.emit(AppEvent::Error(e.to_string())),
            }
        });
    }

    pub fn add_local_folders(&mut self, folders: Vec<PathBuf>, cx: &mut Events) {
        if folders.is_empty() {
            return;
        }
        self.local_folders = self.local.add_folders(folders);
        cx.emit(AppEvent::Notify(
            t!("state.local_folder_added").into_owned(),
        ));
        self.rescan_local(cx);
        cx.notify();
    }

    pub fn remove_local_folder(&mut self, folder: PathBuf, cx: &mut Events) {
        self.local_folders = self.local.remove_folder(&folder);
        cx.emit(AppEvent::Notify(
            t!("state.local_folder_removed").into_owned(),
        ));
        self.rescan_local(cx);
        cx.notify();
    }

    pub fn scan_local_loudness(&mut self, cx: &mut Events) {
        if self.local_scanning {
            return;
        }
        self.local_scanning = true;
        let local = self.local.clone();
        self.io(
            cx,
            async move { tokio::task::spawn_blocking(move || local.scan_loudness()).await? },
            |this, res, cx| {
                this.local_scanning = false;
                match res {
                    Ok((done, skipped)) => cx.emit(AppEvent::Notify(
                        t!("state.loudness_scanned", done = done, skipped = skipped).into_owned(),
                    )),
                    Err(e) => cx.emit(AppEvent::Error(
                        t!("state.local_scan_failed", error = e).into_owned(),
                    )),
                }
                this.rescan_local(cx);
            },
        );
        cx.notify();
    }

    pub fn rescan_local(&mut self, cx: &mut Events) {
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
                        if this.playback.loaded_generation.is_none()
                            && this
                                .current_track()
                                .is_some_and(|t| t.key.provider == ProviderId::LOCAL)
                        {
                            this.restore_track_metadata(cx);
                        }
                        this.start_local_enrichment(cx);
                    }
                    Err(e) => cx.emit(AppEvent::Error(
                        t!("state.local_scan_failed", error = e).into_owned(),
                    )),
                }
            },
        );
        cx.notify();
    }

    pub(super) fn sync_local_account(&mut self, cx: &mut Events) {
        self.local_playlists = self.local.custom_playlists();
        let Some(p) = self.provider(ProviderId::LOCAL) else {
            return;
        };
        let p2 = p.clone();
        self.io(
            cx,
            async move { p2.user_playlists("local").await },
            |this, res, _| {
                if let (Ok(list), Some(a)) = (res, this.accounts.get_mut(&ProviderId::LOCAL)) {
                    a.playlists = list;
                }
            },
        );
        let p3 = p.clone();
        self.io(
            cx,
            async move { p3.liked_track_ids("local").await },
            |this, res, _| {
                if let (Ok(ids), Some(a)) = (res, this.accounts.get_mut(&ProviderId::LOCAL)) {
                    a.liked = ids.into_iter().collect();
                }
            },
        );
        self.reload_collections(ProviderId::LOCAL, p, cx);
    }

    /// Background online enrichment for local tracks missing cover or lyrics.
    /// Results are cached in Mono's data directory; user music files are never modified.
    fn start_local_enrichment(&mut self, cx: &mut Events) {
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
                    cx.emit(AppEvent::Notify(
                        t!("state.local_enriched", count = n).into_owned(),
                    ));
                }
            },
        );
    }

    pub fn rename_local_playlist(
        &mut self,
        id: String,
        new_name: String,
        cx: &mut Events,
    ) -> Result<()> {
        self.local.rename_playlist(&id, &new_name)?;
        self.invalidate_local_pages(cx);
        self.sync_local_account(cx);
        cx.emit(AppEvent::Notify(
            t!("state.playlist_renamed", name = new_name.trim()).into_owned(),
        ));
        cx.notify();
        Ok(())
    }

    pub fn delete_local_playlist(&mut self, id: String, cx: &mut Events) {
        if let Err(e) = self.local.delete_playlist(&id) {
            cx.emit(AppEvent::Error(
                t!("state.delete_failed", error = e).into_owned(),
            ));
            return;
        }
        if self.route == Route::Playlist(ProviderId::LOCAL, id.clone()) {
            self.route = Route::Playlist(ProviderId::LOCAL, LOCAL_ALL_ID.into());
            self.ensure_loaded(&self.route.clone(), true, cx);
            cx.emit(AppEvent::Navigated);
        }
        self.invalidate_local_pages(cx);
        self.sync_local_account(cx);
        cx.emit(AppEvent::Notify(
            t!("state.local_playlist_deleted").into_owned(),
        ));
        cx.notify();
    }

    pub fn add_track_to_local_playlist(
        &mut self,
        playlist_id: &str,
        track_id: &str,
        cx: &mut Events,
    ) {
        let pl_name = self
            .local_playlists
            .iter()
            .find(|p| p.id == playlist_id)
            .map(|p| p.name.clone());
        match self.local.add_track_to_playlist(playlist_id, track_id) {
            Ok(true) => {
                self.invalidate_local_pages(cx);
                self.sync_local_account(cx);
                let msg = match pl_name {
                    Some(name) => t!("state.added_to_playlist", name = name).into_owned(),
                    None => t!("state.added_to_local_playlist").into_owned(),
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

    pub fn remove_track_from_local_playlist(
        &mut self,
        playlist_id: &str,
        track_id: &str,
        cx: &mut Events,
    ) {
        match self.local.remove_track_from_playlist(playlist_id, track_id) {
            Ok(()) => {
                self.invalidate_local_pages(cx);
                self.sync_local_account(cx);
                cx.emit(AppEvent::Notify(
                    t!("state.removed_from_local_playlist").into_owned(),
                ));
            }
            Err(e) => cx.emit(AppEvent::Error(
                t!("state.remove_failed", error = e).into_owned(),
            )),
        }
        cx.notify();
    }

    pub fn is_custom_local_playlist(id: &str) -> bool {
        id != LOCAL_ALL_ID && id != LOCAL_LIKED_ID
    }

    /// Build the hierarchical folder tree of all scanned local audio files.
    pub fn local_folder_tree(&self) -> Vec<mono_provider_local::LocalFolderNode> {
        self.local.folder_tree()
    }

    /// List local tracks inside `dir` (optionally including nested subfolders).
    pub fn local_tracks_in_folder(
        &self,
        dir: &std::path::Path,
        recursive: bool,
    ) -> Vec<mono_core::Track> {
        self.local.tracks_in_folder(dir, recursive)
    }

    /// Detailed audio & file metadata for a local track.
    pub fn local_track_details(
        &self,
        track_id: &str,
    ) -> Option<mono_provider_local::LocalTrackDetails> {
        self.local.track_details(track_id)
    }

    pub fn local_format(&self, id: &str) -> Option<String> {
        self.local.cached_format(id)
    }
}
