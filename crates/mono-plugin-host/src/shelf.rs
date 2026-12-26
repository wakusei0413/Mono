//! The plugins this app has, and the user's changes to them.
//!
//! Mono ships some (`bundled`); the user can add others, which replace a
//! shipped one with the same id. Added plugins are `<data dir>/plugins/<id>.wasm`,
//! and `plugins.json` next to them holds what the user decided. Nothing here
//! depends on what a plugin is for ([`Kind`]).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result, bail, ensure};
use mono_core::{ProviderId, storage};
use mono_plugin::wire::{API_VERSION, Kind, Manifest};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::engine::{Mode, Plugin, manifest};
use crate::provider::PluginProvider;

/// Largest plugin file that is accepted.
pub const MAX_SIZE: usize = 32 * 1024 * 1024;
const RECORDS: &str = "plugins.json";

/// Where a plugin comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Ships with Mono.
    Bundled,
    /// Added by the user.
    Installed,
    /// From `MONO_PLUGIN_DIR`, until the app ends.
    Development,
}

/// A plugin as the manager shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub manifest: Manifest,
    pub origin: Origin,
    pub enabled: bool,
    /// A bundled plugin the user deleted; it can be brought back.
    pub removed: bool,
    /// The address it was installed from.
    pub source: Option<String>,
    /// Version of the bundled plugin that this one replaces.
    pub replaces: Option<String>,
}

impl Entry {
    pub fn id(&self) -> &str {
        &self.manifest.platform.id
    }

    /// Whether this Mono can run it at all.
    pub fn supported(&self) -> bool {
        self.manifest.api == API_VERSION && self.manifest.kind != Kind::Unknown
    }

    pub fn active(&self) -> bool {
        self.enabled && !self.removed && self.supported()
    }
}

/// A plugin that ships with Mono.
pub(crate) struct Shipped {
    /// `None`: compiled into the app, only listed here.
    pub wasm: Option<&'static [u8]>,
    pub manifest: Manifest,
    /// On until the user decides otherwise.
    pub enabled: bool,
}

/// What the user decided about a plugin.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    /// Of the installed file, which isn't loaded when it doesn't match.
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

struct Code {
    wasm: Cow<'static, [u8]>,
    /// Compiled when first used, once per process.
    plugin: Mutex<Option<Plugin>>,
}

impl Code {
    fn new(wasm: impl Into<Cow<'static, [u8]>>) -> Arc<Self> {
        Arc::new(Self {
            wasm: wasm.into(),
            plugin: Mutex::new(None),
        })
    }

    fn compiled(&self) -> Result<Plugin> {
        let mut plugin = self.plugin.lock();
        if let Some(plugin) = &*plugin {
            return Ok(plugin.clone());
        }
        let cache = storage::data_dir().join("plugin-cache");
        let loaded = Plugin::load(&self.wasm, Mode::DEFAULT, Some(&cache))?;
        Ok(plugin.insert(loaded).clone())
    }
}

struct Slot {
    manifest: Manifest,
    origin: Origin,
    code: Option<Arc<Code>>,
}

pub(crate) struct Shelf {
    dir: PathBuf,
    shipped: Vec<Shipped>,
    slots: Vec<Slot>,
    records: BTreeMap<String, Record>,
}

impl Shelf {
    pub fn open(dir: PathBuf, shipped: Vec<Shipped>) -> Self {
        let file = dir.join(RECORDS);
        let records = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                log::error!("cannot read {}: {e}", file.display());
                // Kept for a look; the next change writes a new one.
                let _ = std::fs::rename(&file, file.with_extension("json.corrupt"));
                BTreeMap::new()
            }),
            Err(_) => BTreeMap::new(),
        };
        let mut shelf = Self {
            dir,
            shipped,
            slots: Vec::new(),
            records,
        };
        for i in 0..shelf.shipped.len() {
            let slot = shelf.shipped_slot(i);
            shelf.slots.push(slot);
        }
        let installed: Vec<(String, String)> = shelf
            .records
            .iter()
            .filter_map(|(id, r)| Some((id.clone(), r.sha256.clone()?)))
            .collect();
        for (id, sha256) in installed {
            if let Err(e) = shelf.load_installed(&id, &sha256) {
                log::error!("ignoring the installed plugin {id}: {e:#}");
            }
        }
        shelf
    }

    fn shipped_slot(&self, i: usize) -> Slot {
        let shipped = &self.shipped[i];
        Slot {
            manifest: shipped.manifest.clone(),
            origin: Origin::Bundled,
            code: shipped.wasm.map(Code::new),
        }
    }

    fn load_installed(&mut self, id: &str, sha256: &str) -> Result<()> {
        let wasm = std::fs::read(self.file(id)?)?;
        ensure!(digest(&wasm) == sha256, "the file was changed");
        let manifest = manifest(&wasm)?;
        ensure!(manifest.platform.id == id, "the file is another plugin");
        self.put(manifest, Origin::Installed, Code::new(wasm));
        Ok(())
    }

    /// Where an installed plugin is kept. The id becomes a file name, so it
    /// has to be a proper one.
    fn file(&self, id: &str) -> Result<PathBuf> {
        ensure!(
            ProviderId::from_key(id).is_some_and(|id| id != ProviderId::LOCAL),
            "invalid plugin id {id:?}"
        );
        Ok(self.dir.join(format!("{id}.wasm")))
    }

    fn put(&mut self, manifest: Manifest, origin: Origin, code: Arc<Code>) {
        let new = Slot {
            manifest,
            origin,
            code: Some(code),
        };
        let id = &new.manifest.platform.id;
        match self
            .slots
            .iter_mut()
            .find(|s| s.manifest.platform.id == *id)
        {
            Some(old) => *old = new,
            None => self.slots.push(new),
        }
    }

    fn shipped(&self, id: &str) -> Option<&Shipped> {
        self.shipped.iter().find(|s| s.manifest.platform.id == id)
    }

    fn slot(&self, id: &str) -> Result<&Slot> {
        self.slots
            .iter()
            .find(|s| s.manifest.platform.id == id)
            .with_context(|| format!("no plugin for {id}"))
    }

    pub fn list(&self) -> Vec<Entry> {
        let entry = |slot: &Slot| {
            let id = &slot.manifest.platform.id;
            let record = self.records.get(id).cloned().unwrap_or_default();
            let shipped = self.shipped(id);
            // What the user added runs unless it is switched off.
            let default = match slot.origin {
                Origin::Bundled => shipped.is_some_and(|s| s.enabled),
                Origin::Installed | Origin::Development => true,
            };
            let replaced = shipped.filter(|_| slot.origin != Origin::Bundled);
            Entry {
                manifest: slot.manifest.clone(),
                origin: slot.origin,
                enabled: record.enabled.unwrap_or(default),
                removed: record.removed && slot.origin == Origin::Bundled,
                source: record.source.filter(|_| slot.origin == Origin::Installed),
                replaces: replaced.map(|s| s.manifest.version.clone()),
            }
        };
        self.slots.iter().map(entry).collect()
    }

    /// Change what is saved about a plugin; nothing changes if that fails.
    fn record(&mut self, id: &str, edit: impl FnOnce(&mut Record)) -> Result<()> {
        let mut records = self.records.clone();
        edit(records.entry(id.into()).or_default());
        write(
            &self.dir.join(RECORDS),
            &serde_json::to_vec_pretty(&records)?,
        )?;
        self.records = records;
        Ok(())
    }

    /// Add a plugin, or replace the one with the same id.
    pub fn install(&mut self, wasm: Vec<u8>, source: Option<String>) -> Result<Manifest> {
        let manifest = check(&wasm)?;
        let id = manifest.platform.id.clone();
        ensure!(
            self.slot(&id)
                .map_or(true, |s| s.origin != Origin::Development),
            "{id} is being developed (MONO_PLUGIN_DIR)"
        );
        let file = self.file(&id)?;
        let previous = std::fs::read(&file).ok();
        write(&file, &wasm)?;
        let sha256 = digest(&wasm);
        let saved = self.record(&id, |r| {
            *r = Record {
                enabled: Some(true),
                removed: false,
                source,
                sha256: Some(sha256),
            };
        });
        if let Err(e) = saved {
            // The old record still describes the old file.
            let _ = match previous {
                Some(old) => write(&file, &old),
                None => std::fs::remove_file(&file).map_err(Into::into),
            };
            return Err(e);
        }
        self.put(manifest.clone(), Origin::Installed, Code::new(wasm));
        Ok(manifest)
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<()> {
        self.slot(id)?;
        self.record(id, |r| r.enabled = Some(enabled))
    }

    /// Delete a plugin, together with the bundled one it replaces, if any.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        let shipped = self.shipped(id).is_some();
        self.take_out(id, shipped)
    }

    /// Bring a deleted or replaced bundled plugin back.
    pub fn restore(&mut self, id: &str) -> Result<()> {
        ensure!(self.shipped(id).is_some(), "{id} isn't part of Mono");
        self.take_out(id, false)?;
        self.set_enabled(id, true)
    }

    fn take_out(&mut self, id: &str, removed: bool) -> Result<()> {
        let origin = self.slot(id)?.origin;
        if origin == Origin::Development {
            bail!("{id} is being developed (MONO_PLUGIN_DIR)");
        }
        self.record(id, |r| {
            *r = Record {
                enabled: r.enabled,
                removed,
                ..Record::default()
            };
        })?;
        if origin == Origin::Installed {
            // Without its record the file is ignored even if it stays.
            if let Err(e) = std::fs::remove_file(self.file(id)?) {
                log::warn!("cannot delete the plugin {id}: {e}");
            }
            let at = self.slots.iter().position(|s| s.manifest.platform.id == id);
            let shipped = self
                .shipped
                .iter()
                .position(|s| s.manifest.platform.id == id);
            match (at, shipped) {
                (Some(at), Some(shipped)) => self.slots[at] = self.shipped_slot(shipped),
                (Some(at), None) => drop(self.slots.remove(at)),
                (None, _) => {}
            }
        }
        Ok(())
    }

    fn develop(&mut self, dir: &Path) {
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let mut files: Vec<_> = files.map(|f| f.path()).collect();
        files.retain(|f| f.extension().is_some_and(|e| e == "wasm"));
        files.sort();
        for file in files {
            let read = std::fs::read(&file).map_err(anyhow::Error::from);
            match read.and_then(|wasm| Ok((manifest(&wasm)?, wasm))) {
                Ok((manifest, wasm)) => self.put(manifest, Origin::Development, Code::new(wasm)),
                Err(e) => log::error!("ignoring the plugin {}: {e:#}", file.display()),
            }
        }
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    storage::write_atomic(path, bytes).with_context(|| format!("cannot write {}", path.display()))
}

fn digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Read a plugin's manifest and make sure this Mono could install it. Doesn't
/// run it.
pub fn check(wasm: &[u8]) -> Result<Manifest> {
    ensure!(wasm.len() <= MAX_SIZE, "the file is too large");
    let manifest = manifest(wasm)?;
    let id = &manifest.platform.id;
    ensure!(
        ProviderId::from_key(id).is_some_and(|id| id != ProviderId::LOCAL),
        "invalid plugin id {id:?}"
    );
    ensure!(
        manifest.kind != Kind::Unknown,
        "this kind of plugin needs a newer Mono"
    );
    ensure!(
        manifest.api == API_VERSION,
        "plugin {id} needs plugin interface {}, this Mono has {API_VERSION}",
        manifest.api
    );
    Ok(manifest)
}

/// [`check`], and that the plugin really starts. Takes a while; what was
/// compiled is kept for later.
pub fn try_out(wasm: &[u8]) -> Result<Manifest> {
    let found = check(wasm)?;
    let cache = storage::data_dir().join("plugin-cache");
    PluginProvider::new(Plugin::load(wasm, Mode::DEFAULT, Some(&cache))?)?;
    Ok(found)
}

static SHELF: LazyLock<Mutex<Shelf>> = LazyLock::new(|| {
    let mut shelf = Shelf::open(storage::data_dir().join("plugins"), crate::bundled::all());
    if let Some(dir) = std::env::var_os("MONO_PLUGIN_DIR") {
        shelf.develop(Path::new(&dir));
    }
    Mutex::new(shelf)
});

/// Every plugin, deleted bundled ones included. Runs none of them.
pub fn list() -> Vec<Entry> {
    SHELF.lock().list()
}

/// See [`check`] for what is refused; the caller asks the user first.
pub fn install(wasm: Vec<u8>, source: Option<String>) -> Result<Manifest> {
    SHELF.lock().install(wasm, source)
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<()> {
    SHELF.lock().set_enabled(id, enabled)
}

pub fn remove(id: &str) -> Result<()> {
    SHELF.lock().remove(id)
}

pub fn restore(id: &str) -> Result<()> {
    SHELF.lock().restore(id)
}

/// Whether a platform is compiled into the app instead of being a plugin.
pub fn is_native(id: &str) -> bool {
    SHELF.lock().slot(id).is_ok_and(|s| s.code.is_none())
}

/// A new instance of a platform's plugin.
pub fn open(id: &str) -> Result<PluginProvider> {
    // Compiling takes a while, so not under the lock.
    let code = SHELF.lock().slot(id)?.code.clone();
    let code = code.with_context(|| format!("{id} is not a plugin"))?;
    PluginProvider::new(code.compiled()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wasm(id: &str, version: &str, more: &str) -> Vec<u8> {
        let json = format!(r#"{{"api":1,"id":"{id}","version":"{version}","hosts":[]{more}}}"#);
        let json = json.replace('"', "\\\"");
        wat::parse_str(format!(r#"(module (@custom "mono:plugin" "{json}"))"#)).unwrap()
    }

    fn shelf(dir: &Path) -> Shelf {
        let ship = |id: &str, enabled| {
            let wasm: &'static [u8] = Vec::leak(wasm(id, "1", ""));
            Shipped {
                wasm: Some(wasm),
                manifest: manifest(wasm).unwrap(),
                enabled,
            }
        };
        Shelf::open(dir.into(), vec![ship("one", true), ship("two", false)])
    }

    fn state(shelf: &Shelf) -> Vec<(String, String, bool)> {
        let list = shelf.list().into_iter();
        list.map(|e| (e.id().into(), e.manifest.version.clone(), e.active()))
            .collect()
    }

    fn row(id: &str, version: &str, active: bool) -> (String, String, bool) {
        (id.into(), version.into(), active)
    }

    #[test]
    fn changes_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        assert_eq!(state(&s), [row("one", "1", true), row("two", "1", false)]);
        s.set_enabled("two", true).unwrap();
        s.remove("one").unwrap();
        s.install(wasm("new", "3", ""), Some("https://x.test/a.wasm".into()))
            .unwrap();
        let expected = [
            row("one", "1", false),
            row("two", "1", true),
            row("new", "3", true),
        ];
        assert_eq!(state(&s), expected);
        let again = shelf(dir.path());
        assert_eq!(again.list(), s.list());
        assert_eq!(
            again.list()[2].source.as_deref(),
            Some("https://x.test/a.wasm")
        );
    }

    #[test]
    fn a_bundled_plugin_comes_back_after_being_replaced_or_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        s.install(wasm("one", "2", ""), None).unwrap();
        assert_eq!(s.list()[0].replaces.as_deref(), Some("1"));
        assert_eq!(s.list()[0].origin, Origin::Installed);
        s.remove("one").unwrap();
        assert!(s.list()[0].removed && !dir.path().join("one.wasm").exists());
        s.restore("one").unwrap();
        assert_eq!(state(&s)[0], row("one", "1", true));
        s.install(wasm("one", "2", ""), None).unwrap();
        s.restore("one").unwrap();
        assert_eq!(state(&shelf(dir.path()))[0], row("one", "1", true));
    }

    #[test]
    fn an_added_plugin_is_gone_once_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        s.install(wasm("new", "1", ""), None).unwrap();
        s.remove("new").unwrap();
        assert_eq!(s.list().len(), 2);
        assert!(s.restore("new").is_err());
        assert_eq!(shelf(dir.path()).list().len(), 2);
    }

    #[test]
    fn a_changed_file_is_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        shelf(dir.path())
            .install(wasm("one", "2", ""), None)
            .unwrap();
        std::fs::write(dir.path().join("one.wasm"), wasm("one", "9", "")).unwrap();
        assert_eq!(state(&shelf(dir.path()))[0].1, "1");
    }

    #[test]
    fn unsuitable_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        for bad in [
            b"nothing".to_vec(),
            wasm("../up", "1", ""),
            wasm("local", "1", ""),
            wasm("new", "1", r#","kind":"exporter""#),
        ] {
            assert!(s.install(bad, None).is_err());
        }
        assert_eq!(s.list().len(), 2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
