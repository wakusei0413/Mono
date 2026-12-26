//! Disk-backed LRU cache for downloaded audio tracks.
//!
//! Each completed download is stored atomically under `<data_dir>/audio-cache/`
//! as `<key>.bin` plus a small `<key>.meta.json` sidecar describing the audio
//! format and delivered quality. Oldest-accessed files are evicted when total
//! disk usage exceeds the configured byte budget.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use anyhow::Result;
use mono_core::{ProviderId, Quality, StreamDecrypt, storage};
use serde::{Deserialize, Serialize};

pub const DEFAULT_CACHE_LIMIT_MB: u64 = 512;

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn is_safe_cache_key(key: &str) -> bool {
    !key.is_empty() && !key.contains(['/', '\\', '\0', ':']) && !key.contains("..")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedAudioMeta {
    pub format: String,
    pub quality: Option<Quality>,
    pub bitrate: u64,
    pub size: u64,
    pub duration_ms: Option<u64>,
    /// Loudness gain of the stream (see `StreamSource::gain_mb`).
    #[serde(default)]
    pub gain_mb: Option<i32>,
    /// Optional on-the-fly decryption needed to play the cached bytes.
    #[serde(default)]
    pub decrypt: Option<StreamDecrypt>,
    /// Byte offset where the actual audio container starts.
    #[serde(default)]
    pub body_offset: u64,
}

#[derive(Debug, Clone)]
pub struct CachedAudio {
    pub path: PathBuf,
    pub meta: CachedAudioMeta,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CacheStats {
    pub files: usize,
    pub bytes: u64,
}

/// Stable, filesystem-safe cache key for `(provider, track_id, requested_quality)`.
pub fn cache_key(provider: ProviderId, track_id: &str, quality: Quality) -> String {
    let q = match quality {
        Quality::Standard => "std",
        Quality::Higher => "high",
        Quality::Lossless => "flac",
        Quality::HiRes => "hires",
    };
    format!(
        "{}_{}_{:016x}",
        provider.key(),
        q,
        fnv1a_64(track_id.as_bytes())
    )
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn cleanup_stale_spools(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let my_pid_prefix = format!(".stream-{}-", std::process::id());
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(".stream-")
            && name.ends_with(".tmp")
            && !name.starts_with(&my_pid_prefix)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub struct AudioCache {
    dir: PathBuf,
    max_bytes: AtomicU64,
}

impl AudioCache {
    pub fn new(max_mb: u64) -> Self {
        let dir = storage::data_dir().join("audio-cache");
        let _ = fs::create_dir_all(&dir);
        Self::in_dir(dir, max_mb.saturating_mul(1024 * 1024))
    }

    pub fn in_dir(dir: PathBuf, max_bytes: u64) -> Self {
        let _ = fs::create_dir_all(&dir);
        cleanup_stale_spools(&dir);
        Self {
            dir,
            max_bytes: AtomicU64::new(max_bytes),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes.load(Ordering::Relaxed)
    }

    pub fn set_max_bytes(&self, max_bytes: u64) {
        self.max_bytes.store(max_bytes, Ordering::Relaxed);
        self.evict_if_needed();
    }

    fn bin_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.bin"))
    }

    fn meta_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.meta.json"))
    }

    /// Look up a completed cached track. Touches the file mtime on hit (LRU).
    pub fn lookup(&self, key: &str) -> Option<CachedAudio> {
        if !is_safe_cache_key(key) {
            return None;
        }
        let bin = self.bin_path(key);
        let meta_path = self.meta_path(key);
        let file_meta = fs::metadata(&bin).ok()?;
        if !file_meta.is_file() || file_meta.len() == 0 {
            return None;
        }
        let meta_bytes = fs::read(&meta_path).ok()?;
        let mut meta: CachedAudioMeta = serde_json::from_slice(&meta_bytes).ok()?;
        if meta.size > 0 && file_meta.len() < meta.size {
            // Incomplete / corrupt entry.
            return None;
        }
        if meta.size == 0 {
            meta.size = file_meta.len();
        }
        // Touch mtime so LRU keeps recently played tracks.
        if let Ok(f) = fs::OpenOptions::new().write(true).open(&bin) {
            let _ = f.set_modified(SystemTime::now());
        }
        Some(CachedAudio { path: bin, meta })
    }

    /// Atomically write an audio file using `writer` (so callers can stream out
    /// in chunks without doubling RAM) and its metadata sidecar.
    pub fn store_with(
        &self,
        key: &str,
        meta: &CachedAudioMeta,
        writer: impl FnOnce(&mut File) -> std::io::Result<u64>,
    ) -> Result<()> {
        if !is_safe_cache_key(key) {
            anyhow::bail!("invalid audio cache key");
        }
        let budget = self.max_bytes();
        if budget == 0 {
            return Ok(());
        }
        let _ = fs::create_dir_all(&self.dir);
        let pid = std::process::id();
        let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let bin = self.bin_path(key);
        let tmp_bin = self.dir.join(format!("{key}.{pid}.{seq}.bin.tmp"));
        let written = match File::create(&tmp_bin).and_then(|mut f| {
            let n = writer(&mut f)?;
            // Or a phone that loses power keeps the name, with zeros in the file.
            f.sync_data()?;
            Ok(n)
        }) {
            Ok(n) => n,
            Err(e) => {
                let _ = fs::remove_file(&tmp_bin);
                return Err(e.into());
            }
        };
        if written == 0 {
            let _ = fs::remove_file(&tmp_bin);
            return Ok(());
        }

        let mut stored_meta = meta.clone();
        stored_meta.size = written;
        let meta_path = self.meta_path(key);
        let tmp_meta = self.dir.join(format!("{key}.{pid}.{seq}.meta.tmp"));
        let meta_bytes = match serde_json::to_vec(&stored_meta) {
            Ok(b) => b,
            Err(e) => {
                let _ = fs::remove_file(&tmp_bin);
                return Err(e.into());
            }
        };
        if let Err(e) = fs::write(&tmp_meta, meta_bytes) {
            let _ = fs::remove_file(&tmp_bin);
            let _ = fs::remove_file(&tmp_meta);
            return Err(e.into());
        }

        if let Err(e) = fs::rename(&tmp_bin, &bin) {
            let _ = fs::remove_file(&tmp_bin);
            let _ = fs::remove_file(&tmp_meta);
            return Err(e.into());
        }
        if let Err(e) = fs::rename(&tmp_meta, &meta_path) {
            let _ = fs::remove_file(&tmp_meta);
            return Err(e.into());
        }
        self.evict_if_needed();
        Ok(())
    }

    pub fn stats(&self) -> CacheStats {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return CacheStats::default();
        };
        let mut stats = CacheStats::default();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("bin")
                && let Ok(m) = entry.metadata()
            {
                stats.files += 1;
                stats.bytes += m.len();
            }
        }
        stats
    }

    pub fn clear(&self) -> Result<()> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            let _ = fs::remove_file(entry.path());
        }
        Ok(())
    }

    pub fn evict_if_needed(&self) {
        let budget = self.max_bytes();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total = 0u64;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bin") {
                continue;
            }
            if let Ok(m) = entry.metadata() {
                let len = m.len();
                let mtime = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                total += len;
                files.push((path, len, mtime));
            }
        }
        if total <= budget {
            return;
        }
        // Oldest mtime first.
        files.sort_by_key(|(_, _, mtime)| *mtime);
        for (bin, len, _) in files {
            if total <= budget {
                break;
            }
            let _ = fs::remove_file(&bin);
            let meta = bin.with_extension("meta.json");
            let _ = fs::remove_file(meta);
            total = total.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn store_lookup_and_lru_eviction() {
        let tmp =
            std::env::temp_dir().join(format!("mono-audio-cache-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let cache = AudioCache::in_dir(tmp.clone(), 120);

        let meta = CachedAudioMeta {
            format: "mp3".into(),
            quality: Some(Quality::Higher),
            bitrate: 320_000,
            size: 0,
            duration_ms: Some(180_000),
            gain_mb: None,
            decrypt: None,
            body_offset: 0,
        };
        let k1 = cache_key(ProviderId::from_static("netease"), "1", Quality::Higher);
        let k2 = cache_key(ProviderId::from_static("netease"), "2", Quality::Higher);
        cache
            .store_with(&k1, &meta, |f| {
                f.write_all(&[1u8; 80])?;
                Ok(80)
            })
            .unwrap();
        assert!(cache.lookup(&k1).is_some());
        assert_eq!(cache.stats().files, 1);

        // Sleep slightly so k2 has a newer mtime than k1.
        std::thread::sleep(std::time::Duration::from_millis(20));
        cache
            .store_with(&k2, &meta, |f| {
                f.write_all(&[2u8; 80])?;
                Ok(80)
            })
            .unwrap();
        // 80 + 80 = 160 > 120, so k1 should be evicted and k2 kept.
        assert!(cache.lookup(&k1).is_none());
        assert!(cache.lookup(&k2).is_some());
        assert_eq!(cache.stats().files, 1);

        cache.clear().unwrap();
        assert_eq!(cache.stats().files, 0);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_path_traversal_keys() {
        let tmp =
            std::env::temp_dir().join(format!("mono-audio-cache-key-test-{}", std::process::id()));
        let cache = AudioCache::in_dir(tmp.clone(), 1024);
        let meta = CachedAudioMeta {
            format: "mp3".into(),
            quality: Some(Quality::Higher),
            bitrate: 128_000,
            size: 4,
            duration_ms: None,
            gain_mb: None,
            decrypt: None,
            body_offset: 0,
        };
        for bad in ["", "../escape", "a/b", "a\\b", "c:drive"] {
            assert!(cache.lookup(bad).is_none());
            assert!(cache.store_with(bad, &meta, |_| Ok(4)).is_err());
        }
        let _ = fs::remove_dir_all(&tmp);
    }
}
