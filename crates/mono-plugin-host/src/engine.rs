//! Compiling plugins, and the clock that stops one that runs too long.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use mono_plugin::wire::{API_VERSION, MANIFEST_SECTION, Manifest};
use parking_lot::{Condvar, Mutex};
use sha2::{Digest as _, Sha256};
use wasmtime::{Config, Engine, Module};

/// How often running plugins are checked for their time limit.
pub(crate) const TICK: Duration = Duration::from_millis(100);

/// How a plugin's code is run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Compiled to machine code.
    Native,
    /// Compiled to portable bytecode and interpreted, for systems that don't
    /// allow apps to create machine code (iOS).
    Interpreted,
}

impl Mode {
    pub const DEFAULT: Self = if cfg!(target_os = "ios") {
        Self::Interpreted
    } else {
        Self::Native
    };
}

/// A compiled plugin. Cheap to clone; every provider gets its own instance.
#[derive(Clone)]
pub struct Plugin {
    pub(crate) module: Module,
    pub(crate) manifest: Arc<Manifest>,
    pub(crate) watch: Arc<Watch>,
}

impl Plugin {
    /// Compile a plugin, or take the result of the last time from `cache`.
    pub fn load(wasm: &[u8], mode: Mode, cache: Option<&Path>) -> Result<Self> {
        let manifest = manifest(wasm)?;
        ensure!(
            manifest.api == API_VERSION,
            "plugin {} needs plugin interface {}, this Mono has {API_VERSION}",
            manifest.platform.id,
            manifest.api
        );
        let watch = match mode {
            Mode::Native => {
                static NATIVE: LazyLock<Result<Arc<Watch>, String>> =
                    LazyLock::new(|| Watch::start(Mode::Native).map_err(|e| format!("{e:#}")));
                &NATIVE
            }
            Mode::Interpreted => {
                static INTERPRETED: LazyLock<Result<Arc<Watch>, String>> =
                    LazyLock::new(|| Watch::start(Mode::Interpreted).map_err(|e| format!("{e:#}")));
                &INTERPRETED
            }
        };
        let watch = watch.as_ref().map_err(|e| anyhow!(e.clone()))?.clone();
        let module = compile(&watch.engine, wasm, &manifest.platform.id, mode, cache)?;
        Ok(Self {
            module,
            manifest: Arc::new(manifest),
            watch,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}

fn compile(
    engine: &Engine,
    wasm: &[u8],
    id: &str,
    mode: Mode,
    cache: Option<&Path>,
) -> Result<Module> {
    let file = cache.map(|dir| cache_file(dir, engine, wasm, id, mode));
    if let Some(file) = &file
        && file.exists()
    {
        // SAFETY: only this function writes there, and plugins have no access
        // to files. Other versions of the format are rejected.
        match unsafe { Module::deserialize_file(engine, file) } {
            Ok(module) => return Ok(module),
            Err(e) => log::warn!("compiling plugin {id} again: {e}"),
        }
    }
    let start = std::time::Instant::now();
    let module = Module::from_binary(engine, wasm)?;
    log::info!("compiled plugin {id} in {:?}", start.elapsed());
    if let Some(file) = &file
        && let Err(e) = store(file, &module, id)
    {
        log::warn!("cannot keep the compiled plugin {id}: {e:#}");
    }
    Ok(module)
}

fn cache_file(dir: &Path, engine: &Engine, wasm: &[u8], id: &str, mode: Mode) -> PathBuf {
    use std::hash::{Hash as _, Hasher as _};
    let mut settings = std::hash::DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut settings);
    let digest = Sha256::digest(wasm);
    let code: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    let kind = match mode {
        Mode::Native => 'n',
        Mode::Interpreted => 'i',
    };
    dir.join(format!(
        "{id}-{code}-{kind}{:016x}.cwasm",
        settings.finish()
    ))
}

fn store(file: &Path, module: &Module, id: &str) -> Result<()> {
    let bytes = module.serialize()?;
    let dir = file.parent().context("no folder")?;
    std::fs::create_dir_all(dir)?;
    let part = file.with_extension(format!("part{}", std::process::id()));
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, file)?;
    // Versions from before an update. One in use can't be removed on Windows;
    // it goes the next time.
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.path() != file
            && name.strip_prefix(id).is_some_and(|n| n.starts_with('-'))
            && name.ends_with(".cwasm")
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Read the manifest from its custom section, without running anything.
pub fn manifest(wasm: &[u8]) -> Result<Manifest> {
    let mut rest = wasm
        .strip_prefix(b"\0asm\x01\0\0\0")
        .context("not a WebAssembly module")?;
    while let Some((&id, tail)) = rest.split_first() {
        let (section, tail) = sized(tail)?;
        rest = tail;
        if id == 0 {
            let (name, content) = sized(section)?;
            if name == MANIFEST_SECTION.as_bytes() {
                return serde_json::from_slice(content).context("invalid plugin manifest");
            }
        }
    }
    bail!("the module has no plugin manifest")
}

/// Split off what a LEB128 length in front says.
fn sized(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
    let mut len = 0usize;
    for (i, &b) in bytes.iter().enumerate().take(5) {
        len |= ((b & 0x7f) as usize) << (7 * i);
        if b & 0x80 == 0 {
            return bytes[i + 1..]
                .split_at_checked(len)
                .context("truncated module");
        }
    }
    bail!("malformed module")
}

/// An engine and the thread that advances its clock, which sleeps while no
/// plugin is running.
pub(crate) struct Watch {
    pub engine: Engine,
    running: Mutex<usize>,
    wake: Condvar,
}

impl Watch {
    fn start(mode: Mode) -> Result<Arc<Self>> {
        let mut config = Config::new();
        config.epoch_interruption(true);
        // Explicit checks instead of catching memory faults, so that Mono
        // doesn't share the process's fault handlers with Android's runtime.
        config.signals_based_traps(false);
        if mode == Mode::Interpreted {
            config.target(if cfg!(target_pointer_width = "64") {
                "pulley64"
            } else {
                "pulley32"
            })?;
        }
        let watch = Arc::new(Self {
            engine: Engine::new(&config)?,
            running: Mutex::new(0),
            wake: Condvar::new(),
        });
        let clock = watch.clone();
        std::thread::Builder::new()
            .name("mono-plugin-clock".into())
            .spawn(move || clock.tick())?;
        Ok(watch)
    }

    fn tick(&self) {
        loop {
            let mut running = self.running.lock();
            while *running == 0 {
                self.wake.wait(&mut running);
            }
            drop(running);
            std::thread::sleep(TICK);
            self.engine.increment_epoch();
        }
    }

    /// The clock runs while the guard lives.
    pub fn run(&self) -> Running<'_> {
        let mut running = self.running.lock();
        *running += 1;
        if *running == 1 {
            self.wake.notify_one();
        }
        Running(self)
    }
}

pub(crate) struct Running<'a>(&'a Watch);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *self.0.running.lock() -= 1;
    }
}
