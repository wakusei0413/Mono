//! Cross-platform application auto-updater backed by Velopack + GitHub Releases.
//!
//! Uses Mono's own `reqwest` HTTP client (with `rustls-tls` and `system-proxy`)
//! inside a custom [`velopack::sources::UpdateSource`], so users behind a
//! Windows/macOS system proxy (e.g. Clash / v2rayN) can check and download
//! GitHub Releases seamlessly without extra proxy env vars.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use semver::Version;
use serde::{Deserialize, Serialize};
use velopack::locator::{self, LocationContext};
use velopack::sources::{AutoSource, NoneSource, UpdateSource};
use velopack::{
    Error as VpkError, UpdateCheck, UpdateInfo, UpdateManager, UpdateOptions, VelopackApp,
    VelopackAsset, VelopackAssetFeed,
};

use crate::APP_VERSION;

/// Default GitHub `owner/repo` hosting Mono's Velopack Releases.
/// Override with `MONO_UPDATE_REPO=owner/repo` for fork testing.
const DEFAULT_GITHUB_REPO: &str = "wakusei0413/Mono";

/// Explicit Windows AppUserModelID shared with `app_identity.rs` and `vpk pack --aumid`.
pub const AUMID: &str = "Mono.Desktop";

/// Maximum number of recent GitHub releases whose `releases.<channel>.json`
/// feeds are merged (covers delta chains without excessive API/download calls).
const MAX_FEED_RELEASES: usize = 5;

/// User-selectable update channel preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Nightly,
}

impl Default for UpdateChannel {
    fn default() -> Self {
        Self::for_current_build()
    }
}

impl<'de> Deserialize<'de> for UpdateChannel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => UpdateChannel::Stable,
            "nightly" | "beta" => UpdateChannel::Nightly,
            // Migrate legacy `"auto"` (or any unknown value) to the current build's track.
            _ => UpdateChannel::for_current_build(),
        })
    }
}

impl UpdateChannel {
    pub const ALL: [UpdateChannel; 2] = [UpdateChannel::Stable, UpdateChannel::Nightly];

    pub fn for_current_build() -> Self {
        if is_unversioned_local_build() || infer_track_from_version(APP_VERSION) == "nightly" {
            UpdateChannel::Nightly
        } else {
            UpdateChannel::Stable
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Nightly => "nightly",
        }
    }

    /// Track suffix used in Velopack channel names (`<os>-<arch>-<track>`).
    fn track_suffix(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Nightly => "nightly",
        }
    }
}

/// Platform + architecture prefix matching `.github/workflows/release.yml`.
pub fn platform_prefix() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "win-x64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "win-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "osx-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "osx-x64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-arm64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}

pub fn infer_track_from_version(ver: &str) -> &'static str {
    let lower = ver.to_ascii_lowercase();
    if lower.contains("-nightly") || lower.contains("-beta") {
        "nightly"
    } else {
        "stable"
    }
}

/// Extract a human-friendly track name (`"stable"` or `"nightly"`)
/// from a full Velopack channel like `"win-x64-nightly"`.
pub fn track_from_channel(channel: &str) -> &'static str {
    if channel.ends_with("-nightly")
        || channel == "nightly"
        || channel.ends_with("-beta")
        || channel == "beta"
    {
        "nightly"
    } else {
        "stable"
    }
}

/// True when built locally without CI injecting `MONO_VERSION`.
fn is_unversioned_local_build() -> bool {
    option_env!("MONO_VERSION").is_none_or(|v| v.trim().is_empty())
}

/// Resolve the target Velopack channel name and whether it explicitly differs
/// from the currently installed package's channel.
pub fn resolve_channel(pref: UpdateChannel, installed_channel: Option<&str>) -> (String, bool) {
    let target = format!("{}-{}", platform_prefix(), pref.track_suffix());
    let explicit_switch = installed_channel.is_some_and(|c| !c.is_empty() && c != target);
    (target, explicit_switch)
}

fn channel_includes_prerelease(vpk_channel: &str) -> bool {
    track_from_channel(vpk_channel) == "nightly"
}

pub fn github_repo() -> String {
    std::env::var("MONO_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().trim_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string())
}

/// Must be called at the very start of `main()` before acquiring a
/// single-instance lock or creating any window. Handles Velopack install /
/// update / uninstall hooks and auto-applies staged updates on startup.
pub fn init_velopack() {
    // Only invoke `VelopackApp::run()` when running from a Velopack installation or
    // during Velopack's install/update/uninstall CLI hook invocations. Otherwise
    // unpacked dev builds (`cargo run`) log a noisy `NotInstalled` error on every launch.
    let has_hook_arg = std::env::args().nth(1).is_some_and(|arg| {
        let low = arg.to_ascii_lowercase();
        low.starts_with("--veloapp-") || low.starts_with("--squirrel-")
    });
    if !has_hook_arg && locator::auto_locate_app_manifest(LocationContext::FromCurrentExe).is_err()
    {
        log::debug!("updater: running unpacked (no Velopack manifest); skipping VelopackApp hooks");
        return;
    }

    let builder = VelopackApp::build()
        .set_auto_apply_on_startup(true)
        .on_first_run(|ver| {
            log::info!("updater: first run after installation (v{ver})");
        })
        .on_restarted(|ver| {
            log::info!("updater: restarted after applying update (v{ver})");
        });

    #[cfg(target_os = "windows")]
    let mut app = builder.set_app_user_model_id(AUMID);
    #[cfg(not(target_os = "windows"))]
    let mut app = builder;

    app.run();
}

/// Runtime snapshot of the updater held inside `AppState`.
#[derive(Debug, Clone)]
pub struct UpdateState {
    /// True when running from a real Velopack installation (in-app download &
    /// atomic restart supported). False in `cargo run` / unpacked builds.
    pub installed: bool,
    /// Channel memorized in the installed Velopack manifest, if installed.
    pub installed_channel: Option<String>,
    pub status: UpdateStatus,
    pub last_checked_at: Option<Instant>,
    /// True after auto-update staged a package with Velopack's updater helper
    /// (which then waits for this process to exit before applying + relaunching).
    pub auto_staged: bool,
}

impl UpdateState {
    pub fn detect() -> Self {
        let (installed, installed_channel, pending) = detect_installation();
        let status = match pending {
            Some(asset) => UpdateStatus::ReadyToRestart {
                version: asset.Version.clone(),
                notes: asset.NotesMarkdown.clone(),
                asset,
            },
            None => UpdateStatus::Idle,
        };
        Self {
            installed,
            installed_channel,
            status,
            last_checked_at: None,
            auto_staged: false,
        }
    }

    pub fn effective_channel(&self, pref: UpdateChannel) -> String {
        resolve_channel(pref, self.installed_channel.as_deref()).0
    }
}

#[derive(Debug, Clone)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    /// Installed via Velopack: ready to download in-app.
    Available {
        version: String,
        notes: String,
        info: Box<UpdateInfo>,
    },
    /// Running unpacked (e.g. `cargo run`): newer GitHub release found, open in browser.
    ManualAvailable {
        version: String,
        notes: String,
        release_url: String,
    },
    Downloading {
        version: String,
        progress: u8,
        notes: String,
    },
    ReadyToRestart {
        version: String,
        notes: String,
        asset: VelopackAsset,
    },
    Applying {
        version: String,
    },
    Error(String),
}

impl UpdateStatus {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Applying { .. }
        )
    }
}

/// Outcome returned from background `check()` to `AppState`.
pub enum CheckOutcome {
    UpToDate,
    Available {
        version: String,
        notes: String,
        info: Box<UpdateInfo>,
    },
    ManualAvailable {
        version: String,
        notes: String,
        release_url: String,
    },
}

fn detect_installation() -> (bool, Option<String>, Option<VelopackAsset>) {
    match UpdateManager::new(NoneSource {}, None, None) {
        Ok(um) => {
            let pending = um.get_update_pending_restart();
            let installed_ver = um.get_current_version_as_string();
            let manifest_channel =
                locator::auto_locate_app_manifest(LocationContext::FromCurrentExe)
                    .ok()
                    .map(|loc| loc.get_manifest_channel())
                    .filter(|c| !c.is_empty());
            let ch = manifest_channel.unwrap_or_else(|| {
                format!(
                    "{}-{}",
                    platform_prefix(),
                    infer_track_from_version(&installed_ver)
                )
            });
            log::info!(
                "updater: Velopack installation detected (version={installed_ver}, channel={ch}, pending_restart={})",
                pending.is_some()
            );
            (true, Some(ch), pending)
        }
        Err(e) => {
            log::info!("updater: running outside a Velopack installation ({e})");
            (false, None, None)
        }
    }
}

// ---------------------------------------------------------------------------
// Custom GitHub Release source backed by Mono's reqwest (with system-proxy)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Clone)]
struct ReqwestGithubSource {
    repo: String,
    token: Option<String>,
    include_prerelease: bool,
    client: reqwest::Client,
    /// Cached asset filename (lowercased) -> direct download URL populated
    /// during `get_release_feed`, avoiding a second GitHub API call on download.
    asset_urls: std::sync::Arc<Mutex<HashMap<String, String>>>,
}

impl ReqwestGithubSource {
    fn new(repo: String, include_prerelease: bool) -> Result<Self, String> {
        let token = std::env::var("MONO_UPDATE_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let client = reqwest::Client::builder()
            .user_agent(format!("Mono/{APP_VERSION}"))
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("HTTP client init failed: {e}"))?;
        Ok(Self {
            repo,
            token,
            include_prerelease,
            client,
            asset_urls: std::sync::Arc::new(Mutex::new(HashMap::new())),
        })
    }

    async fn fetch_releases_async(&self) -> Result<Vec<GhRelease>, String> {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page=20&page=1",
            self.repo
        );
        let mut req = self
            .client
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(20));
        if let Some(ref token) = self.token {
            req = req.bearer_auth(token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("GitHub API request failed: {e}"))?;
        let status = resp.status();
        if status == reqwest::StatusCode::FORBIDDEN
            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        {
            return Err("GitHub API rate limit reached; try again later".to_string());
        }
        if !status.is_success() {
            return Err(format!("GitHub API returned HTTP {}", status.as_u16()));
        }
        let mut releases: Vec<GhRelease> = resp
            .json()
            .await
            .map_err(|e| format!("Invalid GitHub API response: {e}"))?;
        releases.retain(|r| !r.draft && (self.include_prerelease || !r.prerelease));
        releases.sort_by(|a, b| b.published_at.cmp(&a.published_at));
        Ok(releases)
    }

    async fn fetch_text_async(&self, url: &str) -> Result<String, String> {
        let mut req = self.client.get(url).timeout(Duration::from_secs(25));
        if let Some(ref token) = self.token {
            req = req.bearer_auth(token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status().as_u16()));
        }
        resp.text()
            .await
            .map_err(|e| format!("Read body failed: {e}"))
    }

    async fn download_file_async(
        &self,
        url: &str,
        local_file: &Path,
        progress_sender: Option<Sender<i16>>,
    ) -> Result<(), String> {
        let mut req = self.client.get(url);
        if let Some(ref token) = self.token {
            req = req.bearer_auth(token);
        }
        let mut resp = req
            .send()
            .await
            .map_err(|e| format!("Download request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Download returned HTTP {}", resp.status().as_u16()));
        }
        let total = resp.content_length();
        let mut file = File::create(local_file).map_err(|e| format!("Create file failed: {e}"))?;
        let mut downloaded: u64 = 0;
        let mut last_pct: i16 = -1;

        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("Download stream interrupted: {e}"))?
        {
            file.write_all(&chunk)
                .map_err(|e| format!("Write file failed: {e}"))?;
            downloaded += chunk.len() as u64;
            if let Some(total) = total.filter(|&t| t > 0) {
                let pct = ((downloaded as f64 / total as f64) * 100.0)
                    .floor()
                    .clamp(0.0, 100.0) as i16;
                if pct != last_pct {
                    last_pct = pct;
                    if let Some(ref tx) = progress_sender {
                        let _ = tx.send(pct);
                    }
                }
            }
        }
        file.flush()
            .map_err(|e| format!("Flush file failed: {e}"))?;
        if let Some(ref tx) = progress_sender {
            let _ = tx.send(100);
        }
        Ok(())
    }

    /// Fallback check when Mono is running outside a Velopack installation.
    fn check_manual_github(&self, channel: &str) -> Result<CheckOutcome, String> {
        let handle = crate::runtime::handle();
        let releases = handle.block_on(self.fetch_releases_async())?;
        let feed_name = format!("releases.{channel}.json");
        let current = Version::parse(APP_VERSION.trim_start_matches('v'))
            .ok()
            .map(|mut v| {
                // Local dev builds have bare `0.0.1` without `-nightly`, which
                // sorts *above* `0.0.1-nightly.*` in SemVer2. Treat unversioned
                // local builds as `0.0.1-0` so prerelease updates are detected.
                if is_unversioned_local_build() && v.pre.is_empty() {
                    v.pre = semver::Prerelease::new("0").unwrap_or_default();
                }
                v
            });

        let mut best: Option<(Version, String, String)> = None;
        for rel in &releases {
            // Prefer Velopack feed if present, otherwise inspect the GitHub tag itself.
            let candidate_ver = rel.tag_name.trim_start_matches('v').parse::<Version>().ok();
            let has_matching_feed = rel
                .assets
                .iter()
                .any(|a| a.name.eq_ignore_ascii_case(&feed_name));
            let matches_track = match track_from_channel(channel) {
                "nightly" => rel.tag_name.contains("-nightly"),
                _ => !rel.prerelease,
            };
            if !has_matching_feed && !matches_track {
                continue;
            }
            if let Some(ver) = candidate_ver {
                let is_newer_than_best = best.as_ref().is_none_or(|(b, _, _)| ver > *b);
                if is_newer_than_best {
                    let notes = rel
                        .body
                        .clone()
                        .filter(|b| !b.trim().is_empty())
                        .or_else(|| rel.name.clone())
                        .unwrap_or_default();
                    best = Some((ver, notes, rel.html_url.clone()));
                }
            }
        }

        if let Some((latest, notes, release_url)) = best {
            let is_newer = current.as_ref().is_none_or(|cur| latest > *cur);
            if is_newer {
                return Ok(CheckOutcome::ManualAvailable {
                    version: latest.to_string(),
                    notes,
                    release_url,
                });
            }
        }
        Ok(CheckOutcome::UpToDate)
    }
}

impl UpdateSource for ReqwestGithubSource {
    fn get_release_feed(
        &self,
        channel: &str,
        _app: &velopack::bundle::Manifest,
        _staged_user_id: &str,
    ) -> Result<VelopackAssetFeed, VpkError> {
        // NOTE: Always executed on a non-Tokio background thread (GPUI background
        // executor / std::thread), so `runtime::handle().block_on` is safe.
        let handle = crate::runtime::handle();
        let releases = handle
            .block_on(self.fetch_releases_async())
            .map_err(VpkError::Other)?;

        let feed_file = format!("releases.{channel}.json");
        let mut all_assets: Vec<VelopackAsset> = Vec::new();
        let mut feeds_found = 0usize;

        {
            let mut cache = self.asset_urls.lock();
            for rel in &releases {
                for a in &rel.assets {
                    cache
                        .entry(a.name.to_ascii_lowercase())
                        .or_insert_with(|| a.browser_download_url.clone());
                }
            }
        }

        for rel in &releases {
            if feeds_found >= MAX_FEED_RELEASES {
                break;
            }
            let Some(feed_asset) = rel
                .assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(&feed_file))
            else {
                continue;
            };
            match handle.block_on(self.fetch_text_async(&feed_asset.browser_download_url)) {
                Ok(json) => match serde_json::from_str::<VelopackAssetFeed>(&json) {
                    Ok(mut feed) => {
                        feeds_found += 1;
                        let fallback_notes = rel.body.as_deref().unwrap_or_default();
                        for asset in &mut feed.Assets {
                            if asset.NotesMarkdown.trim().is_empty() && !fallback_notes.is_empty() {
                                asset.NotesMarkdown = fallback_notes.to_string();
                            }
                        }
                        all_assets.extend(feed.Assets);
                    }
                    Err(e) => {
                        log::warn!(
                            "updater: failed to parse {feed_file} from {}: {e}",
                            rel.tag_name
                        );
                    }
                },
                Err(e) => {
                    log::warn!(
                        "updater: failed to fetch {feed_file} from {}: {e}",
                        rel.tag_name
                    );
                }
            }
        }

        Ok(VelopackAssetFeed { Assets: all_assets })
    }

    fn download_release_entry(
        &self,
        asset: &VelopackAsset,
        local_file: &Path,
        progress_sender: Option<Sender<i16>>,
    ) -> Result<(), VpkError> {
        let handle = crate::runtime::handle();
        let key = asset.FileName.to_ascii_lowercase();
        let mut url = self.asset_urls.lock().get(&key).cloned();

        if url.is_none() {
            let releases = handle
                .block_on(self.fetch_releases_async())
                .map_err(VpkError::Other)?;
            let mut cache = self.asset_urls.lock();
            for rel in &releases {
                for a in &rel.assets {
                    cache
                        .entry(a.name.to_ascii_lowercase())
                        .or_insert_with(|| a.browser_download_url.clone());
                }
            }
            url = cache.get(&key).cloned();
        }

        let Some(url) = url else {
            return Err(VpkError::Other(format!(
                "Could not find asset '{}' in GitHub Releases",
                asset.FileName
            )));
        };

        log::info!("updater: downloading '{}' from {url}", asset.FileName);
        handle
            .block_on(self.download_file_async(&url, local_file, progress_sender))
            .map_err(VpkError::Other)
    }
}

fn build_manager(
    pref: UpdateChannel,
    installed_channel: Option<&str>,
) -> Result<UpdateManager, String> {
    let (vpk_channel, explicit_switch) = resolve_channel(pref, installed_channel);
    let options = UpdateOptions {
        ExplicitChannel: Some(vpk_channel.clone()),
        AllowVersionDowngrade: explicit_switch,
        ..Default::default()
    };

    // Optional local/custom HTTP override for testing (`MONO_UPDATE_URL=C:\path\or\https://...`).
    if let Ok(custom_url) = std::env::var("MONO_UPDATE_URL")
        && !custom_url.trim().is_empty()
    {
        let source = AutoSource::new(custom_url.trim());
        return UpdateManager::new(source, Some(options), None)
            .map_err(|e| format!("Updater init failed: {e}"));
    }

    let source =
        ReqwestGithubSource::new(github_repo(), channel_includes_prerelease(&vpk_channel))?;
    UpdateManager::new(source, Some(options), None).map_err(|e| format!("Updater init failed: {e}"))
}

/// Check for updates (blocking — MUST be called on a non-Tokio background thread).
pub fn check_blocking(
    installed: bool,
    pref: UpdateChannel,
    installed_channel: Option<&str>,
) -> Result<CheckOutcome, String> {
    let (vpk_channel, _) = resolve_channel(pref, installed_channel);
    log::info!(
        "updater: checking for updates (installed={installed}, channel={vpk_channel}, current={APP_VERSION})"
    );

    if !installed {
        let source =
            ReqwestGithubSource::new(github_repo(), channel_includes_prerelease(&vpk_channel))?;
        return source.check_manual_github(&vpk_channel);
    }

    let um = build_manager(pref, installed_channel)?;
    match um.check_for_updates() {
        Ok(UpdateCheck::UpdateAvailable(info)) => {
            let version = info.TargetFullRelease.Version.clone();
            let notes = info.TargetFullRelease.NotesMarkdown.clone();
            log::info!("updater: update available -> v{version}");
            Ok(CheckOutcome::Available {
                version,
                notes,
                info,
            })
        }
        Ok(UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty) => {
            log::info!("updater: already up to date");
            Ok(CheckOutcome::UpToDate)
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Download the specified update package (blocking — MUST be called on a
/// non-Tokio background thread). Reports progress (`0..=100`) via `on_progress`.
pub fn download_blocking<F>(
    pref: UpdateChannel,
    installed_channel: Option<&str>,
    info: &UpdateInfo,
    on_progress: F,
) -> Result<VelopackAsset, String>
where
    F: Fn(u8) + Send + 'static,
{
    let um = build_manager(pref, installed_channel)?;
    let (tx, rx) = std::sync::mpsc::channel::<i16>();
    let progress_thread = std::thread::spawn(move || {
        while let Ok(pct) = rx.recv() {
            on_progress(pct.clamp(0, 100) as u8);
        }
    });

    let res = um.download_updates(info, Some(tx));
    let _ = progress_thread.join();

    res.map_err(|e| e.to_string())?;
    Ok(info.TargetFullRelease.clone())
}

/// Spawn Velopack's updater helper (`Update.exe` / `UpdateMac` / `UpdateNix`)
/// instructing it to wait for the current process to exit gracefully, swap in
/// the downloaded package, and relaunch Mono.
pub fn stage_apply_and_restart(asset: &VelopackAsset, silent: bool) -> Result<(), String> {
    let um = UpdateManager::new(NoneSource {}, None, None)
        .map_err(|e| format!("Updater init failed: {e}"))?;
    log::info!(
        "updater: staging apply & restart for {} (silent={silent}, pid={})",
        asset.Version,
        std::process::id()
    );
    um.wait_exit_then_apply_updates(asset, silent, true, Vec::<String>::new())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infer_track_matches_release_tags() {
        assert_eq!(infer_track_from_version("0.0.1"), "stable");
        assert_eq!(infer_track_from_version("0.0.1-beta.20261201.3"), "nightly");
        assert_eq!(
            infer_track_from_version("0.0.1-nightly.20261201.12"),
            "nightly"
        );
    }

    #[test]
    fn resolve_channel_detects_explicit_switch() {
        let nightly = format!("{}-nightly", platform_prefix());
        let (ch, explicit) = resolve_channel(UpdateChannel::Nightly, Some(&nightly));
        assert_eq!(ch, nightly);
        assert!(!explicit);

        let (ch, explicit) = resolve_channel(UpdateChannel::Stable, Some(&nightly));
        assert_eq!(ch, format!("{}-stable", platform_prefix()));
        assert!(explicit);
    }

    #[test]
    fn deserialize_migrates_legacy_channels() {
        assert_eq!(
            serde_json::from_str::<UpdateChannel>("\"stable\"").unwrap(),
            UpdateChannel::Stable
        );
        assert_eq!(
            serde_json::from_str::<UpdateChannel>("\"nightly\"").unwrap(),
            UpdateChannel::Nightly
        );
        assert_eq!(
            serde_json::from_str::<UpdateChannel>("\"beta\"").unwrap(),
            UpdateChannel::Nightly
        );
        assert_eq!(
            serde_json::from_str::<UpdateChannel>("\"auto\"").unwrap(),
            UpdateChannel::for_current_build()
        );
    }
}
