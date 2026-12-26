use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use mono_core::StreamDecrypt;
use rodio::{Decoder, Source};
use rust_i18n::t;

use crate::cache::AudioCache;
use crate::contain::{Contained, contain};
use crate::engine::Command;
use crate::seamless::TrackAudioMeta;
use crate::stream::{CacheTarget, Shared, StreamReader};
use crate::{LoadRequest, decrypt, ffmpeg, fmp4, stream};

pub(crate) type BoxedSource = Box<dyn Source<Item = f32> + Send>;

pub(crate) enum AudioReader {
    Http(StreamReader),
    File(BufReader<File>),
    Decrypt(Box<decrypt::DecryptSubfile<AudioReader>>),
}

impl Read for AudioReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            AudioReader::Http(r) => r.read(buf),
            AudioReader::File(r) => r.read(buf),
            AudioReader::Decrypt(r) => r.read(buf),
        }
    }
}

impl Seek for AudioReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            AudioReader::Http(r) => r.seek(pos),
            AudioReader::File(r) => r.seek(pos),
            AudioReader::Decrypt(r) => r.seek(pos),
        }
    }
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn local_file_path(url: &str) -> Option<PathBuf> {
    if let Some(rest) = url.strip_prefix("file:///") {
        let decoded = percent_decode_utf8(rest);
        #[cfg(target_os = "windows")]
        return Some(PathBuf::from(decoded.replace('/', "\\")));
        #[cfg(not(target_os = "windows"))]
        return Some(PathBuf::from(format!("/{decoded}")));
    }
    if let Some(rest) = url.strip_prefix("file://") {
        let decoded = percent_decode_utf8(rest);
        return Some(PathBuf::from(decoded));
    }
    // Reject any other explicit URL scheme (http://, https://, data:, etc.).
    if url.contains("://") {
        return None;
    }
    Some(PathBuf::from(url))
}

/// A decoder for `reader`, whose panics stay inside it (see [`crate::contain`]).
pub(crate) fn open_source(
    reader: AudioReader,
    byte_len: Option<u64>,
    format: Option<&str>,
    decrypt: Option<StreamDecrypt>,
    body_offset: u64,
) -> Result<BoxedSource, String> {
    contain(|| open_decoder(reader, byte_len, format, decrypt, body_offset))
        .unwrap_or_else(|panic| Err(format!("decoder panicked: {panic}")))
}

fn open_decoder(
    mut reader: AudioReader,
    mut byte_len: Option<u64>,
    format: Option<&str>,
    decrypt: Option<StreamDecrypt>,
    body_offset: u64,
) -> Result<BoxedSource, String> {
    if decrypt.is_some() || body_offset > 0 {
        let wrapped = decrypt::DecryptSubfile::new(reader, decrypt, body_offset)
            .map_err(|e| e.to_string())?;
        reader = AudioReader::Decrypt(Box::new(wrapped));
        byte_len = byte_len.map(|l| l.saturating_sub(body_offset));
    }
    if fmp4::is_fmp4(&mut reader) {
        return fmp4::Fmp4Source::new(reader)
            .map(|s| Box::new(Contained::new(s)) as BoxedSource)
            .map_err(|e| e.to_string());
    }
    let mut b = Decoder::builder().with_data(reader).with_gapless(true);
    if let Some(len) = byte_len.filter(|&l| l > 0) {
        b = b.with_byte_len(len);
    } else {
        b = b.with_seekable(true);
    }
    if let Some(f) = format {
        b = b.with_hint(f);
    }
    b.build()
        .map(|d| Box::new(Contained::new(d)) as BoxedSource)
        .map_err(|e| e.to_string())
}

fn build_meta(req: &LoadRequest, generation: u64, source: &BoxedSource) -> TrackAudioMeta {
    let dur = if !req.duration.is_zero() {
        req.duration
    } else if let Some(d) = source.total_duration() {
        req.range_end
            .map(|end| end.saturating_sub(req.range_start))
            .unwrap_or_else(|| d.saturating_sub(req.range_start))
    } else {
        Duration::ZERO
    };
    TrackAudioMeta {
        generation,
        format: req.format.as_ref().map(|f| f.to_ascii_uppercase()),
        sample_rate: source.sample_rate().max(1),
        channels: source.channels().max(1),
        bit_depth: req.bit_depth,
        bitrate_kbps: req.bitrate_kbps,
        duration: dur,
        range_start: req.range_start,
        range_end: req.range_end,
        gain: req.gain,
        replay_gain_db: req.replay_gain_db,
    }
}

fn spawn_file_probe(
    path: PathBuf,
    req: LoadRequest,
    generation: u64,
    for_next: bool,
    tx: Sender<Command>,
) {
    let tx_err = tx.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("mono-audio-probe".into())
        .spawn(move || {
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    if !for_next {
                        let _ = tx.send(Command::Failed {
                            generation,
                            error: t!("playback.open_local_failed", error = e).into_owned(),
                            expired: false,
                        });
                    }
                    return;
                }
            };
            let file_len = file.metadata().ok().map(|m| m.len());
            let reader = AudioReader::File(BufReader::new(file));
            let native = || {
                open_source(
                    reader,
                    file_len,
                    req.format.as_deref(),
                    req.decrypt,
                    req.body_offset,
                )
            };
            let extended = || {
                let dir = mono_core::ffmpeg::tools_dir()
                    .ok_or_else(|| t!("playback.ffmpeg_missing").into_owned())?;
                ffmpeg::FfmpegSource::open(dir, &path)
                    .map(|source| Box::new(source) as BoxedSource)
                    .map_err(|error| format!("FFmpeg: {error}"))
            };
            let source = if req.decrypt.is_some() || req.body_offset > 0 {
                native()
            } else if mono_core::ffmpeg::handles(&path) {
                extended()
            } else {
                native().or_else(|error| extended().map_err(|_| error))
            };
            match source {
                Ok(mut source) => {
                    let meta = build_meta(&req, generation, &source);
                    let cmd = if for_next {
                        // Seek while preloading, never in the device callback.
                        if !meta.range_start.is_zero()
                            && let Err(err) = source.try_seek(meta.range_start)
                        {
                            log::warn!("Cannot preload segment: {err}");
                            return;
                        }
                        Command::NextReady {
                            generation,
                            source,
                            meta,
                        }
                    } else {
                        Command::Ready {
                            generation,
                            source,
                            meta,
                        }
                    };
                    let _ = tx.send(cmd);
                }
                Err(e) => {
                    if !for_next {
                        let _ = tx.send(Command::Failed {
                            generation,
                            error: t!("playback.decode_failed", error = e).into_owned(),
                            expired: false,
                        });
                    }
                }
            }
        })
    {
        log::error!("failed to spawn file probe thread: {e}");
        if !for_next {
            let _ = tx_err.send(Command::Failed {
                generation,
                error: t!("playback.decode_failed", error = e).into_owned(),
                expired: false,
            });
        }
    }
}

fn spawn_http_probe(
    shared: Arc<Shared>,
    req: LoadRequest,
    generation: u64,
    for_next: bool,
    tx: Sender<Command>,
) {
    let tx_err = tx.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("mono-audio-probe".into())
        .spawn(move || {
            let mut reader = StreamReader::new(shared.clone());
            let byte_len = req.size.filter(|&l| l > 0).or_else(|| {
                // The first byte comes after the headers, which tell the length:
                // without it decoders cannot seek, and some panic when they try.
                let _ = reader.read(&mut [0]);
                let _ = reader.seek(SeekFrom::Start(0));
                shared.total()
            });
            let reader = AudioReader::Http(reader);
            match open_source(
                reader,
                byte_len,
                req.format.as_deref(),
                req.decrypt,
                req.body_offset,
            ) {
                Ok(mut source) => {
                    let meta = build_meta(&req, generation, &source);
                    let cmd = if for_next {
                        // Seek while preloading, never in the device callback.
                        if !meta.range_start.is_zero()
                            && let Err(err) = source.try_seek(meta.range_start)
                        {
                            log::warn!("Cannot preload segment: {err}");
                            return;
                        }
                        Command::NextReady {
                            generation,
                            source,
                            meta,
                        }
                    } else {
                        Command::Ready {
                            generation,
                            source,
                            meta,
                        }
                    };
                    let _ = tx.send(cmd);
                }
                Err(e) => {
                    if !for_next {
                        let _ = tx.send(Command::Failed {
                            generation,
                            error: match shared.error() {
                                Some(http) if shared.failed() => {
                                    t!("playback.download_failed", error = http).into_owned()
                                }
                                _ => t!("playback.decode_failed", error = e).into_owned(),
                            },
                            expired: shared.url_expired(),
                        });
                    }
                }
            }
        })
    {
        log::error!("failed to spawn HTTP probe thread: {e}");
        if !for_next {
            let _ = tx_err.send(Command::Failed {
                generation,
                error: t!("playback.decode_failed", error = e).into_owned(),
                expired: false,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_probe(
    req: &LoadRequest,
    generation: u64,
    for_next: bool,
    cache: &Arc<AudioCache>,
    stream_slot: &mut Option<Arc<Shared>>,
    prefetched: &mut Option<(String, Arc<Shared>)>,
    reuse_slot: bool,
    tx: Sender<Command>,
) {
    if let Some(path) = local_file_path(&req.url) {
        spawn_file_probe(path, req.clone(), generation, for_next, tx);
    } else if let Some(key) = req.cache_key.as_deref()
        && let Some(hit) = cache.lookup(key)
    {
        log::debug!("audio cache hit: {key}");
        let mut req = req.clone();
        if req.format.is_none() {
            req.format = Some(hit.meta.format);
        }
        if req.decrypt.is_none() {
            req.decrypt = hit.meta.decrypt;
        }
        if req.body_offset == 0 {
            req.body_offset = hit.meta.body_offset;
        }
        spawn_file_probe(hit.path, req, generation, for_next, tx);
    } else {
        let shared = if reuse_slot && let Some(cur) = stream_slot.as_ref().filter(|s| s.is_usable())
        {
            cur.clone()
        } else {
            // Reuse an in-flight prefetch when it matches this track.
            let promoted = req.cache_key.as_deref().and_then(|key| {
                if prefetched
                    .as_ref()
                    .is_some_and(|(k, s)| k == key && s.is_usable())
                {
                    let (_, s) = prefetched.take()?;
                    s.promote();
                    log::debug!("promoted prefetched stream: {key}");
                    Some(s)
                } else {
                    None
                }
            });
            let shared = promoted.unwrap_or_else(|| {
                let target =
                    req.cache_key
                        .clone()
                        .zip(req.cache_meta.clone())
                        .map(|(key, meta)| CacheTarget {
                            cache: cache.clone(),
                            key,
                            meta,
                        });
                stream::spawn_download(req.url.clone(), req.size, req.headers.clone(), None, target)
            });
            *stream_slot = Some(shared.clone());
            shared
        };
        spawn_http_probe(shared, req.clone(), generation, for_next, tx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One AAC frame (44.1 kHz, mono) with its ADTS header.
    fn adts(frame: &[u8]) -> Vec<u8> {
        let len = frame.len() + 7;
        let mut out = vec![0xff, 0xf1, 0x50, 0x40 | (len >> 11) as u8, (len >> 3) as u8];
        out.extend([(len << 5) as u8 | 0x1f, 0xfc]);
        out.extend(frame);
        out
    }

    #[test]
    fn a_damaged_aac_frame_does_not_panic() {
        let silence = adts(&[0, 0, 0, 7]);
        // One band, whose sections are all zeros and thus never fill it.
        let mut damaged = vec![0u8; 200];
        damaged[3] = 0x80;
        let damaged = adts(&damaged);
        let mut file = silence.repeat(200);
        file.extend(damaged.repeat(5));
        file.extend(silence.repeat(200));
        let path = std::env::temp_dir().join(format!("mono-damaged-{}.aac", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        let open = || {
            let reader = AudioReader::File(BufReader::new(File::open(&path).unwrap()));
            open_source(reader, Some(file.len() as u64), Some("aac"), None, 0).unwrap()
        };
        // Everything but the five frames is heard.
        assert_eq!(open().count(), 400 * 1024);
        // To the damage, again and again.
        let mut source = open();
        for frame in (198..207).cycle().take(50) {
            let at = Duration::from_secs_f64(f64::from(frame) * 1024.0 / 44_100.0);
            source.try_seek(at).unwrap();
            assert_eq!(source.by_ref().take(20_000).count(), 20_000);
        }
        drop(source);
        let _ = std::fs::remove_file(&path);
    }
}
