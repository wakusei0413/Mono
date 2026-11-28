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

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use mono_core::{
    AlbumSummary, ArtistSummary, Comment, CommentPage, HomeSection, Lyrics, MusicProvider,
    Playlist, PlaylistSummary, ProviderCapabilities, ProviderId, QrLogin, QrStatus, Quality,
    SearchKind, SearchPage, SearchResults, StreamInfo, Track, UserProfile,
};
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
    inner: RwLock<Inner>,
}

impl Default for LocalProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalProvider {
    pub fn new() -> Self {
        let store = LibraryStore::load();
        let mut watcher = FolderWatcher::new();
        watcher.sync_folders(&store.folders);
        Self {
            inner: RwLock::new(Inner {
                store,
                tracks: Vec::new(),
                by_id: HashMap::new(),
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
        for f in new_folders {
            if f.is_dir() && !inner.store.folders.contains(&f) {
                inner.store.folders.push(f);
            }
        }
        let folders = inner.store.folders.clone();
        inner.watcher.sync_folders(&folders);
        let _ = inner.store.save();
        folders
    }

    pub fn remove_folder(&self, folder: &PathBuf) -> Vec<PathBuf> {
        let mut inner = self.inner.write();
        inner.store.folders.retain(|f| f != folder);
        let folders = inner.store.folders.clone();
        inner.watcher.sync_folders(&folders);
        let _ = inner.store.save();
        folders
    }

    /// Scan all configured folders (blocking I/O; run on a background thread).
    pub fn rescan_blocking(&self) -> usize {
        let folders = self.folders();
        let scanned = scanner::scan_folders(&folders);
        let count = scanned.len();
        let mut by_id = HashMap::with_capacity(count);
        for (i, t) in scanned.iter().enumerate() {
            by_id.insert(t.track.id().to_string(), i);
        }
        let mut inner = self.inner.write();
        inner.tracks = scanned;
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
        let entry = inner
            .store
            .enrichment
            .entry(track_id.to_string())
            .or_default();
        if cover_url.is_some() {
            entry.cover_url = cover_url;
        }
        if lrc.is_some() {
            entry.lrc = lrc;
        }
        if tlyric.is_some() {
            entry.tlyric = tlyric;
        }
        entry.attempted = true;
        let _ = inner.store.save();
    }

    // -------------------------------------------------------- custom playlists

    pub fn custom_playlists(&self) -> Vec<LocalPlaylist> {
        self.inner.read().store.playlists.clone()
    }

    pub fn create_playlist(&self, name: &str) -> Result<LocalPlaylist> {
        let name = name.trim();
        if name.is_empty() {
            bail!("歌单名称不能为空");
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
        inner.store.playlists.push(pl.clone());
        inner.store.save()?;
        Ok(pl)
    }

    pub fn rename_playlist(&self, id: &str, new_name: &str) -> Result<()> {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            bail!("歌单名称不能为空");
        }
        let mut inner = self.inner.write();
        let pl = inner
            .store
            .playlists
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| anyhow!("本地歌单不存在"))?;
        pl.name = new_name.to_string();
        inner.store.save()
    }

    pub fn delete_playlist(&self, id: &str) -> Result<()> {
        let mut inner = self.inner.write();
        inner.store.playlists.retain(|p| p.id != id);
        inner.store.save()
    }

    pub fn add_track_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<bool> {
        let mut inner = self.inner.write();
        let pl = inner
            .store
            .playlists
            .iter_mut()
            .find(|p| p.id == playlist_id)
            .ok_or_else(|| anyhow!("本地歌单不存在"))?;
        if pl.track_ids.iter().any(|id| id == track_id) {
            return Ok(false);
        }
        pl.track_ids.push(track_id.to_string());
        inner.store.save()?;
        Ok(true)
    }

    pub fn remove_track_from_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        let mut inner = self.inner.write();
        let pl = inner
            .store
            .playlists
            .iter_mut()
            .find(|p| p.id == playlist_id)
            .ok_or_else(|| anyhow!("本地歌单不存在"))?;
        pl.track_ids.retain(|id| id != track_id);
        inner.store.save()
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
            nickname: "本地音乐".into(),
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
            name: "我喜欢的本地音乐".into(),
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
            supports_home: false,
            supports_daily: false,
            supports_comments: false,
            supports_comment_write: false,
            login_methods: &[],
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

    async fn qr_login_create(&self) -> Result<QrLogin> {
        bail!("本地音乐无需登录")
    }

    async fn qr_login_check(&self, _key: &str) -> Result<QrStatus> {
        bail!("本地音乐无需登录")
    }

    async fn current_user(&self) -> Result<Option<UserProfile>> {
        Ok(Some(UserProfile {
            id: "local".into(),
            nickname: "本地音乐".into(),
            avatar_url: None,
        }))
    }

    async fn home(&self) -> Result<Vec<HomeSection>> {
        Ok(Vec::new())
    }

    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        Ok(Vec::new())
    }

    async fn user_playlists(&self, _user_id: &str) -> Result<Vec<PlaylistSummary>> {
        let inner = self.inner.read();
        Ok(Self::build_playlists(&inner))
    }

    async fn playlist(&self, id: &str) -> Result<Playlist> {
        let inner = self.inner.read();
        let local_user = UserProfile {
            id: "local".into(),
            nickname: "本地音乐".into(),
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
                    name: "本地音乐".into(),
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
                    name: "我喜欢的本地音乐".into(),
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
            .ok_or_else(|| anyhow!("本地歌单不存在"))?;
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
        let first = tracks.first().ok_or_else(|| anyhow!("本地专辑不存在"))?;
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
            .ok_or_else(|| anyhow!("本地歌手不存在"))?;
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

    async fn stream(&self, track_id: &str, _quality: Quality) -> Result<StreamInfo> {
        let inner = self.inner.read();
        let &ix = inner
            .by_id
            .get(track_id)
            .ok_or_else(|| anyhow!("本地文件已不存在，请重新扫描"))?;
        let st = &inner.tracks[ix];
        if !st.path.is_file() {
            bail!("文件不存在：{}", st.path.display());
        }
        Ok(StreamInfo {
            url: st.path.to_string_lossy().into_owned(),
            bitrate: st.bitrate,
            size: st.size,
            format: st.format.clone(),
            trial: false,
            quality: Some(st.quality),
            headers: Vec::new(),
            range_start_ms: st.range_start_ms,
            range_end_ms: st.range_end_ms,
        })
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
        if liked {
            if !inner.store.liked_ids.iter().any(|id| id == track_id) {
                inner.store.liked_ids.insert(0, track_id.to_string());
            }
        } else {
            inner.store.liked_ids.retain(|id| id != track_id);
        }
        inner.store.save()
    }

    async fn set_playlist_subscribed(&self, _playlist_id: &str, _subscribed: bool) -> Result<()> {
        Ok(())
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

    async fn track_like_count(&self, _track_id: &str) -> Result<(u64, String)> {
        bail!("本地音乐不支持喜欢统计")
    }

    async fn comments(&self, _track_id: &str, _offset: u32, _limit: u32) -> Result<CommentPage> {
        Ok(CommentPage::default())
    }

    async fn set_comment_liked(
        &self,
        _track_id: &str,
        _comment_id: &str,
        _liked: bool,
    ) -> Result<()> {
        bail!("本地音乐不支持评论")
    }

    async fn post_comment(&self, _track_id: &str, _content: &str) -> Result<Comment> {
        bail!("本地音乐不支持评论")
    }
}
