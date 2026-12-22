//! Play history, listening events, playback queue/progress, and per-track positions.

use std::collections::HashMap;

use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::{PlayMode, PlayQueue, ProviderId, Track, now_ms};

use super::{Database, PlaybackRecord, SavedPosition};

const TRACK_POSITIONS_MAX: usize = 2000;

impl Database {
    // ----------------------------------------------------------- play history

    pub fn history_entries(&self, provider: Option<ProviderId>) -> Result<Vec<(Track, u64, u64)>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT track_json, played_at_ms, play_count FROM play_history
            WHERE ?1 IS NULL OR provider = ?1 ORDER BY played_at_ms DESC, provider, track_id",
        )?;
        let mut rows = stmt.query([provider.map(ProviderId::key)])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            entries.push((
                serde_json::from_str(&row.get::<_, String>(0)?)?,
                row.get(1)?,
                row.get(2)?,
            ));
        }
        Ok(entries)
    }

    /// Record a track play (deduplicated per track, newest first, increments play_count).
    pub fn record_play(&self, track: &Track) -> Result<()> {
        let json = serde_json::to_string(track)?;
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO play_history (provider, track_id, track_json, played_at_ms, play_count)
             VALUES (?1, ?2, ?3, ?4, 1)
             ON CONFLICT(provider, track_id) DO UPDATE SET
                track_json = excluded.track_json,
                played_at_ms = excluded.played_at_ms,
                play_count = play_history.play_count + 1",
            params![track.key.provider.key(), track.key.id, json, ts],
        )?;
        Ok(())
    }

    /// Return up to `limit` most recently played tracks.
    pub fn list_play_history(&self, limit: usize) -> Vec<Track> {
        let conn = self.conn.lock();
        let mut stmt = match conn
            .prepare("SELECT track_json FROM play_history ORDER BY played_at_ms DESC LIMIT ?1")
        {
            Ok(s) => s,
            Err(e) => {
                log::warn!("sqlite list_play_history prepare failed: {e}");
                return Vec::new();
            }
        };
        let rows = match stmt.query_map([limit as i64], |r| r.get::<_, String>(0)) {
            Ok(r) => r,
            Err(e) => {
                log::warn!("sqlite list_play_history query failed: {e}");
                return Vec::new();
            }
        };
        rows.flatten()
            .filter_map(|json| serde_json::from_str::<Track>(&json).ok())
            .collect()
    }

    pub fn play_history_count(&self) -> u64 {
        let conn = self.conn.lock();
        match conn.query_row("SELECT COUNT(*) FROM play_history", [], |r| {
            r.get::<_, i64>(0)
        }) {
            Ok(n) => n.max(0) as u64,
            Err(e) => {
                log::warn!("sqlite play_history_count failed: {e}");
                0
            }
        }
    }

    pub fn clear_play_history(&self) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM play_history", [])?;
        tx.execute("DELETE FROM listening_events", [])?;
        tx.execute("UPDATE listening_epoch SET since_ms=?", [now_ms()])?;
        tx.commit()?;
        Ok(())
    }

    pub fn start_listen(
        &self,
        provider: ProviderId,
        started: u64,
        event: &impl Serialize,
    ) -> Result<i64> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO listening_events(started_ms,provider,payload) VALUES(?,?,?)",
            params![started, provider.key(), serde_json::to_string(event)?],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn update_listen(&self, id: i64, event: &impl Serialize) -> Result<()> {
        self.conn.lock().execute(
            "UPDATE listening_events SET payload=? WHERE id=?",
            params![serde_json::to_string(event)?, id],
        )?;
        Ok(())
    }

    pub fn listening_since(&self) -> Result<u64> {
        self.conn
            .lock()
            .query_row("SELECT since_ms FROM listening_epoch", [], |r| r.get(0))
            .context(
                "start the updated Mono desktop or mono-cli serve first to enable listening history",
            )
    }

    pub fn listens<T: DeserializeOwned>(
        &self,
        from: u64,
        to: u64,
        p: Option<ProviderId>,
    ) -> Result<Vec<(i64, T)>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id,payload FROM listening_events
            WHERE started_ms>=?1 AND started_ms<?2 AND (?3 IS NULL OR provider=?3)
            ORDER BY started_ms DESC,id DESC",
        )?;
        let mut rows = stmt.query(params![from, to, p.map(ProviderId::key)])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push((
                row.get(0)?,
                serde_json::from_str(&row.get::<_, String>(1)?)?,
            ));
        }
        Ok(out)
    }

    // --------------------------------------------------------------- playback

    pub fn load_playback(&self) -> Option<PlaybackRecord> {
        let conn = self.conn.lock();
        let (mode, cursor, progress): (String, Option<i64>, SavedPosition) = conn
            .query_row(
                "SELECT mode, cursor, position_ms, duration_ms, updated_at_ms
                 FROM playback_state WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, SavedPosition::from_row(r, 2)?)),
            )
            .optional()
            .ok()??;

        let mode = decode_play_mode(&mode);
        let cursor = cursor.and_then(|c| usize::try_from(c).ok());

        let mut stmt = conn
            .prepare("SELECT order_idx, track_json FROM playback_queue ORDER BY idx ASC")
            .ok()?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .ok()?;

        let mut tracks = Vec::new();
        let mut order = Vec::new();
        for row in rows.flatten() {
            if let Ok(track) = serde_json::from_str::<Track>(&row.1) {
                tracks.push(track);
                order.push(row.0.max(0) as usize);
            }
        }
        if tracks.is_empty() {
            return None;
        }
        let queue = PlayQueue::from_parts(tracks, order, cursor, mode);
        Some(PlaybackRecord { queue, progress })
    }

    /// Persist both the full queue and playback state atomically.
    /// Call when queue contents, order, mode, or current track change.
    pub fn save_playback_full(&self, queue: &PlayQueue, progress: SavedPosition) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        if queue.is_empty() {
            tx.execute("DELETE FROM playback_state", [])?;
            tx.execute("DELETE FROM playback_queue", [])?;
            tx.commit()?;
            return Ok(());
        }
        tx.execute(
            "INSERT INTO playback_state (id, mode, cursor, position_ms, duration_ms, updated_at_ms)
             VALUES (1, ?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                mode = excluded.mode,
                cursor = excluded.cursor,
                position_ms = excluded.position_ms,
                duration_ms = excluded.duration_ms,
                updated_at_ms = excluded.updated_at_ms",
            params![
                encode_play_mode(queue.mode()),
                queue.cursor().map(|c| c as i64),
                progress.position_ms as i64,
                progress.duration_ms as i64,
                progress.updated_at_ms as i64,
            ],
        )?;
        tx.execute("DELETE FROM playback_queue", [])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO playback_queue (idx, order_idx, track_json) VALUES (?1, ?2, ?3)",
            )?;
            let tracks = queue.tracks();
            let order = queue.order();
            for (idx, track) in tracks.iter().enumerate() {
                let order_idx = order.get(idx).copied().unwrap_or(idx) as i64;
                let json = serde_json::to_string(track)?;
                stmt.execute(params![idx as i64, order_idx, json])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Lightweight single-row update for periodic playback progress saves.
    /// Does not touch `playback_queue`.
    pub fn save_playback_position(&self, progress: SavedPosition) -> Result<bool> {
        let conn = self.conn.lock();
        let updated = conn.execute(
            "UPDATE playback_state
             SET position_ms = ?1, duration_ms = ?2, updated_at_ms = ?3
             WHERE id = 1",
            params![
                progress.position_ms as i64,
                progress.duration_ms as i64,
                progress.updated_at_ms as i64,
            ],
        )?;
        Ok(updated > 0)
    }

    pub fn clear_playback(&self) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM playback_state", [])?;
        tx.execute("DELETE FROM playback_queue", [])?;
        tx.commit()?;
        Ok(())
    }

    // --------------------------------------------------- per-track positions

    /// Remember where the listener left off in a track (for resume playback).
    pub fn save_track_position(
        &self,
        provider: ProviderId,
        track_id: &str,
        progress: SavedPosition,
    ) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO track_positions (provider, track_id, position_ms, duration_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(provider, track_id) DO UPDATE SET
                position_ms = excluded.position_ms,
                duration_ms = excluded.duration_ms,
                updated_at_ms = excluded.updated_at_ms",
            params![
                provider.key(),
                track_id,
                progress.position_ms as i64,
                progress.duration_ms as i64,
                progress.updated_at_ms as i64,
            ],
        )?;
        conn.execute(
            "DELETE FROM track_positions WHERE rowid IN (
                SELECT rowid FROM track_positions
                ORDER BY updated_at_ms DESC
                LIMIT -1 OFFSET ?1
            )",
            [TRACK_POSITIONS_MAX as i64],
        )?;
        Ok(())
    }

    pub fn load_track_position(
        &self,
        provider: ProviderId,
        track_id: &str,
    ) -> Option<SavedPosition> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT position_ms, duration_ms, updated_at_ms FROM track_positions
             WHERE provider = ?1 AND track_id = ?2",
            params![provider.key(), track_id],
            |r| SavedPosition::from_row(r, 0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn clear_track_position(&self, provider: ProviderId, track_id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM track_positions WHERE provider = ?1 AND track_id = ?2",
            params![provider.key(), track_id],
        )?;
        Ok(())
    }

    pub fn list_track_positions(&self) -> HashMap<(ProviderId, String), SavedPosition> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare(
            "SELECT provider, track_id, position_ms, duration_ms, updated_at_ms FROM track_positions",
        ) else {
            return HashMap::new();
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                SavedPosition::from_row(r, 2)?,
            ))
        }) else {
            return HashMap::new();
        };
        let mut out = HashMap::new();
        for (prov, tid, progress) in rows.flatten() {
            if let Some(pid) = ProviderId::from_key(&prov) {
                out.insert((pid, tid), progress);
            }
        }
        out
    }
}

fn encode_play_mode(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::RepeatAll => "repeat_all",
        PlayMode::RepeatOne => "repeat_one",
        PlayMode::Shuffle => "shuffle",
    }
}

fn decode_play_mode(s: &str) -> PlayMode {
    match s {
        "repeat_one" => PlayMode::RepeatOne,
        "shuffle" => PlayMode::Shuffle,
        _ => PlayMode::RepeatAll,
    }
}
