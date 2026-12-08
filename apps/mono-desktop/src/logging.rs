//! Dual logging: writes to stderr (visible in dev/console) and to a rotated
//! file under `<data_dir>/logs/mono.log` (essential in release Windows builds
//! where `windows_subsystem = "windows"` hides stderr), plus a global panic
//! hook so unexpected crashes always leave a backtrace in `mono.log`.

use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB

pub fn log_dir() -> PathBuf {
    let dir = mono_core::storage::data_dir().join("logs");
    let _ = fs::create_dir_all(&dir);
    dir
}

struct RotatingLogFile {
    path: PathBuf,
    file: Option<File>,
    bytes: u64,
    max_bytes: u64,
}

impl RotatingLogFile {
    fn open(path: PathBuf, max_bytes: u64) -> Option<Self> {
        rotate_if_oversized(&path, max_bytes);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Some(Self {
            path,
            file: Some(file),
            bytes,
            max_bytes,
        })
    }

    fn write_bytes(&mut self, data: &[u8]) {
        if self.bytes.saturating_add(data.len() as u64) >= self.max_bytes && self.bytes > 0 {
            if let Some(ref mut f) = self.file {
                let _ = f.flush();
            }
            let backup = backup_path(&self.path);
            let _ = fs::remove_file(&backup);
            // Close the active handle before renaming so Windows does not reject
            // `fs::rename` with ERROR_SHARING_VIOLATION.
            drop(self.file.take());
            let _ = fs::rename(&self.path, &backup);
            self.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .ok();
            self.bytes = self
                .file
                .as_ref()
                .and_then(|f| f.metadata().ok())
                .map(|m| m.len())
                .unwrap_or(0);
        }
        if let Some(ref mut f) = self.file
            && f.write_all(data).is_ok()
        {
            self.bytes = self.bytes.saturating_add(data.len() as u64);
        }
    }

    fn flush(&mut self) {
        if let Some(ref mut f) = self.file {
            let _ = f.flush();
        }
    }
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    PathBuf::from(name)
}

fn rotate_if_oversized(path: &Path, max_bytes: u64) {
    if let Ok(meta) = fs::metadata(path)
        && meta.len() >= max_bytes
    {
        let backup = backup_path(path);
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(path, &backup);
    }
}

/// Format Unix epoch seconds as an ISO-8601 UTC timestamp (`YYYY-MM-DD HH:MM:SSZ`)
/// using Howard Hinnant's civil-from-days algorithm (zero external crates).
fn format_timestamp_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let sod = unix_secs % 86_400;
    let hour = sod / 3_600;
    let min = (sod % 3_600) / 60;
    let sec = sod % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}Z")
}

fn now_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_timestamp_utc(secs)
}

static SHARED_LOG_FILE: OnceLock<Arc<Mutex<RotatingLogFile>>> = OnceLock::new();
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

struct DualLogger {
    inner: env_logger::Logger,
    file: Option<Arc<Mutex<RotatingLogFile>>>,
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
            let line = format!(
                "[{}] {:<5} [{}] {}\n",
                now_timestamp(),
                record.level(),
                record.target(),
                record.args()
            );
            file_mutex.lock().write_bytes(line.as_bytes());
        }
    }

    fn flush(&self) {
        self.inner.flush();
        if let Some(file_mutex) = &self.file {
            file_mutex.lock().flush();
        }
    }
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>");
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let bt = Backtrace::force_capture();
        let entry = format!(
            "\n[{}] PANIC [thread={thread_name}] at {location}: {payload}\nBacktrace:\n{bt}\n",
            now_timestamp()
        );

        // Use `try_lock` so a panic inside a logging call can never deadlock.
        let mut wrote = false;
        if let Some(file_mutex) = SHARED_LOG_FILE.get()
            && let Some(mut f) = file_mutex.try_lock()
        {
            f.write_bytes(entry.as_bytes());
            f.flush();
            wrote = true;
        }
        if !wrote
            && let Some(path) = LOG_PATH.get()
            && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path)
        {
            let _ = f.write_all(entry.as_bytes());
            let _ = f.flush();
        }

        prev(info);
    }));
}

pub fn init() {
    let inner = env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,naga=warn,wgpu=warn"),
    )
    .build();
    let max_level = inner.filter();

    let dir = log_dir();
    let path = dir.join("mono.log");
    let _ = LOG_PATH.set(path.clone());

    let file = RotatingLogFile::open(path, MAX_LOG_BYTES).map(|f| Arc::new(Mutex::new(f)));
    if let Some(ref f) = file {
        let _ = SHARED_LOG_FILE.set(f.clone());
    }

    let logger = DualLogger { inner, file };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(max_level.max(LevelFilter::Info));
    }

    install_panic_hook();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_timestamp_utc_handles_known_dates() {
        assert_eq!(format_timestamp_utc(0), "1970-01-01 00:00:00Z");
        // 2024-02-29 23:59:59Z (leap day)
        assert_eq!(format_timestamp_utc(1_709_251_199), "2024-02-29 23:59:59Z");
        // 2026-12-06 17:30:05Z
        assert_eq!(format_timestamp_utc(1_796_578_205), "2026-12-06 17:30:05Z");
    }

    #[test]
    fn runtime_log_rotation_moves_oversized_file_to_backup() {
        let dir = std::env::temp_dir().join(format!(
            "mono-log-rotate-test-{}-{}",
            std::process::id(),
            mono_core::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mono.log");
        let backup = backup_path(&path);

        let mut rf = RotatingLogFile::open(path.clone(), 64).unwrap();
        rf.write_bytes(&[b'a'; 40]);
        assert!(!backup.exists());
        rf.write_bytes(&[b'b'; 40]);
        rf.flush();
        drop(rf);

        assert!(backup.is_file());
        assert_eq!(fs::read(&backup).unwrap().len(), 40);
        assert_eq!(fs::read(&path).unwrap().len(), 40);

        let _ = fs::remove_dir_all(&dir);
    }
}
