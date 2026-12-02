//! Progressive HTTP download exposed as a blocking `Read + Seek` source, so
//! playback starts as soon as the first few KB arrive.
//!
//! Supports bounded prefetching (`prefetch_limit`): downloads the opening bytes
//! of the upcoming track, releases the HTTP connection cleanly, and resumes via
//! HTTP `Range` as soon as the track is promoted to active playback.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

use parking_lot::{Condvar, Mutex};

use crate::cache::{AudioCache, CachedAudioMeta};

/// A read this far past the downloaded bytes restarts the download there
/// (HTTP `Range`) instead of waiting for everything in between.
const JUMP_BYTES: u64 = 1024 * 1024;

#[derive(Default)]
struct Inner {
    /// Bytes `base..base + buf.len()` of the resource.
    buf: Vec<u8>,
    /// Offset of `buf[0]`; non-zero after a jump.
    base: u64,
    /// A reader asked to continue the download from this offset.
    restart_at: Option<u64>,
    /// The download jumped at least once, so `buf` is not the whole file
    /// (and must not go to the disk cache).
    rebased: bool,
    total: Option<u64>,
    /// When `Some(n)`, pause downloading once `buf.len() >= n` until promoted.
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
    pub fn cancel(&self) {
        self.inner.lock().cancelled = true;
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
        i.done && i.error.is_some() && i.total.is_none_or(|t| i.base + (i.buf.len() as u64) < t)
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
            Some(t) if t > 0 => ((i.base + i.buf.len() as u64) as f32 / t as f32).min(1.0),
            _ if i.done => 1.0,
            _ => 0.0,
        }
    }

    /// Write the completed buffer to `file` in chunks under brief locks so we
    /// never duplicate the full audio buffer in RAM.
    fn write_to_file(&self, file: &mut File) -> io::Result<u64> {
        let mut offset = 0usize;
        let mut scratch = vec![0u8; 256 * 1024];
        loop {
            let n = {
                let i = self.inner.lock();
                if offset >= i.buf.len() {
                    0
                } else {
                    let take = scratch.len().min(i.buf.len() - offset);
                    scratch[..take].copy_from_slice(&i.buf[offset..offset + take]);
                    take
                }
            };
            if n == 0 {
                return Ok(offset as u64);
            }
            file.write_all(&scratch[..n])?;
            offset += n;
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
    let shared = Arc::new(Shared::default());
    {
        let mut i = shared.inner.lock();
        i.limit = prefetch_limit;
        if let Some(t) = size_hint.filter(|&t| t > 0) {
            i.total = Some(t);
            let reserve = match prefetch_limit {
                Some(lim) => (t.min(lim + 64 * 1024)) as usize,
                None => (t.min(32 * 1024 * 1024)) as usize,
            };
            i.buf.reserve(reserve);
        }
    }
    let s = shared.clone();
    std::thread::Builder::new()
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
            {
                let mut i = s.inner.lock();
                i.done = true;
                if finished_ok && i.total.is_none() {
                    i.total = Some(i.base + i.buf.len() as u64);
                }
            }
            s.cv.notify_all();

            if finished_ok
                && !s.inner.lock().cancelled
                && !s.inner.lock().rebased
                && let Some(target) = cache_target
                && let Err(e) = target
                    .cache
                    .store_with(&target.key, &target.meta, |f| s.write_to_file(f))
            {
                log::warn!("audio cache store failed ({}): {e}", target.key);
            }
        })
        .expect("spawn download thread");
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
    let client = reqwest::blocking::Client::builder()
        .timeout(None)
        .connect_timeout(std::time::Duration::from_secs(15))
        .referer(false)
        .build()?;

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
                i.buf.clear();
                i.rebased = true;
            }
            i.base + i.buf.len() as u64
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
                    && (i.buf.len() as u64) >= lim
                {
                    break;
                }
            }
            let n = resp.read(&mut chunk)?;
            if n == 0 {
                {
                    let mut i = s.inner.lock();
                    if i.total.is_none() {
                        i.total = Some(i.base + i.buf.len() as u64);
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
                    s.inner.lock().buf.extend_from_slice(&chunk[drop_n..n]);
                    s.cv.notify_all();
                }
            } else {
                s.inner.lock().buf.extend_from_slice(&chunk[..n]);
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
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let have = i.base + i.buf.len() as u64;
            if self.pos >= i.base && self.pos < have {
                let start = (self.pos - i.base) as usize;
                let n = out.len().min(i.buf.len() - start);
                out[..n].copy_from_slice(&i.buf[start..start + n]);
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
            self.shared.cv.wait(&mut i);
        }
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new = match pos {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                let mut i = self.shared.inner.lock();
                let total = loop {
                    if let Some(t) = i.total {
                        break t;
                    }
                    if i.done {
                        break i.base + i.buf.len() as u64;
                    }
                    self.shared.cv.wait(&mut i);
                };
                total as i64 + d
            }
        };
        if new < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = new as u64;
        Ok(self.pos)
    }
}
