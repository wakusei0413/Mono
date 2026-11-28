//! Progressive HTTP download exposed as a blocking `Read + Seek` source, so
//! playback starts as soon as the first few KB arrive.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

use parking_lot::{Condvar, Mutex};

#[derive(Default)]
struct Inner {
    buf: Vec<u8>,
    total: Option<u64>,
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

    pub fn total(&self) -> Option<u64> {
        self.inner.lock().total
    }

    /// The download stopped before the whole body arrived.
    pub fn failed(&self) -> bool {
        let i = self.inner.lock();
        i.done
            && i.error.is_some()
            && i.total.is_none_or(|t| (i.buf.len() as u64) < t)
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
            Some(t) if t > 0 => (i.buf.len() as f32 / t as f32).min(1.0),
            _ if i.done => 1.0,
            _ => 0.0,
        }
    }
}

/// Start downloading `url` on a background thread.
pub fn spawn_download(
    url: String,
    size_hint: Option<u64>,
    headers: Vec<(String, String)>,
) -> Arc<Shared> {
    let shared = Arc::new(Shared::default());
    if let Some(t) = size_hint.filter(|&t| t > 0) {
        let mut i = shared.inner.lock();
        i.total = Some(t);
        i.buf.reserve(t as usize);
    }
    let s = shared.clone();
    std::thread::Builder::new()
        .name("mono-audio-download".into())
        .spawn(move || {
            if let Err(e) = download(&url, &headers, &s) {
                log::warn!("download failed: {e}");
                s.inner.lock().error = Some(e.to_string());
            }
            s.inner.lock().done = true;
            s.cv.notify_all();
        })
        .expect("spawn download thread");
    shared
}

fn download(url: &str, headers: &[(String, String)], s: &Shared) -> anyhow::Result<()> {
    let client = reqwest::blocking::Client::builder()
        .timeout(None)
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()?;
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let mut resp = req.send()?;
    let status = resp.status();
    if !status.is_success() {
        s.inner.lock().http_status = Some(status.as_u16());
        anyhow::bail!("HTTP {status}");
    }
    if let Some(len) = resp.content_length() {
        s.inner.lock().total = Some(len);
    }
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        if s.inner.lock().cancelled {
            return Ok(());
        }
        let n = resp.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        s.inner.lock().buf.extend_from_slice(&chunk[..n]);
        s.cv.notify_all();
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
            let have = i.buf.len() as u64;
            if self.pos < have {
                let start = self.pos as usize;
                let n = out.len().min(i.buf.len() - start);
                out[..n].copy_from_slice(&i.buf[start..start + n]);
                self.pos += n as u64;
                return Ok(n);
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
                        break i.buf.len() as u64;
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
