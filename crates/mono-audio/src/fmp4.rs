//! Fragmented MP4 (DASH `.m4s`) audio as a rodio [`Source`].
//!
//! symphonia's MP4 reader either scans every top-level box before playing
//! (so playback waits for the whole download) or cannot seek backwards. A
//! DASH audio file starts with its segment index (`sidx`), which already
//! lists where every fragment starts and how long it plays, so this reader
//! starts after the first few KB and seeks straight to a fragment. Packets
//! are decoded with symphonia's AAC / FLAC decoders.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;

use rodio::Source;
use rodio::source::SeekError;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CODEC_TYPE_AAC, CODEC_TYPE_FLAC, CodecParameters, Decoder, DecoderOptions,
};
use symphonia::core::formats::Packet;

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

#[derive(Clone, Copy)]
struct BoxHeader {
    kind: [u8; 4],
    /// Offset of the box's first byte.
    start: u64,
    /// Offset of the payload.
    body: u64,
    /// Offset after the box (`u64::MAX`: runs to the end of the file).
    end: u64,
}

const MAX_HEADER_BOX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_MOOF_BOX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SAMPLE_BYTES: u32 = 32 * 1024 * 1024;
const MAX_TRUN_SAMPLES: u32 = 1_000_000;

fn read_header<R: Read + Seek>(r: &mut R, at: u64) -> io::Result<Option<BoxHeader>> {
    r.seek(SeekFrom::Start(at))?;
    let mut h = [0u8; 8];
    let mut got = 0;
    while got < 8 {
        let n = r.read(&mut h[got..])?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(bad("truncated box header"))
            };
        }
        got += n;
    }
    let size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
    let kind = [h[4], h[5], h[6], h[7]];
    let (body, end) = match size {
        0 => (
            at.checked_add(8)
                .ok_or_else(|| bad("box offset overflow"))?,
            u64::MAX,
        ),
        1 => {
            let mut l = [0u8; 8];
            r.read_exact(&mut l)?;
            let ext = u64::from_be_bytes(l);
            if ext < 16 {
                return Err(bad("invalid extended box size"));
            }
            let body = at
                .checked_add(16)
                .ok_or_else(|| bad("box offset overflow"))?;
            let end = at
                .checked_add(ext)
                .ok_or_else(|| bad("box size overflow"))?;
            (body, end)
        }
        s if s < 8 => return Err(bad("invalid box size")),
        s => (
            at.checked_add(8)
                .ok_or_else(|| bad("box offset overflow"))?,
            at.checked_add(s).ok_or_else(|| bad("box size overflow"))?,
        ),
    };
    Ok(Some(BoxHeader {
        kind,
        start: at,
        body,
        end,
    }))
}

/// Big-endian cursor over a box payload.
struct Cur<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn new(d: &'a [u8]) -> Self {
        Self { d, p: 0 }
    }
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.p.checked_add(n).ok_or_else(|| bad("short box"))?;
        let s = self.d.get(self.p..end).ok_or_else(|| bad("short box"))?;
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> io::Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> io::Result<u64> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_be_bytes(a))
    }
    fn skip(&mut self, n: usize) -> io::Result<()> {
        self.take(n).map(|_| ())
    }
    fn rest(&self) -> &'a [u8] {
        &self.d[self.p.min(self.d.len())..]
    }
}

/// Child boxes of an in-memory payload: `(kind, payload)`.
fn children(d: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p.checked_add(8).is_some_and(|e| e <= d.len()) {
        let size = u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as usize;
        let kind = [d[p + 4], d[p + 5], d[p + 6], d[p + 7]];
        let (hdr, size) = match size {
            0 => (8, d.len() - p),
            1 if p.checked_add(16).is_some_and(|e| e <= d.len()) => {
                let mut l = [0u8; 8];
                l.copy_from_slice(&d[p + 8..p + 16]);
                let Ok(ext) = usize::try_from(u64::from_be_bytes(l)) else {
                    break;
                };
                (16, ext)
            }
            s => (8, s),
        };
        let Some(box_end) = p.checked_add(size) else {
            break;
        };
        if size < hdr || box_end > d.len() {
            break;
        }
        out.push((kind, &d[p + hdr..box_end]));
        p = box_end;
    }
    out
}

fn child<'a>(d: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children(d)
        .into_iter()
        .find(|(k, _)| k == kind)
        .map(|(_, b)| b)
}

/// MPEG-4 descriptor length (1–4 bytes, 7 bits each).
fn desc_len(c: &mut Cur) -> io::Result<usize> {
    let mut len = 0usize;
    for _ in 0..4 {
        let b = c.u8()?;
        len = (len << 7) | (b & 0x7f) as usize;
        if b & 0x80 == 0 {
            break;
        }
    }
    Ok(len)
}

/// The AudioSpecificConfig inside an `esds` box.
fn esds_config(esds: &[u8]) -> io::Result<Vec<u8>> {
    let mut c = Cur::new(esds);
    c.skip(4)?; // version + flags
    while !c.rest().is_empty() {
        let tag = c.u8()?;
        let len = desc_len(&mut c)?;
        match tag {
            // ES_Descriptor: ES_ID, flags, optional fields, then children.
            0x03 => {
                c.skip(2)?;
                let flags = c.u8()?;
                if flags & 0x80 != 0 {
                    c.skip(2)?;
                }
                if flags & 0x40 != 0 {
                    let n = c.u8()? as usize;
                    c.skip(n)?;
                }
                if flags & 0x20 != 0 {
                    c.skip(2)?;
                }
            }
            // DecoderConfigDescriptor: fixed 13 bytes, then children.
            0x04 => c.skip(13)?,
            // DecoderSpecificInfo: the AudioSpecificConfig.
            0x05 => return Ok(c.take(len)?.to_vec()),
            _ => c.skip(len)?,
        }
    }
    Err(bad("esds without decoder config"))
}

struct TrackInfo {
    track_id: u32,
    timescale: u32,
    duration: u64,
    params: CodecParameters,
    default_duration: u32,
    default_size: u32,
}

fn parse_moov(moov: &[u8]) -> io::Result<TrackInfo> {
    let mut trex = (0u32, 0u32, 0u32); // track id, duration, size
    if let Some(mvex) = child(moov, b"mvex")
        && let Some(t) = child(mvex, b"trex")
    {
        let mut c = Cur::new(t);
        c.skip(4)?;
        let id = c.u32()?;
        c.skip(4)?; // sample description index
        trex = (id, c.u32()?, c.u32()?);
    }
    for (kind, trak) in children(moov) {
        if &kind != b"trak" {
            continue;
        }
        let Some(mdia) = child(trak, b"mdia") else {
            continue;
        };
        let is_audio = child(mdia, b"hdlr").is_some_and(|h| h.get(8..12) == Some(b"soun"));
        if !is_audio {
            continue;
        }
        let track_id = child(trak, b"tkhd")
            .map(|t| {
                let v1 = t.first() == Some(&1);
                let off = if v1 { 4 + 16 } else { 4 + 8 };
                t.get(off..off + 4)
                    .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                    .unwrap_or(1)
            })
            .unwrap_or(1);
        let mdhd = child(mdia, b"mdhd").ok_or_else(|| bad("no mdhd"))?;
        let mut c = Cur::new(mdhd);
        let version = c.u8()?;
        c.skip(3)?;
        let (timescale, duration) = if version == 1 {
            c.skip(16)?;
            (c.u32()?, c.u64()?)
        } else {
            c.skip(8)?;
            (c.u32()?, c.u32()? as u64)
        };
        let stsd = child(mdia, b"minf")
            .and_then(|m| child(m, b"stbl"))
            .and_then(|s| child(s, b"stsd"))
            .ok_or_else(|| bad("no stsd"))?;
        // Full box header + entry count, then sample entries.
        let entries = children(stsd.get(8..).unwrap_or_default());
        let (fourcc, entry) = entries.first().ok_or_else(|| bad("empty stsd"))?;
        // AudioSampleEntry: 6 reserved + 2 index + 8 reserved, channels,
        // sample size, 4 reserved, rate (16.16), then child boxes.
        let mut c = Cur::new(entry);
        c.skip(16)?;
        let channels = c.u16()?;
        c.skip(6)?;
        let rate = c.u32()? >> 16;
        let boxes = entry.get(28..).unwrap_or_default();
        let mut params = CodecParameters::new();
        match fourcc {
            b"mp4a" => {
                let esds = child(boxes, b"esds").ok_or_else(|| bad("mp4a without esds"))?;
                params
                    .for_codec(CODEC_TYPE_AAC)
                    .with_extra_data(esds_config(esds)?.into_boxed_slice());
            }
            b"fLaC" => {
                let dfla = child(boxes, b"dfLa").ok_or_else(|| bad("fLaC without dfLa"))?;
                // Full box header, then FLAC metadata blocks; the first is
                // STREAMINFO (4-byte block header + 34 bytes).
                let info = dfla.get(8..8 + 34).ok_or_else(|| bad("short dfLa"))?;
                params
                    .for_codec(CODEC_TYPE_FLAC)
                    .with_extra_data(info.to_vec().into_boxed_slice());
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("unsupported codec {}", String::from_utf8_lossy(other)),
                ));
            }
        }
        if rate > 0 {
            params.with_sample_rate(rate);
        }
        let _ = channels;
        let (default_duration, default_size) = if trex.0 == track_id || trex.0 == 0 {
            (trex.1, trex.2)
        } else {
            (0, 0)
        };
        return Ok(TrackInfo {
            track_id,
            timescale: timescale.max(1),
            duration,
            params,
            default_duration,
            default_size,
        });
    }
    Err(bad("no audio track"))
}

#[derive(Clone, Copy)]
struct Segment {
    offset: u64,
    start_ts: u64,
    duration: u64,
}

/// Segments listed by a `sidx` box that ends at `sidx_end`.
fn parse_sidx(d: &[u8], sidx_end: u64, track_timescale: u32) -> io::Result<Vec<Segment>> {
    let mut c = Cur::new(d);
    let version = c.u8()?;
    c.skip(3)?;
    c.skip(4)?; // reference id
    let timescale = c.u32()?.max(1);
    let (earliest, first_offset) = if version == 0 {
        (c.u32()? as u64, c.u32()? as u64)
    } else {
        (c.u64()?, c.u64()?)
    };
    c.skip(2)?;
    let count = c.u16()?;
    let scale = |t: u64| -> io::Result<u64> {
        u64::try_from(u128::from(t) * u128::from(track_timescale) / u128::from(timescale))
            .map_err(|_| bad("sidx timestamp overflow"))
    };
    let mut offset = sidx_end
        .checked_add(first_offset)
        .ok_or_else(|| bad("sidx offset overflow"))?;
    let mut ts = scale(earliest)?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let size = (c.u32()? & 0x7fff_ffff) as u64;
        let dur = scale(c.u32()? as u64)?;
        c.skip(4)?;
        out.push(Segment {
            offset,
            start_ts: ts,
            duration: dur,
        });
        offset = offset
            .checked_add(size)
            .ok_or_else(|| bad("sidx offset overflow"))?;
        ts = ts
            .checked_add(dur)
            .ok_or_else(|| bad("sidx timestamp overflow"))?;
    }
    Ok(out)
}

struct Sample {
    pos: u64,
    size: u32,
    ts: u64,
    dur: u32,
}

/// Samples of one `moof` box (starting at `moof_start`).
fn parse_moof(moof: &[u8], moof_start: u64, t: &TrackInfo) -> io::Result<Vec<Sample>> {
    let mut out = Vec::new();
    for (kind, traf) in children(moof) {
        if &kind != b"traf" {
            continue;
        }
        let tfhd = child(traf, b"tfhd").ok_or_else(|| bad("traf without tfhd"))?;
        let mut c = Cur::new(tfhd);
        let flags = c.u32()? & 0x00ff_ffff;
        let track_id = c.u32()?;
        if track_id != t.track_id {
            continue;
        }
        let mut base = moof_start;
        if flags & 0x01 != 0 {
            base = c.u64()?;
        }
        if flags & 0x02 != 0 {
            c.skip(4)?;
        }
        let mut def_dur = t.default_duration;
        let mut def_size = t.default_size;
        if flags & 0x08 != 0 {
            def_dur = c.u32()?;
        }
        if flags & 0x10 != 0 {
            def_size = c.u32()?;
        }
        let mut ts = child(traf, b"tfdt")
            .map(|d| {
                let mut c = Cur::new(d);
                let v = c.u8().unwrap_or(0);
                let _ = c.skip(3);
                if v == 1 {
                    c.u64().unwrap_or(0)
                } else {
                    c.u32().unwrap_or(0) as u64
                }
            })
            .unwrap_or(0);
        for (kind, trun) in children(traf) {
            if &kind != b"trun" {
                continue;
            }
            let mut c = Cur::new(trun);
            let tf = c.u32()? & 0x00ff_ffff;
            let count = c.u32()?;
            if count > MAX_TRUN_SAMPLES {
                return Err(bad("trun sample count exceeds limit"));
            }
            if out.len().saturating_add(count as usize) > MAX_TRUN_SAMPLES as usize {
                return Err(bad("moof sample count exceeds limit"));
            }
            let mut pos = base;
            if tf & 0x01 != 0 {
                let rel = c.u32()? as i32;
                let adjusted = i128::from(base) + i128::from(rel);
                pos = u64::try_from(adjusted).map_err(|_| bad("trun data offset overflow"))?;
            }
            if tf & 0x04 != 0 {
                c.skip(4)?;
            }
            for _ in 0..count {
                let dur = if tf & 0x100 != 0 { c.u32()? } else { def_dur };
                let size = if tf & 0x200 != 0 { c.u32()? } else { def_size };
                if tf & 0x400 != 0 {
                    c.skip(4)?;
                }
                if tf & 0x800 != 0 {
                    c.skip(4)?;
                }
                if size > MAX_SAMPLE_BYTES {
                    return Err(bad("fmp4 sample exceeds size limit"));
                }
                out.push(Sample { pos, size, ts, dur });
                pos = pos
                    .checked_add(size as u64)
                    .ok_or_else(|| bad("trun sample offset overflow"))?;
                ts = ts
                    .checked_add(dur as u64)
                    .ok_or_else(|| bad("trun sample timestamp overflow"))?;
            }
        }
    }
    Ok(out)
}

/// Sniff whether `r` starts with a fragmented MP4 (`ftyp` followed by `sidx` or
/// `moof` before any `mdat`), rewinding `r` to byte 0 afterwards.
pub fn is_fmp4<R: Read + Seek>(r: &mut R) -> bool {
    let found = (|| -> io::Result<bool> {
        let Some(first) = read_header(r, 0)? else {
            return Ok(false);
        };
        if &first.kind != b"ftyp" {
            return Ok(false);
        }
        let mut at = first.end;
        for _ in 0..16 {
            if at == u64::MAX || at > 512 * 1024 {
                return Ok(false);
            }
            let Some(h) = read_header(r, at)? else {
                return Ok(false);
            };
            match &h.kind {
                b"sidx" | b"moof" => return Ok(true),
                b"mdat" => return Ok(false),
                _ => at = h.end,
            }
        }
        Ok(false)
    })()
    .unwrap_or(false);
    let _ = r.seek(SeekFrom::Start(0));
    found
}

/// Decoded fragmented-MP4 audio.
pub struct Fmp4Source<R: Read + Seek> {
    reader: R,
    track: TrackInfo,
    decoder: Box<dyn Decoder>,
    segments: Vec<Segment>,
    /// Where the next `moof` is looked for when there is no index.
    next_box: u64,
    /// Index of the next segment to load (when indexed).
    next_seg: usize,
    samples: VecDeque<Sample>,
    buf: Vec<f32>,
    buf_pos: usize,
    /// Frames still to drop after a seek landed before the target.
    skip_frames: u64,
    channels: u16,
    rate: u32,
    total: Option<Duration>,
    ended: bool,
}

impl<R: Read + Seek> Fmp4Source<R> {
    pub fn new(mut reader: R) -> io::Result<Self> {
        let mut at = 0u64;
        let mut track = None;
        let mut segments = Vec::new();
        let first_fragment;
        loop {
            let h = read_header(&mut reader, at)?.ok_or_else(|| bad("no audio fragments"))?;
            match &h.kind {
                b"moov" | b"sidx" => {
                    if h.end == u64::MAX || h.end < h.body {
                        return Err(bad("invalid header box size"));
                    }
                    let len = h.end - h.body;
                    if len > MAX_HEADER_BOX_BYTES {
                        return Err(bad("oversized header box"));
                    }
                    let mut d = vec![0u8; len as usize];
                    reader.seek(SeekFrom::Start(h.body))?;
                    reader.read_exact(&mut d)?;
                    if &h.kind == b"moov" {
                        track = Some(parse_moov(&d)?);
                    } else if let Some(t) = &track
                        && segments.is_empty()
                    {
                        segments = parse_sidx(&d, h.end, t.timescale)?;
                    }
                }
                b"moof" => {
                    first_fragment = h.start;
                    break;
                }
                b"mdat" => return Err(bad("not a fragmented mp4")),
                _ => {}
            }
            if h.end == u64::MAX {
                return Err(bad("no audio fragments"));
            }
            at = h.end;
        }
        let track = track.ok_or_else(|| bad("no moov box"))?;
        let decoder = symphonia::default::get_codecs()
            .make(&track.params, &DecoderOptions::default())
            .map_err(|e| bad(format!("decoder: {e}")))?;
        let span: u64 = segments.iter().map(|s| s.duration).sum();
        let ticks = if track.duration > 0 {
            track.duration
        } else {
            span
        };
        let total =
            (ticks > 0).then(|| Duration::from_secs_f64(ticks as f64 / track.timescale as f64));
        let mut src = Self {
            reader,
            channels: track.params.channels.map_or(2, |c| c.count() as u16),
            rate: track.params.sample_rate.unwrap_or(44_100),
            track,
            decoder,
            segments,
            next_box: first_fragment,
            next_seg: 0,
            samples: VecDeque::new(),
            buf: Vec::new(),
            buf_pos: 0,
            skip_frames: 0,
            total,
            ended: false,
        };
        // Decode the first packet so channels / rate are the real ones.
        src.refill();
        Ok(src)
    }

    /// Load the samples of the fragment whose `moof` starts at `at`.
    /// Returns where the next fragment starts.
    fn load_fragment(&mut self, at: u64) -> io::Result<Option<u64>> {
        let mut at = at;
        loop {
            let Some(h) = read_header(&mut self.reader, at)? else {
                return Ok(None);
            };
            if &h.kind == b"moof" {
                if h.end == u64::MAX || h.end < h.body {
                    return Err(bad("invalid moof box size"));
                }
                let len = h.end - h.body;
                if len > MAX_MOOF_BOX_BYTES {
                    return Err(bad("oversized moof box"));
                }
                let mut d = vec![0u8; len as usize];
                self.reader.seek(SeekFrom::Start(h.body))?;
                self.reader.read_exact(&mut d)?;
                let samples = parse_moof(&d, h.start, &self.track)?;
                let end = samples
                    .iter()
                    .filter_map(|s| s.pos.checked_add(s.size as u64))
                    .max()
                    .unwrap_or(h.end);
                self.samples.extend(samples);
                return Ok(Some(end.max(h.end)));
            }
            if h.end == u64::MAX {
                return Ok(None);
            }
            at = h.end;
        }
    }

    fn next_packet(&mut self) -> io::Result<Option<Sample>> {
        while self.samples.is_empty() {
            let at = if !self.segments.is_empty() {
                let Some(seg) = self.segments.get(self.next_seg).copied() else {
                    return Ok(None);
                };
                self.next_seg += 1;
                seg.offset
            } else {
                self.next_box
            };
            match self.load_fragment(at)? {
                Some(next) => self.next_box = next,
                None => return Ok(None),
            }
        }
        Ok(self.samples.pop_front())
    }

    /// Decode packets until there are samples to hand out.
    fn refill(&mut self) {
        const MAX_CONSECUTIVE_ERRORS: usize = 16;
        self.buf.clear();
        self.buf_pos = 0;
        let mut consecutive_errors = 0usize;
        while self.buf.is_empty() && !self.ended {
            let sample = match self.next_packet() {
                Ok(Some(s)) => s,
                Ok(None) => {
                    self.ended = true;
                    break;
                }
                Err(e) => {
                    log::warn!("fmp4: read failed: {e}");
                    self.ended = true;
                    break;
                }
            };
            if sample.size > MAX_SAMPLE_BYTES {
                log::warn!("fmp4: oversized sample ({} bytes), stopping", sample.size);
                self.ended = true;
                break;
            }
            let mut data = vec![0u8; sample.size as usize];
            if let Err(e) = self
                .reader
                .seek(SeekFrom::Start(sample.pos))
                .and_then(|_| self.reader.read_exact(&mut data))
            {
                log::warn!("fmp4: sample read failed: {e}");
                self.ended = true;
                break;
            }
            let packet = Packet::new_from_boxed_slice(0, sample.ts, sample.dur as u64, data.into());
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    consecutive_errors = 0;
                    let spec = *decoded.spec();
                    let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
                    sb.copy_interleaved_ref(decoded);
                    self.channels = spec.channels.count() as u16;
                    self.rate = spec.rate;
                    let ch = self.channels.max(1) as u64;
                    let frames = sb.samples().len() as u64 / ch;
                    let drop = self.skip_frames.min(frames);
                    self.skip_frames -= drop;
                    self.buf
                        .extend_from_slice(&sb.samples()[(drop * ch) as usize..]);
                }
                Err(symphonia::core::errors::Error::DecodeError(e)) => {
                    log::debug!("fmp4: skipping bad packet: {e}");
                    self.decoder.reset();
                    consecutive_errors += 1;
                    if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                        log::warn!("fmp4: too many consecutive decode errors, stopping: {e}");
                        self.ended = true;
                    }
                }
                Err(symphonia::core::errors::Error::Unsupported(e)) => {
                    // A single corrupt/misaligned AAC frame can misread an element ID as PCE
                    // (`aac: program config`); reset and try subsequent packets before giving up.
                    log::debug!("fmp4: skipping unsupported/corrupt packet: {e}");
                    self.decoder.reset();
                    consecutive_errors += 1;
                    if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                        log::warn!("fmp4: decode failed: unsupported feature: {e}");
                        self.ended = true;
                    }
                }
                Err(e) => {
                    log::warn!("fmp4: decode failed: {e}");
                    self.ended = true;
                }
            }
        }
    }

    fn seek_to(&mut self, pos: Duration) -> io::Result<()> {
        let ts = (pos.as_secs_f64() * self.track.timescale as f64) as u64;
        self.samples.clear();
        self.buf.clear();
        self.buf_pos = 0;
        self.ended = false;
        self.decoder.reset();
        if !self.segments.is_empty() {
            let idx = self
                .segments
                .iter()
                .rposition(|s| s.start_ts <= ts)
                .unwrap_or(0);
            self.next_seg = idx;
        } else {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "unindexed seek"));
        }
        // Drop whole packets before the target, then the frames before it
        // inside the target packet.
        loop {
            let Some(s) = self.next_packet()? else {
                self.ended = true;
                return Ok(());
            };
            if s.ts.saturating_add(s.dur as u64) > ts {
                let into = ts.saturating_sub(s.ts);
                self.skip_frames = (u128::from(into) * u128::from(self.rate)
                    / u128::from(self.track.timescale))
                .min(u64::MAX as u128) as u64;
                self.samples.push_front(s);
                break;
            }
        }
        Ok(())
    }
}

impl<R: Read + Seek + Send> Iterator for Fmp4Source<R> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.buf_pos >= self.buf.len() {
            if self.ended {
                return None;
            }
            self.refill();
            if self.buf.is_empty() {
                return None;
            }
        }
        let s = self.buf[self.buf_pos];
        self.buf_pos += 1;
        Some(s)
    }
}

impl<R: Read + Seek + Send> Source for Fmp4Source<R> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let pos = self.total.map_or(pos, |t| pos.min(t));
        self.seek_to(pos)
            .map_err(|e| SeekError::Other(Box::new(e)))?;
        self.refill();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_lengths() {
        let mut c = Cur::new(&[0x80, 0x80, 0x80, 0x22]);
        assert_eq!(desc_len(&mut c).unwrap(), 0x22);
        let mut c = Cur::new(&[0x05]);
        assert_eq!(desc_len(&mut c).unwrap(), 5);
    }

    #[test]
    fn esds_audio_config() {
        // ES_Descriptor(3) > DecoderConfig(4) > DecSpecificInfo(5) = 12 10.
        let esds = [
            0, 0, 0, 0, // version/flags
            0x03, 0x19, 0x00, 0x01, 0x00, // ES_ID, flags
            0x04, 0x11, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // config
            0x05, 0x02, 0x12, 0x10, // ASC
            0x06, 0x01, 0x02,
        ];
        assert_eq!(esds_config(&esds).unwrap(), vec![0x12, 0x10]);
    }

    #[test]
    fn sidx_offsets() {
        let mut d = vec![0u8, 0, 0, 0]; // v0
        d.extend(1u32.to_be_bytes()); // reference id
        d.extend(1000u32.to_be_bytes()); // timescale
        d.extend(0u32.to_be_bytes()); // earliest
        d.extend(10u32.to_be_bytes()); // first offset
        d.extend([0, 0]);
        d.extend(2u16.to_be_bytes());
        for (size, dur) in [(100u32, 5000u32), (200, 4000)] {
            d.extend(size.to_be_bytes());
            d.extend(dur.to_be_bytes());
            d.extend(0u32.to_be_bytes());
        }
        let segs = parse_sidx(&d, 500, 48_000).unwrap();
        assert_eq!(segs[0].offset, 510);
        assert_eq!(segs[1].offset, 610);
        assert_eq!(segs[1].start_ts, 5 * 48_000);
        assert_eq!(segs[1].duration, 4 * 48_000);
    }

    #[test]
    fn corrupt_headers_and_oversized_boxes_return_errors_instead_of_panicking() {
        // Extended box size smaller than 16 bytes.
        let mut bad_ext = vec![0, 0, 0, 1, b'm', b'o', b'o', b'f'];
        bad_ext.extend(8u64.to_be_bytes());
        assert!(read_header(&mut io::Cursor::new(bad_ext), 0).is_err());

        // Extended box size overflowing u64 offset.
        let mut ovf_ext = vec![0u8; 16];
        ovf_ext.extend([0, 0, 0, 1, b'm', b'o', b'o', b'f']);
        ovf_ext.extend(u64::MAX.to_be_bytes());
        assert!(read_header(&mut io::Cursor::new(ovf_ext), 16).is_err());

        // Cur::take overflow does not panic.
        let mut cur = Cur::new(&[1, 2, 3]);
        assert!(cur.take(usize::MAX).is_err());

        // Oversized trun sample count rejected before allocation.
        let mut moof = Vec::new();
        let mut tfhd = vec![0, 0, 0, 0];
        tfhd.extend(1u32.to_be_bytes()); // track_id = 1
        let mut trun = vec![0, 0, 0, 0];
        trun.extend((MAX_TRUN_SAMPLES + 1).to_be_bytes());
        let mut traf = Vec::new();
        for (tag, body) in [(b"tfhd", tfhd.as_slice()), (b"trun", trun.as_slice())] {
            traf.extend(((8 + body.len()) as u32).to_be_bytes());
            traf.extend(tag);
            traf.extend(body);
        }
        moof.extend(((8 + traf.len()) as u32).to_be_bytes());
        moof.extend(b"traf");
        moof.extend(&traf);
        let track = TrackInfo {
            track_id: 1,
            timescale: 48_000,
            duration: 0,
            params: CodecParameters::new(),
            default_duration: 1024,
            default_size: 16,
        };
        assert!(parse_moof(&moof, 0, &track).is_err());
    }
}
