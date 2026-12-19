//! Local library persistence backed by Mono's SQLite [`Database`].
//! Never modifies files inside the user's music directories.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use mono_core::Database;
pub use mono_core::db::{
    LocalEnrichmentRecord as EnrichedMeta, LocalPlaylistRecord as LocalPlaylist,
};

#[derive(Debug, Clone, Default)]
pub struct LibraryStore {
    pub folders: Vec<PathBuf>,
    pub liked_ids: Vec<String>,
    pub playlists: Vec<LocalPlaylist>,
    pub enrichment: HashMap<String, EnrichedMeta>,
}

impl LibraryStore {
    pub fn load(db: &Database) -> Self {
        Self {
            folders: db.local_folders(),
            liked_ids: db.local_liked_ids(),
            playlists: db.local_playlists(),
            enrichment: db.local_load_enrichments(),
        }
    }

    pub fn add_folders(&mut self, db: &Database, folders: &[PathBuf]) -> Result<()> {
        let mut added = Vec::new();
        for f in folders {
            if f.is_dir() && !self.folders.contains(f) && !added.contains(f) {
                added.push(f.clone());
            }
        }
        db.local_add_folders(&added)?;
        self.folders.extend(added);
        Ok(())
    }

    pub fn remove_folder(&mut self, db: &Database, folder: &Path) -> Result<()> {
        db.local_remove_folder(folder)?;
        self.folders.retain(|f| f != folder);
        Ok(())
    }

    pub fn set_liked(&mut self, db: &Database, track_id: &str, liked: bool) -> Result<()> {
        db.local_set_liked(track_id, liked)?;
        if liked {
            if !self.liked_ids.iter().any(|id| id == track_id) {
                self.liked_ids.insert(0, track_id.to_string());
            }
        } else {
            self.liked_ids.retain(|id| id != track_id);
        }
        Ok(())
    }

    pub fn upsert_enrichment(
        &mut self,
        db: &Database,
        track_id: &str,
        cover_url: Option<String>,
        lrc: Option<String>,
        tlyric: Option<String>,
    ) -> Result<()> {
        let mut record = self.enrichment.get(track_id).cloned().unwrap_or_default();
        if cover_url.is_some() {
            record.cover_url = cover_url;
        }
        if lrc.is_some() {
            record.lrc = lrc;
        }
        if tlyric.is_some() {
            record.tlyric = tlyric;
        }
        record.attempted = true;
        db.local_upsert_enrichment(track_id, &record)?;
        self.enrichment.insert(track_id.to_string(), record);
        Ok(())
    }

    pub fn create_playlist(&mut self, db: &Database, pl: LocalPlaylist) -> Result<()> {
        db.local_insert_playlist(&pl)?;
        self.playlists.push(pl);
        Ok(())
    }

    pub fn rename_playlist(&mut self, db: &Database, id: &str, new_name: &str) -> Result<bool> {
        let Some(pl) = self.playlists.iter_mut().find(|p| p.id == id) else {
            return Ok(false);
        };
        db.local_rename_playlist(id, new_name)?;
        pl.name = new_name.to_string();
        Ok(true)
    }

    pub fn delete_playlist(&mut self, db: &Database, id: &str) -> Result<()> {
        db.local_delete_playlist(id)?;
        self.playlists.retain(|p| p.id != id);
        Ok(())
    }

    pub fn add_track_to_playlist(
        &mut self,
        db: &Database,
        playlist_id: &str,
        track_id: &str,
    ) -> Result<Option<bool>> {
        let Some(pl) = self.playlists.iter_mut().find(|p| p.id == playlist_id) else {
            return Ok(None);
        };
        if pl.query.is_some() {
            anyhow::bail!(rust_i18n::t!("error.smart_read_only").into_owned());
        }
        if pl.track_ids.iter().any(|id| id == track_id) {
            return Ok(Some(false));
        }
        db.local_add_track_to_playlist(playlist_id, track_id)?;
        pl.track_ids.push(track_id.to_string());
        Ok(Some(true))
    }

    pub fn remove_track_from_playlist(
        &mut self,
        db: &Database,
        playlist_id: &str,
        track_id: &str,
    ) -> Result<bool> {
        let Some(pl) = self.playlists.iter_mut().find(|p| p.id == playlist_id) else {
            return Ok(false);
        };
        db.local_remove_track_from_playlist(playlist_id, track_id)?;
        pl.track_ids.retain(|id| id != track_id);
        Ok(true)
    }
}
