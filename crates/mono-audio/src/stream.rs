//! Progressive HTTP download exposed as a blocking `Read + Seek` source, so
//! playback starts as soon as the first few KB arrive.
//!
//! Downloaded bytes are spooled to a temporary file on disk (served from the OS
//! page cache during playback and deleted on drop) instead of holding entire
//! 10–100 MiB audio tracks in private heap RAM.
//!
//! Supports bounded prefetching (`prefetch_limit`): downloads the opening bytes
//! of the upcoming track, releases the HTTP connection cleanly, and resumes via
//! HTTP `Range` as soon as the track is promoted to active playback.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

use crate::cache::{AudioCache, CachedAudioMeta};

/// A read this far past the downloaded bytes restarts the download there
/// (HTTP `Range`) instead of waiting for everything in between.
const JUMP_BYTES: u64 = 1024 * 1024;

static SPOOL_SEQ: AtomicU64 = AtomicU64::new(1);
static HTTP_CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();

fn http_client() -> anyhow::Result<&'static reqwest::blocking::Client> {
    if let Some(client) = HTTP_CLIENT.get() {
        return Ok(client);
    }
    let built = reqwest::blocking::Client::builder()
        // reqwest 0.12 blocking::ClientBuilder lacks `read_timeout`; use a generous
        // overall request timeout so half-open TCP sockets cannot leak threads forever
        // while still allowing large lossless tracks on slower connections to finish.
        .timeout(Duration::from_secs(180))
        .connect_timeout(Duration::from_secs(15))
        .pool_max_idle_per_host(2)
        .pool_idle_timeout(Duration::from_secs(30))
        .referer(false)
        .build()?;
    Ok(HTTP_CLIENT.get_or_init(|| built))
}

struct SpoolFile {
    file: Option<File>,
    path: PathBuf,
    len: u64,
    cursor: u64,
}

impl SpoolFile {
    fn create(dir: &Path) -> io::Result<Self> {
        let _ = std::fs::create_dir_all(dir);
        let pid = std::process::id();
        for _ in 0..8 {
            let seq = SPOOL_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".stream-{pid}-{seq}.tmp"));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        file: Some(file),
                        path,
                        len: 0,
                        cursor: 0,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique stream spool file",
        ))
    }

    fn append(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let Some(f) = self.file.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "spool closed"));
        };
        if self.cursor != self.len {
            f.seek(SeekFrom::Start(self.len))?;
            self.cursor = self.len;
        }
        f.write_all(data)?;
        self.len += data.len() as u64;
        self.cursor = self.len;
        Ok(())
    }

    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> io::Result<usize> {
        if offset >= self.len || out.is_empty() {
            return Ok(0);
        }
        let Some(f) = self.file.as_mut() else {
            return Ok(0);
        };
        if self.cursor != offset {
            f.seek(SeekFrom::Start(offset))?;
            self.cursor = offset;
        }
        let avail = (self.len - offset).min(out.len() as u64) as usize;
        let n = f.read(&mut out[..avail])?;
        self.cursor += n as u64;
        Ok(n)
    }

    fn clear(&mut self) {
        self.len = 0;
        self.cursor = 0;
        if let Some(f) = self.file.as_mut() {
            let _ = f.set_len(0);
            let _ = f.seek(SeekFrom::Start(0));
        }
    }
}

impl Drop for SpoolFile {
    fn drop(&mut self) {
        // Close handle before unlinking so Windows deletes the temp file immediately.
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

enum StreamStore {
    File(SpoolFile),
    Memory(Vec<u8>),
}

impl Default for StreamStore {
    fn default() -> Self {
        Self::Memory(Vec::new())
    }
}

impl StreamStore {
    fn new(spool_dir: Option<&Path>) -> Self {
        let primary = spool_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);
        match SpoolFile::create(&primary) {
            Ok(spool) => Self::File(spool),
            Err(e) => {
                if spool_dir.is_some()
                    && let Ok(spool) = SpoolFile::create(&std::env::temp_dir())
                {
                    return Self::File(spool);
                }
                log::warn!("stream spool file unavailable ({e}), falling back to RAM buffer");
                Self::Memory(Vec::new())
            }
        }
    }

    fn len(&self) -> u64 {
        match self {
            Self::File(f) => f.len,
            Self::Memory(v) => v.len() as u64,
        }
    }

    fn append(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::File(f) => f.append(data),
            Self::Memory(v) => {
                v.extend_from_slice(data);
                Ok(())
            }
        }
    }

    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(f) => f.read_at(offset, out),
            Self::Memory(v) => {
                let start = offset as usize;
                if start >= v.len() || out.is_empty() {
                    return Ok(0);
                }
                let n = out.len().min(v.len() - start);
                out[..n].copy_from_slice(&v[start..start + n]);
                Ok(n)
            }
        }
    }

    fn clear(&mut self) {
        match self {
            Self::File(f) => f.clear(),
            Self::Memory(v) => {
                v.clear();
                v.shrink_to_fit();
            }
        }
    }

    fn release(&mut self) {
        *self = Self::Memory(Vec::new());
    }
}

#[derive(Default)]
struct Inner {
    /// Bytes `base..base + store.len()` of the resource.
    store: StreamStore,
    /// Offset of byte 0 in `store`; non-zero after a jump.
    base: u64,
    /// A reader asked to continue the download from this offset.
    restart_at: Option<u64>,
    /// The download jumped at least once, so `store` is not the whole file
    /// (and must not go to the disk cache).
    rebased: bool,
    total: Option<u64>,
    /// When `Some(n)`, pause downloading once `store.len() >= n` until promoted.
    limit: Option<u64>,
    done: bool,
    cancelled: bool,
    error: Option<String>,
    /// HTTP status of a rejected request (e.g. 403 for an expired URL).
    http_status: Option<u16>,
}

#[derive(Default)]
pub struct Shared {
    inner: Mutex<Inner>,
    cv: Condvar,
}

impl Shared {
    fn wait_for_data(
        &self,
        inner: &mut parking_lot::MutexGuard<'_, Inner>,
        timeout: Duration,
    ) -> io::Result<()> {
        // Bound decoder stalls without limiting the duration of a healthy download.
        if self.cv.wait_for(inner, timeout).timed_out() && !inner.cancelled && !inner.done {
            inner.error = Some("audio stream timed out".into());
            inner.done = true;
            inner.cancelled = true;
            self.cv.notify_all();
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    pub fn cancel(&self) {
        let mut i = self.inner.lock();
        i.cancelled = true;
        i.store.release();
        self.cv.notify_all();
    }

    /// Lift any prefetch byte limit so the download continues to completion.
    pub fn promote(&self) {
        let mut i = self.inner.lock();
        if i.limit.take().is_some() {
            self.cv.notify_all();
        }
    }

    pub fn is_usable(&self) -> bool {
        let i = self.inner.lock();
        !(i.cancelled || (i.done && i.error.is_some()))
    }

    pub fn total(&self) -> Option<u64> {
        self.inner.lock().total
    }

    /// The download stopped before the whole body arrived.
    pub fn failed(&self) -> bool {
        let i = self.inner.lock();
        i.done && i.error.is_some() && i.total.is_none_or(|t| i.base + i.store.len() < t)
    }

    /// The server rejected the URL as expired / no longer authorised.
    pub fn url_expired(&self) -> bool {
        matches!(self.inner.lock().http_status, Some(401 | 403 | 410))
    }

    pub fn error(&self) -> Option<String> {
        self.inner.lock().error.clone()
    }

    /// Fraction downloaded, 0..=1.
    pub fn progress(&self) -> f32 {
        let i = self.inner.lock();
        match i.total {
            Some(t) if t > 0 => ((i.base + i.store.len()) as f32 / t as f32).min(1.0),
            _ if i.done => 1.0,
            _ => 0.0,
        }
    }

    /// Write the completed buffer to `file` in chunks under brief locks so we
    /// never duplicate the full audio buffer in RAM.
    ///
    /// Returns an error if the stream is cancelled or rebased mid-write or if
    /// the written byte count does not match the known total length, preventing
    /// truncated files from ever being committed to the disk cache.
    fn write_to_file(&self, file: &mut File) -> io::Result<u64> {
        let mut offset = 0u64;
        let mut scratch = vec![0u8; 256 * 1024];
        loop {
            let (n, expected_total) = {
                let mut i = self.inner.lock();
                if i.cancelled || i.rebased {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "stream cancelled during cache write",
                    ));
                }
                let expected = i.total;
                if offset >= i.store.len() {
                    (0, expected)
                } else {
                    (i.store.read_at(offset, &mut scratch)?, expected)
                }
            };
            if n == 0 {
                if let Some(total) = expected_total
                    && total > 0
                    && offset != total
                {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("incomplete stream cache write ({offset} of {total} bytes)"),
                    ));
                }
                return Ok(offset);
            }
            file.write_all(&scratch[..n])?;
            offset += n as u64;
        }
    }
}

pub struct CacheTarget {
    pub cache: Arc<AudioCache>,
    pub key: String,
    pub meta: CachedAudioMeta,
}

/// Start downloading `url` on a background thread.
///
/// When `prefetch_limit` is `Some(n)`, the thread downloads at least `n` bytes
/// (or until EOF), closes the connection, and waits until `Shared::promote()`
/// or `Shared::cancel()` is called.
pub fn spawn_download(
    url: String,
    size_hint: Option<u64>,
    headers: Vec<(String, String)>,
    prefetch_limit: Option<u64>,
    cache_target: Option<CacheTarget>,
) -> Arc<Shared> {
    let spool_dir = cache_target.as_ref().map(|t| t.cache.dir());
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            store: StreamStore::new(spool_dir),
            limit: prefetch_limit,
            total: size_hint.filter(|&t| t > 0),
            ..Default::default()
        }),
        cv: Condvar::new(),
    });
    let s = shared.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("mono-audio-download".into())
        .spawn(move || {
            let finished_ok = match download(&url, &headers, &s) {
                Ok(completed) => completed,
                Err(e) => {
                    log::warn!("download failed: {e}");
                    s.inner.lock().error = Some(e.to_string());
                    false
                }
            };
            let should_cache = {
                let mut i = s.inner.lock();
                i.done = true;
                if finished_ok && i.total.is_none() {
                    i.total = Some(i.base + i.store.len());
                }
                finished_ok && !i.cancelled && !i.rebased
            };
            s.cv.notify_all();

            if should_cache
                && let Some(target) = cache_target
                && let Err(e) = target
                    .cache
                    .store_with(&target.key, &target.meta, |f| s.write_to_file(f))
            {
                log::warn!("audio cache store failed ({}): {e}", target.key);
            }
        })
    {
        log::error!("failed to spawn download thread: {e}");
        let mut i = shared.inner.lock();
        i.done = true;
        i.error = Some(format!("failed to spawn download thread: {e}"));
        shared.cv.notify_all();
    }
    shared
}

/// After a jump the tail of the file is there but not its start: keep the
/// thread around so a reader can ask for an earlier offset. Returns whether
/// a jump was requested (false: the download is complete or cancelled).
fn wait_for_jump(s: &Shared) -> bool {
    let mut i = s.inner.lock();
    if !i.rebased || i.base == 0 {
        return i.restart_at.is_some();
    }
    while !i.cancelled && i.restart_at.is_none() {
        s.cv.wait(&mut i);
    }
    i.restart_at.is_some()
}

/// Returns `Ok(true)` if the entire stream completed cleanly, `Ok(false)` if cancelled.
fn download(url: &str, headers: &[(String, String)], s: &Shared) -> anyhow::Result<bool> {
    let client = http_client()?;
    let mut chunk = vec![0u8; 64 * 1024];

    loop {
        let have = {
            let mut i = s.inner.lock();
            if i.cancelled {
                return Ok(false);
            }
            if let Some(at) = i.restart_at.take() {
                log::debug!("download: jumping to byte {at}");
                i.base = at;
                i.store.clear();
                i.rebased = true;
            }
            i.base + i.store.len()
        };

        let mut req = client.get(url);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }

        let mut resp = req.send()?;
        let status = resp.status();
        if have > 0 && status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            // Already downloaded the full body.
            if wait_for_jump(s) {
                continue;
            }
            return Ok(!s.inner.lock().cancelled);
        }
        if !status.is_success() {
            s.inner.lock().http_status = Some(status.as_u16());
            anyhow::bail!("HTTP {status}");
        }

        let mut skip = 0u64;
        if have == 0 {
            if let Some(len) = resp.content_length() {
                s.inner.lock().total = Some(len);
            }
        } else if status == reqwest::StatusCode::OK {
            // Server ignored `Range` and restarted from byte 0; skip what we already have.
            skip = have;
            if let Some(len) = resp.content_length() {
                s.inner.lock().total = Some(len);
            }
        } else if let Some(len) = resp.content_length() {
            let mut i = s.inner.lock();
            if i.total.is_none() {
                i.total = Some(have + len);
            }
        }

        let mut jumped = false;
        loop {
            {
                let i = s.inner.lock();
                if i.cancelled {
                    return Ok(false);
                }
                if i.restart_at.is_some() {
                    jumped = true;
                    break;
                }
                if let Some(lim) = i.limit
                    && i.store.len() >= lim
                {
                    break;
                }
            }
            let n = resp.read(&mut chunk)?;
            if n == 0 {
                {
                    let mut i = s.inner.lock();
                    if i.total.is_none() {
                        i.total = Some(i.base + i.store.len());
                    }
                }
                s.cv.notify_all();
                if wait_for_jump(s) {
                    jumped = true;
                    break;
                }
                return Ok(!s.inner.lock().cancelled);
            }
            if skip > 0 {
                let drop_n = (skip as usize).min(n);
                skip -= drop_n as u64;
                if drop_n < n {
                    let mut i = s.inner.lock();
                    if i.cancelled {
                        return Ok(false);
                    }
                    i.store.append(&chunk[drop_n..n])?;
                    drop(i);
                    s.cv.notify_all();
                }
            } else {
                let mut i = s.inner.lock();
                if i.cancelled {
                    return Ok(false);
                }
                i.store.append(&chunk[..n])?;
                drop(i);
                s.cv.notify_all();
            }
        }

        // Release HTTP connection while waiting for promotion or cancellation.
        drop(resp);
        if jumped {
            continue;
        }

        let mut i = s.inner.lock();
        while !i.cancelled && i.limit.is_some() {
            s.cv.wait(&mut i);
        }
        if i.cancelled {
            return Ok(false);
        }
        // Promoted: loop around and resume with `Range: bytes=<have>-`.
    }
}

const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub struct StreamReader {
    shared: Arc<Shared>,
    pos: u64,
}

impl StreamReader {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self { shared, pos: 0 }
    }
}

impl Read for StreamReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut i = self.shared.inner.lock();
        loop {
            if i.cancelled {
                // Interrupted makes read_exact and Symphonia retry forever.
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            let have = i.base + i.store.len();
            if self.pos >= i.base && self.pos < have {
                let start = self.pos - i.base;
                let n = i.store.read_at(start, out)?;
                self.pos += n as u64;
                return Ok(n);
            }
            if i.total.is_some_and(|t| self.pos >= t) {
                return Ok(0);
            }
            let far = self.pos < i.base || self.pos > have + JUMP_BYTES;
            if far && !i.done && i.restart_at != Some(self.pos) {
                i.restart_at = Some(self.pos);
                self.shared.cv.notify_all();
            }
            if i.done {
                if let Some(e) = &i.error
                    && i.total.is_none_or(|t| have < t)
                {
                    return Err(io::Error::other(e.clone()));
                }
                return Ok(0);
            }
            self.shared.wait_for_data(&mut i, STREAM_IDLE_TIMEOUT)?;
        }
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new: i128 = match pos {
            SeekFrom::Start(p) => i128::from(p),
            SeekFrom::Current(d) => i128::from(self.pos) + i128::from(d),
            SeekFrom::End(d) => {
                let mut i = self.shared.inner.lock();
                let total = loop {
                    if i.cancelled {
                        return Err(io::ErrorKind::ConnectionAborted.into());
                    }
                    if let Some(t) = i.total {
                        break t;
                    }
                    if i.done {
                        break i.base + i.store.len();
                    }
                    self.shared.wait_for_data(&mut i, STREAM_IDLE_TIMEOUT)?;
                };
                i128::from(total) + i128::from(d)
            }
        };
        if new < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        let target = u64::try_from(new)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek offset overflow"))?;
        self.pos = target;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_stream_unblocks_exact_read_and_end_seek() {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = std::sync::mpsc::channel();
        for seek in [false, true] {
            let mut reader = StreamReader::new(shared.clone());
            let tx = tx.clone();
            std::thread::spawn(move || {
                let result = if seek {
                    reader.seek(SeekFrom::End(0)).map(|_| ())
                } else {
                    reader.read_exact(&mut [0; 4])
                };
                tx.send(result).unwrap();
            });
        }
        shared.cancel();
        for _ in 0..2 {
            let result = rx
                .recv_timeout(Duration::from_secs(2))
                .expect("reader stuck");
            assert!(result.is_err());
        }
    }

    #[test]
    fn stalled_stream_is_failed_and_cannot_be_reused() {
        let shared = Shared::default();
        let err = shared
            .wait_for_data(&mut shared.inner.lock(), Duration::from_millis(1))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(shared.failed());
        assert!(!shared.is_usable());
    }

    #[test]
    fn spool_file_read_seek_clear_and_cleanup() {
        let dir = std::env::temp_dir().join(format!("mono-spool-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut spool = SpoolFile::create(&dir).expect("create spool");
        let path = spool.path.clone();
        assert!(path.exists());

        spool.append(b"hello ").unwrap();
        spool.append(b"world!").unwrap();
        assert_eq!(spool.len, 12);

        let mut buf = [0u8; 5];
        assert_eq!(spool.read_at(6, &mut buf).unwrap(), 5);
        assert_eq!(&buf, b"world");

        // Append again after reading at an earlier offset.
        spool.append(b"123").unwrap();
        assert_eq!(spool.len, 15);
        let mut tail = [0u8; 4];
        assert_eq!(spool.read_at(11, &mut tail).unwrap(), 4);
        assert_eq!(&tail, b"!123");

        // Clear resets length and allows fresh writes.
        spool.clear();
        assert_eq!(spool.len, 0);
        spool.append(b"abc").unwrap();
        let mut small = [0u8; 3];
        assert_eq!(spool.read_at(0, &mut small).unwrap(), 3);
        assert_eq!(&small, b"abc");

        drop(spool);
        assert!(!path.exists(), "spool temp file must be removed on drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_cancel_releases_spool_immediately() {
        let dir =
            std::env::temp_dir().join(format!("mono-spool-cancel-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spool = SpoolFile::create(&dir).expect("create spool");
        let path = spool.path.clone();
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                store: StreamStore::File(spool),
                ..Default::default()
            }),
            cv: Condvar::new(),
        });
        shared.inner.lock().store.append(&[7u8; 1024]).unwrap();
        assert!(path.exists());
        shared.cancel();
        assert!(!path.exists(), "cancel should remove spool file promptly");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_to_file_rejects_cancelled_and_incomplete_streams() {
        let dir = std::env::temp_dir().join(format!("mono-cache-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out_path = dir.join("out.bin");
        let mut out_file = File::create(&out_path).unwrap();

        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                store: StreamStore::Memory(vec![1u8; 64]),
                total: Some(128),
                ..Default::default()
            }),
            cv: Condvar::new(),
        });
        // Incomplete stream must fail instead of committing truncated bytes.
        assert!(shared.write_to_file(&mut out_file).is_err());

        // Cancelled stream must also fail.
        shared.cancel();
        assert!(shared.write_to_file(&mut out_file).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stream_reader_seek_rejects_overflow_without_panicking() {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                total: Some(100),
                done: true,
                ..Default::default()
            }),
            cv: Condvar::new(),
        });
        let mut reader = StreamReader::new(shared);
        assert!(reader.seek(SeekFrom::Start(u64::MAX)).is_ok());
        assert!(reader.seek(SeekFrom::Current(1)).is_err());
        assert!(reader.seek(SeekFrom::End(i64::MIN)).is_err());
    }
}
