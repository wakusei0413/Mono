//! Recursive local folder scanner: audio tag parsing (`lofty`), embedded &
//! sidecar covers, sidecar `.lrc` lyrics, and `.cue` sheet splitting.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::ItemKey;
use lofty::wavpack::WavPackFile;
use mono_core::db::LocalTrackRecord;
use mono_core::{Album, Artist, ProviderId, Quality, Track, TrackKey, ffmpeg, storage};
use sha2::{Digest, Sha256};

use crate::cue;

pub(crate) const AUDIO_EXTS: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "oga", "m4a", "aac", "alac", "opus", "aiff", "aif",
];

const COVER_NAMES: &[&str] = &["cover", "folder", "front", "album", "artwork", "thumb"];
const COVER_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];

#[derive(Debug, Clone)]
pub struct ScannedTrack {
    pub track: Track,
    pub path: PathBuf,
    pub file_mtime_ms: u64,
    pub file_size: u64,
    pub cue_path: Option<PathBuf>,
    pub cue_mtime_ms: Option<u64>,
    pub format: String,
    pub bitrate: u64,
    pub size: u64,
    pub quality: Quality,
    pub range_start_ms: Option<u64>,
    pub range_end_ms: Option<u64>,
    pub embedded_lyrics: Option<String>,
    pub sidecar_lrc: Option<PathBuf>,
    pub sidecar_lrc_mtime_ms: Option<u64>,
    pub has_local_cover: bool,
    pub has_local_lyrics: bool,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub rg_track_gain_mb: Option<i32>,
    pub rg_track_peak_ppm: Option<u32>,
    pub rg_album_gain_mb: Option<i32>,
    pub rg_album_peak_ppm: Option<u32>,
}

impl From<LocalTrackRecord> for ScannedTrack {
    fn from(r: LocalTrackRecord) -> Self {
        Self {
            track: r.track,
            path: r.path,
            file_mtime_ms: r.file_mtime_ms,
            file_size: r.file_size,
            cue_path: r.cue_path,
            cue_mtime_ms: r.cue_mtime_ms,
            format: r.format,
            bitrate: r.bitrate,
            size: r.size,
            quality: r.quality,
            range_start_ms: r.range_start_ms,
            range_end_ms: r.range_end_ms,
            embedded_lyrics: r.embedded_lyrics,
            sidecar_lrc: r.sidecar_lrc,
            sidecar_lrc_mtime_ms: r.sidecar_lrc_mtime_ms,
            has_local_cover: r.has_local_cover,
            has_local_lyrics: r.has_local_lyrics,
            sample_rate: r.sample_rate,
            bit_depth: r.bit_depth,
            channels: r.channels,
            rg_track_gain_mb: r.rg_track_gain_mb,
            rg_track_peak_ppm: r.rg_track_peak_ppm,
            rg_album_gain_mb: r.rg_album_gain_mb,
            rg_album_peak_ppm: r.rg_album_peak_ppm,
        }
    }
}

impl ScannedTrack {
    pub fn to_record(&self) -> LocalTrackRecord {
        LocalTrackRecord {
            track: self.track.clone(),
            path: self.path.clone(),
            file_mtime_ms: self.file_mtime_ms,
            file_size: self.file_size,
            cue_path: self.cue_path.clone(),
            cue_mtime_ms: self.cue_mtime_ms,
            format: self.format.clone(),
            bitrate: self.bitrate,
            size: self.size,
            quality: self.quality,
            range_start_ms: self.range_start_ms,
            range_end_ms: self.range_end_ms,
            embedded_lyrics: self.embedded_lyrics.clone(),
            sidecar_lrc: self.sidecar_lrc.clone(),
            sidecar_lrc_mtime_ms: self.sidecar_lrc_mtime_ms,
            has_local_cover: self.has_local_cover,
            has_local_lyrics: self.has_local_lyrics,
            sample_rate: self.sample_rate,
            bit_depth: self.bit_depth,
            channels: self.channels,
            rg_track_gain_mb: self.rg_track_gain_mb,
            rg_track_peak_ppm: self.rg_track_peak_ppm,
            rg_album_gain_mb: self.rg_album_gain_mb,
            rg_album_peak_ppm: self.rg_album_peak_ppm,
        }
    }
}

pub struct ScanOutcome {
    pub tracks: Vec<ScannedTrack>,
    pub changed: bool,
    pub reused: usize,
    pub reparsed: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ReplayGainTags {
    pub track_gain_mb: Option<i32>,
    pub track_peak_ppm: Option<u32>,
    pub album_gain_mb: Option<i32>,
    pub album_peak_ppm: Option<u32>,
}

#[derive(Clone)]
struct BackingInfo {
    total_ms: u64,
    bitrate: u64,
    size: u64,
    file_mtime_ms: u64,
    format: String,
    quality: Quality,
    cover_url: Option<String>,
    sample_rate: Option<u32>,
    bit_depth: Option<u8>,
    channels: Option<u8>,
    rg: ReplayGainTags,
}

pub fn scan_folders_incremental(folders: &[PathBuf], cached: &[ScannedTrack]) -> ScanOutcome {
    let mut cue_files = Vec::new();
    let mut audio_files = Vec::new();
    let mut seen_dirs = HashSet::new();

    for root in folders {
        if root.is_dir() {
            let mut visited_entries = 0usize;
            walk_dir(
                root,
                0,
                &mut visited_entries,
                &mut seen_dirs,
                &mut cue_files,
                &mut audio_files,
            );
        }
    }

    let ScanOutcome {
        tracks: mut results,
        reused,
        reparsed,
        ..
    } = scan_files(&cue_files, audio_files, cached);

    // Keep an unreachable share indexed until it returns or is explicitly removed.
    for root in folders
        .iter()
        .filter(|root| std::fs::read_dir(root).is_err())
    {
        let known: HashSet<_> = results.iter().map(|t| t.track.id().to_owned()).collect();
        results.extend(
            cached
                .iter()
                .filter(|t| t.path.starts_with(root) && !known.contains(t.track.id()))
                .cloned(),
        );
    }

    // Stable deterministic order: album, then path / track start.
    results.sort_by(|a, b| {
        a.track
            .album
            .name
            .cmp(&b.track.album.name)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.range_start_ms.cmp(&b.range_start_ms))
    });

    let changed = reparsed > 0 || results.len() != cached.len();
    ScanOutcome {
        tracks: results,
        changed,
        reused,
        reparsed,
    }
}

/// List the CUE sheets and audio files below `root`.
pub(crate) fn list_folder(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut cues, mut audio) = (Vec::new(), Vec::new());
    walk_dir(root, 0, &mut 0, &mut HashSet::new(), &mut cues, &mut audio);
    (cues, audio)
}

pub(crate) fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTS.iter().any(|known| known.eq_ignore_ascii_case(e)))
        || ffmpeg::handles(path)
}

/// Read the given CUE sheets, then the audio files they don't own, in order.
/// Files unchanged since `cached` are not parsed again.
pub(crate) fn scan_files(
    cue_files: &[PathBuf],
    audio_files: Vec<PathBuf>,
    cached: &[ScannedTrack],
) -> ScanOutcome {
    let cover_dir = storage::data_dir().join("local-covers");
    let _ = std::fs::create_dir_all(&cover_dir);

    // Index cached entries for O(1) lookup during incremental scan.
    let mut cached_standalone: HashMap<PathBuf, &ScannedTrack> = HashMap::new();
    let mut cached_cues: HashMap<PathBuf, Vec<&ScannedTrack>> = HashMap::new();
    for st in cached {
        if let Some(cue_path) = &st.cue_path {
            cached_cues
                .entry(canonical_key(cue_path))
                .or_default()
                .push(st);
        } else {
            cached_standalone.insert(canonical_key(&st.path), st);
        }
    }

    let mut folder_covers: HashMap<PathBuf, Option<String>> = HashMap::new();
    let ffmpeg_available = ffmpeg::tools_dir().is_some();
    let mut cue_claimed: HashSet<PathBuf> = HashSet::new();
    let mut results = Vec::new();
    let mut reused = 0usize;
    let mut reparsed = 0usize;

    // 1. Process CUE sheets first and record which backing audio images they own.
    for cue_path in cue_files {
        let cue_key = canonical_key(cue_path);
        let cue_mtime = file_mtime_and_size(cue_path).map(|(m, _)| m).unwrap_or(0);

        if let Some(group) = cached_cues.get(&cue_key)
            && !group.is_empty()
            && cue_group_unchanged(group, cue_mtime, &mut folder_covers, ffmpeg_available)
        {
            for st in group {
                cue_claimed.insert(canonical_key(&st.path));
                results.push((*st).clone());
                reused += 1;
            }
            continue;
        }

        let Some(cue_tracks) = cue::parse_cue_file(cue_path) else {
            continue;
        };
        // Cache probed properties & cover per backing audio file.
        let mut backing_cache: HashMap<PathBuf, BackingInfo> = HashMap::new();

        for ct in cue_tracks {
            let canonical = canonical_key(&ct.audio_path);
            cue_claimed.insert(canonical);

            let backing = backing_cache
                .entry(ct.audio_path.clone())
                .or_insert_with(|| probe_backing(&ct.audio_path, &cover_dir, &mut folder_covers))
                .clone();

            let end_ms = ct
                .end_ms
                .or_else(|| (backing.total_ms > ct.start_ms).then_some(backing.total_ms));
            let duration_ms = end_ms.map(|e| e.saturating_sub(ct.start_ms)).unwrap_or(0);
            let id = track_id(&ct.audio_path, Some(ct.track_no));
            let artists = split_artists(&ct.performer);
            let album_id = slug_id("alb", &format!("{}::{}", ct.album_artist, ct.album));
            let has_local_cover = backing.cover_url.is_some();

            results.push(ScannedTrack {
                track: Track {
                    key: TrackKey {
                        provider: ProviderId::LOCAL,
                        id,
                    },
                    name: ct.title,
                    alias: None,
                    artists,
                    album: Album {
                        id: album_id,
                        name: ct.album,
                        cover_url: backing.cover_url,
                    },
                    duration_ms,
                    vip: false,
                },
                path: ct.audio_path,
                file_mtime_ms: backing.file_mtime_ms,
                file_size: backing.size,
                cue_path: Some(cue_path.clone()),
                cue_mtime_ms: Some(cue_mtime),
                format: backing.format,
                bitrate: backing.bitrate,
                size: backing.size,
                quality: backing.quality,
                range_start_ms: Some(ct.start_ms),
                range_end_ms: end_ms,
                embedded_lyrics: None,
                sidecar_lrc: None,
                sidecar_lrc_mtime_ms: None,
                has_local_cover,
                has_local_lyrics: false,
                sample_rate: backing.sample_rate,
                bit_depth: backing.bit_depth,
                channels: backing.channels,
                rg_track_gain_mb: backing.rg.track_gain_mb,
                rg_track_peak_ppm: backing.rg.track_peak_ppm,
                rg_album_gain_mb: backing.rg.album_gain_mb,
                rg_album_peak_ppm: backing.rg.album_peak_ppm,
            });
            reparsed += 1;
        }
    }

    // 2. Process standalone audio files not claimed by a CUE sheet.
    for audio_path in audio_files {
        let key = canonical_key(&audio_path);
        if cue_claimed.contains(&key) {
            continue;
        }
        if let Some(prev) = cached_standalone.get(&key)
            && standalone_unchanged(&audio_path, prev, &mut folder_covers, ffmpeg_available)
        {
            results.push((*prev).clone());
            reused += 1;
            continue;
        }
        if let Some(scanned) = scan_single_file(&audio_path, &cover_dir, &mut folder_covers) {
            results.push(scanned);
            reparsed += 1;
        }
    }

    ScanOutcome {
        tracks: results,
        changed: reparsed > 0,
        reused,
        reparsed,
    }
}

fn file_mtime_and_size(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Some((mtime, meta.len()))
}

fn cover_still_valid(
    st: &ScannedTrack,
    audio_path: &Path,
    folder_covers: &mut HashMap<PathBuf, Option<String>>,
) -> bool {
    if st.has_local_cover {
        st.track
            .album
            .cover_url
            .as_deref()
            .is_some_and(|p| Path::new(p).is_file())
    } else {
        find_folder_cover(audio_path.parent(), folder_covers).is_none()
    }
}

fn cue_group_unchanged(
    group: &[&ScannedTrack],
    cue_mtime: u64,
    folder_covers: &mut HashMap<PathBuf, Option<String>>,
    ffmpeg_available: bool,
) -> bool {
    group.iter().all(|st| {
        st.cue_mtime_ms == Some(cue_mtime)
            && !(ffmpeg_available && st.range_end_ms.is_none() && ffmpeg::handles(&st.path))
            && file_mtime_and_size(&st.path) == Some((st.file_mtime_ms, st.file_size))
            && cover_still_valid(st, &st.path, folder_covers)
    })
}

fn standalone_unchanged(
    audio_path: &Path,
    prev: &ScannedTrack,
    folder_covers: &mut HashMap<PathBuf, Option<String>>,
    ffmpeg_available: bool,
) -> bool {
    if ffmpeg_available && prev.track.duration_ms == 0 && ffmpeg::handles(audio_path) {
        return false;
    }
    if file_mtime_and_size(audio_path) != Some((prev.file_mtime_ms, prev.file_size)) {
        return false;
    }
    let lrc = find_sidecar_lrc(audio_path);
    let lrc_mtime = lrc
        .as_deref()
        .and_then(|p| file_mtime_and_size(p).map(|(m, _)| m));
    if lrc != prev.sidecar_lrc || lrc_mtime != prev.sidecar_lrc_mtime_ms {
        return false;
    }
    cover_still_valid(prev, audio_path, folder_covers)
}

const MAX_SCAN_DEPTH: usize = 32;
const MAX_SCAN_ENTRIES: usize = 200_000;

fn walk_dir(
    dir: &Path,
    depth: usize,
    visited_entries: &mut usize,
    seen: &mut HashSet<PathBuf>,
    cue_files: &mut Vec<PathBuf>,
    audio_files: &mut Vec<PathBuf>,
) {
    if depth > MAX_SCAN_DEPTH || *visited_entries >= MAX_SCAN_ENTRIES {
        return;
    }
    let canon = canonical_key(dir);
    if !seen.insert(canon) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *visited_entries >= MAX_SCAN_ENTRIES {
            break;
        }
        *visited_entries += 1;
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with('.')
        {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            // Skip symlinks to prevent symlink loops and escaping configured roots.
            continue;
        }
        if meta.is_dir() {
            walk_dir(
                &path,
                depth + 1,
                visited_entries,
                seen,
                cue_files,
                audio_files,
            );
        } else if meta.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
        {
            let lower = ext.to_ascii_lowercase();
            if lower == "cue" {
                cue_files.push(path);
            } else if AUDIO_EXTS.contains(&lower.as_str())
                || ffmpeg::AUDIO_EXTENSIONS.contains(&lower.as_str())
            {
                audio_files.push(path);
            }
        }
    }
}

fn probe_backing(
    path: &Path,
    cover_dir: &Path,
    folder_covers: &mut HashMap<PathBuf, Option<String>>,
) -> BackingInfo {
    let (file_mtime_ms, size) = file_mtime_and_size(path).unwrap_or((0, 0));
    let format = ext_format(path);
    let mut total_ms = 0u64;
    let mut bitrate = 0u64;
    let mut bit_depth = None;
    let mut sample_rate = None;
    let mut channels = None;
    let mut cover_url = None;
    let mut rg = ReplayGainTags::default();

    if let Ok(probe) = Probe::open(path)
        && let Ok(tagged) = probe.options(ParseOptions::new()).read()
    {
        let props = tagged.properties();
        total_ms = props.duration().as_millis() as u64;
        bitrate = props.audio_bitrate().unwrap_or(0) as u64 * 1000;
        bit_depth = props.bit_depth();
        sample_rate = props.sample_rate();
        channels = props.channels();
        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            rg = extract_replay_gain(tag);
            if let Some(pic) = tag.pictures().first() {
                cover_url =
                    save_embedded_cover(pic.data(), pic.mime_type().map(|m| m.as_str()), cover_dir);
            }
        }
    }
    if total_ms == 0
        && let Some(info) = probe_extended(path)
    {
        total_ms = info.duration.map_or(0, |d| d.as_millis() as u64);
        bitrate = info.bitrate.unwrap_or(bitrate);
        bit_depth = bit_depth.or(info.bit_depth);
        sample_rate = sample_rate.or(Some(info.sample_rate));
        channels = channels.or(u8::try_from(info.channels).ok());
    }
    if cover_url.is_none() {
        cover_url = find_folder_cover(path.parent(), folder_covers);
    }
    let quality = infer_quality(path, &format, bitrate, bit_depth, sample_rate);
    BackingInfo {
        total_ms,
        bitrate,
        size,
        file_mtime_ms,
        format,
        quality,
        cover_url,
        sample_rate,
        bit_depth,
        channels,
        rg,
    }
}

fn scan_single_file(
    path: &Path,
    cover_dir: &Path,
    folder_covers: &mut HashMap<PathBuf, Option<String>>,
) -> Option<ScannedTrack> {
    let (file_mtime_ms, size) = file_mtime_and_size(path).unwrap_or((0, 0));
    let format = ext_format(path);
    let mut title: Option<String> = None;
    let mut artist_raw: Option<String> = None;
    let mut album_name: Option<String> = None;
    let mut duration_ms = 0u64;
    let mut bitrate = 0u64;
    let mut bit_depth = None;
    let mut sample_rate = None;
    let mut channels = None;
    let mut cover: Option<String> = None;
    let mut embedded_lyrics: Option<String> = None;
    let mut rg = ReplayGainTags::default();

    if let Ok(probe) = Probe::open(path)
        && let Ok(tagged) = probe.options(ParseOptions::new()).read()
    {
        let props = tagged.properties();
        duration_ms = props.duration().as_millis() as u64;
        bitrate = props.audio_bitrate().unwrap_or(0) as u64 * 1000;
        bit_depth = props.bit_depth();
        sample_rate = props.sample_rate();
        channels = props.channels();

        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            rg = extract_replay_gain(tag);
            title = tag
                .get_string(&ItemKey::TrackTitle)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            artist_raw = tag
                .get_string(&ItemKey::TrackArtist)
                .or_else(|| tag.get_string(&ItemKey::AlbumArtist))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            album_name = tag
                .get_string(&ItemKey::AlbumTitle)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            embedded_lyrics = tag
                .get_string(&ItemKey::Lyrics)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(pic) = tag.pictures().first() {
                cover =
                    save_embedded_cover(pic.data(), pic.mime_type().map(|m| m.as_str()), cover_dir);
            }
        }
    }

    if duration_ms == 0
        && let Some(info) = probe_extended(path)
    {
        duration_ms = info.duration.map_or(0, |d| d.as_millis() as u64);
        bitrate = info.bitrate.unwrap_or(bitrate);
        bit_depth = bit_depth.or(info.bit_depth);
        sample_rate = sample_rate.or(Some(info.sample_rate));
        channels = channels.or(u8::try_from(info.channels).ok());
        let tag = |key| {
            info.tags
                .get(key)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        title = title.or_else(|| tag("title"));
        artist_raw = artist_raw.or_else(|| tag("artist").or_else(|| tag("album_artist")));
        album_name = album_name.or_else(|| tag("album"));
        embedded_lyrics =
            embedded_lyrics.or_else(|| tag("lyrics").or_else(|| tag("unsyncedlyrics")));
    }

    // Filename fallback (`Artist - Title.ext` or `Title.ext`).
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未知歌曲");
    if title.is_none() || artist_raw.is_none() {
        let (fn_artist, fn_title) = split_filename(stem);
        if title.is_none() {
            title = Some(fn_title);
        }
        if artist_raw.is_none() {
            artist_raw = fn_artist;
        }
    }

    let name = title.unwrap_or_else(|| stem.to_string());
    let artist_str = artist_raw.unwrap_or_else(|| "未知歌手".into());
    let artists = split_artists(&artist_str);
    let album_str = album_name.unwrap_or_else(|| {
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "未知专辑".into())
    });

    if cover.is_none() {
        cover = find_folder_cover(path.parent(), folder_covers);
    }
    let sidecar_lrc = find_sidecar_lrc(path);
    let sidecar_lrc_mtime_ms = sidecar_lrc
        .as_deref()
        .and_then(|p| file_mtime_and_size(p).map(|(m, _)| m));
    let has_local_cover = cover.is_some();
    let has_local_lyrics = embedded_lyrics.is_some() || sidecar_lrc.is_some();
    let primary_artist = artists
        .first()
        .map(|a| a.name.as_str())
        .unwrap_or("未知歌手");
    let album_id = slug_id("alb", &format!("{primary_artist}::{album_str}"));
    let quality = infer_quality(path, &format, bitrate, bit_depth, sample_rate);

    Some(ScannedTrack {
        track: Track {
            key: TrackKey {
                provider: ProviderId::LOCAL,
                id: track_id(path, None),
            },
            name,
            alias: None,
            artists,
            album: Album {
                id: album_id,
                name: album_str,
                cover_url: cover,
            },
            duration_ms,
            vip: false,
        },
        path: path.to_path_buf(),
        file_mtime_ms,
        file_size: size,
        cue_path: None,
        cue_mtime_ms: None,
        format,
        bitrate,
        size,
        quality,
        range_start_ms: None,
        range_end_ms: None,
        embedded_lyrics,
        sidecar_lrc,
        sidecar_lrc_mtime_ms,
        has_local_cover,
        has_local_lyrics,
        sample_rate,
        bit_depth,
        channels,
        rg_track_gain_mb: rg.track_gain_mb,
        rg_track_peak_ppm: rg.track_peak_ppm,
        rg_album_gain_mb: rg.album_gain_mb,
        rg_album_peak_ppm: rg.album_peak_ppm,
    })
}

/// Extract ReplayGain (standard dB + Opus/Vorbis R128 Q7.8) tags from a lofty `Tag`.
pub(crate) fn extract_replay_gain(tag: &lofty::tag::Tag) -> ReplayGainTags {
    let parse_db = |raw: &str| -> Option<f32> {
        raw.trim()
            .trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace())
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
    };
    let parse_peak = |raw: &str| -> Option<u32> {
        let p = raw.trim().parse::<f32>().ok()?;
        if p.is_finite() && p > 0.0 {
            Some((p * 1_000_000.0).round().clamp(1.0, u32::MAX as f32) as u32)
        } else {
            None
        }
    };
    let db_to_mb = |db: f32| -> i32 { (db.clamp(-40.0, 20.0) * 100.0).round() as i32 };

    let mut out = ReplayGainTags {
        track_gain_mb: tag
            .get_string(&ItemKey::ReplayGainTrackGain)
            .and_then(parse_db)
            .map(db_to_mb),
        track_peak_ppm: tag
            .get_string(&ItemKey::ReplayGainTrackPeak)
            .and_then(parse_peak),
        album_gain_mb: tag
            .get_string(&ItemKey::ReplayGainAlbumGain)
            .and_then(parse_db)
            .map(db_to_mb),
        album_peak_ppm: tag
            .get_string(&ItemKey::ReplayGainAlbumPeak)
            .and_then(parse_peak),
    };

    // Fallback: case-insensitive Unknown/custom tags + R128_TRACK_GAIN / R128_ALBUM_GAIN
    // (RFC 7845 Q7.8 fixed-point dB relative to -23 LUFS -> +5 dB relative to -18 LUFS ReplayGain).
    for item in tag.items() {
        let Some(val) = item.value().text() else {
            continue;
        };
        let ItemKey::Unknown(raw_key) = item.key() else {
            continue;
        };
        let k = raw_key.trim().to_ascii_uppercase();
        match k.as_str() {
            "REPLAYGAIN_TRACK_GAIN" if out.track_gain_mb.is_none() => {
                out.track_gain_mb = parse_db(val).map(db_to_mb);
            }
            "REPLAYGAIN_TRACK_PEAK" if out.track_peak_ppm.is_none() => {
                out.track_peak_ppm = parse_peak(val);
            }
            "REPLAYGAIN_ALBUM_GAIN" if out.album_gain_mb.is_none() => {
                out.album_gain_mb = parse_db(val).map(db_to_mb);
            }
            "REPLAYGAIN_ALBUM_PEAK" if out.album_peak_ppm.is_none() => {
                out.album_peak_ppm = parse_peak(val);
            }
            "R128_TRACK_GAIN" if out.track_gain_mb.is_none() => {
                if let Ok(q78) = val.trim().parse::<i32>() {
                    let rg_db = (q78 as f32 / 256.0) + 5.0;
                    out.track_gain_mb = Some(db_to_mb(rg_db));
                }
            }
            "R128_ALBUM_GAIN" if out.album_gain_mb.is_none() => {
                if let Ok(q78) = val.trim().parse::<i32>() {
                    let rg_db = (q78 as f32 / 256.0) + 5.0;
                    out.album_gain_mb = Some(db_to_mb(rg_db));
                }
            }
            _ => {}
        }
    }
    out
}

/// Live-probed technical audio specs and ReplayGain tags for a local file.
pub(crate) struct ProbedAudioProps {
    pub(crate) sample_rate: Option<u32>,
    pub(crate) bit_depth: Option<u8>,
    pub(crate) channels: Option<u8>,
    pub(crate) replay_gain: ReplayGainTags,
}

/// Live-probe audio properties & ReplayGain tags for a file when needed.
pub(crate) fn probe_audio_props(path: &Path) -> Option<ProbedAudioProps> {
    let tagged = Probe::open(path).and_then(|probe| probe.options(ParseOptions::new()).read());
    let Ok(tagged) = tagged else {
        let info = probe_extended(path)?;
        return Some(ProbedAudioProps {
            sample_rate: Some(info.sample_rate),
            bit_depth: info.bit_depth,
            channels: u8::try_from(info.channels).ok(),
            replay_gain: ReplayGainTags::default(),
        });
    };
    let props = tagged.properties();
    let replay_gain = tagged
        .primary_tag()
        .or_else(|| tagged.first_tag())
        .map(extract_replay_gain)
        .unwrap_or_default();
    Some(ProbedAudioProps {
        sample_rate: props.sample_rate(),
        bit_depth: props.bit_depth(),
        channels: props.channels(),
        replay_gain,
    })
}

fn probe_extended(path: &Path) -> Option<ffmpeg::AudioInfo> {
    if !ffmpeg::handles(path) {
        return None;
    }
    ffmpeg::probe(&ffmpeg::tools_dir()?, path).ok()
}

fn find_sidecar_lrc(audio_path: &Path) -> Option<PathBuf> {
    let lrc = audio_path.with_extension("lrc");
    if lrc.is_file() {
        return Some(lrc);
    }
    let lrc_upper = audio_path.with_extension("LRC");
    if lrc_upper.is_file() {
        return Some(lrc_upper);
    }
    None
}

fn find_folder_cover(
    dir: Option<&Path>,
    cache: &mut HashMap<PathBuf, Option<String>>,
) -> Option<String> {
    let dir = dir?;
    if let Some(found) = cache.get(dir) {
        return found.clone();
    }
    let mut found = None;
    'outer: for name in COVER_NAMES {
        for ext in COVER_EXTS {
            let p = dir.join(format!("{name}.{ext}"));
            if p.is_file() {
                found = Some(p.to_string_lossy().into_owned());
                break 'outer;
            }
        }
    }
    cache.insert(dir.to_path_buf(), found.clone());
    found
}

/// Maximum dimension (px) for cached embedded album art so huge 3000×3000+
/// covers embedded in FLACs do not allocate 36+ MiB RGBA + GPU atlas textures.
const MAX_LOCAL_COVER_PX: u32 = 720;
const MAX_COVER_SRC_DIM: u32 = 8_192;
const MAX_COVER_SRC_PIXELS: u64 = 64_000_000;
const MAX_COVER_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

fn save_embedded_cover(data: &[u8], mime: Option<&str>, cover_dir: &Path) -> Option<String> {
    if data.is_empty() {
        return None;
    }
    let hash = short_hash(data);
    // Reuse an already-cached resized or raw cover without re-decoding.
    let resized_path = cover_dir.join(format!("{hash}_s.jpg"));
    if resized_path.exists() {
        return Some(resized_path.to_string_lossy().into_owned());
    }
    let ext = match mime {
        Some(m) if m.contains("png") => "png",
        Some(m) if m.contains("webp") => "webp",
        _ if data.starts_with(&[0x89, b'P', b'N', b'G']) => "png",
        _ => "jpg",
    };
    let raw_path = cover_dir.join(format!("{hash}.{ext}"));
    if raw_path.exists() {
        return Some(raw_path.to_string_lossy().into_owned());
    }

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_COVER_SRC_DIM);
    limits.max_image_height = Some(MAX_COVER_SRC_DIM);
    limits.max_alloc = Some(MAX_COVER_DECODE_ALLOC);

    if let Ok(mut reader) =
        image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()
    {
        reader.limits(limits.clone());
        if let Ok((w, h)) = reader.into_dimensions()
            && w <= MAX_COVER_SRC_DIM
            && h <= MAX_COVER_SRC_DIM
            && (u64::from(w) * u64::from(h)) <= MAX_COVER_SRC_PIXELS
            && w.max(h) > MAX_LOCAL_COVER_PX
            && let Ok(mut decode_reader) =
                image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()
        {
            decode_reader.limits(limits);
            if let Ok(img) = decode_reader.decode() {
                let thumb = img.resize(
                    MAX_LOCAL_COVER_PX,
                    MAX_LOCAL_COVER_PX,
                    image::imageops::FilterType::Triangle,
                );
                let rgb = thumb.to_rgb8();
                let mut buf = Vec::new();
                let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 88);
                if enc.encode_image(&rgb).is_ok() && std::fs::write(&resized_path, &buf).is_ok() {
                    return Some(resized_path.to_string_lossy().into_owned());
                }
            }
        }
    }

    if let Err(e) = std::fs::write(&raw_path, data) {
        log::warn!("write local cover cache failed: {e}");
        return None;
    }
    Some(raw_path.to_string_lossy().into_owned())
}

fn split_filename(stem: &str) -> (Option<String>, String) {
    if let Some((a, b)) = stem.split_once(" - ") {
        let (a, b) = (a.trim(), b.trim());
        if !a.is_empty() && !b.is_empty() {
            return (Some(a.to_string()), b.to_string());
        }
    }
    (None, stem.trim().to_string())
}

fn split_artists(raw: &str) -> Vec<Artist> {
    let parts: Vec<&str> = raw
        .split(['/', ';', '、'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return vec![Artist {
            id: slug_id("art", "未知歌手"),
            name: "未知歌手".into(),
        }];
    }
    parts
        .into_iter()
        .map(|name| Artist {
            id: slug_id("art", name),
            name: name.to_string(),
        })
        .collect()
}

fn ext_format(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "mp3".into())
}

fn infer_quality(
    path: &Path,
    format: &str,
    bitrate: u64,
    bit_depth: Option<u8>,
    sample_rate: Option<u32>,
) -> Quality {
    let lossless = matches!(
        format,
        "flac" | "wav" | "alac" | "aiff" | "aif" | "ape" | "tak" | "dsf" | "dff"
    ) || (format == "wv"
        && std::fs::File::open(path).ok().is_some_and(|mut file| {
            WavPackFile::read_from(&mut file, ParseOptions::new().read_tags(false))
                .is_ok_and(|wv| wv.properties().is_lossless())
        }));
    if lossless {
        if bit_depth.is_some_and(|b| b >= 24) || sample_rate.is_some_and(|sr| sr > 48_000) {
            return Quality::HiRes;
        }
        return Quality::Lossless;
    }
    if bitrate >= 256_000 {
        Quality::Higher
    } else {
        Quality::Standard
    }
}

fn canonical_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn track_id(path: &Path, cue_track: Option<u32>) -> String {
    let canon = canonical_key(path);
    let mut input = canon.to_string_lossy().to_lowercase();
    if let Some(no) = cue_track {
        input.push_str(&format!("#cue:{no:02}"));
    }
    format!("loc_{}", short_hash(input.as_bytes()))
}

pub fn slug_id(prefix: &str, key: &str) -> String {
    format!("{prefix}_{}", short_hash(key.to_lowercase().as_bytes()))
}

fn short_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(&digest[..12])
}
