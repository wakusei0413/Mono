//! Local music library (folders, tracks, likes, playlists, enrichments) and hybrid playlists.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::params;

use crate::{Quality, Track, TrackKey, now_ms};

use super::{
    Database, HybridPlaylistRecord, LocalEnrichmentRecord, LocalPlaylistRecord, LocalTrackRecord,
};

impl Database {
    // ---------------------------------------------------------- local library

    pub fn local_folders(&self) -> Vec<PathBuf> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare("SELECT path FROM local_folders ORDER BY added_at_ms ASC")
        {
            Ok(s) => s,
            Err(e) => {
                log::warn!("sqlite local_folders prepare failed: {e}");
                return Vec::new();
            }
        };
        let rows = match stmt.query_map([], |r| r.get::<_, String>(0)) {
            Ok(r) => r,
            Err(e) => {
                log::warn!("sqlite local_folders query failed: {e}");
                return Vec::new();
            }
        };
        rows.flatten().map(PathBuf::from).collect()
    }

    pub fn local_add_folders(&self, folders: &[PathBuf]) -> Result<()> {
        if folders.is_empty() {
            return Ok(());
        }
        let mut ts = now_ms() as i64;
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO local_folders (path, added_at_ms) VALUES (?1, ?2)",
            )?;
            for f in folders {
                stmt.execute(params![f.to_string_lossy().as_ref(), ts])?;
                ts += 1;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn local_remove_folder(&self, folder: &Path) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM local_folders WHERE path = ?1",
            [folder.to_string_lossy().as_ref()],
        )?;
        Ok(())
    }

    pub fn local_load_tracks(&self) -> Vec<LocalTrackRecord> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare(
            "SELECT path, file_mtime_ms, file_size, cue_path, cue_mtime_ms,
                    track_json, format, bitrate, size, quality,
                    range_start_ms, range_end_ms, embedded_lyrics,
                    sidecar_lrc, sidecar_lrc_mtime_ms, has_local_cover, has_local_lyrics,
                    sample_rate, bit_depth, channels,
                    rg_track_gain_mb, rg_track_peak_ppm, rg_album_gain_mb, rg_album_peak_ppm
             FROM local_tracks",
        ) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("sqlite local_load_tracks prepare failed: {e}");
                return Vec::new();
            }
        };
        let rows = match stmt.query_map([], |r| {
            let track_json = r.get::<_, String>(5)?;
            let Ok(track) = serde_json::from_str::<Track>(&track_json) else {
                return Ok(None);
            };
            Ok(Some(LocalTrackRecord {
                track,
                path: PathBuf::from(r.get::<_, String>(0)?),
                file_mtime_ms: r.get::<_, i64>(1)?.max(0) as u64,
                file_size: r.get::<_, i64>(2)?.max(0) as u64,
                cue_path: r.get::<_, Option<String>>(3)?.map(PathBuf::from),
                cue_mtime_ms: r.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u64),
                format: r.get::<_, String>(6)?,
                bitrate: r.get::<_, i64>(7)?.max(0) as u64,
                size: r.get::<_, i64>(8)?.max(0) as u64,
                quality: decode_quality(&r.get::<_, String>(9)?),
                range_start_ms: r.get::<_, Option<i64>>(10)?.map(|v| v.max(0) as u64),
                range_end_ms: r.get::<_, Option<i64>>(11)?.map(|v| v.max(0) as u64),
                embedded_lyrics: r.get::<_, Option<String>>(12)?,
                sidecar_lrc: r.get::<_, Option<String>>(13)?.map(PathBuf::from),
                sidecar_lrc_mtime_ms: r.get::<_, Option<i64>>(14)?.map(|v| v.max(0) as u64),
                has_local_cover: r.get::<_, i64>(15)? != 0,
                has_local_lyrics: r.get::<_, i64>(16)? != 0,
                sample_rate: r
                    .get::<_, Option<i64>>(17)?
                    .and_then(|v| u32::try_from(v).ok()),
                bit_depth: r
                    .get::<_, Option<i64>>(18)?
                    .and_then(|v| u8::try_from(v).ok()),
                channels: r
                    .get::<_, Option<i64>>(19)?
                    .and_then(|v| u8::try_from(v).ok()),
                rg_track_gain_mb: r.get::<_, Option<i64>>(20)?.map(|v| v as i32),
                rg_track_peak_ppm: r
                    .get::<_, Option<i64>>(21)?
                    .and_then(|v| u32::try_from(v).ok()),
                rg_album_gain_mb: r.get::<_, Option<i64>>(22)?.map(|v| v as i32),
                rg_album_peak_ppm: r
                    .get::<_, Option<i64>>(23)?
                    .and_then(|v| u32::try_from(v).ok()),
            }))
        }) {
            Ok(r) => r,
            Err(e) => {
                log::warn!("sqlite local_load_tracks query failed: {e}");
                return Vec::new();
            }
        };

        let mut out: Vec<LocalTrackRecord> = rows.flatten().flatten().collect();
        out.sort_by(|a, b| {
            a.track
                .album
                .name
                .cmp(&b.track.album.name)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.range_start_ms.cmp(&b.range_start_ms))
        });
        out
    }

    /// Atomically replace the cached local track index after a scan.
    pub fn local_replace_tracks(&self, tracks: &[LocalTrackRecord]) -> Result<()> {
        let ts = now_ms() as i64;
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM local_tracks", [])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO local_tracks (
                    track_id, path, file_mtime_ms, file_size, cue_path, cue_mtime_ms,
                    track_json, format, bitrate, size, quality,
                    range_start_ms, range_end_ms, embedded_lyrics,
                    sidecar_lrc, sidecar_lrc_mtime_ms, has_local_cover, has_local_lyrics,
                    sample_rate, bit_depth, channels,
                    rg_track_gain_mb, rg_track_peak_ppm, rg_album_gain_mb, rg_album_peak_ppm,
                    updated_at_ms
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?10, ?11,
                    ?12, ?13, ?14,
                    ?15, ?16, ?17, ?18,
                    ?19, ?20, ?21,
                    ?22, ?23, ?24, ?25,
                    ?26
                 )",
            )?;
            for rec in tracks {
                let track_json = serde_json::to_string(&rec.track)?;
                let path = rec.path.to_string_lossy();
                let cue_path = rec
                    .cue_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned());
                let sidecar_lrc = rec
                    .sidecar_lrc
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned());
                stmt.execute(params![
                    rec.track.key.id,
                    path.as_ref(),
                    rec.file_mtime_ms as i64,
                    rec.file_size as i64,
                    cue_path,
                    rec.cue_mtime_ms.map(|v| v as i64),
                    track_json,
                    rec.format,
                    rec.bitrate as i64,
                    rec.size as i64,
                    encode_quality(rec.quality),
                    rec.range_start_ms.map(|v| v as i64),
                    rec.range_end_ms.map(|v| v as i64),
                    rec.embedded_lyrics,
                    sidecar_lrc,
                    rec.sidecar_lrc_mtime_ms.map(|v| v as i64),
                    i64::from(rec.has_local_cover),
                    i64::from(rec.has_local_lyrics),
                    rec.sample_rate.map(i64::from),
                    rec.bit_depth.map(i64::from),
                    rec.channels.map(i64::from),
                    rec.rg_track_gain_mb.map(i64::from),
                    rec.rg_track_peak_ppm.map(i64::from),
                    rec.rg_album_gain_mb.map(i64::from),
                    rec.rg_album_peak_ppm.map(i64::from),
                    ts,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn local_liked_ids(&self) -> Vec<String> {
        let conn = self.conn.lock();
        let mut stmt =
            match conn.prepare("SELECT track_id FROM local_liked ORDER BY liked_at_ms DESC") {
                Ok(s) => s,
                Err(e) => {
                    log::warn!("sqlite local_liked_ids prepare failed: {e}");
                    return Vec::new();
                }
            };
        let rows = match stmt.query_map([], |r| r.get::<_, String>(0)) {
            Ok(r) => r,
            Err(e) => {
                log::warn!("sqlite local_liked_ids query failed: {e}");
                return Vec::new();
            }
        };
        rows.flatten().collect()
    }

    pub fn local_set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        let conn = self.conn.lock();
        if liked {
            let ts = now_ms() as i64;
            conn.execute(
                "INSERT INTO local_liked (track_id, liked_at_ms)
                 VALUES (?1, ?2)
                 ON CONFLICT(track_id) DO UPDATE SET liked_at_ms = excluded.liked_at_ms",
                params![track_id, ts],
            )?;
        } else {
            conn.execute("DELETE FROM local_liked WHERE track_id = ?1", [track_id])?;
        }
        Ok(())
    }

    pub fn local_playlists(&self) -> Vec<LocalPlaylistRecord> {
        let conn = self.conn.lock();
        let mut pl_stmt = match conn.prepare(
            "SELECT id, name, query FROM local_playlists ORDER BY created_at_ms ASC, id ASC",
        ) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("sqlite local_playlists prepare failed: {e}");
                return Vec::new();
            }
        };
        let pl_rows = match pl_stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        }) {
            Ok(r) => r,
            Err(e) => {
                log::warn!("sqlite local_playlists query failed: {e}");
                return Vec::new();
            }
        };
        let mut playlists: Vec<LocalPlaylistRecord> = pl_rows
            .flatten()
            .map(|(id, name, query)| LocalPlaylistRecord {
                id,
                name,
                track_ids: Vec::new(),
                query,
            })
            .collect();

        if let Ok(mut tr_stmt) = conn.prepare(
            "SELECT playlist_id, track_id FROM local_playlist_tracks ORDER BY position ASC",
        ) && let Ok(tr_rows) =
            tr_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        {
            let mut by_id: HashMap<String, usize> = HashMap::new();
            for (i, pl) in playlists.iter().enumerate() {
                by_id.insert(pl.id.clone(), i);
            }
            for (pl_id, tr_id) in tr_rows.flatten() {
                if let Some(&i) = by_id.get(&pl_id) {
                    playlists[i].track_ids.push(tr_id);
                }
            }
        }
        playlists
    }

    pub fn local_create_playlist(&self, id: &str, name: &str) -> Result<()> {
        self.local_insert_playlist(&LocalPlaylistRecord {
            id: id.to_owned(),
            name: name.to_owned(),
            track_ids: Vec::new(),
            query: None,
        })
    }

    pub fn local_insert_playlist(&self, playlist: &LocalPlaylistRecord) -> Result<()> {
        let ts = now_ms() as i64;
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO local_playlists (id, name, created_at_ms, updated_at_ms, query)
             VALUES (?1, ?2, ?3, ?3, ?4)",
            params![playlist.id, playlist.name, ts, playlist.query],
        )?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO local_playlist_tracks (playlist_id, track_id, position) VALUES (?1, ?2, ?3)",
            )?;
            for (index, id) in playlist.track_ids.iter().enumerate() {
                insert.execute(params![playlist.id, id, index as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn local_rename_playlist(&self, id: &str, new_name: &str) -> Result<bool> {
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE local_playlists SET name = ?1, updated_at_ms = ?2 WHERE id = ?3",
            params![new_name, ts, id],
        )?;
        Ok(changed > 0)
    }

    pub fn local_delete_playlist(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM local_playlists WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn local_add_track_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<bool> {
        let ts = now_ms() as i64;
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let next_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM local_playlist_tracks WHERE playlist_id = ?1",
            [playlist_id],
            |r| r.get(0),
        )?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO local_playlist_tracks (playlist_id, track_id, position)
             VALUES (?1, ?2, ?3)",
            params![playlist_id, track_id, next_pos],
        )?;
        if inserted > 0 {
            tx.execute(
                "UPDATE local_playlists SET updated_at_ms = ?1 WHERE id = ?2",
                params![ts, playlist_id],
            )?;
        }
        tx.commit()?;
        Ok(inserted > 0)
    }

    pub fn local_remove_track_from_playlist(
        &self,
        playlist_id: &str,
        track_id: &str,
    ) -> Result<()> {
        let ts = now_ms() as i64;
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM local_playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2",
            params![playlist_id, track_id],
        )?;
        tx.execute(
            "UPDATE local_playlists SET updated_at_ms = ?1 WHERE id = ?2",
            params![ts, playlist_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn local_load_enrichments(&self) -> HashMap<String, LocalEnrichmentRecord> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn
            .prepare("SELECT track_id, cover_url, lrc, tlyric, attempted FROM local_enrichment")
        else {
            return HashMap::new();
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                LocalEnrichmentRecord {
                    cover_url: r.get(1)?,
                    lrc: r.get(2)?,
                    tlyric: r.get(3)?,
                    attempted: r.get::<_, i64>(4)? != 0,
                },
            ))
        }) else {
            return HashMap::new();
        };
        rows.flatten().collect()
    }

    pub fn local_upsert_enrichment(
        &self,
        track_id: &str,
        record: &LocalEnrichmentRecord,
    ) -> Result<()> {
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO local_enrichment (track_id, cover_url, lrc, tlyric, attempted, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(track_id) DO UPDATE SET
                cover_url = excluded.cover_url,
                lrc = excluded.lrc,
                tlyric = excluded.tlyric,
                attempted = excluded.attempted,
                updated_at_ms = excluded.updated_at_ms",
            params![
                track_id,
                record.cover_url,
                record.lrc,
                record.tlyric,
                i64::from(record.attempted),
                ts,
            ],
        )?;
        Ok(())
    }

    // ------------------------------------------------------- hybrid playlists

    /// Load all Mono cross-platform hybrid playlists, newest updated first.
    pub fn hybrid_playlists(&self) -> Vec<HybridPlaylistRecord> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, name, updated_at_ms FROM hybrid_playlists ORDER BY updated_at_ms DESC, created_at_ms DESC",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?.max(0) as u64,
            ))
        }) else {
            return Vec::new();
        };
        let mut playlists = Vec::new();
        for (id, name, updated_at_ms) in rows.flatten() {
            let tracks = conn
                .prepare(
                    "SELECT track_json FROM hybrid_playlist_tracks
                     WHERE playlist_id = ?1
                     ORDER BY position ASC, added_at_ms ASC",
                )
                .ok()
                .and_then(|mut s| {
                    s.query_map([&id], |r| r.get::<_, String>(0))
                        .ok()
                        .map(|it| {
                            it.flatten()
                                .filter_map(|raw| serde_json::from_str::<Track>(&raw).ok())
                                .collect::<Vec<_>>()
                        })
                })
                .unwrap_or_default();
            playlists.push(HybridPlaylistRecord {
                id,
                name,
                tracks,
                updated_at_ms,
            });
        }
        playlists
    }

    pub fn hybrid_create_playlist(&self, id: &str, name: &str) -> Result<()> {
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO hybrid_playlists (id, name, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![id, name, ts, ts],
        )?;
        Ok(())
    }

    pub fn hybrid_rename_playlist(&self, id: &str, name: &str) -> Result<()> {
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE hybrid_playlists SET name = ?1, updated_at_ms = ?2 WHERE id = ?3",
            params![name, ts, id],
        )?;
        Ok(())
    }

    pub fn hybrid_delete_playlist(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM hybrid_playlists WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Append a track (from any platform) to a hybrid playlist.
    /// Returns `Ok(false)` when the track is already in the playlist.
    pub fn hybrid_add_track(&self, playlist_id: &str, track: &Track) -> Result<bool> {
        let json = serde_json::to_string(track)?;
        let ts = now_ms() as i64;
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let next_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM hybrid_playlist_tracks WHERE playlist_id = ?1",
            [playlist_id],
            |r| r.get(0),
        )?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO hybrid_playlist_tracks
                (playlist_id, position, provider, track_id, track_json, added_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                playlist_id,
                next_pos,
                track.key.provider.key(),
                track.key.id,
                json,
                ts,
            ],
        )?;
        if inserted > 0 {
            tx.execute(
                "UPDATE hybrid_playlists SET updated_at_ms = ?1 WHERE id = ?2",
                params![ts, playlist_id],
            )?;
        }
        tx.commit()?;
        Ok(inserted > 0)
    }

    pub fn hybrid_remove_track(&self, playlist_id: &str, key: &TrackKey) -> Result<bool> {
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM hybrid_playlist_tracks
             WHERE playlist_id = ?1 AND provider = ?2 AND track_id = ?3",
            params![playlist_id, key.provider.key(), key.id],
        )?;
        if deleted > 0 {
            conn.execute(
                "UPDATE hybrid_playlists SET updated_at_ms = ?1 WHERE id = ?2",
                params![ts, playlist_id],
            )?;
        }
        Ok(deleted > 0)
    }
}

fn encode_quality(q: Quality) -> &'static str {
    match q {
        Quality::Standard => "standard",
        Quality::Higher => "higher",
        Quality::Lossless => "lossless",
        Quality::HiRes => "hires",
    }
}

fn decode_quality(s: &str) -> Quality {
    match s {
        "standard" => Quality::Standard,
        "lossless" => Quality::Lossless,
        "hires" => Quality::HiRes,
        _ => Quality::Higher,
    }
}
