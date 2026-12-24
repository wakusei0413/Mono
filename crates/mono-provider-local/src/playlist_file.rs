use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use rust_i18n::t;

use crate::{LocalPlaylist, LocalProvider};

#[derive(Clone, Copy)]
enum Format {
    M3u,
    Pls,
}

fn format(path: &Path) -> Result<Format> {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "m3u" | "m3u8" => Ok(Format::M3u),
        "pls" => Ok(Format::Pls),
        _ => bail!(t!("error.playlist_format").into_owned()),
    }
}

fn entries(text: &str, format: Format) -> Vec<&str> {
    match format {
        Format::M3u => text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect(),
        Format::Pls => {
            let mut files: Vec<_> = text
                .lines()
                .filter_map(|line| {
                    let (key, value) = line.split_once('=')?;
                    let key = key.trim().to_ascii_lowercase();
                    let index: usize = key.strip_prefix("file")?.parse().ok()?;
                    let value = value.trim();
                    (index > 0 && !value.is_empty()).then_some((index, value))
                })
                .collect();
            files.sort_by_key(|(i, _)| *i);
            files.into_iter().map(|(_, value)| value).collect()
        }
    }
}

/// Existing local files a playlist points to, in order. URLs and network
/// shares are ignored so opening a playlist never contacts another machine.
pub(crate) fn local_entries(path: &Path) -> Vec<PathBuf> {
    let (Ok(format), Some(bytes)) = (
        format(path),
        crate::read_bounded_bytes(path, 16 * 1024 * 1024),
    ) else {
        return Vec::new();
    };
    let text = crate::cue::decode_text(&bytes);
    let parent = path.parent().unwrap_or(Path::new("."));
    entries(text.trim_start_matches('\u{feff}'), format)
        .into_iter()
        .filter(|e| !e.contains("://") && !is_network_path(e))
        .map(|e| parent.join(e))
        .filter(|p| p.is_file())
        .collect()
}

fn is_network_path(entry: &str) -> bool {
    let mut chars = entry.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    )
}

impl LocalProvider {
    pub fn import_playlist(&self, path: &Path) -> Result<(LocalPlaylist, usize)> {
        let format = format(path)?;
        const LIMIT: u64 = 16 * 1024 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            bail!(t!("error.playlist_format").into_owned());
        }
        let text = crate::cue::decode_text(&bytes);
        let (ids, skipped) = {
            let inner = self.inner.read();
            let mut index = HashMap::<PathBuf, Option<&str>>::new();
            for track in &inner.tracks {
                index
                    .entry(lexical_key(&track.path))
                    .and_modify(|id| *id = None)
                    .or_insert_with(|| track.cue_path.is_none().then(|| track.track.id()));
            }
            let mut used = HashSet::new();
            let mut ids = Vec::new();
            let mut skipped = 0;
            let parent = path.parent().unwrap_or(Path::new("."));
            for entry in entries(text.trim_start_matches('\u{feff}'), format) {
                if entry.contains("://") || entry.starts_with("//") || entry.starts_with("\\\\") {
                    skipped += 1;
                    continue;
                }
                // Do not resolve paths from the playlist through the filesystem: entries
                // may refer to remote shares. Only match paths already in the local index.
                let key = lexical_key(&parent.join(entry));
                if let Some(Some(id)) = index.get(&key) {
                    if used.insert(*id) {
                        ids.push((*id).to_owned());
                    } else {
                        skipped += 1;
                    }
                } else {
                    skipped += 1;
                }
            }
            (ids, skipped)
        };
        if ids.is_empty() {
            bail!(t!("error.playlist_no_matches").into_owned());
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!(t!("error.playlist_path").into_owned()))?;
        Ok((self.insert_playlist(name, None, ids)?, skipped))
    }

    pub fn export_playlist(&self, id: &str, destination: &Path) -> Result<(usize, usize)> {
        let format = format(destination)?;
        let inner = self.inner.read();
        let pl = inner
            .store
            .playlists
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| anyhow::anyhow!(t!("error.playlist_missing").into_owned()))?;
        let mut paths = Vec::new();
        let mut skipped = if pl.query.is_none() {
            pl.track_ids.len()
        } else {
            0
        };
        for track in Self::playlist_members(&inner, pl) {
            if pl.query.is_none() {
                skipped -= 1;
            }
            if track.cue_path.is_some() {
                skipped += 1;
                continue;
            }
            let path = track
                .path
                .to_str()
                .filter(|p| !p.contains(['\r', '\n']) && !p.starts_with('#'))
                .ok_or_else(|| anyhow::anyhow!(t!("error.playlist_path").into_owned()))?;
            paths.push(path);
        }
        if paths.is_empty() {
            bail!(t!("error.playlist_no_matches").into_owned());
        }
        let mut output = Vec::new();
        match format {
            Format::M3u => {
                writeln!(output, "#EXTM3U")?;
                for path in &paths {
                    writeln!(output, "{path}")?;
                }
            }
            Format::Pls => {
                writeln!(output, "[playlist]")?;
                for (i, path) in paths.iter().enumerate() {
                    writeln!(output, "File{}={path}", i + 1)?;
                }
                writeln!(output, "NumberOfEntries={}\nVersion=2", paths.len())?;
            }
        }
        let count = paths.len();
        drop(inner);
        // Never truncate an existing playlist (or a different file at that path).
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)?
            .write_all(&output)?;
        Ok((count, skipped))
    }
}

fn lexical_key(path: &Path) -> PathBuf {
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
    #[cfg(windows)]
    {
        let name = normalized.to_string_lossy();
        PathBuf::from(name.strip_prefix(r"\\?\").unwrap_or(&name).to_lowercase())
    }
    #[cfg(not(windows))]
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ordered_pls_and_m3u_comments() {
        assert_eq!(
            entries(
                "[playlist]\nFile2=b.wav\nTitle2=B\nfile1=a.wav\nVersion=2",
                Format::Pls
            ),
            ["a.wav", "b.wav"]
        );
        assert_eq!(
            entries("#EXTM3U\r\n#EXTINF:2,A\r\n音乐/a.wav\r\n", Format::M3u),
            ["音乐/a.wav"]
        );
        assert_eq!(
            lexical_key(Path::new("music/sub/../song.wav")),
            lexical_key(Path::new("music/song.wav"))
        );
    }
}
