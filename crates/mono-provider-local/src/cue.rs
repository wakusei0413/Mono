//! CUE sheet parser (UTF-8 / GB18030) for splitting whole-album lossless images
//! into individual tracks with frame-accurate (1/75 s) offsets.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueTrack {
    pub audio_path: PathBuf,
    pub track_no: u32,
    pub title: String,
    pub performer: String,
    pub album: String,
    pub album_artist: String,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
}

/// Decode text bytes as UTF-8 (stripping BOM), falling back to GB18030
/// (covers GBK / GB2312 CUE & LRC files common on Windows).
pub fn decode_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
    cow.into_owned()
}

/// Parse a `.cue` file at `cue_path` and resolve its referenced audio file(s).
pub fn parse_cue_file(cue_path: &Path) -> Option<Vec<CueTrack>> {
    use std::io::Read as _;
    const MAX_CUE_BYTES: u64 = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(cue_path)
        .ok()?
        .take(MAX_CUE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_CUE_BYTES {
        log::warn!("skipping oversized CUE file: {}", cue_path.display());
        return None;
    }
    let text = decode_text(&bytes);
    let tracks = parse_cue(&text, cue_path);
    if tracks.is_empty() {
        None
    } else {
        Some(tracks)
    }
}

pub fn parse_cue(src: &str, cue_path: &Path) -> Vec<CueTrack> {
    let dir = cue_path.parent().unwrap_or_else(|| Path::new("."));
    let mut album_title = cue_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未知专辑")
        .to_string();
    let mut album_performer = String::new();
    let mut current_file: Option<PathBuf> = None;

    struct RawTrack {
        file: PathBuf,
        track_no: u32,
        title: Option<String>,
        performer: Option<String>,
        index01_ms: Option<u64>,
    }

    let mut raw_tracks: Vec<RawTrack> = Vec::new();
    let mut in_track = false;

    for raw_line in src.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("REM ") {
            continue;
        }
        if upper.starts_with("FILE ") {
            if let Some(name) = extract_quoted_or_first(&line[5..]) {
                current_file = resolve_audio_file(dir, &name);
            }
            in_track = false;
            continue;
        }
        if upper.starts_with("TRACK ") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 && parts[2].eq_ignore_ascii_case("AUDIO") {
                if let (Ok(no), Some(file)) = (parts[1].parse::<u32>(), current_file.clone()) {
                    raw_tracks.push(RawTrack {
                        file,
                        track_no: no,
                        title: None,
                        performer: None,
                        index01_ms: None,
                    });
                    in_track = true;
                }
            } else {
                in_track = false;
            }
            continue;
        }
        if upper.starts_with("TITLE ") {
            if let Some(val) = extract_quoted_or_rest(&line[6..]) {
                if in_track {
                    if let Some(t) = raw_tracks.last_mut() {
                        t.title = Some(val);
                    }
                } else if !val.is_empty() {
                    album_title = val;
                }
            }
            continue;
        }
        if upper.starts_with("PERFORMER ") {
            if let Some(val) = extract_quoted_or_rest(&line[10..]) {
                if in_track {
                    if let Some(t) = raw_tracks.last_mut() {
                        t.performer = Some(val);
                    }
                } else if !val.is_empty() {
                    album_performer = val;
                }
            }
            continue;
        }
        if in_track && upper.starts_with("INDEX ") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3
                && (parts[1] == "01" || parts[1] == "1")
                && let Some(ms) = parse_cue_time(parts[2])
                && let Some(t) = raw_tracks.last_mut()
            {
                t.index01_ms = Some(ms);
            }
        }
    }

    let mut out = Vec::with_capacity(raw_tracks.len());
    for i in 0..raw_tracks.len() {
        let cur = &raw_tracks[i];
        let Some(start_ms) = cur.index01_ms else {
            continue;
        };
        // End time is the next track's INDEX 01 if it shares the same backing file.
        let end_ms = raw_tracks
            .get(i + 1)
            .filter(|next| next.file == cur.file)
            .and_then(|next| next.index01_ms);
        let performer = cur
            .performer
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| (!album_performer.is_empty()).then(|| album_performer.clone()))
            .unwrap_or_else(|| "未知歌手".into());
        let title = cur
            .title
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Track {:02}", cur.track_no));
        out.push(CueTrack {
            audio_path: cur.file.clone(),
            track_no: cur.track_no,
            title,
            performer,
            album: album_title.clone(),
            album_artist: if album_performer.is_empty() {
                "未知歌手".into()
            } else {
                album_performer.clone()
            },
            start_ms,
            end_ms,
        });
    }
    out
}

/// Parse `MM:SS:FF` where `FF` is frames at 75 frames/second.
fn parse_cue_time(s: &str) -> Option<u64> {
    let mut parts = s.split(':');
    let mm: u64 = parts.next()?.trim().parse().ok()?;
    let ss: u64 = parts.next()?.trim().parse().ok()?;
    let ff: u64 = parts.next()?.trim().parse().ok()?;
    let secs = mm.saturating_mul(60).saturating_add(ss);
    let frames_ms = ff.saturating_mul(1000) / 75;
    Some(secs.saturating_mul(1000).saturating_add(frames_ms))
}

fn extract_quoted_or_first(rest: &str) -> Option<String> {
    let rest = rest.trim();
    if let Some(after) = rest.strip_prefix('"') {
        let end = after.find('"')?;
        return Some(after[..end].to_string());
    }
    rest.split_whitespace().next().map(str::to_string)
}

fn extract_quoted_or_rest(rest: &str) -> Option<String> {
    let rest = rest.trim();
    if let Some(after) = rest.strip_prefix('"') {
        if let Some(end) = after.rfind('"') {
            return Some(after[..end].to_string());
        }
        return Some(after.to_string());
    }
    (!rest.is_empty()).then(|| rest.to_string())
}

fn is_within_dir(dir: &Path, candidate: &Path) -> bool {
    let Ok(root) = std::fs::canonicalize(dir) else {
        return false;
    };
    let Ok(resolved) = std::fs::canonicalize(candidate) else {
        return false;
    };
    resolved.starts_with(&root)
}

/// Resolve the audio filename referenced by `FILE "..."` inside `dir`.
/// Rejects paths escaping `dir` (e.g. `..` traversal or absolute paths).
/// Handles common CUE sheets whose `FILE` line still says `.wav` after the
/// user compressed the image to `.flac`.
fn resolve_audio_file(dir: &Path, filename: &str) -> Option<PathBuf> {
    use std::path::Component;
    let rel = Path::new(filename);
    // Reject absolute paths, drive prefixes, and parent-dir traversal.
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return None;
    }
    let direct = dir.join(rel);
    if direct.is_file() && is_within_dir(dir, &direct) {
        return Some(direct);
    }
    let stem = rel.file_stem()?.to_str()?;
    const CANDIDATES: &[&str] = &["flac", "wav", "mp3", "m4a", "ogg", "opus", "aiff", "aac"];
    let candidates = || CANDIDATES.iter().chain(mono_core::ffmpeg::AUDIO_EXTENSIONS);
    for ext in candidates() {
        let candidate = dir.join(format!("{stem}.{ext}"));
        if candidate.is_file() && is_within_dir(dir, &candidate) {
            return Some(candidate);
        }
    }
    // Case-insensitive stem fallback in the same folder.
    let target = stem.to_lowercase();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || !is_within_dir(dir, &path) {
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !candidates().any(|c| c.eq_ignore_ascii_case(ext)) {
                continue;
            }
            if path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.to_lowercase() == target)
            {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cue_timestamps_and_tracks() {
        let tmp = std::env::temp_dir().join("mono_cue_test");
        let _ = std::fs::create_dir_all(&tmp);
        let audio = tmp.join("album.flac");
        let _ = std::fs::write(&audio, b"");
        let cue = tmp.join("album.cue");
        let src = r#"
REM GENRE Pop
PERFORMER "周杰伦"
TITLE "叶惠美"
FILE "album.wav" WAVE
  TRACK 01 AUDIO
    TITLE "以父之名"
    PERFORMER "周杰伦"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "晴天"
    INDEX 00 05:39:00
    INDEX 01 05:42:37
"#;
        let tracks = parse_cue(src, &cue);
        let _ = std::fs::remove_dir_all(&tmp);

        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, "以父之名");
        assert_eq!(tracks[0].start_ms, 0);
        assert_eq!(tracks[0].end_ms, Some(342_493));
        assert_eq!(tracks[0].audio_path.file_name().unwrap(), "album.flac");
        assert_eq!(tracks[1].title, "晴天");
        assert_eq!(tracks[1].performer, "周杰伦");
        assert_eq!(tracks[1].start_ms, 342_493);
        assert_eq!(tracks[1].end_ms, None);
    }

    #[test]
    fn rejects_path_traversal_and_saturates_huge_timestamps() {
        assert_eq!(parse_cue_time("9999999999999999:00:00"), Some(u64::MAX));
        let tmp = std::env::temp_dir().join(format!("mono_cue_sec_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sub = tmp.join("album");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(tmp.join("outside.flac"), b"").unwrap();
        let cue = sub.join("evil.cue");
        let src = r#"
FILE "../outside.flac" WAVE
  TRACK 01 AUDIO
    TITLE "Escape"
    INDEX 01 00:00:00
"#;
        assert!(parse_cue(src, &cue).is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
