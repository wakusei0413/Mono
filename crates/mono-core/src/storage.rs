//! Tiny local persistence: JSON files under the platform config dir.
//! To be replaced by Local-First SQLite in a later phase.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Serialize, de::DeserializeOwned};

pub fn data_dir() -> PathBuf {
    let dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Mono");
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
