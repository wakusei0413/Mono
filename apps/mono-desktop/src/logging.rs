//! Dual logging: writes to stderr (visible in dev/console) and to a rotated
//! file under `<data_dir>/logs/mono.log` (essential in release Windows builds
//! where `windows_subsystem = "windows"` hides stderr).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use log::{LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB

pub fn log_dir() -> PathBuf {
    let dir = mono_core::storage::data_dir().join("logs");
    let _ = fs::create_dir_all(&dir);
    dir
}

struct DualLogger {
    inner: env_logger::Logger,
    file: Option<Mutex<File>>,
}

impl Log for DualLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.inner.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        self.inner.log(record);
        if let Some(file_mutex) = &self.file {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut f = file_mutex.lock();
            let _ = writeln!(
                f,
                "[{secs}] {:<5} [{}] {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {
        self.inner.flush();
        if let Some(file_mutex) = &self.file {
            let _ = file_mutex.lock().flush();
        }
    }
}

pub fn init() {
    let inner = env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,naga=warn,wgpu=warn"),
    )
    .build();
    let max_level = inner.filter();

    let dir = log_dir();
    let path = dir.join("mono.log");
    if let Ok(meta) = fs::metadata(&path)
        && meta.len() >= MAX_LOG_BYTES
    {
        let backup = dir.join("mono.log.1");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&path, &backup);
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()
        .map(Mutex::new);

    let logger = DualLogger { inner, file };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(max_level.max(LevelFilter::Info));
    }
}
