//! Key-value store, account profiles & collections, page cache, lyrics cache, and lyric offsets.

use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::{Lyrics, ProviderId, TrackKey, UserProfile, now_ms};

use super::{CachedLyrics, Database};

const PAGE_CACHE_MAX: usize = 200;
const LYRICS_CACHE_MAX: usize = 2000;

impl Database {
    // --------------------------------------------------------------------- kv

    pub fn kv_get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let conn = self.conn.lock();
        let raw: Option<String> = match conn
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()
        {
            Ok(v) => v,
            Err(e) => {
                log::warn!("sqlite kv_get({key}) failed: {e}");
                return None;
            }
        };
        raw.and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn kv_set<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let json = serde_json::to_string(value)?;
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO kv (key, value, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at_ms = excluded.updated_at_ms",
            params![key, json, ts],
        )?;
        Ok(())
    }

    pub fn kv_remove(&self, key: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM kv WHERE key = ?1", [key])?;
        Ok(())
    }

    // --------------------------------------------------------- account cache

    pub fn load_account_profile(&self, provider: ProviderId) -> Option<UserProfile> {
        let conn = self.conn.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT user_json FROM account_profiles WHERE provider = ?1",
                [provider.key()],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        raw.and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save_account_profile(&self, provider: ProviderId, user: &UserProfile) -> Result<()> {
        let json = serde_json::to_string(user)?;
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO account_profiles (provider, user_json, updated_at_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(provider) DO UPDATE SET
                user_json = excluded.user_json,
                updated_at_ms = excluded.updated_at_ms",
            params![provider.key(), json, ts],
        )?;
        Ok(())
    }

    pub fn load_collection<T: DeserializeOwned>(
        &self,
        provider: ProviderId,
        kind: &str,
    ) -> Option<T> {
        self.collection_snapshot(provider, kind)
            .ok()
            .flatten()
            .map(|(data, _)| data)
    }

    pub fn collection_snapshot<T: DeserializeOwned>(
        &self,
        provider: ProviderId,
        kind: &str,
    ) -> Result<Option<(T, u64)>> {
        let raw = self
            .conn
            .lock()
            .query_row(
                "SELECT payload_json, updated_at_ms FROM account_collections WHERE provider = ?1 AND kind = ?2",
                params![provider.key(), kind],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)),
            )
            .optional()?;
        raw.map(|(json, time)| Ok((serde_json::from_str(&json)?, time)))
            .transpose()
    }

    pub fn save_collection<T: Serialize>(
        &self,
        provider: ProviderId,
        kind: &str,
        value: &T,
    ) -> Result<()> {
        let json = serde_json::to_string(value)?;
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO account_collections (provider, kind, payload_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(provider, kind) DO UPDATE SET
                payload_json = excluded.payload_json,
                updated_at_ms = excluded.updated_at_ms",
            params![provider.key(), kind, json, ts],
        )?;
        Ok(())
    }

    /// Remove cached account profile, collections, and pages for a provider (e.g. on logout).
    pub fn clear_provider_cache(&self, provider: ProviderId) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let key = provider.key();
        tx.execute("DELETE FROM account_profiles WHERE provider = ?1", [key])?;
        tx.execute("DELETE FROM account_collections WHERE provider = ?1", [key])?;
        tx.execute("DELETE FROM page_cache WHERE provider = ?1", [key])?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------------- page cache

    pub fn load_page<T: DeserializeOwned>(&self, cache_key: &str) -> Option<(T, u64)> {
        let conn = self.conn.lock();
        let row: Option<(String, i64)> = match conn
            .query_row(
                "SELECT payload_json, updated_at_ms FROM page_cache WHERE cache_key = ?1",
                [cache_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        {
            Ok(v) => v,
            Err(e) => {
                log::warn!("sqlite load_page({cache_key}) failed: {e}");
                return None;
            }
        };
        let (json, ts) = row?;
        let value = serde_json::from_str(&json).ok()?;
        Some((value, ts.max(0) as u64))
    }

    pub fn save_page<T: Serialize>(
        &self,
        cache_key: &str,
        provider: ProviderId,
        value: &T,
    ) -> Result<()> {
        let json = serde_json::to_string(value)?;
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO page_cache (cache_key, provider, payload_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(cache_key) DO UPDATE SET
                provider = excluded.provider,
                payload_json = excluded.payload_json,
                updated_at_ms = excluded.updated_at_ms",
            params![cache_key, provider.key(), json, ts],
        )?;
        conn.execute(
            "DELETE FROM page_cache WHERE cache_key IN (
                SELECT cache_key FROM page_cache
                ORDER BY updated_at_ms DESC
                LIMIT -1 OFFSET ?1
            )",
            [PAGE_CACHE_MAX as i64],
        )?;
        Ok(())
    }

    pub fn remove_page(&self, cache_key: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM page_cache WHERE cache_key = ?1", [cache_key])?;
        Ok(())
    }

    // ----------------------------------------------------------- lyrics cache

    pub fn load_lyrics(&self, provider: ProviderId, track_id: &str) -> Option<CachedLyrics> {
        let conn = self.conn.lock();
        let row: Option<(String, i64, i64)> = match conn
            .query_row(
                "SELECT lyrics_json, has_word_timing, updated_at_ms
                 FROM lyrics_cache WHERE provider = ?1 AND track_id = ?2",
                params![provider.key(), track_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
        {
            Ok(v) => v,
            Err(e) => {
                log::warn!(
                    "sqlite load_lyrics({}, {track_id}) failed: {e}",
                    provider.key()
                );
                return None;
            }
        };
        let (json, word_timing, ts) = row?;
        let mut lyrics: Lyrics = serde_json::from_str(&json).ok()?;
        // Entries cached before placeholder translations were filtered.
        lyrics.drop_placeholder_translations();
        Some(CachedLyrics {
            lyrics,
            has_word_timing: word_timing != 0,
            updated_at_ms: ts.max(0) as u64,
        })
    }

    pub fn save_lyrics(&self, provider: ProviderId, track_id: &str, lyrics: &Lyrics) -> Result<()> {
        let json = serde_json::to_string(lyrics)?;
        let word_timing = i64::from(lyrics.has_word_timing());
        let ts = now_ms() as i64;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO lyrics_cache (provider, track_id, lyrics_json, has_word_timing, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(provider, track_id) DO UPDATE SET
                lyrics_json = excluded.lyrics_json,
                has_word_timing = excluded.has_word_timing,
                updated_at_ms = excluded.updated_at_ms",
            params![provider.key(), track_id, json, word_timing, ts],
        )?;
        conn.execute(
            "DELETE FROM lyrics_cache WHERE rowid IN (
                SELECT rowid FROM lyrics_cache
                ORDER BY updated_at_ms DESC
                LIMIT -1 OFFSET ?1
            )",
            [LYRICS_CACHE_MAX as i64],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------- lyric offsets

    /// Load a track's persisted lyric timing offset in milliseconds (`0` when unset).
    pub fn load_lyric_offset(&self, key: &TrackKey) -> i64 {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT offset_ms FROM lyric_offsets WHERE provider = ?1 AND track_id = ?2",
            params![key.provider.key(), key.id],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(0)
    }

    /// Persist a track's lyric timing offset (`0` deletes the row).
    pub fn save_lyric_offset(&self, key: &TrackKey, offset_ms: i64) -> Result<()> {
        let conn = self.conn.lock();
        if offset_ms == 0 {
            conn.execute(
                "DELETE FROM lyric_offsets WHERE provider = ?1 AND track_id = ?2",
                params![key.provider.key(), key.id],
            )?;
            return Ok(());
        }
        let ts = now_ms() as i64;
        conn.execute(
            "INSERT INTO lyric_offsets (provider, track_id, offset_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(provider, track_id) DO UPDATE SET
                offset_ms = excluded.offset_ms,
                updated_at_ms = excluded.updated_at_ms",
            params![key.provider.key(), key.id, offset_ms, ts],
        )?;
        Ok(())
    }
}
