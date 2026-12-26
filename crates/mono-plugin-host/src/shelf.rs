//! The installed plugins, and the user's changes to them.
//!
//! Every plugin is a file, `<data dir>/plugins/<id>.monoplugin`; `plugins.json` next
//! to them holds what is known and decided about each. The ones that come with
//! the app ([`Packages`]) are installed there like any other, follow the app's
//! version as long as the user doesn't replace them, and stay away once
//! deleted. The user may also put files into the folder and delete them there
//! ([`Shelf::sync`]). Nothing here depends on what a plugin is for ([`Kind`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::SystemTime;

use anyhow::{Context as _, Result, bail, ensure};
use mono_core::{ProviderId, storage};
use mono_plugin::wire::{API_VERSION, Kind, Manifest};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::engine::{Mode, Plugin, manifest};
use crate::packages::{Package, Packages};
use crate::provider::PluginProvider;

/// Largest plugin file that is accepted.
pub const MAX_SIZE: usize = 32 * 1024 * 1024;
const RECORDS: &str = "plugins.json";

/// Of plugin files. They are WebAssembly modules; a name of their own keeps
/// them apart from others.
pub(crate) const EXTENSION: &str = "monoplugin";

/// Where a plugin comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Installed by the app, from the files that come with it.
    Preinstalled,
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
    /// The address it was installed from.
    pub source: Option<String>,
    /// Version of the preinstalled plugin that the user replaced with this one.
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
        self.enabled && self.supported()
    }

    /// Whether it can be deleted.
    pub fn removable(&self) -> bool {
        matches!(self.origin, Origin::Preinstalled | Origin::Installed)
    }
}

/// What is saved about a plugin.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    /// Deleted by the user, so the app doesn't install it again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
    /// Installed by the app, which also keeps it up to date.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    preinstalled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    /// Of the installed file, which isn't loaded when it doesn't match.
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

struct Code {
    file: PathBuf,
    /// Compiled when first used, once per process.
    plugin: Mutex<Option<Plugin>>,
}

impl Code {
    fn new(file: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            file,
            plugin: Mutex::new(None),
        })
    }

    fn compiled(&self) -> Result<Plugin> {
        let mut plugin = self.plugin.lock();
        if let Some(plugin) = &*plugin {
            return Ok(plugin.clone());
        }
        let cache = storage::data_dir().join("plugin-cache");
        let wasm = std::fs::read(&self.file)
            .with_context(|| format!("cannot read {}", self.file.display()))?;
        let loaded = Plugin::load(&wasm, Mode::DEFAULT, Some(&cache))?;
        Ok(plugin.insert(loaded).clone())
    }
}

struct Slot {
    manifest: Manifest,
    origin: Origin,
    code: Arc<Code>,
}

impl Slot {
    fn changeable(&self) -> Result<()> {
        if self.origin == Origin::Development {
            let id = &self.manifest.platform.id;
            bail!("{id} is being developed (MONO_PLUGIN_DIR)");
        }
        Ok(())
    }
}

pub(crate) struct Shelf {
    dir: PathBuf,
    packages: Packages,
    /// What is in `packages`.
    offered: Vec<Package>,
    slots: Vec<Slot>,
    records: BTreeMap<String, Record>,
    /// Size and time of the files that were looked at already.
    seen: BTreeMap<PathBuf, Stamp>,
}

type Stamp = (u64, Option<SystemTime>);

fn stamp(file: &Path) -> Option<Stamp> {
    let meta = file.metadata().ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// What the user changed in the plugin folder.
#[derive(Debug, Default)]
pub struct Synced {
    /// Ids of plugins that are new or were replaced.
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Files that can't be used, and why.
    pub refused: Vec<(String, anyhow::Error)>,
}

impl Shelf {
    pub fn open(dir: PathBuf, packages: Packages) -> Self {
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
            offered: packages.list(),
            packages,
            slots: Vec::new(),
            records,
            seen: BTreeMap::new(),
        };
        let installed: Vec<(String, String)> = shelf
            .records
            .iter()
            .filter_map(|(id, r)| Some((id.clone(), r.sha256.clone()?)))
            .collect();
        for (id, sha256) in installed {
            shelf.rename_old(&id);
            if let Err(e) = shelf.load_installed(&id, &sha256) {
                log::error!("ignoring the installed plugin {id}: {e:#}");
            }
        }
        for (file, e) in shelf.sync().refused {
            log::error!("ignoring {file} in the plugin folder: {e:#}");
            // The app says so as well, once it can.
            shelf.seen.remove(&shelf.dir.join(file));
        }
        shelf.preinstall();
        shelf
    }

    /// Plugin files were called `<id>.wasm` at first.
    fn rename_old(&self, id: &str) {
        let Ok(file) = self.file(id) else { return };
        let old = file.with_extension("wasm");
        if old.exists()
            && !file.exists()
            && let Err(e) = std::fs::rename(&old, &file)
        {
            log::error!("cannot rename {}: {e}", old.display());
        }
    }

    /// Follow what was done in the folder: install plugin files that were put
    /// there, whatever they are called, and forget the plugins whose files are
    /// gone. A file that can't be used stays and is reported once.
    pub fn sync(&mut self) -> Synced {
        let mut synced = Synced::default();
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return synced;
        };
        let mut files: Vec<_> = files.flatten().map(|f| f.path()).collect();
        files.retain(|f| {
            f.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
        });
        files.sort();
        self.seen.retain(|file, _| files.contains(file));
        for file in files {
            let now = stamp(&file);
            if now.is_none() || self.seen.get(&file) == now.as_ref() {
                continue;
            }
            match self.take_in(&file) {
                Ok(Some(id)) => synced.added.push(id),
                Ok(None) => {}
                Err(e) => {
                    let name = file.file_name().unwrap_or_default();
                    synced
                        .refused
                        .push((name.to_string_lossy().into_owned(), e));
                }
            }
            if let Some(now) = stamp(&file) {
                self.seen.insert(file, now);
            }
        }
        let installed = self.records.iter().filter(|(_, r)| r.sha256.is_some());
        let gone: Vec<String> = installed
            .filter(|(id, _)| {
                self.file(id)
                    .is_ok_and(|f| matches!(f.try_exists(), Ok(false)))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            match self.forget(&id) {
                Ok(()) => synced.removed.push(id),
                Err(e) => log::error!("cannot remove the plugin {id}: {e:#}"),
            }
        }
        synced
    }

    /// Install a file of the folder unless it is known. Returns the plugin's id
    /// if so. Every plugin ends up under its own file name.
    fn take_in(&mut self, file: &Path) -> Result<Option<String>> {
        let size = file.metadata()?.len();
        ensure!(size <= MAX_SIZE as u64, "the file is too large");
        let wasm = std::fs::read(file)?;
        let sha256 = digest(&wasm);
        let id = check(&wasm)?.platform.id;
        let own = self.file(&id)?;
        let old = self.records.get(&id).cloned().unwrap_or_default();
        let known = old.sha256.as_ref() == Some(&sha256) && self.slot(&id).is_ok();
        if known && own.exists() {
            if own != file {
                std::fs::remove_file(file)?;
            }
            return Ok(None);
        }
        let package = self.package(&id).filter(|p| p.sha256 == sha256);
        let enabled = match old.enabled {
            Some(enabled) => enabled,
            None if old.removed => true,
            None => package.is_none_or(|p| p.enabled),
        };
        let record = Record {
            enabled: Some(enabled),
            preinstalled: package.is_some(),
            ..Record::default()
        };
        self.add(&wasm, record)?;
        if own != file {
            std::fs::remove_file(file)?;
        }
        Ok((!known).then_some(id))
    }

    /// Install the plugins that come with the app and are new to the user, and
    /// bring the ones installed before to the app's version.
    fn preinstall(&mut self) {
        for package in self.offered.clone() {
            let id = &package.manifest.platform.id;
            let record = self.records.get(id).cloned().unwrap_or_default();
            // Deleted, or replaced by the user.
            if record.removed || (record.sha256.is_some() && !record.preinstalled) {
                continue;
            }
            if self.slot(id).is_ok() && record.sha256.as_ref() == Some(&package.sha256) {
                continue;
            }
            let enabled = record.enabled.unwrap_or(package.enabled);
            if let Err(e) = self.install_package(&package, enabled) {
                log::error!("cannot install the plugin {id}: {e:#}");
            }
        }
    }

    fn install_package(&mut self, package: &Package, enabled: bool) -> Result<()> {
        let wasm = self.packages.read(package)?;
        let record = Record {
            enabled: Some(enabled),
            preinstalled: true,
            ..Record::default()
        };
        self.add(&wasm, record)?;
        Ok(())
    }

    fn load_installed(&mut self, id: &str, sha256: &str) -> Result<()> {
        let wasm = std::fs::read(self.file(id)?)?;
        ensure!(digest(&wasm) == sha256, "the file was changed");
        let manifest = manifest(&wasm)?;
        ensure!(manifest.platform.id == id, "the file is another plugin");
        let preinstalled = self.records.get(id).is_some_and(|r| r.preinstalled);
        self.put(manifest, origin(preinstalled), Code::new(self.file(id)?));
        Ok(())
    }

    /// Where an installed plugin is kept. The id becomes a file name, so it
    /// has to be a proper one.
    fn file(&self, id: &str) -> Result<PathBuf> {
        ensure!(
            ProviderId::from_key(id).is_some_and(|id| id != ProviderId::LOCAL),
            "invalid plugin id {id:?}"
        );
        Ok(self.dir.join(format!("{id}.{EXTENSION}")))
    }

    fn put(&mut self, manifest: Manifest, origin: Origin, code: Arc<Code>) {
        let new = Slot {
            manifest,
            origin,
            code,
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

    fn package(&self, id: &str) -> Option<&Package> {
        self.offered.iter().find(|p| p.manifest.platform.id == id)
    }

    fn slot(&self, id: &str) -> Result<&Slot> {
        self.slots
            .iter()
            .find(|s| s.manifest.platform.id == id)
            .with_context(|| format!("no plugin for {id}"))
    }

    /// In display order.
    pub fn list(&self) -> Vec<Entry> {
        let entry = |slot: &Slot| {
            let id = &slot.manifest.platform.id;
            let record = self.records.get(id).cloned().unwrap_or_default();
            let theirs = slot.origin == Origin::Installed;
            let package = self.package(id).filter(|_| theirs);
            Entry {
                manifest: slot.manifest.clone(),
                origin: slot.origin,
                enabled: record.enabled.unwrap_or(true),
                source: record.source.filter(|_| theirs),
                replaces: package.map(|p| p.manifest.version.clone()),
            }
        };
        let mut all: Vec<Entry> = self.slots.iter().map(entry).collect();
        all.sort_by_key(|e| ProviderId::from_key(e.id()));
        all
    }

    /// Plugins that come with the app and aren't installed.
    pub fn available(&self) -> Vec<Manifest> {
        let missing = |p: &&Package| self.slot(&p.manifest.platform.id).is_err();
        let missing = self.offered.iter().filter(missing);
        missing.map(|p| p.manifest.clone()).collect()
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
    pub fn install(&mut self, wasm: &[u8], source: Option<String>) -> Result<Manifest> {
        let record = Record {
            enabled: Some(true),
            source,
            ..Record::default()
        };
        self.add(wasm, record)
    }

    fn add(&mut self, wasm: &[u8], record: Record) -> Result<Manifest> {
        let manifest = check(wasm)?;
        let id = manifest.platform.id.clone();
        if let Ok(slot) = self.slot(&id) {
            slot.changeable()?;
        }
        let file = self.file(&id)?;
        let previous = std::fs::read(&file).ok();
        write(&file, wasm)?;
        let preinstalled = record.preinstalled;
        let record = Record {
            sha256: Some(digest(wasm)),
            ..record
        };
        if let Err(e) = self.record(&id, |r| *r = record) {
            // The old record still describes the old file.
            let _ = match previous {
                Some(old) => write(&file, &old),
                None => std::fs::remove_file(&file).map_err(Into::into),
            };
            return Err(e);
        }
        self.put(manifest.clone(), origin(preinstalled), Code::new(file));
        Ok(manifest)
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<()> {
        self.slot(id)?;
        self.record(id, |r| {
            r.enabled = Some(enabled);
            r.removed = false;
        })
    }

    /// Delete a plugin.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.slot(id)?.changeable()?;
        // First, as a file that stays would be taken for a new one.
        let file = self.file(id)?;
        if file.exists() {
            std::fs::remove_file(&file)
                .with_context(|| format!("cannot delete {}", file.display()))?;
        }
        self.forget(id)
    }

    fn forget(&mut self, id: &str) -> Result<()> {
        self.record(id, |r| {
            *r = Record {
                removed: true,
                ..Record::default()
            };
        })?;
        self.slots
            .retain(|s| s.manifest.platform.id != id || s.origin == Origin::Development);
        Ok(())
    }

    /// Install a plugin that comes with the app, in place of what is there.
    pub fn restore(&mut self, id: &str) -> Result<()> {
        let package = self.package(id).cloned();
        let package = package.with_context(|| format!("{id} doesn't come with Mono"))?;
        self.install_package(&package, true)
    }

    fn develop(&mut self, dir: &Path) {
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let mut files: Vec<_> = files.map(|f| f.path()).collect();
        // `wasm`: as the compiler leaves them.
        files.retain(|f| f.extension().is_some_and(|e| e == EXTENSION || e == "wasm"));
        files.sort();
        for file in files {
            let read = std::fs::read(&file).map_err(anyhow::Error::from);
            match read.and_then(|wasm| manifest(&wasm)) {
                Ok(manifest) => self.put(manifest, Origin::Development, Code::new(file)),
                Err(e) => log::error!("ignoring the plugin {}: {e:#}", file.display()),
            }
        }
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    storage::write_atomic(path, bytes).with_context(|| format!("cannot write {}", path.display()))
}

fn origin(preinstalled: bool) -> Origin {
    match preinstalled {
        true => Origin::Preinstalled,
        false => Origin::Installed,
    }
}

pub(crate) fn digest(bytes: &[u8]) -> String {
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

type Setup = (PathBuf, Packages);
static SETUP: OnceLock<Mutex<Option<Setup>>> = OnceLock::new();

/// Use another folder than `<data dir>/plugins`, and other files to install
/// from than the ones next to the program. Has no effect once plugins are used.
pub fn setup(dir: PathBuf, packages: Packages) {
    let _ = SETUP.set(Mutex::new(Some((dir, packages))));
}

static SHELF: LazyLock<Mutex<Shelf>> = LazyLock::new(|| {
    let (dir, packages) = SETUP
        .get()
        .and_then(|s| s.lock().take())
        .unwrap_or_else(|| (storage::data_dir().join("plugins"), Packages::beside_app()));
    let mut shelf = Shelf::open(dir, packages);
    if let Some(dir) = std::env::var_os("MONO_PLUGIN_DIR") {
        shelf.develop(Path::new(&dir));
    }
    Mutex::new(shelf)
});

/// Where the files of the installed plugins are.
pub fn folder() -> PathBuf {
    let dir = SHELF.lock().dir.clone();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// See [`Synced`]; to be called after something changed in [`folder`].
pub fn sync() -> Synced {
    SHELF.lock().sync()
}

/// Every installed plugin. Runs none of them.
pub fn list() -> Vec<Entry> {
    SHELF.lock().list()
}

/// Plugins that come with the app and aren't installed, see [`restore`].
pub fn available() -> Vec<Manifest> {
    SHELF.lock().available()
}

/// See [`check`] for what is refused; the caller asks the user first.
pub fn install(wasm: &[u8], source: Option<String>) -> Result<Manifest> {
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

/// A new instance of a platform's plugin.
pub fn open(id: &str) -> Result<PluginProvider> {
    // Compiling takes a while, so not under the lock.
    let code = SHELF.lock().slot(id)?.code.clone();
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

    /// An app that comes with these plugins, `on` ones switched on.
    fn app(dir: &Path, comes_with: &[(&str, &str, bool)]) -> Shelf {
        let files: BTreeMap<String, Vec<u8>> = comes_with
            .iter()
            .map(|(id, version, _)| (format!("{id}.{EXTENSION}"), wasm(id, version, "")))
            .collect();
        let index: Vec<_> = comes_with
            .iter()
            .map(|(id, version, on)| {
                let wasm = wasm(id, version, "");
                let manifest = serde_json::to_value(manifest(&wasm).unwrap()).unwrap();
                serde_json::json!({"sha256": digest(&wasm), "enabled": on, "manifest": manifest})
            })
            .collect();
        let index = serde_json::to_vec(&index).unwrap();
        let read = move |name: &str| match name {
            "preinstalled.json" => Ok(index.clone()),
            _ => files.get(name).cloned().context("no such file"),
        };
        Shelf::open(dir.into(), Packages::new(read))
    }

    fn shelf(dir: &Path) -> Shelf {
        app(dir, &[("one", "1", true), ("two", "1", false)])
    }

    fn state(shelf: &Shelf) -> Vec<(String, String, bool)> {
        let list = shelf.list();
        list.iter()
            .map(|e| (e.id().into(), e.manifest.version.clone(), e.active()))
            .collect()
    }

    fn row(id: &str, version: &str, active: bool) -> (String, String, bool) {
        (id.into(), version.into(), active)
    }

    fn entry(shelf: &Shelf, id: &str) -> Entry {
        shelf.list().into_iter().find(|e| e.id() == id).unwrap()
    }

    #[test]
    fn plugins_of_the_app_are_installed_as_files() {
        let dir = tempfile::tempdir().unwrap();
        let s = shelf(dir.path());
        assert_eq!(state(&s), [row("one", "1", true), row("two", "1", false)]);
        for file in ["one.monoplugin", "two.monoplugin"] {
            assert!(dir.path().join(file).exists());
        }
        assert_eq!(entry(&s, "one").origin, Origin::Preinstalled);
        // They stay when an app comes without any.
        let bare = app(dir.path(), &[]);
        assert_eq!(state(&bare), state(&s));
    }

    #[test]
    fn changes_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        s.set_enabled("two", true).unwrap();
        s.remove("one").unwrap();
        s.install(
            &wasm("new", "3", ""),
            Some("https://x.test/a.monoplugin".into()),
        )
        .unwrap();
        assert_eq!(state(&s), [row("new", "3", true), row("two", "1", true)]);
        let again = shelf(dir.path());
        assert_eq!(again.list(), s.list());
        let source = entry(&again, "new").source;
        assert_eq!(source.as_deref(), Some("https://x.test/a.monoplugin"));
    }

    #[test]
    fn a_deleted_plugin_stays_away_until_it_is_added_again() {
        let dir = tempfile::tempdir().unwrap();
        shelf(dir.path()).remove("one").unwrap();
        assert!(!dir.path().join("one.monoplugin").exists());
        // Not even a newer app brings it back.
        let mut s = app(dir.path(), &[("one", "2", true)]);
        assert_eq!(state(&s), [row("two", "1", false)]);
        assert_eq!(s.available()[0].platform.id, "one");
        s.restore("one").unwrap();
        assert_eq!(state(&s)[0], row("one", "2", true));
        assert!(s.available().is_empty());
    }

    #[test]
    fn a_newer_app_updates_what_the_user_did_not_replace() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        s.set_enabled("one", false).unwrap();
        s.install(&wasm("two", "mine", ""), None).unwrap();
        let newer = [
            ("one", "2", true),
            ("two", "2", false),
            ("three", "1", true),
        ];
        let mut s = app(dir.path(), &newer);
        let expected = [
            row("one", "2", false),
            row("three", "1", true),
            row("two", "mine", true),
        ];
        assert_eq!(state(&s), expected);
        assert_eq!(entry(&s, "two").replaces.as_deref(), Some("2"));
        s.restore("two").unwrap();
        assert_eq!(entry(&s, "two").origin, Origin::Preinstalled);
        assert_eq!(state(&app(dir.path(), &newer))[2], row("two", "2", true));
    }

    #[test]
    fn decisions_from_before_plugins_were_files_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let old = r#"{"one":{"removed":true},"two":{"enabled":true},"spotify":{"enabled":true}}"#;
        std::fs::write(dir.path().join(RECORDS), old).unwrap();
        let s = shelf(dir.path());
        assert_eq!(state(&s), [row("two", "1", true)]);
    }

    #[test]
    fn files_with_the_old_extension_are_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        s.install(&wasm("new", "1", ""), None).unwrap();
        let before = s.list();
        for id in ["one", "new"] {
            let file = dir.path().join(format!("{id}.{EXTENSION}"));
            std::fs::rename(&file, file.with_extension("wasm")).unwrap();
        }
        assert_eq!(shelf(dir.path()).list(), before);
        assert!(!dir.path().join("new.wasm").exists());
    }

    #[test]
    fn a_damaged_file_is_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        shelf(dir.path())
            .install(&wasm("new", "1", ""), None)
            .unwrap();
        for id in ["one", "new"] {
            let file = dir.path().join(format!("{id}.{EXTENSION}"));
            std::fs::write(file, b"half a file").unwrap();
        }
        // The app has another copy of its own.
        let expected = [row("one", "1", true), row("two", "1", false)];
        assert_eq!(state(&shelf(dir.path())), expected);
    }

    #[test]
    fn files_put_into_the_folder_are_installed() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        let put = |name: &str, bytes: &[u8]| std::fs::write(dir.path().join(name), bytes).unwrap();
        assert!(s.sync().added.is_empty());
        put("New One (2).monoplugin", &wasm("new", "1", ""));
        put("two-9.monoplugin", &wasm("two", "9", ""));
        put("one copy.monoplugin", &wasm("one", "1", ""));
        put("notes.txt", b"mine");
        put("bad.monoplugin", b"nothing");
        let synced = s.sync();
        assert_eq!(synced.added, ["new", "two"]);
        assert!(synced.removed.is_empty());
        assert_eq!(synced.refused[0].0, "bad.monoplugin");
        // It stays as it was: switched off.
        let expected = [
            row("new", "1", true),
            row("one", "1", true),
            row("two", "9", false),
        ];
        assert_eq!(state(&s), expected);
        let mut files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        let expected_files = [
            "bad.monoplugin",
            "new.monoplugin",
            "notes.txt",
            "one.monoplugin",
            "plugins.json",
            "two.monoplugin",
        ];
        assert_eq!(files, expected_files);
        // Nothing is said twice.
        let again = s.sync();
        assert!(again.added.is_empty() && again.refused.is_empty());
        assert_eq!(state(&shelf(dir.path())), expected);
    }

    #[test]
    fn files_deleted_from_the_folder_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        let (one, two) = ("one.monoplugin", "two.monoplugin");
        let kept = std::fs::read(dir.path().join(one)).unwrap();
        std::fs::remove_file(dir.path().join(one)).unwrap();
        assert_eq!(s.sync().removed, ["one"]);
        assert_eq!(s.available()[0].platform.id, "one");
        // Also while the app isn't running, and putting it back works.
        std::fs::remove_file(dir.path().join(two)).unwrap();
        let mut s = shelf(dir.path());
        assert!(state(&s).is_empty());
        std::fs::write(dir.path().join(one), kept).unwrap();
        assert_eq!(s.sync().added, ["one"]);
        assert_eq!(entry(&s, "one").origin, Origin::Preinstalled);
        assert!(entry(&s, "one").active());
        // Renaming is neither.
        std::fs::rename(dir.path().join(one), dir.path().join("x.monoplugin")).unwrap();
        let synced = s.sync();
        assert!(synced.added.is_empty() && synced.removed.is_empty());
        assert!(dir.path().join(one).exists());
    }

    #[test]
    fn unsuitable_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = shelf(dir.path());
        let before = std::fs::read_dir(dir.path()).unwrap().count();
        for bad in [
            b"nothing".to_vec(),
            wasm("../up", "1", ""),
            wasm("local", "1", ""),
            wasm("new", "1", r#","kind":"exporter""#),
        ] {
            assert!(s.install(&bad, None).is_err());
        }
        assert_eq!(state(&s).len(), 2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), before);
    }
}
