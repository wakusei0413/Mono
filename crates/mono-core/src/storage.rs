//! Data directory resolution and small JSON file helpers (used for provider
//! session files and sidecars; structured local-first data lives in `db`).

use std::path::PathBuf;

use anyhow::Result;
use serde::{Serialize, de::DeserializeOwned};

/// `%APPDATA%\Mono` (or the platform config dir). `MONO_DATA_DIR` overrides
/// it, so a development instance can run next to the user's own.
pub fn data_dir() -> PathBuf {
    let dir = std::env::var_os("MONO_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Mono")
        });
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
    let bytes = std::fs::read(data_dir().join(name)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save<T: Serialize>(name: &str, value: &T) -> Result<()> {
    let path = data_dir().join(name);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

pub fn remove(name: &str) {
    let _ = std::fs::remove_file(data_dir().join(name));
}
