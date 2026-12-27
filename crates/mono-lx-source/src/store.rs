//! Persistent storage and lifecycle manager for imported LX Music source scripts.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use mono_core::{Quality, StreamSource, Track, storage};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::meta::{
    DeclaredSource, ScriptMeta, format_interval, lx_quality_candidates, lx_quality_kbps,
    mono_provider_to_lx_source,
};
use crate::runtime::{LxMusicInfo, LxScriptRunner};

const SOURCES_INDEX: &str = "sources.json";
const MAX_SCRIPT_BYTES: usize = 2 * 1024 * 1024;
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(12);

/// One imported LX Music source script as persisted and displayed in UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LxSourceEntry {
    pub id: String,
    pub meta: ScriptMeta,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    pub sources: BTreeMap<String, DeclaredSource>,
}

impl Default for LxSourceEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            meta: ScriptMeta::default(),
            enabled: true,
            source_url: None,
            sources: BTreeMap::new(),
        }
    }
}

impl LxSourceEntry {
    /// Human-readable summary of supported platform codes (e.g. `wy · tx · kw`).
    pub fn platforms_summary(&self) -> String {
        self.sources.keys().cloned().collect::<Vec<_>>().join(" · ")
    }
}

#[derive(Default)]
struct Inner {
    entries: Vec<LxSourceEntry>,
    runners: HashMap<String, Arc<LxScriptRunner>>,
}

/// Thread-safe manager for imported LX Music `.js` custom sources.
#[derive(Clone)]
pub struct LxSourceManager {
    dir: PathBuf,
    inner: Arc<Mutex<Inner>>,
}

impl LxSourceManager {
    /// Open or create `<data_dir>/lx-sources/`.
    pub fn open_default() -> Self {
        Self::open(storage::data_dir().join("lx-sources"))
    }

    pub fn open(dir: PathBuf) -> Self {
        let entries = load_index(&dir).unwrap_or_default();
        Self {
            dir,
            inner: Arc::new(Mutex::new(Inner {
                entries,
                runners: HashMap::new(),
            })),
        }
    }

    pub fn folder(&self) -> &Path {
        &self.dir
    }

    pub fn list(&self) -> Vec<LxSourceEntry> {
        self.inner.lock().entries.clone()
    }

    pub fn has_enabled(&self) -> bool {
        self.inner.lock().entries.iter().any(|e| e.enabled)
    }

    /// Download (if `https://` or `http://`) or read from local path, validate by
    /// executing the script until `inited`, and save it.
    pub async fn import_from(&self, from: &str) -> Result<LxSourceEntry> {
        let trimmed = from.trim();
        let (code, source_url) =
            if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(20))
                    .user_agent("Mono-LX-Source/0.1")
                    .build()?;
                let resp = client
                    .get(trimmed)
                    .send()
                    .await
                    .with_context(|| format!("failed to download {trimmed}"))?
                    .error_for_status()
                    .with_context(|| format!("HTTP error downloading {trimmed}"))?;
                let bytes = resp.bytes().await?;
                if bytes.len() > MAX_SCRIPT_BYTES {
                    bail!("script is too large (limit 2 MiB)");
                }
                let text = String::from_utf8(bytes.to_vec())
                    .context("LX source script must be valid UTF-8")?;
                (text, Some(trimmed.to_string()))
            } else {
                let meta = tokio::fs::metadata(trimmed)
                    .await
                    .with_context(|| format!("cannot read {trimmed}"))?;
                if meta.len() > MAX_SCRIPT_BYTES as u64 {
                    bail!("script is too large (limit 2 MiB)");
                }
                let text = tokio::fs::read_to_string(trimmed)
                    .await
                    .with_context(|| format!("cannot read {trimmed}"))?;
                (text, None)
            };

        self.import_script(code, source_url).await
    }

    /// Validate and install a script from raw JS text.
    pub async fn import_script(
        &self,
        code: String,
        source_url: Option<String>,
    ) -> Result<LxSourceEntry> {
        let runner = Arc::new(LxScriptRunner::spawn(code.clone()).await?);
        let id = compute_script_id(source_url.as_deref(), &runner.meta().name);
        let entry = LxSourceEntry {
            id: id.clone(),
            meta: runner.meta().clone(),
            enabled: true,
            source_url,
            sources: runner.init().sources.clone(),
        };

        tokio::fs::create_dir_all(&self.dir).await?;
        tokio::fs::write(self.script_path(&id), code.as_bytes()).await?;

        let entries_snapshot = {
            let mut inner = self.inner.lock();
            if let Some(existing) = inner.entries.iter_mut().find(|e| e.id == id) {
                *existing = entry.clone();
            } else {
                inner.entries.push(entry.clone());
            }
            inner.runners.insert(id, runner);
            inner.entries.clone()
        };
        save_index(&self.dir, &entries_snapshot)?;
        Ok(entry)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let snapshot = {
            let mut inner = self.inner.lock();
            let Some(entry) = inner.entries.iter_mut().find(|e| e.id == id) else {
                bail!("LX source '{id}' not found");
            };
            entry.enabled = enabled;
            if !enabled {
                inner.runners.remove(id);
            }
            inner.entries.clone()
        };
        save_index(&self.dir, &snapshot)
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let snapshot = {
            let mut inner = self.inner.lock();
            inner.entries.retain(|e| e.id != id);
            inner.runners.remove(id);
            inner.entries.clone()
        };
        let _ = std::fs::remove_file(self.script_path(id));
        save_index(&self.dir, &snapshot)
    }

    /// Try to resolve a full playable [`StreamSource`] for `track` using enabled
    /// LX Music source scripts. Returns `(script_name, StreamSource)` on success.
    pub async fn resolve_track(
        &self,
        track: &Track,
        quality: Quality,
    ) -> Option<(String, StreamSource)> {
        let lx_source = mono_provider_to_lx_source(track.key.provider)?;
        let candidates: Vec<LxSourceEntry> = {
            self.inner
                .lock()
                .entries
                .iter()
                .filter(|e| e.enabled && e.sources.contains_key(lx_source))
                .cloned()
                .collect()
        };
        if candidates.is_empty() {
            return None;
        }

        let music_info = LxMusicInfo {
            songmid: track.id().to_string(),
            id: track.id().to_string(),
            str_media_mid: Some(track.id().to_string()),
            hash: None,
            name: track.name.clone(),
            singer: track.artist_names(),
            album_name: track.album.name.clone(),
            interval: format_interval(track.duration_ms),
        };

        let preferred_qualities = lx_quality_candidates(quality);

        for entry in candidates {
            let runner = match self.ensure_runner(&entry.id).await {
                Ok(r) => r,
                Err(e) => {
                    log::warn!(
                        target: "mono_lx_source",
                        "failed to start LX source {}: {e:#}",
                        entry.meta.name
                    );
                    continue;
                }
            };

            let declared = entry.sources.get(lx_source);
            let qualities_to_try: Vec<&str> = preferred_qualities
                .iter()
                .copied()
                .filter(|q| {
                    declared.is_none_or(|d| {
                        d.qualitys.is_empty() || d.qualitys.iter().any(|dq| dq == q)
                    })
                })
                .collect();

            for q in qualities_to_try {
                match runner
                    .resolve_music_url(lx_source, q, music_info.clone(), RESOLVE_TIMEOUT)
                    .await
                {
                    Ok(url) if url.starts_with("http://") || url.starts_with("https://") => {
                        log::info!(
                            target: "mono_lx_source",
                            "resolved {} ({}/{}) via {} [{}]",
                            track.name,
                            lx_source,
                            track.id(),
                            entry.meta.name,
                            q
                        );
                        let delivered_quality = match q {
                            "flac24bit" => Some(Quality::HiRes),
                            "flac" => Some(Quality::Lossless),
                            "320k" => Some(Quality::Higher),
                            "128k" => Some(Quality::Standard),
                            _ => None,
                        };
                        let stream = StreamSource {
                            url,
                            headers: Vec::new(),
                            expires_at: None,
                            bitrate: (lx_quality_kbps(q) as u64) * 1000,
                            size: 0,
                            format: if q.starts_with("flac") {
                                "flac".into()
                            } else {
                                "mp3".into()
                            },
                            trial: false,
                            quality: delivered_quality,
                            range_start_ms: None,
                            range_end_ms: None,
                            duration_ms: (track.duration_ms > 0).then_some(track.duration_ms),
                            gain_mb: None,
                            album_gain_mb: None,
                            sample_rate: None,
                            bit_depth: None,
                            channels: None,
                            decrypt: None,
                            body_offset: 0,
                        };
                        return Some((entry.meta.name.clone(), stream));
                    }
                    Ok(other) => {
                        log::debug!(
                            target: "mono_lx_source",
                            "{} returned non-URL for {}/{}/{}: {}",
                            entry.meta.name,
                            lx_source,
                            track.id(),
                            q,
                            other
                        );
                    }
                    Err(e) => {
                        log::debug!(
                            target: "mono_lx_source",
                            "{} failed for {}/{}/{}: {e:#}",
                            entry.meta.name,
                            lx_source,
                            track.id(),
                            q
                        );
                    }
                }
            }
        }
        None
    }

    async fn ensure_runner(&self, id: &str) -> Result<Arc<LxScriptRunner>> {
        if let Some(existing) = self.inner.lock().runners.get(id).cloned() {
            return Ok(existing);
        }
        let code = tokio::fs::read_to_string(self.script_path(id))
            .await
            .with_context(|| format!("missing LX source script file for '{id}'"))?;
        let runner = Arc::new(LxScriptRunner::spawn(code).await?);
        self.inner
            .lock()
            .runners
            .insert(id.to_string(), runner.clone());
        Ok(runner)
    }

    fn script_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.js"))
    }
}

fn compute_script_id(source_url: Option<&str>, name: &str) -> String {
    let key = source_url.unwrap_or(name);
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("lx-{}", &digest[..12])
}

fn load_index(dir: &Path) -> Result<Vec<LxSourceEntry>> {
    let path = dir.join(SOURCES_INDEX);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

fn save_index(dir: &Path, entries: &[LxSourceEntry]) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(SOURCES_INDEX);
    let json = serde_json::to_string_pretty(entries)?;
    std::fs::write(path, json)?;
    Ok(())
}
