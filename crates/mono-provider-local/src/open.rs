//! Playing files that are opened directly (Explorer, drag-and-drop, file
//! picker) without adding them to the library.
//!
//! A file that is already indexed resolves to its library track. Anything else
//! becomes a transient track whose id carries the path (`file:<path>`, or
//! `cue:<n>:<sheet>` for the n-th track of a CUE sheet), so a saved queue or the
//! play history can still resolve it after a restart.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use mono_core::{StreamSource, Track, ffmpeg};

use crate::scanner::{self, ScannedTrack};
use crate::{Inner, LocalProvider, build_stream_source, playlist_file};

const FILE_PREFIX: &str = "file:";
const CUE_PREFIX: &str = "cue:";
const PLAYLIST_EXTS: &[&str] = &["m3u", "m3u8", "pls"];

/// Lower-case extensions Mono can open on this machine. Formats decoded by
/// FFmpeg are only listed when its tools are available.
pub fn openable_extensions() -> Vec<&'static str> {
    let mut exts = scanner::AUDIO_EXTS.to_vec();
    if ffmpeg::tools_dir().is_some() {
        exts.extend(ffmpeg::AUDIO_EXTENSIONS);
    }
    exts.push("cue");
    exts.extend(PLAYLIST_EXTS);
    exts
}

fn has_ext(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.iter().any(|known| known.eq_ignore_ascii_case(e)))
}

#[derive(Default)]
struct Inputs {
    cues: Vec<PathBuf>,
    audio: Vec<PathBuf>,
}

impl Inputs {
    fn add_file(&mut self, path: PathBuf) {
        if has_ext(&path, &["cue"]) {
            self.cues.push(path);
        } else if scanner::is_audio(&path) {
            self.audio.push(path);
        }
    }

    fn collect(paths: &[PathBuf]) -> Self {
        let mut out = Self::default();
        for path in paths {
            if path.is_dir() {
                let (mut cues, mut audio) = scanner::list_folder(path);
                cues.sort();
                audio.sort();
                out.cues.append(&mut cues);
                out.audio.append(&mut audio);
            } else if has_ext(path, PLAYLIST_EXTS) {
                for entry in playlist_file::local_entries(path) {
                    out.add_file(entry);
                }
            } else if path.is_file() {
                out.add_file(path.clone());
            }
        }
        out
    }
}

/// Give a scanned file its path-based id. Album and artist ids are dropped
/// because they only resolve for library tracks.
fn into_transient(mut st: ScannedTrack, cue_index: usize) -> Option<ScannedTrack> {
    st.track.key.id = match &st.cue_path {
        Some(cue) => format!("{CUE_PREFIX}{cue_index}:{}", cue.to_str()?),
        None => format!("{FILE_PREFIX}{}", st.path.to_str()?),
    };
    st.track.album.id.clear();
    for artist in &mut st.track.artists {
        artist.id.clear();
    }
    Some(st)
}

/// Number the tracks of each CUE sheet and make every entry transient.
fn transients(scanned: Vec<ScannedTrack>) -> impl Iterator<Item = (String, ScannedTrack)> {
    let mut next_index: HashMap<PathBuf, usize> = HashMap::new();
    scanned.into_iter().filter_map(move |st| {
        let library_id = st.track.id().to_owned();
        let index = st.cue_path.as_ref().map_or(0, |cue| {
            let next = next_index.entry(cue.clone()).or_default();
            *next += 1;
            *next - 1
        });
        Some((library_id, into_transient(st, index)?))
    })
}

impl LocalProvider {
    /// Resolve files, folders, CUE sheets and playlists into playable tracks
    /// (blocking I/O). Unsupported and missing files are skipped.
    pub fn open_paths(&self, paths: &[PathBuf]) -> Vec<Track> {
        let inputs = Inputs::collect(paths);
        let cached = self.inner.read().tracks.clone();
        let mut scanned = scanner::scan_files(&inputs.cues, inputs.audio, &cached).tracks;
        scanned.retain(|st| st.path.is_file());

        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(scanned.len());
        let inner = self.inner.read();
        let mut opened = self.opened.write();
        for (library_id, st) in transients(scanned) {
            if !seen.insert(library_id.clone()) {
                continue;
            }
            if let Some(&ix) = inner.by_id.get(&library_id) {
                out.push(Self::resolved_track(&inner, &inner.tracks[ix]));
            } else {
                out.push(st.track.clone());
                opened.insert(st.track.id().to_owned(), st);
            }
        }
        out
    }

    /// Stream info of a file opened in this session. Files whose properties
    /// could not be read are left out, as looking again would block the caller.
    pub fn opened_source(&self, track_id: &str) -> Option<StreamSource> {
        self.opened
            .read()
            .get(track_id)
            .filter(|st| st.sample_rate.is_some())
            .map(build_stream_source)
    }

    /// A library track, or a transient one. Transient tracks restored from an
    /// earlier session are read from disk again on first use.
    pub(crate) fn find_track(&self, track_id: &str) -> Option<ScannedTrack> {
        {
            let inner: &Inner = &self.inner.read();
            if let Some(&ix) = inner.by_id.get(track_id) {
                return Some(inner.tracks[ix].clone());
            }
        }
        if let Some(st) = self.opened.read().get(track_id) {
            return Some(st.clone());
        }
        let scanned = if let Some(path) = track_id.strip_prefix(FILE_PREFIX) {
            let path = PathBuf::from(path);
            if !path.is_absolute() || !path.is_file() || !scanner::is_audio(&path) {
                return None;
            }
            scanner::scan_files(&[], vec![path], &[])
        } else {
            let (_, sheet) = track_id.strip_prefix(CUE_PREFIX)?.split_once(':')?;
            let sheet = PathBuf::from(sheet);
            if !sheet.is_absolute() || !sheet.is_file() {
                return None;
            }
            scanner::scan_files(&[sheet], Vec::new(), &[])
        };
        let mut opened = self.opened.write();
        for (_, st) in transients(scanned.tracks) {
            opened.insert(st.track.id().to_owned(), st);
        }
        opened.get(track_id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mono_core::{Database, MusicProvider as _, PlaybackRoute, Quality};
    use std::sync::Arc;

    fn provider() -> LocalProvider {
        LocalProvider::with_db(Arc::new(Database::open_in_memory().unwrap()))
    }

    fn names(tracks: &[Track]) -> Vec<&str> {
        tracks.iter().map(|t| t.name.as_str()).collect()
    }

    #[test]
    fn opens_files_folders_and_playlists_without_indexing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = root.join("Artist - Alpha.flac");
        let b = root.join("Artist - Beta.MP3");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        let list = root.join("mix.m3u8");
        std::fs::write(
            &list,
            "#EXTM3U\nArtist - Beta.MP3\nhttps://example.invalid/x.mp3\nmissing.mp3\nArtist - Alpha.flac\n",
        )
        .unwrap();
        let p = provider();

        // The given order is kept, unsupported files and repeats are dropped.
        let opened = p.open_paths(&[b.clone(), root.join("notes.txt"), a.clone(), b.clone()]);
        assert_eq!(names(&opened), ["Beta", "Alpha"]);
        assert!(opened[0].id().starts_with("file:"));
        assert!(opened[0].album.id.is_empty());
        assert_eq!(names(&p.open_paths(&[root.to_owned()])), ["Alpha", "Beta"]);
        assert_eq!(names(&p.open_paths(&[list])), ["Beta", "Alpha"]);
        assert!(p.open_paths(&[root.join("notes.txt")]).is_empty());
        assert_eq!(p.track_count(), 0);

        // Indexed files resolve to their library track.
        p.add_folders(vec![root.to_owned()]);
        p.rescan_blocking();
        assert!(!p.open_paths(&[a])[0].id().starts_with("file:"));
    }

    #[tokio::test]
    async fn transient_tracks_resolve_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let song = root.join("Artist - Alpha.flac");
        std::fs::write(&song, b"a").unwrap();
        std::fs::write(root.join("Artist - Alpha.lrc"), "[00:01.00]Line").unwrap();
        let image = root.join("album.wav");
        std::fs::write(&image, b"w").unwrap();
        let sheet = root.join("album.cue");
        std::fs::write(
            &sheet,
            "TITLE \"Album\"\nFILE \"album.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 01:00:00\n",
        )
        .unwrap();
        let opened = provider().open_paths(&[song, sheet, image]);
        assert_eq!(names(&opened), ["One", "Two", "Alpha"]);

        let fresh = provider();
        assert!(fresh.opened_source(opened[1].id()).is_none());
        let Ok(PlaybackRoute::Stream(two)) = fresh.stream(opened[1].id(), Quality::Lossless).await
        else {
            panic!("cue track must resolve");
        };
        assert_eq!(two.range_start_ms, Some(60_000));
        assert!(!fresh.lyrics(opened[2].id()).await.unwrap().is_empty());
        assert!(
            fresh
                .stream("file:relative.mp3", Quality::Lossless)
                .await
                .is_err()
        );
    }
}
