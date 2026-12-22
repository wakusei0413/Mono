//! Local-First SQLite persistence layer (`<data_dir>/mono.db`).
//!
//! Stores application settings, play history, playback queue & position,
//! multi-platform library/page/lyrics caches, and the local music library
//! index. Legacy JSON files from earlier versions are transparently migrated
//! on first open and preserved as `.json.bak`.

mod cache;
mod legacy;
mod local;
mod migrations;
mod playback;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use parking_lot::Mutex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::{Lyrics, PlayQueue, Quality, Track, now_ms, storage};

const DB_FILE: &str = "mono.db";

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
    pub(super) fn from_row(row: &rusqlite::Row<'_>, start: usize) -> rusqlite::Result<Self> {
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
    pub(super) conn: Mutex<Connection>,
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
