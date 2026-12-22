//! Schema versioning and SQLite migrations (v1..v6).

use anyhow::Result;

use crate::now_ms;

use super::Database;

const SCHEMA_VERSION: i32 = 6;

impl Database {
    pub(super) fn migrate_schema(&self) -> Result<()> {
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
