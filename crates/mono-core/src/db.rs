//! Local-First SQLite persistence layer (`<data_dir>/mono.db`).
//!
//! Stores application settings, play history, playback queue & position,
//! multi-platform library/page/lyrics caches, and the local music library
//! index. Legacy JSON files from earlier versions are transparently migrated
//! on first open and preserved as `.json.bak`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    Lyrics, PlayMode, PlayQueue, ProviderId, Quality, Track, TrackKey, UserProfile, now_ms, storage,
};

const DB_FILE: &str = "mono.db";
const SCHEMA_VERSION: i32 = 6;
const PAGE_CACHE_MAX: usize = 200;
const LYRICS_CACHE_MAX: usize = 2000;
const TRACK_POSITIONS_MAX: usize = 2000;

/// Cached playback queue and progress snapshot.
#[derive(Debug, Clone)]
pub struct PlaybackRecord {
    pub queue: PlayQueue,
    pub progress: SavedPosition,
}

/// A playback position and the time the listener last used it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedPosition {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub updated_at_ms: u64,
}

impl SavedPosition {
    fn from_row(row: &rusqlite::Row<'_>, start: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            position_ms: row.get::<_, i64>(start)?.max(0) as u64,
            duration_ms: row.get::<_, i64>(start + 1)?.max(0) as u64,
            updated_at_ms: row.get::<_, i64>(start + 2)?.max(0) as u64,
        })
    }
}

/// Cached lyrics entry alongside metadata for staleness/upgrade checks.
#[derive(Debug, Clone)]
pub struct CachedLyrics {
    pub lyrics: Lyrics,
    pub has_word_timing: bool,
    pub updated_at_ms: u64,
}

/// Persisted scan result for a single local audio track (standalone or CUE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalTrackRecord {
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
    /// ReplayGain track gain in hundredths of a dB (raw tag value, before reference shift).
    pub rg_track_gain_mb: Option<i32>,
    /// ReplayGain track peak scaled by 1_000_000 (1_000_000 = 1.0 full scale).
    pub rg_track_peak_ppm: Option<u32>,
    /// ReplayGain album gain in hundredths of a dB (raw tag value, before reference shift).
    pub rg_album_gain_mb: Option<i32>,
    /// ReplayGain album peak scaled by 1_000_000 (1_000_000 = 1.0 full scale).
    pub rg_album_peak_ppm: Option<u32>,
}

/// Persisted custom local playlist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalPlaylistRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub track_ids: Vec<String>,
    #[serde(default)]
    pub query: Option<String>,
}

/// Persisted cross-platform Mono hybrid playlist (may mix tracks from any provider).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HybridPlaylistRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// Persisted online-matched cover/lyrics metadata for a local track.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalEnrichmentRecord {
    pub cover_url: Option<String>,
    pub lrc: Option<String>,
    pub tlyric: Option<String>,
    #[serde(default)]
    pub attempted: bool,
}

/// Diagnostic warning emitted if opening the on-disk SQLite database failed
/// on startup and required recovery or in-memory fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseStartupWarning {
    /// Existing `mono.db` could not be opened (e.g. corrupt); moved aside to
    /// `backup_path` and replaced with a fresh on-disk database.
    RecoveredFromCorruption { backup_path: PathBuf },
    /// Opening/creating an on-disk database failed completely; running on a
    /// temporary in-memory database (changes will not persist across restarts).
    InMemoryFallback { error: String },
}

/// Thread-safe handle to Mono's local SQLite database.
pub struct Database {
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
    startup_warning: Mutex<Option<DatabaseStartupWarning>>,
}

static SHARED_DB: OnceLock<Arc<Database>> = OnceLock::new();

impl Database {
    /// Inspect the existing library without running migrations or recovery.
    pub fn open_read_only() -> Result<Self> {
        let path = storage::data_dir().join(DB_FILE);
        let conn = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .context(
            "cannot open Mono library; check MONO_DATA_DIR or initialize Mono first",
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .context("configure sqlite busy_timeout")?;
        conn.execute_batch("BEGIN")?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: Some(path),
            startup_warning: Mutex::new(None),
        })
    }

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

    /// Process-wide database under `storage::data_dir()/mono.db`.
    ///
    /// If the existing file is unreadable/corrupt, backs it up to
    /// `mono.db.corrupt.<ts>` and recreates a fresh on-disk database. Only falls
    /// back to an in-memory database if on-disk creation also fails, recording a
    /// [`DatabaseStartupWarning`] so the UI can alert the user.
    pub fn shared() -> Arc<Self> {
        SHARED_DB
            .get_or_init(|| Arc::new(Self::open_in_dir_with_recovery(&storage::data_dir())))
            .clone()
    }

    /// Open `<dir>/mono.db` with automatic corruption quarantine and in-memory
    /// fallback if disk persistence is unavailable.
    pub fn open_in_dir_with_recovery(dir: &Path) -> Self {
        match Self::open_in_dir(dir) {
            Ok(db) => db,
            Err(first_err) => {
                log::error!(
                    "failed to open SQLite database in {}: {first_err:#}",
                    dir.display()
                );
                let db_path = dir.join(DB_FILE);
                if db_path.exists() && is_sqlite_corruption_error(&first_err) {
                    let ts = now_ms();
                    let backup_path = dir.join(format!("{DB_FILE}.corrupt.{ts}"));
                    if std::fs::rename(&db_path, &backup_path).is_ok() {
                        for suffix in ["-wal", "-shm"] {
                            let sidecar = dir.join(format!("{DB_FILE}{suffix}"));
                            if sidecar.exists() {
                                let _ = std::fs::rename(
                                    &sidecar,
                                    dir.join(format!("{DB_FILE}.corrupt.{ts}{suffix}")),
                                );
                            }
                        }
                        match Self::open_in_dir(dir) {
                            Ok(db) => {
                                log::warn!(
                                    "quarantined unreadable database to {} and created a fresh DB",
                                    backup_path.display()
                                );
                                *db.startup_warning.lock() =
                                    Some(DatabaseStartupWarning::RecoveredFromCorruption {
                                        backup_path,
                                    });
                                return db;
                            }
                            Err(retry_err) => {
                                log::error!(
                                    "fresh SQLite database creation also failed: {retry_err:#}"
                                );
                            }
                        }
                    }
                } else if db_path.exists() {
                    log::warn!(
                        "leaving existing database untouched because error was not corruption: {first_err:#}"
                    );
                }
                log::error!(
                    "falling back to temporary in-memory SQLite DB; changes will not be saved"
                );
                let mem = Self::open_in_memory().expect("in-memory SQLite");
                *mem.startup_warning.lock() = Some(DatabaseStartupWarning::InMemoryFallback {
                    error: first_err.to_string(),
                });
                mem
            }
        }
    }

    /// Take the one-shot startup recovery/fallback warning, if any.
    pub fn take_startup_warning(&self) -> Option<DatabaseStartupWarning> {
        self.startup_warning.lock().take()
    }

    /// Open `<dir>/mono.db`, run schema migrations, and transparently migrate
    /// any legacy JSON files present in `dir`.
    pub fn open_in_dir(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)
            .with_context(|| format!("create data dir {}", dir.display()))?;
        let db = Self::open(dir.join(DB_FILE))?;
        db.migrate_legacy_json(dir);
        Ok(db)
    }

    /// Open a SQLite database at an explicit file path and run migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("open sqlite db {}", path.display()))?;
        Self::init_connection(conn, Some(path))
    }

    /// Open an isolated in-memory SQLite database (for unit tests).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("open in-memory sqlite db")?;
        Self::init_connection(conn, None)
    }

    fn init_connection(conn: Connection, path: Option<PathBuf>) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             PRAGMA cache_size = -1024;
             PRAGMA temp_store = MEMORY;",
        )
        .context("configure sqlite pragmas")?;

        let db = Self {
            conn: Mutex::new(conn),
            path,
            startup_warning: Mutex::new(None),
        };
        db.migrate_schema()?;
        Ok(db)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Release unused SQLite page-cache memory back to the allocator and gently
    /// checkpoint the WAL when entering background/idle state.
    pub fn shrink_memory(&self) {
        let conn = self.conn.lock();
        let _ = conn.execute_batch(
            "PRAGMA wal_checkpoint(PASSIVE);
             PRAGMA shrink_memory;",
        );
    }

    fn migrate_schema(&self) -> Result<()> {
        let mut conn = self.conn.lock();
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version >= SCHEMA_VERSION {
            return Ok(());
        }
        let tx = conn.transaction()?;
        if version < 1 {
            tx.execute_batch(SCHEMA_V1)?;
        }
        if version < 2 {
            tx.execute_batch(SCHEMA_V2)?;
        }
        if version < 3 {
            tx.execute_batch(SCHEMA_V3)?;
        }
        if version < 4 {
            tx.execute_batch(SCHEMA_V4)?;
        }
        if version < 5 {
            tx.execute_batch("ALTER TABLE local_playlists ADD COLUMN query TEXT;")?;
        }
        if version < 6 {
            tx.execute_batch(
                "CREATE TABLE listening_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                started_ms INTEGER NOT NULL,
                provider TEXT NOT NULL,
                payload TEXT NOT NULL
            );
            CREATE INDEX listening_time ON listening_events(started_ms, id);
            CREATE TABLE listening_epoch (since_ms INTEGER NOT NULL);",
            )?;
            tx.execute("INSERT INTO listening_epoch VALUES (?)", [now_ms()])?;
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        Ok(())
    }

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

    // ----------------------------------------------------------- play history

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
        self.conn.lock().query_row("SELECT since_ms FROM listening_epoch",[],|r|r.get(0))
            .context("start the updated Mono desktop or mono-cli serve first to enable listening history")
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
        let Ok(mut stmt) = conn
            .prepare("SELECT provider, track_id, position_ms, duration_ms, updated_at_ms FROM track_positions")
        else {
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
        let raw = self.conn.lock().query_row(
            "SELECT payload_json, updated_at_ms FROM account_collections WHERE provider = ?1 AND kind = ?2",
            params![provider.key(),kind], |r| Ok((r.get::<_,String>(0)?,r.get::<_,u64>(1)?))
        ).optional()?;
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
                log::warn!("sqlite load_lyrics({}, {track_id}) failed: {e}", provider.key());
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
        let mut stmt = match conn
            .prepare("SELECT track_id FROM local_liked ORDER BY liked_at_ms DESC")
        {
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

    // --------------------------------------------------- legacy JSON migration

    fn migrate_legacy_json(&self, dir: &Path) {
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

fn is_sqlite_corruption_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(ffi, _))
                if matches!(
                    ffi.code,
                    rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
                )
        )
    })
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

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS kv (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS play_history (
    provider TEXT NOT NULL,
    track_id TEXT NOT NULL,
    track_json TEXT NOT NULL,
    played_at_ms INTEGER NOT NULL,
    play_count INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (provider, track_id)
);
CREATE INDEX IF NOT EXISTS idx_play_history_played_at
    ON play_history(played_at_ms DESC);

CREATE TABLE IF NOT EXISTS playback_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    mode TEXT NOT NULL,
    cursor INTEGER,
    position_ms INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS playback_queue (
    idx INTEGER PRIMARY KEY NOT NULL,
    order_idx INTEGER NOT NULL,
    track_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS account_profiles (
    provider TEXT PRIMARY KEY NOT NULL,
    user_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS account_collections (
    provider TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (provider, kind)
);

CREATE TABLE IF NOT EXISTS page_cache (
    cache_key TEXT PRIMARY KEY NOT NULL,
    provider TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_page_cache_provider
    ON page_cache(provider);
CREATE INDEX IF NOT EXISTS idx_page_cache_updated
    ON page_cache(updated_at_ms DESC);

CREATE TABLE IF NOT EXISTS lyrics_cache (
    provider TEXT NOT NULL,
    track_id TEXT NOT NULL,
    lyrics_json TEXT NOT NULL,
    has_word_timing INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (provider, track_id)
);
CREATE INDEX IF NOT EXISTS idx_lyrics_cache_updated
    ON lyrics_cache(updated_at_ms DESC);

CREATE TABLE IF NOT EXISTS local_folders (
    path TEXT PRIMARY KEY NOT NULL,
    added_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS local_tracks (
    track_id TEXT PRIMARY KEY NOT NULL,
    path TEXT NOT NULL,
    file_mtime_ms INTEGER NOT NULL,
    file_size INTEGER NOT NULL,
    cue_path TEXT,
    cue_mtime_ms INTEGER,
    track_json TEXT NOT NULL,
    format TEXT NOT NULL,
    bitrate INTEGER NOT NULL,
    size INTEGER NOT NULL,
    quality TEXT NOT NULL,
    range_start_ms INTEGER,
    range_end_ms INTEGER,
    embedded_lyrics TEXT,
    sidecar_lrc TEXT,
    sidecar_lrc_mtime_ms INTEGER,
    has_local_cover INTEGER NOT NULL DEFAULT 0,
    has_local_lyrics INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_local_tracks_path
    ON local_tracks(path);

CREATE TABLE IF NOT EXISTS local_liked (
    track_id TEXT PRIMARY KEY NOT NULL,
    liked_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_local_liked_at
    ON local_liked(liked_at_ms DESC);

CREATE TABLE IF NOT EXISTS local_playlists (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS local_playlist_tracks (
    playlist_id TEXT NOT NULL REFERENCES local_playlists(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (playlist_id, track_id)
);
CREATE INDEX IF NOT EXISTS idx_local_playlist_tracks_pos
    ON local_playlist_tracks(playlist_id, position ASC);

CREATE TABLE IF NOT EXISTS local_enrichment (
    track_id TEXT PRIMARY KEY NOT NULL,
    cover_url TEXT,
    lrc TEXT,
    tlyric TEXT,
    attempted INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL
);
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE IF NOT EXISTS track_positions (
    provider TEXT NOT NULL,
    track_id TEXT NOT NULL,
    position_ms INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (provider, track_id)
);
CREATE INDEX IF NOT EXISTS idx_track_positions_updated
    ON track_positions(updated_at_ms DESC);
"#;

const SCHEMA_V3: &str = r#"
CREATE TABLE IF NOT EXISTS lyric_offsets (
    provider TEXT NOT NULL,
    track_id TEXT NOT NULL,
    offset_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (provider, track_id)
);

CREATE TABLE IF NOT EXISTS hybrid_playlists (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS hybrid_playlist_tracks (
    playlist_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    provider TEXT NOT NULL,
    track_id TEXT NOT NULL,
    track_json TEXT NOT NULL,
    added_at_ms INTEGER NOT NULL,
    PRIMARY KEY (playlist_id, provider, track_id),
    FOREIGN KEY (playlist_id) REFERENCES hybrid_playlists(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_hybrid_playlist_tracks_pos
    ON hybrid_playlist_tracks(playlist_id, position ASC);
"#;

const SCHEMA_V4: &str = r#"
ALTER TABLE local_tracks ADD COLUMN sample_rate INTEGER;
ALTER TABLE local_tracks ADD COLUMN bit_depth INTEGER;
ALTER TABLE local_tracks ADD COLUMN channels INTEGER;
ALTER TABLE local_tracks ADD COLUMN rg_track_gain_mb INTEGER;
ALTER TABLE local_tracks ADD COLUMN rg_track_peak_ppm INTEGER;
ALTER TABLE local_tracks ADD COLUMN rg_album_gain_mb INTEGER;
ALTER TABLE local_tracks ADD COLUMN rg_album_peak_ppm INTEGER;
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Album, Artist, LyricLine, LyricWord, TrackKey};

    fn sample_track(provider: ProviderId, id: &str) -> Track {
        Track {
            key: TrackKey {
                provider,
                id: id.into(),
            },
            name: format!("Track {id}"),
            alias: None,
            artists: vec![Artist {
                id: "a1".into(),
                name: "Artist".into(),
            }],
            album: Album {
                id: "alb1".into(),
                name: "Album".into(),
                cover_url: Some("https://example.com/c.jpg".into()),
            },
            duration_ms: 210_000,
            vip: false,
        }
    }

    #[test]
    fn kv_round_trip() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.kv_get::<String>("k"), None);
        db.kv_set("k", &"hello".to_string()).unwrap();
        assert_eq!(db.kv_get::<String>("k").as_deref(), Some("hello"));
        db.kv_set("k", &"world".to_string()).unwrap();
        assert_eq!(db.kv_get::<String>("k").as_deref(), Some("world"));
        db.kv_remove("k").unwrap();
        assert_eq!(db.kv_get::<String>("k"), None);
    }

    #[test]
    fn play_history_deduplicates_and_orders_newest_first() {
        let db = Database::open_in_memory().unwrap();
        let t1 = sample_track(ProviderId::NetEase, "1");
        let t2 = sample_track(ProviderId::QqMusic, "2");
        db.record_play(&t1).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        db.record_play(&t2).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        db.record_play(&t1).unwrap();

        let list = db.list_play_history(10);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].key, t1.key);
        assert_eq!(list[1].key, t2.key);
        assert_eq!(db.play_history_count(), 2);

        db.clear_play_history().unwrap();
        assert_eq!(db.play_history_count(), 0);
    }

    #[test]
    fn playback_full_save_and_position_only_update() {
        let db = Database::open_in_memory().unwrap();
        let mut q = PlayQueue::default();
        q.replace(
            vec![
                sample_track(ProviderId::NetEase, "a"),
                sample_track(ProviderId::NetEase, "b"),
                sample_track(ProviderId::NetEase, "c"),
            ],
            1,
        );
        q.set_mode(PlayMode::Shuffle);
        let expected_order = q.order().to_vec();
        let expected_cursor = q.cursor();

        let initial = SavedPosition {
            position_ms: 12_345,
            duration_ms: 210_000,
            updated_at_ms: 42,
        };
        let progress = SavedPosition {
            position_ms: 54_321,
            ..initial
        };
        db.save_playback_full(&q, initial).unwrap();
        assert_eq!(db.load_playback().unwrap().progress, initial);
        assert!(db.save_playback_position(progress).unwrap());

        let loaded = db.load_playback().unwrap();
        assert_eq!(loaded.progress, progress);
        assert_eq!(loaded.queue.mode(), PlayMode::Shuffle);
        assert_eq!(loaded.queue.order(), expected_order.as_slice());
        assert_eq!(loaded.queue.cursor(), expected_cursor);
        assert_eq!(loaded.queue.current().unwrap().id(), "b");

        db.clear_playback().unwrap();
        assert!(db.load_playback().is_none());
        assert!(!db.save_playback_position(progress).unwrap());
    }

    #[test]
    fn track_positions_round_trip() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.load_track_position(ProviderId::Bilibili, "BV1abc"), None);
        let progress = SavedPosition {
            position_ms: 45_000,
            duration_ms: 300_000,
            updated_at_ms: 42,
        };
        db.save_track_position(ProviderId::Bilibili, "BV1abc", progress)
            .unwrap();
        assert_eq!(
            db.load_track_position(ProviderId::Bilibili, "BV1abc"),
            Some(progress)
        );
        let all = db.list_track_positions();
        assert_eq!(
            all.get(&(ProviderId::Bilibili, "BV1abc".into())),
            Some(&progress)
        );
        db.clear_track_position(ProviderId::Bilibili, "BV1abc")
            .unwrap();
        assert_eq!(db.load_track_position(ProviderId::Bilibili, "BV1abc"), None);
    }

    #[test]
    fn account_page_and_lyrics_caches() {
        let db = Database::open_in_memory().unwrap();
        let user = UserProfile {
            id: "u1".into(),
            nickname: "Alice".into(),
            avatar_url: None,
        };
        db.save_account_profile(ProviderId::NetEase, &user).unwrap();
        assert_eq!(db.load_account_profile(ProviderId::NetEase), Some(user));

        db.save_collection(ProviderId::NetEase, "liked", &vec!["1", "2"])
            .unwrap();
        assert_eq!(
            db.load_collection::<Vec<String>>(ProviderId::NetEase, "liked"),
            Some(vec!["1".into(), "2".into()])
        );

        db.save_page("playlist:netease:100", ProviderId::NetEase, &"cached")
            .unwrap();
        let (val, ts) = db.load_page::<String>("playlist:netease:100").unwrap();
        assert_eq!(val, "cached");
        assert!(ts > 0);

        db.clear_provider_cache(ProviderId::NetEase).unwrap();
        assert!(db.load_account_profile(ProviderId::NetEase).is_none());
        assert!(
            db.load_collection::<Vec<String>>(ProviderId::NetEase, "liked")
                .is_none()
        );
        assert!(db.load_page::<String>("playlist:netease:100").is_none());

        let lyrics = Lyrics {
            lines: vec![LyricLine {
                time_ms: 1000,
                duration_ms: 2000,
                text: "hello".into(),
                words: vec![LyricWord {
                    time_ms: 1000,
                    duration_ms: 2000,
                    text: "hello".into(),
                    is_explicit_emphasis: false,
                }],
                translation: Some("你好".into()),
                romaji: Some("ni hao".into()),
                is_duet_secondary: false,
                bg_text: None,
                bg_words: Vec::new(),
            }],
        };
        db.save_lyrics(ProviderId::Spotify, "sp1", &lyrics).unwrap();
        let cached = db.load_lyrics(ProviderId::Spotify, "sp1").unwrap();
        assert!(cached.has_word_timing);
        assert_eq!(cached.lyrics, lyrics);
    }

    #[test]
    fn local_library_crud() {
        let db = Database::open_in_memory().unwrap();
        let folder = PathBuf::from("D:/Music");
        db.local_add_folders(std::slice::from_ref(&folder)).unwrap();
        assert_eq!(db.local_folders(), vec![folder.clone()]);

        let rec = LocalTrackRecord {
            track: sample_track(ProviderId::Local, "loc1"),
            path: PathBuf::from("D:/Music/song.flac"),
            file_mtime_ms: 123456,
            file_size: 987654,
            cue_path: None,
            cue_mtime_ms: None,
            format: "flac".into(),
            bitrate: 1_000_000,
            size: 987654,
            quality: Quality::Lossless,
            range_start_ms: None,
            range_end_ms: None,
            embedded_lyrics: None,
            sidecar_lrc: None,
            sidecar_lrc_mtime_ms: None,
            has_local_cover: true,
            has_local_lyrics: false,
            sample_rate: Some(96_000),
            bit_depth: Some(24),
            channels: Some(2),
            rg_track_gain_mb: Some(-720),
            rg_track_peak_ppm: Some(985_000),
            rg_album_gain_mb: Some(-680),
            rg_album_peak_ppm: Some(992_000),
        };
        db.local_replace_tracks(std::slice::from_ref(&rec)).unwrap();
        assert_eq!(db.local_load_tracks(), vec![rec]);

        db.local_set_liked("loc1", true).unwrap();
        assert_eq!(db.local_liked_ids(), vec!["loc1"]);
        db.local_set_liked("loc1", false).unwrap();
        assert!(db.local_liked_ids().is_empty());

        db.local_create_playlist("pl1", "My Mix").unwrap();
        assert!(db.local_add_track_to_playlist("pl1", "loc1").unwrap());
        assert!(!db.local_add_track_to_playlist("pl1", "loc1").unwrap());
        assert!(db.local_rename_playlist("pl1", "Renamed").unwrap());
        let pls = db.local_playlists();
        assert_eq!(pls.len(), 1);
        assert_eq!(pls[0].name, "Renamed");
        assert_eq!(pls[0].track_ids, vec!["loc1"]);
        db.local_remove_track_from_playlist("pl1", "loc1").unwrap();
        assert!(db.local_playlists()[0].track_ids.is_empty());
        db.local_delete_playlist("pl1").unwrap();
        assert!(db.local_playlists().is_empty());

        let enrich = LocalEnrichmentRecord {
            cover_url: Some("https://img".into()),
            lrc: Some("[00:01.00]hi".into()),
            tlyric: None,
            attempted: true,
        };
        db.local_upsert_enrichment("loc1", &enrich).unwrap();
        assert_eq!(db.local_load_enrichments().get("loc1"), Some(&enrich));

        db.local_remove_folder(&folder).unwrap();
        assert!(db.local_folders().is_empty());
    }

    #[test]
    fn migrates_legacy_json_files_and_backs_them_up() {
        let dir = std::env::temp_dir().join(format!(
            "mono-db-migrate-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(
            dir.join("settings.json"),
            r#"{"volume":0.5,"language":"en"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("spotify-ops.json"),
            r#"{"fetched_at":1,"ops":{"a":"b"}}"#,
        )
        .unwrap();

        let t1 = sample_track(ProviderId::NetEase, "10");
        let t2 = sample_track(ProviderId::NetEase, "20");
        std::fs::write(
            dir.join("recent.json"),
            serde_json::to_vec(&vec![t1.clone(), t2.clone()]).unwrap(),
        )
        .unwrap();

        let mut q = PlayQueue::default();
        q.replace(vec![t1.clone(), t2.clone()], 1);
        std::fs::write(
            dir.join("playback.json"),
            serde_json::to_vec(&serde_json::json!({
                "queue": q,
                "position_ms": 42_000,
                "duration_ms": 210_000,
            }))
            .unwrap(),
        )
        .unwrap();

        std::fs::write(
            dir.join("local-library.json"),
            serde_json::to_vec(&serde_json::json!({
                "folders": ["D:/Songs"],
                "liked_ids": ["l1", "l2"],
                "playlists": [{"id": "p1", "name": "Favs", "track_ids": ["l1"]}],
                "enrichment": {"l1": {"cover_url": "https://c", "lrc": "[00:00.00]x", "tlyric": null, "attempted": true}},
            }))
            .unwrap(),
        )
        .unwrap();

        let db = Database::open_in_dir(&dir).unwrap();
        assert_eq!(
            db.kv_get::<serde_json::Value>("settings").unwrap()["language"],
            "en"
        );
        assert_eq!(
            db.kv_get::<serde_json::Value>("spotify_ops").unwrap()["ops"]["a"],
            "b"
        );

        let recent = db.list_play_history(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].id(), "10");
        assert_eq!(recent[1].id(), "20");

        let pb = db.load_playback().unwrap();
        assert_eq!(pb.progress.position_ms, 42_000);
        assert_eq!(pb.queue.current().unwrap().id(), "20");

        assert_eq!(db.local_folders(), vec![PathBuf::from("D:/Songs")]);
        assert_eq!(db.local_liked_ids(), vec!["l1", "l2"]);
        assert_eq!(db.local_playlists()[0].name, "Favs");
        assert_eq!(db.local_playlists()[0].track_ids, vec!["l1"]);
        assert_eq!(
            db.local_load_enrichments()["l1"].cover_url.as_deref(),
            Some("https://c")
        );

        // Original files were safely backed up.
        assert!(!dir.join("settings.json").exists());
        assert!(dir.join("settings.json.bak").exists());
        assert!(dir.join("recent.json.bak").exists());
        assert!(dir.join("playback.json.bak").exists());
        assert!(dir.join("local-library.json.bak").exists());
        assert!(dir.join("spotify-ops.json.bak").exists());

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lyric_offsets_and_hybrid_playlists_round_trip() {
        let db = Database::open_in_memory().unwrap();
        let t1 = sample_track(ProviderId::NetEase, "n1");
        let t2 = sample_track(ProviderId::Bilibili, "BV1xx");
        let t3 = sample_track(ProviderId::Local, "loc1");

        // Lyric offsets
        assert_eq!(db.load_lyric_offset(&t1.key), 0);
        db.save_lyric_offset(&t1.key, -1500).unwrap();
        assert_eq!(db.load_lyric_offset(&t1.key), -1500);
        db.save_lyric_offset(&t1.key, 0).unwrap();
        assert_eq!(db.load_lyric_offset(&t1.key), 0);

        // Hybrid cross-platform playlists
        db.hybrid_create_playlist("hyb-1", "跨平台精选").unwrap();
        assert!(db.hybrid_add_track("hyb-1", &t1).unwrap());
        assert!(!db.hybrid_add_track("hyb-1", &t1).unwrap());
        assert!(db.hybrid_add_track("hyb-1", &t2).unwrap());
        assert!(db.hybrid_add_track("hyb-1", &t3).unwrap());

        db.hybrid_rename_playlist("hyb-1", "我的聚合歌单").unwrap();
        let list = db.hybrid_playlists();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "我的聚合歌单");
        assert_eq!(list[0].tracks.len(), 3);
        assert_eq!(list[0].tracks[0].key, t1.key);
        assert_eq!(list[0].tracks[1].key, t2.key);
        assert_eq!(list[0].tracks[2].key, t3.key);

        assert!(db.hybrid_remove_track("hyb-1", &t2.key).unwrap());
        assert_eq!(db.hybrid_playlists()[0].tracks.len(), 2);

        db.hybrid_delete_playlist("hyb-1").unwrap();
        assert!(db.hybrid_playlists().is_empty());
    }

    #[test]
    fn corrupt_database_is_quarantined_and_recovered() {
        let dir = std::env::temp_dir().join(format!(
            "mono-db-corrupt-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(DB_FILE), b"not a valid sqlite database file!").unwrap();

        let db = Database::open_in_dir_with_recovery(&dir);
        assert!(db.path().is_some());
        let warning = db.take_startup_warning();
        match warning {
            Some(DatabaseStartupWarning::RecoveredFromCorruption { backup_path }) => {
                assert!(backup_path.is_file());
            }
            other => panic!("expected RecoveredFromCorruption, got {other:?}"),
        }
        assert!(db.take_startup_warning().is_none());
        db.kv_set("ok", &true).unwrap();
        assert_eq!(db.kv_get::<bool>("ok"), Some(true));

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
