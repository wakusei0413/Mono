//! Where Mono's own updates come from, for every platform: files of the GitHub
//! releases, their GitCode mirror and a proxy, whichever answers first.
//!
//! The desktop hands what it downloads to Velopack. The phone has no installer
//! of its own, so its releases are described by a signed [`Release`]: the
//! interface alone when the native half is the same, else the whole app.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI16, Ordering};
use std::time::Duration;

use base64::Engine;
use reqwest::Client;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;

use crate::preferences::{APP_VERSION, UpdateChannel, infer_track_from_version};

/// GitHub `owner/repo` with Mono's releases.
pub const GITHUB_REPO: &str = "wakusei0413/Mono";
/// Its mirror on GitCode.
pub const GITCODE_REPO: &str = "wakusei0413/Mono";

/// Signs the phone's releases; the private half is a secret of the release workflow.
const KEY: &[u8] = include_bytes!("update-key.der");

pub type Progress = Arc<dyn Fn(u8) + Send + Sync>;

pub fn client() -> Result<Client, String> {
    Client::builder()
        .user_agent(format!("Mono/{APP_VERSION}"))
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("HTTP client init failed: {e}"))
}

/// The repositories that updates are taken from.
#[derive(Debug, Clone)]
pub struct Source {
    pub repo: String,
    pub mirror: Option<String>,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            repo: GITHUB_REPO.into(),
            mirror: Some(GITCODE_REPO.into()),
        }
    }
}

impl Source {
    /// Addresses of `channel`'s feed, and whether each is the mirror's.
    pub fn feed_urls(&self, channel: &str) -> Vec<(String, bool)> {
        let file = format!("releases.{channel}.json");
        let repo = &self.repo;
        let mut urls = vec![(
            if channel.ends_with("-stable") {
                format!("https://github.com/{repo}/releases/latest/download/{file}")
            } else {
                format!("https://raw.githubusercontent.com/{repo}/updates-{channel}/{file}")
            },
            false,
        )];
        if repo == GITHUB_REPO {
            urls.push((
                format!("https://cdn.jsdelivr.net/gh/{repo}@updates-{channel}/{file}"),
                false,
            ));
        }
        if let Some(mirror) = &self.mirror {
            urls.push((
                format!("https://gitcode.com/{mirror}/releases/download/feed-{channel}/{file}"),
                true,
            ));
        }
        urls
    }

    /// Addresses of a file of the release `version`.
    pub fn package_urls(&self, version: &str, file: &str) -> Vec<String> {
        let github = format!(
            "https://github.com/{}/releases/download/v{version}/{file}",
            self.repo
        );
        let mut urls = vec![github.clone()];
        if let Some(mirror) = &self.mirror {
            urls.push(format!(
                "https://gitcode.com/{mirror}/releases/download/v{version}/{file}"
            ));
        }
        if self.repo == GITHUB_REPO {
            urls.push(format!("https://gh-proxy.com/{github}"));
        }
        urls
    }
}

/// A file to download and how to tell that it is the right one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

async fn download_one(
    client: Client,
    url: String,
    part: PathBuf,
    package: Package,
    best: Arc<AtomicI16>,
    progress: Option<Progress>,
) -> Result<(), String> {
    let mut resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Download request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Download returned HTTP {}", resp.status().as_u16()));
    }
    let mut file = File::create(&part).map_err(|e| format!("Create file failed: {e}"))?;
    let mut hash = Sha256::new();
    let mut downloaded = 0u64;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download stream interrupted: {e}"))?
    {
        downloaded += chunk.len() as u64;
        if downloaded > package.size {
            return Err("Package exceeds declared size".into());
        }
        hash.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| format!("Write file failed: {e}"))?;
        let percent = (downloaded * 100 / package.size.max(1)).min(99) as i16;
        if best.fetch_max(percent, Ordering::AcqRel) < percent
            && let Some(progress) = &progress
        {
            progress(percent as u8);
        }
    }
    if downloaded != package.size
        || !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&package.sha256)
    {
        return Err("Update package checksum or size mismatch".into());
    }
    file.flush().map_err(|e| format!("Flush file failed: {e}"))
}

/// Ask every address at once; the first verified download becomes `path`.
pub async fn download(
    client: &Client,
    urls: &[String],
    path: &Path,
    package: &Package,
    progress: Option<Progress>,
) -> Result<(), String> {
    struct Parts(Vec<PathBuf>);
    impl Drop for Parts {
        fn drop(&mut self) {
            for part in &self.0 {
                let _ = std::fs::remove_file(part);
            }
        }
    }
    let parts: Vec<PathBuf> = (0..urls.len())
        .map(|i| {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(format!(".part.{i}"));
            path.with_file_name(name)
        })
        .collect();
    let _parts = Parts(parts.clone());

    let best = Arc::new(AtomicI16::new(-1));
    let mut set = JoinSet::new();
    for (url, part) in urls.iter().zip(&parts) {
        let (url, part) = (url.clone(), part.clone());
        let job = download_one(
            client.clone(),
            url.clone(),
            part.clone(),
            package.clone(),
            best.clone(),
            progress.clone(),
        );
        set.spawn(async move { (url, part, job.await) });
    }
    let mut last = String::from("No package source");
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((url, part, Ok(()))) => {
                set.abort_all();
                // Aborted downloads have to let go of their files on Windows.
                while set.join_next().await.is_some() {}
                let _ = std::fs::remove_file(path);
                std::fs::rename(&part, path)
                    .map_err(|e| format!("Move verified package failed: {e}"))?;
                log::info!("updater: downloaded {} from {url}", package.file);
                if let Some(progress) = &progress {
                    progress(100);
                }
                return Ok(());
            }
            Ok((url, part, Err(e))) => {
                log::warn!("updater: {} failed from {url}: {e}", package.file);
                let _ = std::fs::remove_file(part);
                last = e;
            }
            Err(e) if !e.is_cancelled() => last = e.to_string(),
            Err(_) => {}
        }
    }
    Err(last)
}

/// A release for the phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub channel: String,
    /// Tells native halves apart (`apps/mono-mobile/scripts/runtime.mjs`).
    pub runtime: String,
    #[serde(default)]
    pub notes: String,
    /// The whole app.
    pub app: Package,
    /// Its JavaScript half alone.
    pub interface: Package,
}

/// The feed of the phone: a [`Release`] as text, so that the signature covers it exactly.
#[derive(Deserialize)]
struct Signed {
    release: String,
    signature: String,
}

/// What runs on the phone.
#[derive(Debug, Clone, Default)]
pub struct Installed {
    pub runtime: String,
    /// The interface that replaces the one in the app, if any.
    pub interface: Option<String>,
    /// Interfaces that did not start.
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    /// Only what JavaScript draws: replaced without the system's installer.
    Interface,
    App,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub release: Release,
    pub kind: UpdateKind,
}

impl Update {
    pub fn package(&self) -> &Package {
        match self.kind {
            UpdateKind::Interface => &self.release.interface,
            UpdateKind::App => &self.release.app,
        }
    }
}

pub fn phone_channel(channel: UpdateChannel) -> String {
    format!("android-arm64-{}", channel.track_suffix())
}

fn open_release(feed: &[u8], channel: &str, key: &[u8]) -> Result<Release, String> {
    let signed: Signed = serde_json::from_slice(feed).map_err(|e| e.to_string())?;
    let signature = base64::engine::general_purpose::STANDARD
        .decode(&signed.signature)
        .map_err(|e| e.to_string())?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, key)
        .verify(signed.release.as_bytes(), &signature)
        .map_err(|_| "Release is not signed by Mono".to_string())?;
    let release: Release = serde_json::from_str(&signed.release).map_err(|e| e.to_string())?;
    let plain = |file: &str| !file.is_empty() && !file.contains(['/', '\\']);
    if release.channel != channel
        || Version::parse(&release.version).is_err()
        || infer_track_from_version(&release.version) != channel.rsplit('-').next().unwrap_or("")
        || !plain(&release.app.file)
        || !plain(&release.interface.file)
    {
        return Err(format!("No valid release for {channel}"));
    }
    Ok(release)
}

/// The version in the app. A build without one is older than every release of its number.
fn app_version(version: &str, local: bool) -> Option<Version> {
    let mut version = Version::parse(version.trim_start_matches('v')).ok()?;
    if local && version.pre.is_empty() {
        version.pre = semver::Prerelease::new("0").ok()?;
    }
    Some(version)
}

fn offer(release: Release, app: Option<Version>, installed: &Installed) -> Option<Update> {
    let interface = installed
        .interface
        .as_deref()
        .and_then(|v| Version::parse(v).ok());
    let new = Version::parse(&release.version).ok()?;
    if app.max(interface).is_some_and(|now| new <= now) {
        return None;
    }
    let kind = if release.runtime != installed.runtime {
        UpdateKind::App
    } else if installed.failed.contains(&release.version) {
        return None;
    } else {
        UpdateKind::Interface
    };
    Some(Update { release, kind })
}

/// The newest release for the phone, if it is newer than what runs. `test`
/// replaces the usual places by a folder on a server; it needs the same signature.
pub async fn check(
    channel: UpdateChannel,
    installed: &Installed,
    test: Option<&str>,
) -> Result<Option<Update>, String> {
    let channel = phone_channel(channel);
    let urls = match test {
        Some(base) => vec![format!("{base}/releases.{channel}.json")],
        None => Source::default()
            .feed_urls(&channel)
            .into_iter()
            .map(|(url, _)| url)
            .collect(),
    };
    let release = newest(&client()?, &urls, &channel, KEY).await?;
    let local = option_env!("MONO_VERSION").is_none_or(|v| v.trim().is_empty());
    Ok(offer(release, app_version(APP_VERSION, local), installed))
}

/// The first valid answer. A cache may lag behind; the next check gets over it.
async fn newest(
    client: &Client,
    urls: &[String],
    channel: &str,
    key: &'static [u8],
) -> Result<Release, String> {
    let mut set = JoinSet::new();
    for url in urls {
        let (request, channel) = (client.get(url), channel.to_string());
        set.spawn(async move {
            let feed = request
                .timeout(Duration::from_secs(7))
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| e.to_string())?
                .bytes()
                .await
                .map_err(|e| e.to_string())?;
            open_release(&feed, &channel, key)
        });
    }
    let mut last = format!("No release for {channel}");
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(release)) => return Ok(release),
            Ok(Err(e)) => last = e,
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

/// Whether `path` already is the verified `package`.
fn is_package(path: &Path, package: &Package) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() == package.size)
        && File::open(path)
            .and_then(|mut file| {
                let mut hash = Sha256::new();
                std::io::copy(&mut file, &mut hash)?;
                Ok(format!("{:x}", hash.finalize()))
            })
            .is_ok_and(|sum| sum.eq_ignore_ascii_case(&package.sha256))
}

/// Download `update` into `dir`, which holds nothing else afterwards.
pub async fn fetch(
    update: &Update,
    dir: &Path,
    test: Option<&str>,
    progress: Progress,
) -> Result<PathBuf, String> {
    let package = update.package();
    let path = dir.join(&package.file);
    if is_package(&path, package) {
        return Ok(path);
    }
    clear(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let urls = match test {
        Some(base) => vec![format!("{base}/{}", package.file)],
        None => Source::default().package_urls(&update.release.version, &package.file),
    };
    download(&client()?, &urls, &path, package, Some(progress)).await?;
    Ok(path)
}

/// Drop downloads that are no longer needed.
pub fn clear(dir: &Path) {
    if let Err(e) = std::fs::remove_dir_all(dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("updater: {} stays: {e}", dir.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(file: &str) -> Package {
        Package {
            file: file.into(),
            size: 1,
            sha256: "0".repeat(64),
        }
    }

    fn release(version: &str, runtime: &str) -> Release {
        Release {
            version: version.into(),
            channel: "android-arm64-nightly".into(),
            runtime: runtime.into(),
            notes: String::new(),
            app: package("a.apk"),
            interface: package("a.zip"),
        }
    }

    fn installed(interface: Option<&str>, failed: &[&str]) -> Installed {
        Installed {
            runtime: "r1".into(),
            interface: interface.map(Into::into),
            failed: failed.iter().map(|v| v.to_string()).collect(),
        }
    }

    fn kind(new: Release, app: &str, now: &Installed) -> Option<UpdateKind> {
        offer(new, app_version(app, false), now).map(|u| u.kind)
    }

    #[test]
    fn same_native_half_updates_the_interface_only() {
        let now = installed(None, &[]);
        let app = "0.1.2-nightly.20261226.120";
        let new = "0.1.2-nightly.20261227.121";
        assert_eq!(
            kind(release(new, "r1"), app, &now),
            Some(UpdateKind::Interface)
        );
        assert_eq!(kind(release(new, "r2"), app, &now), Some(UpdateKind::App));
        assert_eq!(kind(release(app, "r1"), app, &now), None);
        // The stable release of the same number is newer, an older one is not.
        assert_eq!(
            kind(release("0.1.2", "r2"), app, &now),
            Some(UpdateKind::App)
        );
        assert_eq!(kind(release("0.1.1", "r2"), app, &now), None);
        assert_eq!(
            kind(release(new, "r1"), app, &installed(Some(new), &[])),
            None
        );
        // One that did not start is not offered again, but the app with it is.
        assert_eq!(
            kind(release(new, "r1"), app, &installed(None, &[new])),
            None
        );
        assert_eq!(
            kind(release(new, "r2"), app, &installed(None, &[new])),
            Some(UpdateKind::App)
        );
    }

    #[test]
    fn local_builds_are_older_than_any_release_of_their_number() {
        let now = installed(None, &[]);
        let new = release("0.1.2-nightly.20261227.121", "r2");
        assert!(offer(new.clone(), app_version("0.1.2", true), &now).is_some());
        assert!(offer(new, app_version("0.1.2", false), &now).is_none());
    }

    #[test]
    fn only_signed_releases_of_the_channel_are_opened() {
        // Made with `scripts/release.mjs`' own signing, by a key of its own.
        let feed = include_bytes!("../tests/release-feed.json");
        let key = include_bytes!("../tests/release-key.der");
        let channel = "android-arm64-nightly";
        let release = open_release(feed, channel, key).unwrap();
        assert_eq!(release.version, "0.1.2-nightly.20261226.120");
        assert_eq!(release.runtime, "r-test");
        assert!(open_release(feed, "android-arm64-stable", key).is_err());
        assert!(open_release(feed, channel, KEY).is_err());
        let changed = String::from_utf8_lossy(feed).replace("r-test", "r-evil");
        assert!(open_release(changed.as_bytes(), channel, key).is_err());
    }

    #[test]
    fn sources_match_the_release_workflow() {
        let source = Source::default();
        let first = |channel| source.feed_urls(channel).swap_remove(0).0;
        assert_eq!(
            first("android-arm64-stable"),
            "https://github.com/wakusei0413/Mono/releases/latest/download/releases.android-arm64-stable.json"
        );
        assert_eq!(
            first("win-x64-nightly"),
            "https://raw.githubusercontent.com/wakusei0413/Mono/updates-win-x64-nightly/releases.win-x64-nightly.json"
        );
        let urls = source.package_urls("1.2.3", "Mono-1.2.3.nupkg");
        assert_eq!(urls.len(), 3);
        assert!(urls[0].starts_with("https://github.com/wakusei0413/Mono/"));
        assert!(urls[1].starts_with("https://gitcode.com/wakusei0413/Mono/"));
        assert!(urls[2].starts_with("https://gh-proxy.com/"));
    }
}
