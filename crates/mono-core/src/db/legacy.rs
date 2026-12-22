//! One-time migration from legacy JSON files to SQLite (preserving `.json.bak`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::params;
use serde::Deserialize;

use crate::{PlayQueue, Track, now_ms};

use super::{Database, LocalEnrichmentRecord, LocalPlaylistRecord, SavedPosition};

impl Database {
    pub(super) fn migrate_legacy_json(&self, dir: &Path) {
        self.migrate_kv_file(dir, "settings.json", "settings");
        self.migrate_kv_file(dir, "spotify-ops.json", "spotify_ops");
        self.migrate_recent_file(dir);
        self.migrate_playback_file(dir);
        self.migrate_local_library_file(dir);
    }

    fn migrate_kv_file(&self, dir: &Path, filename: &str, kv_key: &str) {
        let path = dir.join(filename);
        if !path.is_file() {
            return;
        }
        if self.kv_get::<serde_json::Value>(kv_key).is_some() {
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            log::warn!("skipping invalid legacy JSON {}", path.display());
            return;
        };
        if let Err(e) = self.kv_set(kv_key, &val) {
            log::warn!("failed migrating {} to SQLite: {e}", path.display());
            return;
        }
        backup_legacy_file(&path);
        log::info!("migrated {} -> SQLite kv/{kv_key}", filename);
    }

    fn migrate_recent_file(&self, dir: &Path) {
        let path = dir.join("recent.json");
        if !path.is_file() || self.play_history_count() > 0 {
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let Ok(tracks) = serde_json::from_slice::<Vec<Track>>(&bytes) else {
            log::warn!("skipping invalid legacy JSON {}", path.display());
            return;
        };
        let base_ts = now_ms() as i64;
        let result: Result<()> = (|| {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO play_history
                     (provider, track_id, track_json, played_at_ms, play_count)
                     VALUES (?1, ?2, ?3, ?4, 1)",
                )?;
                for (idx, track) in tracks.iter().enumerate() {
                    let json = serde_json::to_string(track)?;
                    stmt.execute(params![
                        track.key.provider.key(),
                        track.key.id,
                        json,
                        base_ts - idx as i64,
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })();
        if let Err(e) = result {
            log::warn!("failed migrating recent.json to SQLite: {e}");
            return;
        }
        backup_legacy_file(&path);
        log::info!("migrated {} play history entries -> SQLite", tracks.len());
    }

    fn migrate_playback_file(&self, dir: &Path) {
        #[derive(Deserialize)]
        struct LegacyPlayback {
            queue: PlayQueue,
            position_ms: u64,
            duration_ms: u64,
        }

        let path = dir.join("playback.json");
        if !path.is_file() || self.load_playback().is_some() {
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let Ok(mut legacy) = serde_json::from_slice::<LegacyPlayback>(&bytes) else {
            log::warn!("skipping invalid legacy JSON {}", path.display());
            return;
        };
        legacy.queue.sanitize();
        let updated_at_ms = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |age| age.as_millis() as u64);
        let progress = SavedPosition {
            position_ms: legacy.position_ms,
            duration_ms: legacy.duration_ms,
            updated_at_ms,
        };
        if let Err(e) = self.save_playback_full(&legacy.queue, progress) {
            log::warn!("failed migrating playback.json to SQLite: {e}");
            return;
        }
        backup_legacy_file(&path);
        log::info!("migrated playback.json -> SQLite");
    }

    fn migrate_local_library_file(&self, dir: &Path) {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct LegacyLocalLibrary {
            folders: Vec<PathBuf>,
            liked_ids: Vec<String>,
            playlists: Vec<LocalPlaylistRecord>,
            enrichment: HashMap<String, LocalEnrichmentRecord>,
        }

        let path = dir.join("local-library.json");
        if !path.is_file() {
            return;
        }
        if !self.local_folders().is_empty()
            || !self.local_liked_ids().is_empty()
            || !self.local_playlists().is_empty()
            || !self.local_load_enrichments().is_empty()
        {
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let Ok(legacy) = serde_json::from_slice::<LegacyLocalLibrary>(&bytes) else {
            log::warn!("skipping invalid legacy JSON {}", path.display());
            return;
        };

        let base_ts = now_ms() as i64;
        let result: Result<()> = (|| {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            for (idx, folder) in legacy.folders.iter().enumerate() {
                tx.execute(
                    "INSERT OR IGNORE INTO local_folders (path, added_at_ms) VALUES (?1, ?2)",
                    params![folder.to_string_lossy().as_ref(), base_ts + idx as i64],
                )?;
            }
            for (idx, id) in legacy.liked_ids.iter().enumerate() {
                // Legacy vec was newest-first.
                tx.execute(
                    "INSERT OR IGNORE INTO local_liked (track_id, liked_at_ms) VALUES (?1, ?2)",
                    params![id, base_ts - idx as i64],
                )?;
            }
            for (pl_idx, pl) in legacy.playlists.iter().enumerate() {
                tx.execute(
                    "INSERT OR IGNORE INTO local_playlists (id, name, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?3)",
                    params![pl.id, pl.name, base_ts + pl_idx as i64],
                )?;
                for (pos, tid) in pl.track_ids.iter().enumerate() {
                    tx.execute(
                        "INSERT OR IGNORE INTO local_playlist_tracks (playlist_id, track_id, position)
                         VALUES (?1, ?2, ?3)",
                        params![pl.id, tid, pos as i64],
                    )?;
                }
            }
            for (tid, rec) in &legacy.enrichment {
                tx.execute(
                    "INSERT OR REPLACE INTO local_enrichment
                     (track_id, cover_url, lrc, tlyric, attempted, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        tid,
                        rec.cover_url,
                        rec.lrc,
                        rec.tlyric,
                        i64::from(rec.attempted),
                        base_ts,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })();
        if let Err(e) = result {
            log::warn!("failed migrating local-library.json to SQLite: {e}");
            return;
        }
        backup_legacy_file(&path);
        log::info!(
            "migrated local-library.json ({} folders, {} likes, {} playlists, {} enrichments) -> SQLite",
            legacy.folders.len(),
            legacy.liked_ids.len(),
            legacy.playlists.len(),
            legacy.enrichment.len(),
        );
    }
}

fn backup_legacy_file(path: &Path) {
    let mut bak = path.as_os_str().to_os_string();
    bak.push(".bak");
    let bak_path = PathBuf::from(bak);
    if bak_path.exists() {
        let _ = std::fs::remove_file(&bak_path);
    }
    if let Err(e) = std::fs::rename(path, &bak_path) {
        log::warn!(
            "migrated {} but failed to rename backup: {e}",
            path.display()
        );
    }
}
