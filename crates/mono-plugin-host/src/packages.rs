//! The plugin files that come along with the app. They are installed when the
//! app first starts and are ordinary plugins from then on: the app has no code
//! of theirs and runs without them.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use mono_plugin::wire::Manifest;
use serde::Deserialize;

use crate::shelf::{EXTENSION, digest};

/// Lists the files, written by `build.rs`.
const INDEX: &str = "preinstalled.json";

type Read = dyn Fn(&str) -> Result<Vec<u8>> + Send + Sync;

/// Where the files are: a folder next to the app, or inside an APK.
pub struct Packages(Box<Read>);

impl Packages {
    /// `read` returns a file by its name.
    pub fn new(read: impl Fn(&str) -> Result<Vec<u8>> + Send + Sync + 'static) -> Self {
        Self(Box::new(read))
    }

    pub fn folder(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self::new(move |name| Ok(std::fs::read(dir.join(name))?))
    }

    /// `plugins` next to the program.
    pub fn beside_app() -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        Self::folder(exe.parent().unwrap_or(Path::new("")).join("plugins"))
    }

    /// The ones built with this crate, for tests and examples.
    pub fn built() -> Self {
        Self::folder(env!("MONO_PLUGIN_PACKAGES"))
    }

    /// What there is; nothing if the files are missing.
    pub(crate) fn list(&self) -> Vec<Package> {
        let list = (self.0)(INDEX).and_then(|b| Ok(serde_json::from_slice(&b)?));
        list.unwrap_or_else(|e| {
            log::warn!("this app comes without plugins: {e:#}");
            Vec::new()
        })
    }

    pub(crate) fn read(&self, package: &Package) -> Result<Vec<u8>> {
        let id = &package.manifest.platform.id;
        let wasm = (self.0)(&format!("{id}.{EXTENSION}"))
            .with_context(|| format!("the plugin file of {id} is missing"))?;
        ensure!(
            digest(&wasm) == package.sha256,
            "the plugin {id} is damaged"
        );
        Ok(wasm)
    }

    /// The code of one of them.
    pub fn wasm(&self, id: &str) -> Result<Vec<u8>> {
        let all = self.list();
        let package = all.iter().find(|p| p.manifest.platform.id == id);
        self.read(package.with_context(|| format!("no plugin file for {id}"))?)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Package {
    pub sha256: String,
    /// On until the user decides otherwise.
    pub enabled: bool,
    pub manifest: Manifest,
}
