//! Cross-platform application auto-updater backed by Velopack + GitHub Releases.
//!
//! Uses Mono's own `reqwest` HTTP client (with `rustls-tls` and `system-proxy`)
//! inside a custom [`velopack::sources::UpdateSource`], so users behind a
//! Windows/macOS system proxy (e.g. Clash / v2rayN) can check and download
//! GitHub Releases seamlessly without extra proxy env vars.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use semver::Version;
use serde::Deserialize;
use velopack::locator::{self, LocationContext};
use velopack::sources::{AutoSource, NoneSource, UpdateSource};
use velopack::{
    Error as VpkError, UpdateCheck, UpdateInfo, UpdateManager, UpdateOptions, VelopackApp,
    VelopackAsset, VelopackAssetFeed,
};

use mono_runtime::updates;

use crate::APP_VERSION;

/// Explicit Windows AppUserModelID shared with `app_identity.rs` and `vpk pack --aumid`.
pub const AUMID: &str = "Mono.Desktop";

/// User-selectable update channel preference.
pub use mono_runtime::preferences::UpdateChannel;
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
    let trimmed = ver.trim().trim_start_matches('v');
    if let Ok(v) = Version::parse(trimmed) {
        return if v.pre.is_empty() {
            "stable"
        } else {
            "nightly"
        };
    }
    match trimmed.split_once('-') {
        Some((_, pre)) if !pre.is_empty() => "nightly",
        _ => "stable",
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

/// `MONO_UPDATE_REPO=owner/repo` tests the releases of a fork.
pub fn github_repo() -> String {
    std::env::var("MONO_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().trim_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| updates::GITHUB_REPO.to_string())
}

/// `MONO_MIRROR_REPO=owner/repo` replaces the mirror; empty turns it off.
pub fn gitcode_mirror_repo(github_repo: &str) -> Option<String> {
    match std::env::var("MONO_MIRROR_REPO") {
        Ok(val) => {
            let trimmed = val.trim().trim_matches('/');
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Err(_) if github_repo == updates::GITHUB_REPO => Some(updates::GITCODE_REPO.to_string()),
        Err(_) => None,
    }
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
    let mut app = builder
        .set_app_user_model_id(AUMID)
        .on_before_uninstall_fast_callback(|_| {
            if let Err(e) = crate::file_open::set_registered(false) {
                log::warn!("file associations: {e}");
            }
        });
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
    /// True after silent auto-update finished downloading a package that should
    /// be handed to Velopack's updater helper (`restart = false`) on normal exit.
    pub auto_staged: bool,
    /// Ensures `stage_apply_and_restart` spawns at most one `Update.exe` helper
    /// for the current process PID.
    pub apply_helper_spawned: bool,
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
            apply_helper_spawned: false,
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
    source: updates::Source,
    token: Option<String>,
    include_prerelease: bool,
    client: reqwest::Client,
}

impl ReqwestGithubSource {
    fn new(repo: String, include_prerelease: bool) -> Result<Self, String> {
        let mirror = gitcode_mirror_repo(&repo);
        let token = std::env::var("MONO_UPDATE_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let client = updates::client()?;
        Ok(Self {
            source: updates::Source { repo, mirror },
            token,
            include_prerelease,
            client,
        })
    }

    async fn fetch_releases_async(&self) -> Result<Vec<GhRelease>, String> {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page=20&page=1",
            self.source.repo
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

    async fn read_feed(&self, url: &str, channel: &str) -> Result<VelopackAssetFeed, String> {
        let response = self
            .client
            .get(url)
            .timeout(Duration::from_secs(7))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.to_string())?;
        let mut feed: VelopackAssetFeed = response.json().await.map_err(|e| e.to_string())?;
        feed.Assets.retain(|a| {
            let kind = a.Type.to_ascii_lowercase();
            matches!(kind.as_str(), "full" | "delta")
                && Version::parse(&a.Version).is_ok()
                && infer_track_from_version(&a.Version) == track_from_channel(channel)
                && a.FileName == format!("Mono-{}-{channel}-{kind}.nupkg", a.Version)
                && a.Size > 0
                && a.SHA256.len() == 64
                && a.SHA256.bytes().all(|b| b.is_ascii_hexdigit())
        });
        if !feed
            .Assets
            .iter()
            .any(|a| a.Type.eq_ignore_ascii_case("full"))
        {
            return Err(format!("No valid package for {channel}"));
        }
        Ok(feed)
    }

    async fn race_feeds(
        &self,
        sources: &[(String, bool)],
        channel: &str,
    ) -> Result<(VelopackAssetFeed, bool), String> {
        if sources.is_empty() {
            return Err(format!("No feed source configured for {channel}"));
        }
        let mut set = tokio::task::JoinSet::new();
        for (url, from_mirror) in sources {
            let source = self.clone();
            let url = url.clone();
            let channel = channel.to_string();
            let from_mirror = *from_mirror;
            set.spawn(async move {
                source
                    .read_feed(&url, &channel)
                    .await
                    .map(|feed| (feed, from_mirror))
            });
        }
        let mut last_err = format!("No valid feed for {channel}");
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok(Ok(ok)) => {
                    set.abort_all();
                    return Ok(ok);
                }
                Ok(Err(e)) => {
                    last_err = e;
                }
                Err(e) if !e.is_cancelled() => {
                    last_err = e.to_string();
                }
                Err(_) => {}
            }
        }
        Err(last_err)
    }

    async fn feed(&self, channel: &str) -> Result<(VelopackAssetFeed, bool), String> {
        let file = format!("releases.{channel}.json");
        match self
            .race_feeds(&self.source.feed_urls(channel), channel)
            .await
        {
            Ok(result) => return Ok(result),
            Err(e) => log::warn!("updater: static feeds unavailable: {e}"),
        }
        // Compatibility with older nightly releases and forks.
        let releases = self.fetch_releases_async().await?;
        let asset = releases
            .iter()
            .flat_map(|r| &r.assets)
            .find(|a| a.name.eq_ignore_ascii_case(&file))
            .ok_or_else(|| format!("No release feed for {channel}"))?;
        let feed = self.read_feed(&asset.browser_download_url, channel).await?;
        Ok((feed, false))
    }

    async fn download_from(
        &self,
        urls: &[String],
        path: &Path,
        progress: Option<Sender<i16>>,
        asset: &VelopackAsset,
    ) -> Result<(), String> {
        let package = updates::Package {
            file: asset.FileName.clone(),
            size: asset.Size,
            sha256: asset.SHA256.clone(),
        };
        let progress = progress.map(|tx| -> updates::Progress {
            Arc::new(move |percent| {
                let _ = tx.send(percent.into());
            })
        });
        updates::download(&self.client, urls, path, &package, progress).await
    }

    /// Fallback check when Mono is running outside a Velopack installation.
    fn check_manual_github(&self, channel: &str) -> Result<CheckOutcome, String> {
        let handle = crate::runtime::handle();
        let (feed, from_mirror) = handle.block_on(self.feed(channel))?;
        let current = Version::parse(APP_VERSION.trim_start_matches('v'))
            .ok()
            .map(|mut v| {
                // Local dev builds carry the bare workspace version (e.g. `0.0.3`)
                // without a prerelease tag, which sorts *above* `0.0.3-nightly.*`
                // in SemVer2. Treat unversioned local builds as `X.Y.Z-0` so
                // prerelease updates are detected.
                if is_unversioned_local_build() && v.pre.is_empty() {
                    v.pre = semver::Prerelease::new("0").unwrap_or_default();
                }
                v
            });

        let best = feed
            .Assets
            .into_iter()
            .filter(|a| a.Type.eq_ignore_ascii_case("full"))
            .filter_map(|a| {
                let version = Version::parse(&a.Version).ok()?;
                let url = match self.source.mirror.as_deref() {
                    Some(mirror) if from_mirror => {
                        format!("https://gitcode.com/{mirror}/releases/tag/v{version}")
                    }
                    _ => format!(
                        "https://github.com/{}/releases/tag/v{version}",
                        self.source.repo
                    ),
                };
                Some((version, a.NotesMarkdown, url))
            })
            .max_by(|a, b| a.0.cmp(&b.0));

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
        crate::runtime::handle()
            .block_on(self.feed(channel))
            .map(|(feed, _)| feed)
            .map_err(VpkError::Other)
    }

    fn download_release_entry(
        &self,
        asset: &VelopackAsset,
        local_file: &Path,
        progress_sender: Option<Sender<i16>>,
    ) -> Result<(), VpkError> {
        let handle = crate::runtime::handle();
        let urls = self.source.package_urls(&asset.Version, &asset.FileName);
        handle
            .block_on(self.download_from(&urls, local_file, progress_sender, asset))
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
/// the downloaded package, and optionally relaunch Mono.
pub fn stage_apply_and_restart(
    asset: &VelopackAsset,
    silent: bool,
    restart: bool,
) -> Result<(), String> {
    let um = UpdateManager::new(NoneSource {}, None, None)
        .map_err(|e| format!("Updater init failed: {e}"))?;
    log::info!(
        "updater: staging apply for {} (silent={silent}, restart={restart}, pid={})",
        asset.Version,
        std::process::id()
    );
    um.wait_exit_then_apply_updates(asset, silent, restart, Vec::<String>::new())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    async fn serve_delayed(status: u16, body: String, delay: Duration) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0; 4096];
            let _ = socket.read(&mut buf).await;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let reply = format!(
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        });
        format!("http://{addr}")
    }

    async fn serve(status: u16, body: String) -> String {
        serve_delayed(status, body, Duration::ZERO).await
    }

    #[tokio::test]
    async fn static_failover_and_verified_package_retry() {
        let mut source = ReqwestGithubSource::new(updates::GITHUB_REPO.into(), false).unwrap();
        source.client = reqwest::Client::builder().no_proxy().build().unwrap();
        let channel = "win-x64-stable";
        let asset = VelopackAsset {
            PackageId: "Mono".into(),
            Version: "1.2.3".into(),
            Type: "Full".into(),
            FileName: format!("Mono-1.2.3-{channel}-full.nupkg"),
            SHA256: format!("{:X}", Sha256::digest(b"good")),
            Size: 4,
            ..Default::default()
        };
        let body = serde_json::json!({"Assets":[asset]}).to_string();
        let blocked = serve(429, String::new()).await;
        let blocked_cdn = serve(429, String::new()).await;
        let backup = serve(200, body.clone()).await;
        let (feed, from_mirror) = source
            .race_feeds(
                &[(blocked, false), (blocked_cdn, false), (backup, true)],
                channel,
            )
            .await
            .unwrap();
        assert!(from_mirror);
        assert_eq!(feed.Assets[0].Version, "1.2.3");
        let wrong = serve(200, body).await;
        assert!(source.read_feed(&wrong, "win-x64-nightly").await.is_err());
        let path = std::env::temp_dir().join(format!("mono-update-{}.tmp", std::process::id()));
        let urls = [
            "http://127.0.0.1:0".to_string(),
            serve(200, "fake".into()).await,
            serve(200, "good".into()).await,
        ];
        source
            .download_from(&urls, &path, None, &asset)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"good");
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn parallel_download_picks_fastest_verified_source_and_cleans_parts() {
        let mut source = ReqwestGithubSource::new(updates::GITHUB_REPO.into(), false).unwrap();
        source.client = reqwest::Client::builder().no_proxy().build().unwrap();
        let asset = VelopackAsset {
            PackageId: "Mono".into(),
            Version: "1.2.3".into(),
            Type: "Full".into(),
            FileName: "Mono-1.2.3-win-x64-stable-full.nupkg".into(),
            SHA256: format!("{:X}", Sha256::digest(b"good")),
            Size: 4,
            ..Default::default()
        };
        let path = std::env::temp_dir().join(format!("mono-race-{}.tmp", std::process::id()));
        let urls = [
            serve_delayed(200, "good".into(), Duration::from_secs(2)).await,
            serve(200, "fake".into()).await,
            serve_delayed(200, "good".into(), Duration::from_millis(20)).await,
        ];
        let started = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        source
            .download_from(&urls, &path, Some(tx), &asset)
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(1500));
        assert_eq!(std::fs::read(&path).unwrap(), b"good");
        let events: Vec<i16> = rx.try_iter().collect();
        assert_eq!(events.last().copied(), Some(100));
        for i in 0..urls.len() {
            let mut part_name = path.file_name().unwrap().to_os_string();
            part_name.push(format!(".part.{i}"));
            assert!(!path.with_file_name(part_name).exists());
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn infer_track_matches_release_tags() {
        assert_eq!(infer_track_from_version("0.0.3"), "stable");
        assert_eq!(infer_track_from_version("v0.0.3"), "stable");
        assert_eq!(infer_track_from_version("0.0.3-beta.20261201.3"), "nightly");
        assert_eq!(infer_track_from_version("0.0.3-beta"), "nightly");
        assert_eq!(
            infer_track_from_version("0.0.3-nightly.20261201.12"),
            "nightly"
        );
        assert_eq!(infer_track_from_version("0.0.3-rc.1"), "nightly");
        assert_eq!(infer_track_from_version("0.0.3-alpha.1"), "nightly");
        assert_eq!(track_from_channel("win-x64-stable"), "stable");
        assert_eq!(track_from_channel("win-x64-beta"), "nightly");
        assert_eq!(track_from_channel("win-x64-nightly"), "nightly");
        assert!(!channel_includes_prerelease("win-x64-stable"));
        assert!(channel_includes_prerelease("win-x64-beta"));
        assert!(channel_includes_prerelease("win-x64-nightly"));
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
