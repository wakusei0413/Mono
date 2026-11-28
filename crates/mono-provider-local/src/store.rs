//! Local library persistence (`%APPDATA%\Mono\local-library.json`).
//! Never modifies files inside the user's music directories.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::Result;
use mono_core::storage;
use serde::{Deserialize, Serialize};

const STORE_FILE: &str = "local-library.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalPlaylist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub track_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnrichedMeta {
    pub cover_url: Option<String>,
    pub lrc: Option<String>,
    pub tlyric: Option<String>,
    /// Marked true once online matching has been attempted so we don't spam
    /// online search on every startup for unmatched tracks.
    #[serde(default)]
    pub attempted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryStore {
    pub folders: Vec<PathBuf>,
    pub liked_ids: Vec<String>,
    pub playlists: Vec<LocalPlaylist>,
    pub enrichment: HashMap<String, EnrichedMeta>,
}

impl LibraryStore {
    pub fn load() -> Self {
        storage::load(STORE_FILE).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        storage::save(STORE_FILE, self)
    }
}
