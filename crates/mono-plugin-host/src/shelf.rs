//! The plugins this app has: the bundled ones, and with `MONO_PLUGIN_DIR` the
//! `.wasm` files of that folder, which replace a bundled plugin of the same
//! platform or add a new one.

use std::borrow::Cow;
use std::sync::LazyLock;

use anyhow::{Context as _, Result};
use mono_core::{Platform, storage};
use parking_lot::Mutex;

use crate::engine::{Mode, Plugin, manifest};
use crate::provider::PluginProvider;

struct Shelved {
    platform: Platform,
    wasm: Cow<'static, [u8]>,
    /// Compiled when first used, once per process.
    plugin: Mutex<Option<Plugin>>,
}

static SHELF: LazyLock<Vec<Shelved>> = LazyLock::new(|| {
    let mut shelf = Vec::new();
    for wasm in crate::bundled::ALL {
        put(&mut shelf, wasm.into(), "bundled");
    }
    if let Some(dir) = std::env::var_os("MONO_PLUGIN_DIR") {
        let files = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        let mut files: Vec<_> = files.map(|f| f.path()).collect();
        files.retain(|f| f.extension().is_some_and(|e| e == "wasm"));
        files.sort();
        for file in files {
            match std::fs::read(&file) {
                Ok(wasm) => put(&mut shelf, wasm.into(), &file.to_string_lossy()),
                Err(e) => log::error!("cannot read the plugin {}: {e}", file.display()),
            }
        }
    }
    shelf
});

fn put(shelf: &mut Vec<Shelved>, wasm: Cow<'static, [u8]>, from: &str) {
    let platform = match manifest(&wasm) {
        Ok(manifest) => manifest.platform,
        Err(e) => return log::error!("ignoring a plugin ({from}): {e:#}"),
    };
    let new = Shelved {
        platform,
        wasm,
        plugin: Mutex::new(None),
    };
    match shelf.iter_mut().find(|s| s.platform.id == new.platform.id) {
        Some(old) => *old = new,
        None => shelf.push(new),
    }
}

/// What the available plugins say about themselves. Runs none of them.
pub fn platforms() -> impl Iterator<Item = &'static Platform> {
    SHELF.iter().map(|s| &s.platform)
}

/// A new instance of a platform's plugin.
pub fn open(key: &str) -> Result<PluginProvider> {
    let shelved = SHELF
        .iter()
        .find(|s| s.platform.id == key)
        .with_context(|| format!("no plugin for {key}"))?;
    let mut plugin = shelved.plugin.lock();
    if let Some(plugin) = &*plugin {
        return PluginProvider::new(plugin.clone());
    }
    let cache = storage::data_dir().join("plugin-cache");
    let loaded = Plugin::load(&shelved.wasm, Mode::DEFAULT, Some(&cache))?;
    PluginProvider::new(plugin.insert(loaded).clone())
}
