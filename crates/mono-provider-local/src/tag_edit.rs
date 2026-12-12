use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, bail};
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::tag::{ItemKey, Tag, TagExt};
use rust_i18n::t;

use crate::LocalProvider;

/// Omitted fields remain untouched. Each file is committed independently.
#[derive(Default)]
pub struct TagPatch {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
}

impl LocalProvider {
    pub fn edit_tags(&self, ids: &[String], patch: &TagPatch) -> (usize, usize, Option<String>) {
        let mut changed = 0;
        let mut skipped = 0;
        let mut error = None;
        let paths = {
            let inner = self.inner.read();
            ids.iter()
                .map(|id| {
                    inner.by_id.get(id).and_then(|&i| {
                        let track = &inner.tracks[i];
                        track.cue_path.is_none().then(|| track.path.clone())
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut seen = HashSet::new();
        for path in paths {
            let Some(path) = path else {
                skipped += 1;
                continue;
            };
            if !seen.insert(path.clone()) {
                continue;
            }
            match write_tags(&path, patch) {
                Ok(()) => changed += 1,
                Err(e) => {
                    skipped += 1;
                    error.get_or_insert_with(|| format!("{}: {e}", path.display()));
                }
            }
        }
        (changed, skipped, error)
    }
}

fn write_tags(path: &Path, patch: &TagPatch) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!(t!("error.playlist_path").into_owned()))?;
    let original = std::fs::symlink_metadata(path)?;
    if !original.is_file() || original.permissions().readonly() {
        bail!(t!("error.tag_not_writable").into_owned());
    }
    let mut source = std::fs::File::open(path)?;
    let mut tagged = lofty::read_from(&mut source)?;
    if tagged.primary_tag().is_none() {
        let kind = tagged.primary_tag_type();
        // Keep the original secondary tags on disk; seed a missing primary
        // tag with the common fields so a partial edit doesn't hide them.
        let mut primary = Tag::new(kind);
        if let Some(previous) = tagged.first_tag() {
            for key in [
                ItemKey::TrackTitle,
                ItemKey::TrackArtist,
                ItemKey::AlbumTitle,
                ItemKey::Genre,
            ] {
                for value in previous.get_strings(&key) {
                    primary.push(lofty::tag::TagItem::new(
                        key.clone(),
                        lofty::tag::ItemValue::Text(value.to_owned()),
                    ));
                }
            }
        }
        tagged.insert_tag(primary);
    }
    let tag = tagged
        .primary_tag_mut()
        .ok_or_else(|| anyhow::anyhow!(t!("error.tag_not_writable").into_owned()))?;
    for (key, value) in [
        (ItemKey::TrackTitle, &patch.title),
        (ItemKey::TrackArtist, &patch.artist),
        (ItemKey::AlbumTitle, &patch.album),
        (ItemKey::Genre, &patch.genre),
    ] {
        if let Some(value) = value {
            tag.remove_key(&key);
            if !value.is_empty() && !tag.insert_text(key, value.clone()) {
                bail!(t!("error.tag_not_writable").into_owned());
            }
        }
    }
    let mut copy = tempfile::NamedTempFile::new_in(parent)?;
    use std::io::{Seek, SeekFrom};
    source.seek(SeekFrom::Start(0))?;
    std::io::copy(&mut source, copy.as_file_mut())?;
    drop(source);
    copy.as_file_mut().seek(SeekFrom::Start(0))?;
    tag.save_to(copy.as_file_mut(), WriteOptions::default())?;
    copy.as_file().set_permissions(original.permissions())?;
    copy.as_file().sync_all()?;
    let current = std::fs::symlink_metadata(path)?;
    if !current.is_file()
        || current.len() != original.len()
        || current.modified()? != original.modified()?
    {
        bail!(t!("error.tag_changed").into_owned());
    }
    copy.persist(path)?;
    Ok(())
}
