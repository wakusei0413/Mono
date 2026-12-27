//! Local music library provider for Mono.
//!
//! Scans configured folders (with `.cue` sheet splitting, `lofty` metadata,
//! embedded/sidecar cover art & `.lrc` lyrics, and filesystem auto-watching),
//! manages local likes and custom local playlists, and caches online-matched
//! covers/lyrics inside Mono's own data directory without modifying user files.

pub mod cue;
mod open;
pub use open::openable_extensions;
mod playlist_file;
mod query;
pub use query::LibraryQuery;
mod scanner;
mod store;
mod tag_edit;
pub use tag_edit::TagPatch;
pub mod watcher;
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

/// One node in the local library's directory tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFolderNode {
    pub path: PathBuf,
    pub name: String,
    /// Tracks residing directly in `path` (not counting subdirectories).
    pub direct_tracks: usize,
    /// Tracks residing in `path` and all subdirectories.
    pub total_tracks: usize,
    pub children: Vec<LocalFolderNode>,
}

/// Full technical & file metadata for a local track (used by Track Properties).
#[derive(Debug, Clone)]
pub struct LocalTrackDetails {
    pub track: Track,
    pub path: PathBuf,
    pub cue_path: Option<PathBuf>,
    pub range_start_ms: Option<u64>,
    pub range_end_ms: Option<u64>,
    pub format: String,
    pub quality: Quality,
    pub bitrate: u64,
    pub file_size: u64,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    /// Raw ReplayGain track gain in dB (relative to -18 LUFS).
    pub rg_track_gain_db: Option<f32>,
    pub rg_track_peak: Option<f32>,
    /// Raw ReplayGain album gain in dB (relative to -18 LUFS).
    pub rg_album_gain_db: Option<f32>,
    pub rg_album_peak: Option<f32>,
    pub has_local_cover: bool,
    pub has_local_lyrics: bool,
    pub sidecar_lrc: Option<PathBuf>,
}

/// A local file matched to take over playback of an online track.
#[derive(Debug, Clone)]
pub struct LocalTakeoverMatch {
    pub local_track_id: String,
    pub path: PathBuf,
    pub format: String,
    pub quality: Quality,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub bitrate: u64,
    pub stream: StreamSource,
}

// Keep the scanner cache intact so moving a different album out of a folder
// can restore its shared artwork without re-reading tags.
fn ambiguous_folder_art(tracks: &[ScannedTrack]) -> HashSet<String> {
    let mut albums = HashMap::new();
    let mut mixed = HashSet::new();
    for st in tracks {
        if let Some(dir) = st.path.parent() {
            let album = st.track.album.name.as_str();
            if albums.insert(dir, album).is_some_and(|prev| prev != album) {
                mixed.insert(dir);
            }
        }
    }
    tracks
        .iter()
        .filter(|st| {
            st.has_local_cover
                && st.path.parent().is_some_and(|dir| {
                    mixed.contains(dir)
                        && st
                            .track
                            .album
                            .cover_url
                            .as_deref()
                            .is_some_and(|url| Path::new(url).parent() == Some(dir))
                })
        })
        .map(|st| st.track.id().to_owned())
        .collect()
}

struct Inner {
    ambiguous_art: HashSet<String>,
    store: LibraryStore,
    tracks: Vec<ScannedTrack>,
    by_id: HashMap<String, usize>,
    watcher: FolderWatcher,
}

pub struct LocalProvider {
    db: Arc<Database>,
    inner: RwLock<Inner>,
    /// Files opened directly this session, keyed by their path-based id.
    opened: RwLock<HashMap<String, ScannedTrack>>,
    scan_lock: parking_lot::Mutex<()>,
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
                ambiguous_art: ambiguous_folder_art(&tracks),
                store,
                tracks,
                by_id,
                watcher,
            }),
            opened: RwLock::default(),
            scan_lock: parking_lot::Mutex::new(()),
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
        let _scan_guard = self.scan_lock.lock();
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
                return cached.len();
            }
        }
        let mut by_id = HashMap::with_capacity(count);
        for (i, t) in outcome.tracks.iter().enumerate() {
            by_id.insert(t.track.id().to_string(), i);
        }
        let mut inner = self.inner.write();
        inner.ambiguous_art = ambiguous_folder_art(&outcome.tracks);
        inner.tracks = outcome.tracks;
        inner.by_id = by_id;
        count
    }

    /// Scan offline and commit the results atomically. Never rewrite audio files.
    pub fn scan_loudness(&self) -> Result<(usize, usize)> {
        let _scan_guard = self.scan_lock.lock();
        use mono_audio::loudness::{gain, measure};
        let mut tracks = self.inner.read().tracks.clone();
        let mut albums = HashMap::new();
        for (i, t) in tracks.iter().enumerate() {
            albums
                .entry(t.track.album.id.clone())
                .or_insert_with(Vec::new)
                .push(i);
        }
        let mut done = 0;
        for ids in albums.values() {
            let mut meters = Vec::new();
            let mut valid = Vec::new();
            for &i in ids {
                let t = &tracks[i];
                match measure(&t.path, t.range_start_ms.unwrap_or(0), t.range_end_ms) {
                    Ok(m) => {
                        meters.push(m);
                        valid.push(i);
                    }
                    Err(e) => log::warn!("ReplayGain: {}: {e}", t.path.display()),
                }
            }
            // Never claim album gain for a partially decoded album.
            let album = if meters.len() == ids.len() {
                gain(&meters)
            } else {
                None
            };
            for (i, m) in valid.into_iter().zip(&meters) {
                let t = &mut tracks[i];
                if let Some((db, peak)) = gain(std::slice::from_ref(m)) {
                    t.rg_track_gain_mb = Some(db);
                    t.rg_track_peak_ppm = Some(peak);
                    done += 1;
                }
                if let Some((db, peak)) = album {
                    t.rg_album_gain_mb = Some(db);
                    t.rg_album_peak_ppm = Some(peak);
                }
            }
        }
        let records: Vec<_> = tracks.iter().map(ScannedTrack::to_record).collect();
        let mut inner = self.inner.write();
        anyhow::ensure!(
            inner.tracks.len() == tracks.len()
                && inner
                    .tracks
                    .iter()
                    .zip(&tracks)
                    .all(|(a, b)| a.track.id() == b.track.id()
                        && a.file_mtime_ms == b.file_mtime_ms
                        && a.file_size == b.file_size
                        && a.cue_mtime_ms == b.cue_mtime_ms),
            "Library changed during analysis"
        );
        self.db.local_replace_tracks(&records)?;
        inner.tracks = tracks;
        Ok((done, inner.tracks.len() - done))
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
        self.insert_playlist(name, None, Vec::new())
    }

    pub fn create_smart_playlist(&self, name: &str, query: &str) -> Result<LocalPlaylist> {
        LibraryQuery::parse(query)?;
        self.insert_playlist(name, Some(query.trim().to_owned()), Vec::new())
    }

    pub fn query_track_ids(&self, query: &LibraryQuery) -> HashSet<String> {
        self.inner
            .read()
            .tracks
            .iter()
            .filter(|st| query.matches(st))
            .map(|st| st.track.id().to_owned())
            .collect()
    }

    fn insert_playlist(
        &self,
        name: &str,
        query: Option<String>,
        track_ids: Vec<String>,
    ) -> Result<LocalPlaylist> {
        let name = name.trim();
        if name.is_empty() {
            bail!(t!("error.playlist_name_empty").into_owned());
        }
        let mut inner = self.inner.write();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pl = LocalPlaylist {
            id: format!("local-pl-{ts}"),
            name: name.to_string(),
            track_ids,
            query,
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

    fn playlist_members<'a>(
        inner: &'a Inner,
        pl: &'a LocalPlaylist,
    ) -> Box<dyn Iterator<Item = &'a ScannedTrack> + 'a> {
        if let Some(query) = &pl.query {
            return match LibraryQuery::parse(query) {
                Ok(query) => Box::new(inner.tracks.iter().filter(move |st| query.matches(st))),
                Err(_) => Box::new(std::iter::empty()),
            };
        }
        Box::new(
            pl.track_ids
                .iter()
                .filter_map(move |id| inner.by_id.get(id).map(|&i| &inner.tracks[i])),
        )
    }

    fn resolved_track(inner: &Inner, st: &ScannedTrack) -> Track {
        let mut t = st.track.clone();
        if inner.ambiguous_art.contains(t.id()) {
            t.album.cover_url = None;
        }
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

    /// Build a hierarchical folder tree rooted at each configured local folder,
    /// with per-folder direct and recursive track counts.
    pub fn folder_tree(&self) -> Vec<LocalFolderNode> {
        let inner = self.inner.read();
        let mut dir_counts: HashMap<PathBuf, usize> = HashMap::new();
        for st in &inner.tracks {
            if let Some(parent) = st.path.parent() {
                *dir_counts.entry(normalize_path_key(parent)).or_default() += 1;
            }
        }

        let mut roots = Vec::new();
        for root in &inner.store.folders {
            let root_norm = normalize_path_key(root);
            // Collect every directory under `root` that contains at least one track.
            let mut subdirs: Vec<(PathBuf, usize)> = Vec::new();
            for st in &inner.tracks {
                let Some(parent) = st.path.parent() else {
                    continue;
                };
                let parent_norm = normalize_path_key(parent);
                if (parent_norm == root_norm || parent_norm.starts_with(&root_norm))
                    && !subdirs
                        .iter()
                        .any(|(p, _)| normalize_path_key(p) == parent_norm)
                {
                    let direct = dir_counts.get(&parent_norm).copied().unwrap_or(0);
                    subdirs.push((parent.to_path_buf(), direct));
                }
            }
            let root_direct = dir_counts.get(&root_norm).copied().unwrap_or(0);
            let mut node = LocalFolderNode {
                path: root.clone(),
                name: folder_display_name(root),
                direct_tracks: root_direct,
                total_tracks: 0,
                children: Vec::new(),
            };
            for (dir_path, direct) in subdirs {
                let dir_norm = normalize_path_key(&dir_path);
                if dir_norm == root_norm {
                    continue;
                }
                if let Ok(rel) = dir_path.strip_prefix(root) {
                    insert_folder_path(&mut node, root, rel, direct);
                } else if let Ok(rel) = dir_norm.strip_prefix(&root_norm) {
                    insert_folder_path(&mut node, root, rel, direct);
                }
            }
            finalize_folder_node(&mut node);
            roots.push(node);
        }
        roots
    }

    /// Return all local tracks inside `dir` (and optionally its subdirectories).
    pub fn tracks_in_folder(&self, dir: &Path, recursive: bool) -> Vec<Track> {
        let inner = self.inner.read();
        let target = normalize_path_key(dir);
        inner
            .tracks
            .iter()
            .filter(|st| {
                let Some(parent) = st.path.parent() else {
                    return false;
                };
                let parent_norm = normalize_path_key(parent);
                if recursive {
                    parent_norm == target || parent_norm.starts_with(&target)
                } else {
                    parent_norm == target
                }
            })
            .map(|st| Self::resolved_track(&inner, st))
            .collect()
    }

    pub fn cached_format(&self, id: &str) -> Option<String> {
        let inner = self.inner.read();
        let opened = self.opened.read();
        let st = match inner.by_id.get(id) {
            Some(&ix) => &inner.tracks[ix],
            None => opened.get(id)?,
        };
        (!st.format.is_empty()).then(|| st.format.to_uppercase())
    }

    /// Full technical & file properties for a local track.
    pub fn track_details(&self, track_id: &str) -> Option<LocalTrackDetails> {
        let (st, resolved_track) = {
            let st = self.find_track(track_id)?;
            let inner = self.inner.read();
            let resolved = Self::resolved_track(&inner, &st);
            (st, resolved)
        };
        let mut sample_rate = st.sample_rate;
        let mut bit_depth = st.bit_depth;
        let mut channels = st.channels;
        let mut rg_track_gain_mb = st.rg_track_gain_mb;
        let mut rg_track_peak_ppm = st.rg_track_peak_ppm;
        let mut rg_album_gain_mb = st.rg_album_gain_mb;
        let mut rg_album_peak_ppm = st.rg_album_peak_ppm;

        // Backfill live for rows cached before Schema v4 (outside the RwLock).
        if sample_rate.is_none()
            && st.path.is_file()
            && let Some(probed) = scanner::probe_audio_props(&st.path)
        {
            sample_rate = probed.sample_rate;
            bit_depth = probed.bit_depth;
            channels = probed.channels;
            rg_track_gain_mb = rg_track_gain_mb.or(probed.replay_gain.track_gain_mb);
            rg_track_peak_ppm = rg_track_peak_ppm.or(probed.replay_gain.track_peak_ppm);
            rg_album_gain_mb = rg_album_gain_mb.or(probed.replay_gain.album_gain_mb);
            rg_album_peak_ppm = rg_album_peak_ppm.or(probed.replay_gain.album_peak_ppm);
        }

        Some(LocalTrackDetails {
            track: resolved_track,
            path: st.path,
            cue_path: st.cue_path,
            range_start_ms: st.range_start_ms,
            range_end_ms: st.range_end_ms,
            format: st.format,
            quality: st.quality,
            bitrate: st.bitrate,
            file_size: st.file_size,
            sample_rate,
            bit_depth,
            channels,
            rg_track_gain_db: rg_track_gain_mb.map(|mb| mb as f32 / 100.0),
            rg_track_peak: rg_track_peak_ppm.map(|p| p as f32 / 1_000_000.0),
            rg_album_gain_db: rg_album_gain_mb.map(|mb| mb as f32 / 100.0),
            rg_album_peak: rg_album_peak_ppm.map(|p| p as f32 / 1_000_000.0),
            has_local_cover: st.has_local_cover,
            has_local_lyrics: st.has_local_lyrics,
            sidecar_lrc: st.sidecar_lrc,
        })
    }

    /// Find the highest-quality local recording matching an online `target` track
    /// (same normalized title, version flags, artist, and duration within ±5s).
    /// When `lossless_only` is true, only `Quality::Lossless` / `Quality::HiRes` files match.
    pub fn find_local_takeover(
        &self,
        target: &Track,
        lossless_only: bool,
    ) -> Option<LocalTakeoverMatch> {
        let inner = self.inner.read();
        let target_name = norm_match_text(&target.name);
        if target_name.is_empty() {
            return None;
        }
        let target_flags = version_flags(&target.name);
        let target_artist = norm_match_text(&target.artist_names());

        let best = inner
            .tracks
            .iter()
            .filter(|st| st.path.is_file())
            .filter(|st| !lossless_only || st.quality.is_lossless())
            .filter(|st| {
                let cname = norm_match_text(&st.track.name);
                if !(cname == target_name
                    || cname.starts_with(&target_name)
                    || target_name.starts_with(&cname))
                {
                    return false;
                }
                if version_flags(&st.track.name) != target_flags {
                    return false;
                }
                if target.duration_ms > 0
                    && st.track.duration_ms > 0
                    && target.duration_ms.abs_diff(st.track.duration_ms) > 5_000
                {
                    return false;
                }
                if !target_artist.is_empty() && target_artist != "未知歌手" {
                    let cand_artist = norm_match_text(&st.track.artist_names());
                    let any_artist_match = target.artists.iter().any(|ta| {
                        let tn = norm_match_text(&ta.name);
                        !tn.is_empty() && (cand_artist.contains(&tn) || tn.contains(&cand_artist))
                    });
                    if !any_artist_match {
                        return false;
                    }
                }
                true
            })
            .max_by_key(|st| {
                let exact = i32::from(norm_match_text(&st.track.name) == target_name);
                (
                    exact,
                    st.quality.rank(),
                    st.sample_rate.unwrap_or(0),
                    st.bit_depth.unwrap_or(0),
                    st.bitrate,
                )
            })?;

        let stream = build_stream_source(best);
        Some(LocalTakeoverMatch {
            local_track_id: best.track.id().to_string(),
            path: best.path.clone(),
            format: best.format.clone(),
            quality: best.quality,
            sample_rate: stream.sample_rate,
            bit_depth: stream.bit_depth,
            channels: stream.channels,
            bitrate: best.bitrate,
            stream,
        })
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
            let mut members = Self::playlist_members(inner, pl);
            let cover = members
                .next()
                .and_then(|st| Self::resolved_track(inner, st).album.cover_url);
            let count = Self::playlist_members(inner, pl).count() as u64;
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
        ProviderId::LOCAL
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
        let tracks: Vec<Track> = Self::playlist_members(&inner, pl)
            .map(|st| Self::resolved_track(&inner, st))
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
        let st = self
            .find_track(track_id)
            .ok_or_else(|| anyhow!(t!("error.track_missing").into_owned()))?;
        if !st.path.is_file() {
            bail!(t!("error.file_missing", path = st.path.display()).into_owned());
        }
        Ok(PlaybackRoute::Stream(build_stream_source(&st)))
    }

    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>> {
        Ok(self
            .find_track(track_id)
            .map(|st| st.quality)
            .into_iter()
            .collect())
    }

    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        let (embedded_lyrics, sidecar_lrc, enriched_lrc) = {
            let Some(st) = self.find_track(track_id) else {
                return Ok(Lyrics::default());
            };
            let inner = self.inner.read();
            let enriched = inner
                .store
                .enrichment
                .get(track_id)
                .and_then(|e| e.lrc.clone().map(|lrc| (lrc, e.tlyric.clone())));
            (st.embedded_lyrics, st.sidecar_lrc, enriched)
        };
        // 1. Embedded lyrics tag.
        if let Some(raw) = &embedded_lyrics {
            let parsed = Lyrics::from_lrc(raw, None);
            if !parsed.is_empty() {
                return Ok(parsed);
            }
        }
        let mut plain = embedded_lyrics;
        // 2. Sidecar .lrc file (bounded to 16 MiB, read outside RwLock).
        if let Some(lrc_path) = &sidecar_lrc
            && let Some(bytes) = read_bounded_bytes(lrc_path, 16 * 1024 * 1024)
        {
            let text = cue::decode_text(&bytes);
            let parsed = Lyrics::from_lrc(&text, None);
            if !parsed.is_empty() {
                return Ok(parsed);
            }
            plain.get_or_insert(text);
        }
        // 3. Cached online-matched lyrics.
        if let Some((lrc, tlyric)) = enriched_lrc {
            let parsed = Lyrics::from_lrc(&lrc, tlyric.as_deref());
            if !parsed.is_empty() {
                return Ok(parsed);
            }
        }
        // 4. Text without timing, which many tags have.
        Ok(plain.map_or_else(Lyrics::default, |text| Lyrics::from_plain(&text)))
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

fn build_stream_source(st: &ScannedTrack) -> StreamSource {
    let mut sample_rate = st.sample_rate;
    let mut bit_depth = st.bit_depth;
    let mut channels = st.channels;
    let mut rg_track_gain = st.rg_track_gain_mb;
    let mut rg_track_peak = st.rg_track_peak_ppm;
    let mut rg_album_gain = st.rg_album_gain_mb;
    let mut rg_album_peak = st.rg_album_peak_ppm;

    if sample_rate.is_none()
        && let Some(probed) = scanner::probe_audio_props(&st.path)
    {
        sample_rate = probed.sample_rate;
        bit_depth = probed.bit_depth;
        channels = probed.channels;
        rg_track_gain = rg_track_gain.or(probed.replay_gain.track_gain_mb);
        rg_track_peak = rg_track_peak.or(probed.replay_gain.track_peak_ppm);
        rg_album_gain = rg_album_gain.or(probed.replay_gain.album_gain_mb);
        rg_album_peak = rg_album_peak.or(probed.replay_gain.album_peak_ppm);
    }

    let gain_mb = rg_track_gain.and_then(|mb| {
        mono_core::replay_gain_mb(
            mb as f32 / 100.0,
            rg_track_peak.map(|p| p as f32 / 1_000_000.0),
        )
    });
    let album_gain_mb = rg_album_gain.and_then(|mb| {
        mono_core::replay_gain_mb(
            mb as f32 / 100.0,
            rg_album_peak.map(|p| p as f32 / 1_000_000.0),
        )
    });

    StreamSource {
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
        duration_ms: (st.track.duration_ms > 0).then_some(st.track.duration_ms),
        gain_mb,
        album_gain_mb,
        sample_rate,
        bit_depth,
        channels,
        ..Default::default()
    }
}

fn read_bounded_bytes(path: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limit {
        log::warn!("skipping oversized sidecar file: {}", path.display());
        return None;
    }
    Some(bytes)
}

fn normalize_path_key(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(component),
        }
    }
    #[cfg(target_os = "windows")]
    {
        let s = normalized.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        PathBuf::from(stripped.to_ascii_lowercase())
    }
    #[cfg(not(target_os = "windows"))]
    {
        normalized
    }
}

fn folder_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

fn insert_folder_path(node: &mut LocalFolderNode, root: &Path, rel: &Path, direct_tracks: usize) {
    let mut cur = node;
    let mut acc = root.to_path_buf();
    let comps: Vec<_> = rel.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        acc.push(comp);
        let name = comp.as_os_str().to_string_lossy().into_owned();
        let next_pos = if let Some(pos) = cur
            .children
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(&name))
        {
            pos
        } else {
            cur.children.push(LocalFolderNode {
                path: acc.clone(),
                name,
                direct_tracks: 0,
                total_tracks: 0,
                children: Vec::new(),
            });
            cur.children.len() - 1
        };
        cur = &mut cur.children[next_pos];
        if idx + 1 == comps.len() {
            cur.direct_tracks = direct_tracks;
        }
    }
}

fn finalize_folder_node(node: &mut LocalFolderNode) -> usize {
    node.children.sort_by_key(|c| c.name.to_ascii_lowercase());
    let mut total = node.direct_tracks;
    for child in &mut node.children {
        total += finalize_folder_node(child);
    }
    node.total_tracks = total;
    total
}

fn norm_match_text(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn version_flags(s: &str) -> u8 {
    let low = s.to_lowercase();
    let mut bits = 0u8;
    if low.contains("live") || low.contains("现场") {
        bits |= 1;
    }
    if low.contains("伴奏") || low.contains("instrumental") || low.contains("off vocal") {
        bits |= 2;
    }
    if low.contains("remix") || low.contains("dj") || low.contains("翻唱") || low.contains("cover")
    {
        bits |= 4;
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_files_and_smart_rules_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let provider = LocalProvider::with_db(db.clone());
        provider.add_folders(vec![dir.path().to_owned()]);
        let a = dir.path().join("Artist - Alpha.flac");
        std::fs::write(&a, []).unwrap();
        assert_eq!(provider.rescan_blocking(), 1);
        let rule = provider
            .create_smart_playlist("Dynamic", "%format% IS flac")
            .unwrap();
        assert!(
            provider
                .add_track_to_playlist(&rule.id, provider.all_tracks()[0].id())
                .is_err()
        );
        let list = dir.path().join("source.m3u8");
        std::fs::write(
            &list,
            "#EXTM3U\nArtist - Alpha.flac\nhttps://example.invalid/audio\n",
        )
        .unwrap();
        let (imported, skipped) = provider.import_playlist(&list).unwrap();
        assert_eq!((imported.track_ids.len(), skipped), (1, 1));
        let dest = dir.path().join("export.pls");
        assert_eq!(
            provider.export_playlist(&imported.id, &dest).unwrap(),
            (1, 0)
        );
        assert!(provider.export_playlist(&imported.id, &dest).is_err());
        assert_eq!(
            provider.import_playlist(&dest).unwrap().0.track_ids,
            imported.track_ids
        );
        let reopened = LocalProvider::with_db(db);
        assert!(reopened.custom_playlists().iter().any(|p| p == &rule));
        std::fs::write(dir.path().join("Artist - Beta.flac"), []).unwrap();
        assert_eq!(reopened.rescan_blocking(), 2);
        assert_eq!(
            reopened
                .export_playlist(&rule.id, &dir.path().join("dynamic.m3u8"))
                .unwrap(),
            (2, 0)
        );
    }

    #[test]
    fn loudness_scan_persists_without_changing_audio() {
        let root = std::env::temp_dir().join(format!(
            "mono-rg-{}-{}",
            std::process::id(),
            mono_core::now_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("Artist - Tone.wav");
        let mut wav = b"RIFF".to_vec();
        wav.extend(96036u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(48000u32.to_le_bytes());
        wav.extend(96000u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(96000u32.to_le_bytes());
        for i in 0..48000 {
            wav.extend(
                (((i as f64 * std::f64::consts::TAU / 48.0).sin() * 16384.0) as i16).to_le_bytes(),
            );
        }
        std::fs::write(&path, &wav).unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let provider = LocalProvider::with_db(db.clone());
        provider.add_folders(vec![root.clone()]);
        assert_eq!(provider.rescan_blocking(), 1);
        assert_eq!(provider.scan_loudness().unwrap(), (1, 0));
        assert_eq!(std::fs::read(&path).unwrap(), wav);
        let reopened = LocalProvider::with_db(db);
        reopened.rescan_blocking();
        let inner = reopened.inner.read();
        let t = &inner.tracks[0];
        assert!((-920..=-870).contains(&t.rg_track_gain_mb.unwrap()));
        assert!((499900..=510000).contains(&t.rg_track_peak_ppm.unwrap()));
        assert_eq!(t.rg_album_gain_mb, t.rg_track_gain_mb);
        assert!(build_stream_source(t).gain_mb.is_some());
        std::fs::remove_dir_all(root).unwrap();
    }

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

        // Shared folder art is valid for one album. Preserve embedded artwork
        // when files from a second album appear in the same directory.
        let mut first = provider.inner.read().tracks[0].clone();
        first.has_local_cover = true;
        first.track.album.cover_url = Some(root.join("folder.jpg").to_string_lossy().into_owned());
        let mut second = first.clone();
        second.track.key.id = "another".into();
        second.track.album.cover_url =
            Some(root.join("cache/art.jpg").to_string_lossy().into_owned());
        assert!(ambiguous_folder_art(&[first.clone(), second.clone()]).is_empty());
        second.track.album.name = "Another album".into();
        assert_eq!(
            ambiguous_folder_art(&[first, second]),
            HashSet::from([track_id.clone()])
        );

        // Incremental scan with no filesystem changes should reuse cached entry.
        let cached = provider.inner.read().tracks.clone();
        let outcome = scanner::scan_folders_incremental(std::slice::from_ref(&root), &cached);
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
        let outcome2 = scanner::scan_folders_incremental(std::slice::from_ref(&root), &cached);
        assert_eq!(outcome2.tracks.len(), 2);
        assert_eq!(outcome2.reused, 1);
        assert_eq!(outcome2.reparsed, 1);
        assert!(outcome2.changed);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn folder_tree_and_local_lossless_takeover() {
        use mono_core::{Album, Artist, TrackKey};

        let root = std::env::temp_dir().join(format!(
            "mono-local-tree-test-{}-{}",
            std::process::id(),
            mono_core::now_ms()
        ));
        let sub_a = root.join("Jay Chou").join("Fantasy");
        let sub_b = root.join("Misc");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&sub_a).unwrap();
        std::fs::create_dir_all(&sub_b).unwrap();

        std::fs::write(sub_a.join("周杰伦 - 晴天.flac"), b"dummy-flac").unwrap();
        std::fs::write(sub_a.join("周杰伦 - 晴天 (Live).flac"), b"dummy-live").unwrap();
        std::fs::write(sub_b.join("周杰伦 - 晴天.mp3"), b"dummy-mp3").unwrap();

        let db = Arc::new(Database::open_in_memory().unwrap());
        let provider = LocalProvider::with_db(db);
        provider.add_folders(vec![root.clone()]);
        assert_eq!(provider.rescan_blocking(), 3);

        // Folder tree structure & counts
        let tree = provider.folder_tree();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].total_tracks, 3);
        assert_eq!(tree[0].direct_tracks, 0);
        assert_eq!(tree[0].children.len(), 2);
        assert_eq!(provider.tracks_in_folder(&sub_a, false).len(), 2);
        assert_eq!(provider.tracks_in_folder(&root, true).len(), 3);
        assert_eq!(provider.tracks_in_folder(&root, false).len(), 0);

        // Lossless takeover selects FLAC over MP3 and ignores Live version
        let online = Track {
            key: TrackKey {
                provider: ProviderId::from_static("netease"),
                id: "186016".into(),
            },
            name: "晴天".into(),
            alias: None,
            artists: vec![Artist {
                id: "6452".into(),
                name: "周杰伦".into(),
            }],
            album: Album {
                id: "18905".into(),
                name: "叶惠美".into(),
                cover_url: None,
            },
            duration_ms: 0,
            vip: false,
        };
        let matched = provider.find_local_takeover(&online, true).unwrap();
        assert_eq!(matched.format, "flac");
        assert!(matched.quality.is_lossless());
        assert!(matched.path.ends_with("周杰伦 - 晴天.flac"));

        // Online Live track should NOT match studio FLAC; matches Live FLAC instead
        let online_live = Track {
            name: "晴天 (Live)".into(),
            ..online.clone()
        };
        let matched_live = provider.find_local_takeover(&online_live, true).unwrap();
        assert!(matched_live.path.ends_with("周杰伦 - 晴天 (Live).flac"));

        // Non-existent artist should not match
        let other = Track {
            artists: vec![Artist {
                id: "999".into(),
                name: "其他歌手".into(),
            }],
            ..online
        };
        assert!(provider.find_local_takeover(&other, true).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn replay_gain_extracts_standard_and_r128_tags() {
        use lofty::tag::{ItemKey, ItemValue, Tag, TagItem, TagType};

        let mut tag = Tag::new(TagType::VorbisComments);
        tag.insert_text(ItemKey::ReplayGainTrackGain, "-7.45 dB".into());
        tag.insert_text(ItemKey::ReplayGainTrackPeak, "0.988123".into());
        tag.insert_text(ItemKey::ReplayGainAlbumGain, "-6.20 dB".into());
        let rg = scanner::extract_replay_gain(&tag);
        assert_eq!(rg.track_gain_mb, Some(-745));
        assert_eq!(rg.track_peak_ppm, Some(988_123));
        assert_eq!(rg.album_gain_mb, Some(-620));

        // Opus / Vorbis R128 Q7.8 (-1280 = -5.0 dB relative to -23 LUFS => 0.0 dB RG)
        let mut r128 = Tag::new(TagType::VorbisComments);
        r128.push_unchecked(TagItem::new(
            ItemKey::Unknown("R128_TRACK_GAIN".into()),
            ItemValue::Text("-1280".into()),
        ));
        let rg2 = scanner::extract_replay_gain(&r128);
        assert_eq!(rg2.track_gain_mb, Some(0));
    }
}
