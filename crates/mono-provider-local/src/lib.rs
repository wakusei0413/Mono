//! Local music library provider for Mono.
//!
//! Scans configured folders (with `.cue` sheet splitting, `lofty` metadata,
//! embedded/sidecar cover art & `.lrc` lyrics, and filesystem auto-watching),
//! manages local likes and custom local playlists, and caches online-matched
//! covers/lyrics inside Mono's own data directory without modifying user files.

pub mod cue;
mod scanner;
mod store;
mod watcher;
rust_i18n::i18n!("locales", fallback = "en");

use rust_i18n::t;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use mono_core::{
    AlbumSummary, ArtistSummary, Capabilities, Capability, Database, Lyrics, MusicProvider,
    PlaybackRoute, Playlist, PlaylistSummary, ProviderCapabilities, ProviderId, Quality,
    SearchKind, SearchPage, SearchResults, StreamSource, Track, UserProfile,
};

/// The local library: its albums and artists stand in for "saved albums" and
/// "followed artists". No home, daily feed or comments.
const FEATURES: Capabilities = Capabilities::of(&[
    Capability::UserPlaylists,
    Capability::LikedTracks,
    Capability::Like,
    Capability::SavedAlbums,
    Capability::FollowedArtists,
    Capability::Albums,
    Capability::Artists,
    Capability::ArtistAlbums,
    Capability::Lyrics,
    Capability::Qualities,
    Capability::PlaylistWrite,
]);
use parking_lot::RwLock;

use scanner::ScannedTrack;
use store::LibraryStore;
pub use store::{EnrichedMeta, LocalPlaylist};
use watcher::FolderWatcher;

pub const LOCAL_ALL_ID: &str = "local-all";
pub const LOCAL_LIKED_ID: &str = "local-liked";

struct Inner {
    store: LibraryStore,
    tracks: Vec<ScannedTrack>,
    by_id: HashMap<String, usize>,
    watcher: FolderWatcher,
}

pub struct LocalProvider {
    db: Arc<Database>,
    inner: RwLock<Inner>,
}

impl Default for LocalProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalProvider {
    pub fn new() -> Self {
        Self::with_db(Database::shared())
    }

    pub fn with_db(db: Arc<Database>) -> Self {
        let store = LibraryStore::load(&db);
        let tracks: Vec<ScannedTrack> = db
            .local_load_tracks()
            .into_iter()
            .map(ScannedTrack::from)
            .collect();
        let mut by_id = HashMap::with_capacity(tracks.len());
        for (i, t) in tracks.iter().enumerate() {
            by_id.insert(t.track.id().to_string(), i);
        }
        let mut watcher = FolderWatcher::new();
        watcher.sync_folders(&store.folders);
        Self {
            db,
            inner: RwLock::new(Inner {
                store,
                tracks,
                by_id,
                watcher,
            }),
        }
    }

    pub fn folders(&self) -> Vec<PathBuf> {
        self.inner.read().store.folders.clone()
    }

    pub fn track_count(&self) -> usize {
        self.inner.read().tracks.len()
    }

    pub fn add_folders(&self, new_folders: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut inner = self.inner.write();
        if let Err(e) = inner.store.add_folders(&self.db, &new_folders) {
            log::warn!("save local folders failed: {e}");
        }
        let folders = inner.store.folders.clone();
        inner.watcher.sync_folders(&folders);
        folders
    }

    pub fn remove_folder(&self, folder: &Path) -> Vec<PathBuf> {
        let mut inner = self.inner.write();
        if let Err(e) = inner.store.remove_folder(&self.db, folder) {
            log::warn!("remove local folder failed: {e}");
        }
        let folders = inner.store.folders.clone();
        inner.watcher.sync_folders(&folders);
        folders
    }

    /// Incrementally scan all configured folders (blocking I/O; run on a background thread).
    /// Unchanged files reuse their cached SQLite index without re-opening audio tags.
    pub fn rescan_blocking(&self) -> usize {
        let (folders, cached) = {
            let inner = self.inner.read();
            (inner.store.folders.clone(), inner.tracks.clone())
        };
        let outcome = scanner::scan_folders_incremental(&folders, &cached);
        let count = outcome.tracks.len();
        log::info!(
            "local scan: {count} tracks (reused {}, reparsed {}, changed={})",
            outcome.reused,
            outcome.reparsed,
            outcome.changed
        );
        if outcome.changed {
            let records: Vec<_> = outcome.tracks.iter().map(ScannedTrack::to_record).collect();
            if let Err(e) = self.db.local_replace_tracks(&records) {
                log::warn!("persist local track index failed: {e}");
            }
        }
        let mut by_id = HashMap::with_capacity(count);
        for (i, t) in outcome.tracks.iter().enumerate() {
            by_id.insert(t.track.id().to_string(), i);
        }
        let mut inner = self.inner.write();
        inner.tracks = outcome.tracks;
        inner.by_id = by_id;
        count
    }

    /// Returns `true` if the folder watcher observed settled changes.
    pub fn take_watch_dirty(&self) -> bool {
        self.inner.read().watcher.take_ready()
    }

    /// Return tracks missing either local cover or local lyrics that haven't
    /// been attempted for online enrichment yet.
    pub fn tracks_needing_enrichment(&self) -> Vec<(Track, bool, bool)> {
        let inner = self.inner.read();
        inner
            .tracks
            .iter()
            .filter_map(|st| {
                let id = st.track.id();
                let cached = inner.store.enrichment.get(id);
                if cached.is_some_and(|e| e.attempted) {
                    return None;
                }
                let need_cover =
                    !st.has_local_cover && cached.and_then(|e| e.cover_url.as_ref()).is_none();
                let need_lyrics =
                    !st.has_local_lyrics && cached.and_then(|e| e.lrc.as_ref()).is_none();
                if need_cover || need_lyrics {
                    Some((st.track.clone(), need_cover, need_lyrics))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Store online-matched cover/lyrics in Mono's cache (never writes to user folders).
    pub fn save_enrichment(
        &self,
        track_id: &str,
        cover_url: Option<String>,
        lrc: Option<String>,
        tlyric: Option<String>,
    ) {
        let mut inner = self.inner.write();
        if let Err(e) = inner
            .store
            .upsert_enrichment(&self.db, track_id, cover_url, lrc, tlyric)
        {
            log::warn!("save local enrichment failed: {e}");
        }
    }

    // -------------------------------------------------------- custom playlists

    pub fn custom_playlists(&self) -> Vec<LocalPlaylist> {
        self.inner.read().store.playlists.clone()
    }

    pub fn create_playlist(&self, name: &str) -> Result<LocalPlaylist> {
        let name = name.trim();
        if name.is_empty() {
            bail!(t!("error.playlist_name_empty").into_owned());
        }
        let mut inner = self.inner.write();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let pl = LocalPlaylist {
            id: format!("local-pl-{ts}"),
            name: name.to_string(),
            track_ids: Vec::new(),
        };
        inner.store.create_playlist(&self.db, pl.clone())?;
        Ok(pl)
    }

    pub fn rename_playlist(&self, id: &str, new_name: &str) -> Result<()> {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            bail!(t!("error.playlist_name_empty").into_owned());
        }
        let mut inner = self.inner.write();
        if !inner.store.rename_playlist(&self.db, id, new_name)? {
            bail!(t!("error.playlist_missing").into_owned());
        }
        Ok(())
    }

    pub fn delete_playlist(&self, id: &str) -> Result<()> {
        let mut inner = self.inner.write();
        inner.store.delete_playlist(&self.db, id)
    }

    pub fn add_track_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<bool> {
        let mut inner = self.inner.write();
        inner
            .store
            .add_track_to_playlist(&self.db, playlist_id, track_id)?
            .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))
    }

    pub fn remove_track_from_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        let mut inner = self.inner.write();
        if !inner
            .store
            .remove_track_from_playlist(&self.db, playlist_id, track_id)?
        {
            bail!(t!("error.playlist_missing").into_owned());
        }
        Ok(())
    }

    // ----------------------------------------------------------- view helpers

    fn resolved_track(inner: &Inner, st: &ScannedTrack) -> Track {
        let mut t = st.track.clone();
        if t.album.cover_url.is_none()
            && let Some(cover) = inner
                .store
                .enrichment
                .get(t.id())
                .and_then(|e| e.cover_url.clone())
        {
            t.album.cover_url = Some(cover);
        }
        t
    }

    pub fn all_tracks(&self) -> Vec<Track> {
        let inner = self.inner.read();
        inner
            .tracks
            .iter()
            .map(|st| Self::resolved_track(&inner, st))
            .collect()
    }

    fn build_albums(inner: &Inner) -> Vec<AlbumSummary> {
        let mut map: HashMap<String, (String, String, Option<String>, u64)> = HashMap::new();
        for st in &inner.tracks {
            let t = Self::resolved_track(inner, st);
            let entry = map.entry(t.album.id.clone()).or_insert_with(|| {
                (
                    t.album.name.clone(),
                    t.artist_names(),
                    t.album.cover_url.clone(),
                    0,
                )
            });
            if entry.2.is_none() && t.album.cover_url.is_some() {
                entry.2 = t.album.cover_url.clone();
            }
            entry.3 += 1;
        }
        let mut list: Vec<AlbumSummary> = map
            .into_iter()
            .map(
                |(id, (name, artist_name, cover_url, track_count))| AlbumSummary {
                    id,
                    name,
                    cover_url,
                    artist_name,
                    track_count,
                },
            )
            .collect();
        list.sort_by_key(|a| a.name.to_lowercase());
        list
    }

    fn build_artists(inner: &Inner) -> Vec<ArtistSummary> {
        let mut map: HashMap<String, (String, Option<String>, HashSet<String>)> = HashMap::new();
        for st in &inner.tracks {
            let t = Self::resolved_track(inner, st);
            for a in &t.artists {
                let entry = map
                    .entry(a.id.clone())
                    .or_insert_with(|| (a.name.clone(), t.album.cover_url.clone(), HashSet::new()));
                if entry.1.is_none() && t.album.cover_url.is_some() {
                    entry.1 = t.album.cover_url.clone();
                }
                entry.2.insert(t.album.id.clone());
            }
        }
        let mut list: Vec<ArtistSummary> = map
            .into_iter()
            .map(|(id, (name, avatar_url, albums))| ArtistSummary {
                id,
                name,
                avatar_url,
                album_count: albums.len() as u64,
                description: None,
            })
            .collect();
        list.sort_by_key(|a| a.name.to_lowercase());
        list
    }

    fn build_playlists(inner: &Inner) -> Vec<PlaylistSummary> {
        let local_user = UserProfile {
            id: "local".into(),
            nickname: t!("fallback.local_user").into_owned(),
            avatar_url: None,
        };
        let mut out = Vec::new();
        // Liked local songs playlist (marked `is_liked: true`).
        let liked_count = inner
            .store
            .liked_ids
            .iter()
            .filter(|id| inner.by_id.contains_key(*id))
            .count() as u64;
        let liked_cover = inner
            .store
            .liked_ids
            .iter()
            .find_map(|id| inner.by_id.get(id))
            .and_then(|&ix| {
                Self::resolved_track(inner, &inner.tracks[ix])
                    .album
                    .cover_url
            });
        out.push(PlaylistSummary {
            id: LOCAL_LIKED_ID.into(),
            name: t!("fallback.liked_playlist").into_owned(),
            cover_url: liked_cover,
            play_count: 0,
            track_count: liked_count,
            creator: Some(local_user.clone()),
            is_liked: true,
        });

        // Custom local playlists.
        for pl in &inner.store.playlists {
            let count = pl
                .track_ids
                .iter()
                .filter(|id| inner.by_id.contains_key(*id))
                .count() as u64;
            let cover = pl
                .track_ids
                .iter()
                .find_map(|id| inner.by_id.get(id))
                .and_then(|&ix| {
                    Self::resolved_track(inner, &inner.tracks[ix])
                        .album
                        .cover_url
                });
            out.push(PlaylistSummary {
                id: pl.id.clone(),
                name: pl.name.clone(),
                cover_url: cover,
                play_count: 0,
                track_count: count,
                creator: Some(local_user.clone()),
                is_liked: false,
            });
        }
        out
    }
}

#[async_trait]
impl MusicProvider for LocalProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Local
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            requires_login: false,
            login_methods: &[],
            features: FEATURES,
        }
    }

    fn export_session(&self) -> Option<String> {
        None
    }

    fn import_session(&self, _session: &str) {}

    fn is_logged_in(&self) -> bool {
        true
    }

    fn logout(&self) {}

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        Ok(Some(UserProfile {
            id: "local".into(),
            nickname: t!("fallback.local_user").into_owned(),
            avatar_url: None,
        }))
    }

    async fn user_playlists(&self, _user_id: &str) -> Result<Vec<PlaylistSummary>> {
        let inner = self.inner.read();
        Ok(Self::build_playlists(&inner))
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        let inner = self.inner.read();
        let local_user = UserProfile {
            id: "local".into(),
            nickname: t!("fallback.local_user").into_owned(),
            avatar_url: None,
        };
        if id == LOCAL_ALL_ID {
            let tracks: Vec<Track> = inner
                .tracks
                .iter()
                .map(|st| Self::resolved_track(&inner, st))
                .collect();
            let cover_url = tracks.iter().find_map(|t| t.album.cover_url.clone());
            return Ok(Playlist {
                summary: PlaylistSummary {
                    id: LOCAL_ALL_ID.into(),
                    name: t!("fallback.all_music").into_owned(),
                    cover_url,
                    play_count: 0,
                    track_count: tracks.len() as u64,
                    creator: Some(local_user),
                    is_liked: false,
                },
                description: None,
                tracks,
            });
        }
        if id == LOCAL_LIKED_ID {
            let tracks: Vec<Track> = inner
                .store
                .liked_ids
                .iter()
                .filter_map(|tid| inner.by_id.get(tid))
                .map(|&ix| Self::resolved_track(&inner, &inner.tracks[ix]))
                .collect();
            let cover_url = tracks.iter().find_map(|t| t.album.cover_url.clone());
            return Ok(Playlist {
                summary: PlaylistSummary {
                    id: LOCAL_LIKED_ID.into(),
                    name: t!("fallback.liked_playlist").into_owned(),
                    cover_url,
                    play_count: 0,
                    track_count: tracks.len() as u64,
                    creator: Some(local_user),
                    is_liked: true,
                },
                description: None,
                tracks,
            });
        }
        let pl = inner
            .store
            .playlists
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| anyhow!(t!("error.playlist_missing").into_owned()))?;
        let tracks: Vec<Track> = pl
            .track_ids
            .iter()
            .filter_map(|tid| inner.by_id.get(tid))
            .map(|&ix| Self::resolved_track(&inner, &inner.tracks[ix]))
            .collect();
        let cover_url = tracks.iter().find_map(|t| t.album.cover_url.clone());
        Ok(Playlist {
            summary: PlaylistSummary {
                id: pl.id.clone(),
                name: pl.name.clone(),
                cover_url,
                play_count: 0,
                track_count: tracks.len() as u64,
                creator: Some(local_user),
                is_liked: false,
            },
            description: None,
            tracks,
        })
    }

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        let q = keyword.trim().to_lowercase();
        let inner = self.inner.read();
        let skip = offset as usize;
        let take = limit as usize;

        Ok(match kind {
            SearchKind::Tracks => {
                let matched: Vec<Track> = inner
                    .tracks
                    .iter()
                    .map(|st| Self::resolved_track(&inner, st))
                    .filter(|t| {
                        t.name.to_lowercase().contains(&q)
                            || t.album.name.to_lowercase().contains(&q)
                            || t.artist_names().to_lowercase().contains(&q)
                    })
                    .collect();
                let total = matched.len() as u64;
                SearchPage {
                    total,
                    results: SearchResults::Tracks(
                        matched.into_iter().skip(skip).take(take).collect(),
                    ),
                }
            }
            SearchKind::Playlists => {
                let matched: Vec<PlaylistSummary> = Self::build_playlists(&inner)
                    .into_iter()
                    .filter(|p| p.name.to_lowercase().contains(&q))
                    .collect();
                let total = matched.len() as u64;
                SearchPage {
                    total,
                    results: SearchResults::Playlists(
                        matched.into_iter().skip(skip).take(take).collect(),
                    ),
                }
            }
            SearchKind::Albums => {
                let matched: Vec<AlbumSummary> = Self::build_albums(&inner)
                    .into_iter()
                    .filter(|a| {
                        a.name.to_lowercase().contains(&q)
                            || a.artist_name.to_lowercase().contains(&q)
                    })
                    .collect();
                let total = matched.len() as u64;
                SearchPage {
                    total,
                    results: SearchResults::Albums(
                        matched.into_iter().skip(skip).take(take).collect(),
                    ),
                }
            }
            SearchKind::Artists => {
                let matched: Vec<ArtistSummary> = Self::build_artists(&inner)
                    .into_iter()
                    .filter(|a| a.name.to_lowercase().contains(&q))
                    .collect();
                let total = matched.len() as u64;
                SearchPage {
                    total,
                    results: SearchResults::Artists(
                        matched.into_iter().skip(skip).take(take).collect(),
                    ),
                }
            }
        })
    }

    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        let inner = self.inner.read();
        let tracks: Vec<Track> = inner
            .tracks
            .iter()
            .filter(|st| st.track.album.id == id)
            .map(|st| Self::resolved_track(&inner, st))
            .collect();
        let first = tracks
            .first()
            .ok_or_else(|| anyhow!(t!("error.album_missing").into_owned()))?;
        let summary = AlbumSummary {
            id: first.album.id.clone(),
            name: first.album.name.clone(),
            cover_url: tracks.iter().find_map(|t| t.album.cover_url.clone()),
            artist_name: first.artist_names(),
            track_count: tracks.len() as u64,
        };
        Ok((summary, tracks))
    }

    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        let inner = self.inner.read();
        let tracks: Vec<Track> = inner
            .tracks
            .iter()
            .filter(|st| st.track.artists.iter().any(|a| a.id == id))
            .map(|st| Self::resolved_track(&inner, st))
            .collect();
        let name = tracks
            .iter()
            .flat_map(|t| t.artists.iter())
            .find(|a| a.id == id)
            .map(|a| a.name.clone())
            .ok_or_else(|| anyhow!(t!("error.artist_missing").into_owned()))?;
        let albums: HashSet<&str> = tracks.iter().map(|t| t.album.id.as_str()).collect();
        let summary = ArtistSummary {
            id: id.to_string(),
            name,
            avatar_url: tracks.iter().find_map(|t| t.album.cover_url.clone()),
            album_count: albums.len() as u64,
            description: None,
        };
        Ok((summary, tracks))
    }

    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        let inner = self.inner.read();
        let mut map: HashMap<String, (String, String, Option<String>, u64)> = HashMap::new();
        for st in &inner.tracks {
            if !st.track.artists.iter().any(|a| a.id == id) {
                continue;
            }
            let t = Self::resolved_track(&inner, st);
            let entry = map.entry(t.album.id.clone()).or_insert_with(|| {
                (
                    t.album.name.clone(),
                    t.artist_names(),
                    t.album.cover_url.clone(),
                    0,
                )
            });
            if entry.2.is_none() && t.album.cover_url.is_some() {
                entry.2 = t.album.cover_url.clone();
            }
            entry.3 += 1;
        }
        let mut list: Vec<AlbumSummary> = map
            .into_iter()
            .map(
                |(id, (name, artist_name, cover_url, track_count))| AlbumSummary {
                    id,
                    name,
                    cover_url,
                    artist_name,
                    track_count,
                },
            )
            .collect();
        list.sort_by_key(|a| a.name.to_lowercase());
        Ok(list)
    }

    async fn stream(&self, track_id: &str, _quality: Quality) -> Result<PlaybackRoute> {
        let inner = self.inner.read();
        let &ix = inner
            .by_id
            .get(track_id)
            .ok_or_else(|| anyhow!(t!("error.track_missing").into_owned()))?;
        let st = &inner.tracks[ix];
        if !st.path.is_file() {
            bail!(t!("error.file_missing", path = st.path.display()).into_owned());
        }
        Ok(PlaybackRoute::Stream(StreamSource {
            url: st.path.to_string_lossy().into_owned(),
            expires_at: None,
            bitrate: st.bitrate,
            size: st.size,
            format: st.format.clone(),
            trial: false,
            quality: Some(st.quality),
            headers: Vec::new(),
            range_start_ms: st.range_start_ms,
            range_end_ms: st.range_end_ms,
            duration_ms: None,
            gain_mb: replay_gain_tag(&st.path),
        }))
    }

    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>> {
        let inner = self.inner.read();
        if let Some(&ix) = inner.by_id.get(track_id) {
            return Ok(vec![inner.tracks[ix].quality]);
        }
        Ok(Vec::new())
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let inner = self.inner.read();
        let Some(&ix) = inner.by_id.get(track_id) else {
            return Ok(Lyrics::default());
        };
        let st = &inner.tracks[ix];
        // 1. Embedded lyrics tag.
        if let Some(raw) = &st.embedded_lyrics {
            let parsed = Lyrics::from_lrc(raw, None);
            if !parsed.is_empty() {
                return Ok(parsed);
            }
        }
        // 2. Sidecar .lrc file.
        if let Some(lrc_path) = &st.sidecar_lrc
            && let Ok(bytes) = std::fs::read(lrc_path)
        {
            let text = cue::decode_text(&bytes);
            let parsed = Lyrics::from_lrc(&text, None);
            if !parsed.is_empty() {
                return Ok(parsed);
            }
        }
        // 3. Cached online-matched lyrics.
        if let Some(enriched) = inner.store.enrichment.get(track_id)
            && let Some(lrc) = &enriched.lrc
        {
            return Ok(Lyrics::from_lrc(lrc, enriched.tlyric.as_deref()));
        }
        Ok(Lyrics::default())
    }

    async fn liked_track_ids(&self, _user_id: &str) -> Result<Vec<String>> {
        Ok(self.inner.read().store.liked_ids.clone())
    }

    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        let mut inner = self.inner.write();
        inner.store.set_liked(&self.db, track_id, liked)
    }

    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        let inner = self.inner.read();
        Ok(Self::build_albums(&inner))
    }

    async fn set_album_saved(&self, _album_id: &str, _saved: bool) -> Result<()> {
        Ok(())
    }

    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        let inner = self.inner.read();
        Ok(Self::build_artists(&inner))
    }

    async fn set_artist_followed(&self, _artist_id: &str, _followed: bool) -> Result<()> {
        Ok(())
    }

    async fn create_playlist(&self, name: &str) -> Result<PlaylistSummary> {
        let pl = LocalProvider::create_playlist(self, name)?;
        Ok(PlaylistSummary {
            id: pl.id,
            name: pl.name,
            cover_url: None,
            play_count: 0,
            track_count: 0,
            creator: Some(UserProfile {
                id: "local".into(),
                nickname: t!("fallback.local_user").into_owned(),
                avatar_url: None,
            }),
            is_liked: false,
        })
    }

    async fn add_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        if !LocalProvider::add_track_to_playlist(self, playlist_id, track_id)? {
            bail!(t!("error.track_already_in_playlist").into_owned());
        }
        Ok(())
    }

    async fn remove_from_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        LocalProvider::remove_track_from_playlist(self, playlist_id, track_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_persists_tracks_playlists_and_incremental_scan() {
        let root = std::env::temp_dir().join(format!(
            "mono-local-sqlite-test-{}-{}",
            std::process::id(),
            mono_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let song_a = root.join("Artist A - Song One.mp3");
        std::fs::write(&song_a, b"not-a-real-mp3-but-valid-filename").unwrap();

        let db = Arc::new(Database::open_in_memory().unwrap());
        let provider = LocalProvider::with_db(db.clone());
        provider.add_folders(vec![root.clone()]);
        assert_eq!(provider.rescan_blocking(), 1);

        let tracks = provider.all_tracks();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].name, "Song One");
        let track_id = tracks[0].id().to_string();

        // Incremental scan with no filesystem changes should reuse cached entry.
        let cached = provider.inner.read().tracks.clone();
        let outcome = scanner::scan_folders_incremental(&[root.clone()], &cached);
        assert_eq!(outcome.tracks.len(), 1);
        assert_eq!(outcome.reused, 1);
        assert_eq!(outcome.reparsed, 0);
        assert!(!outcome.changed);

        // Create playlist & save enrichment.
        let pl = provider.create_playlist("Local Favs").unwrap();
        assert!(provider.add_track_to_playlist(&pl.id, &track_id).unwrap());
        provider.save_enrichment(
            &track_id,
            Some("https://example.com/cover.jpg".into()),
            Some("[00:01.00]Line".into()),
            None,
        );

        // Fresh provider instance backed by the same DB loads tracks immediately without rescanning!
        let reloaded = LocalProvider::with_db(db.clone());
        assert_eq!(reloaded.track_count(), 1);
        let reloaded_tracks = reloaded.all_tracks();
        assert_eq!(
            reloaded_tracks[0].album.cover_url.as_deref(),
            Some("https://example.com/cover.jpg")
        );
        let pls = reloaded.custom_playlists();
        assert_eq!(pls.len(), 1);
        assert_eq!(pls[0].name, "Local Favs");
        assert_eq!(pls[0].track_ids, vec![track_id]);

        // Adding a second file triggers reparsing only the new file.
        let song_b = root.join("Artist B - Song Two.flac");
        std::fs::write(&song_b, b"dummy").unwrap();
        let cached = reloaded.inner.read().tracks.clone();
        let outcome2 = scanner::scan_folders_incremental(&[root.clone()], &cached);
        assert_eq!(outcome2.tracks.len(), 2);
        assert_eq!(outcome2.reused, 1);
        assert_eq!(outcome2.reparsed, 1);
        assert!(outcome2.changed);

        let _ = std::fs::remove_dir_all(&root);
    }
}

/// `REPLAYGAIN_TRACK_GAIN` / `_PEAK` of a file, as [`StreamSource::gain_mb`].
fn replay_gain_tag(path: &std::path::Path) -> Option<i32> {
    use lofty::file::TaggedFileExt as _;
    use lofty::tag::ItemKey;
    let file = lofty::read_from_path(path).ok()?;
    let tag = file.primary_tag().or_else(|| file.first_tag())?;
    let num = |key: &ItemKey| -> Option<f32> {
        let raw = tag.get_string(key)?;
        raw.trim()
            .trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace())
            .trim()
            .parse::<f32>()
            .ok()
    };
    let gain = num(&ItemKey::ReplayGainTrackGain)?;
    mono_core::replay_gain_mb(gain, num(&ItemKey::ReplayGainTrackPeak))
}
