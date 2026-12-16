//! Local FFmpeg decoder streamed into the same PCM path as native sources.
//!
//! Prefers the in-process C11 bridge (`native/ffmpeg_bridge.c` -> `libavformat` /
//! `libavcodec` / `libswresample`) for zero-subprocess playback and millisecond
//! `av_seek_frame` seeking. When shared FFmpeg libraries are absent at runtime
//! (e.g. a statically linked `ffmpeg.exe` helper), transparently falls back to
//! the helper subprocess pipe.

use std::ffi::{CStr, CString, c_char};
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::ptr::NonNull;
use std::time::Duration;

use mono_core::ffmpeg;
use rodio::{Source, source::SeekError};

const DEMUXER_WHITELIST: &str =
    "ape,wv,dsf,iff,mpc,mpc8,tak,asf,asf_o,ac3,eac3,dts,dtshd,spdif,wav,aiff";
const IN_PROCESS_CHUNK_FRAMES: usize = 1024;

#[repr(C)]
struct MonoFfmpegDecoder {
    _private: [u8; 0],
}

#[repr(C)]
struct MonoFfmpegAudioInfo {
    sample_rate: u32,
    channels: u16,
    bit_depth: u8,
    _pad: u8,
    duration_us: i64,
    bitrate: i64,
    demuxer: [c_char; 64],
}

unsafe extern "C" {
    fn mono_ff_bridge_available(search_dir: *const c_char) -> i32;
    fn mono_ff_bridge_version(search_dir: *const c_char, buf: *mut c_char, buf_cap: usize) -> i32;
    fn mono_ff_id3v2_prefix_bytes(header10: *const u8, len: usize) -> u64;
    fn mono_ff_open(
        search_dir: *const c_char,
        utf8_path: *const c_char,
        demuxer_whitelist: *const c_char,
        skip_initial_bytes: u64,
        out_handle: *mut *mut MonoFfmpegDecoder,
        out_info: *mut MonoFfmpegAudioInfo,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> i32;
    fn mono_ff_read_f32(
        handle: *mut MonoFfmpegDecoder,
        dst: *mut f32,
        max_frames: usize,
        out_frames: *mut usize,
    ) -> i32;
    fn mono_ff_seek(handle: *mut MonoFfmpegDecoder, position_us: i64, trim_pcm: i32) -> i32;
    fn mono_ff_close(handle: *mut MonoFfmpegDecoder);
}

/// Returns true when the in-process C FFmpeg shared-library bridge is available.
#[allow(dead_code)]
pub fn in_process_available(search_dir: Option<&Path>) -> bool {
    let c_dir = search_dir
        .and_then(|p| p.to_str())
        .and_then(|s| CString::new(s).ok());
    let ptr = c_dir.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    unsafe { mono_ff_bridge_available(ptr) != 0 }
}

/// Returns the loaded FFmpeg library versions when the in-process C bridge is active.
#[allow(dead_code)]
pub fn in_process_version(search_dir: Option<&Path>) -> Option<String> {
    let c_dir = search_dir
        .and_then(|p| p.to_str())
        .and_then(|s| CString::new(s).ok());
    let ptr = c_dir.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    let mut buf = [0 as c_char; 256];
    let ok = unsafe { mono_ff_bridge_version(ptr, buf.as_mut_ptr(), buf.len()) };
    if ok == 0 {
        return None;
    }
    let s = unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (!s.is_empty()).then_some(s)
}

fn id3v2_skip_bytes(path: &Path) -> u64 {
    let packed = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["ape", "mpc", "mpp", "mp+"]
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext))
        });
    if !packed {
        return 0;
    }
    let mut header = [0u8; 10];
    if File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_err()
    {
        return 0;
    }
    unsafe { mono_ff_id3v2_prefix_bytes(header.as_ptr(), header.len()) }
}

struct InProcessDecoder {
    handle: NonNull<MonoFfmpegDecoder>,
    channels: usize,
    trim_pcm: bool,
    buf: Vec<f32>,
    cursor: usize,
    len: usize,
}

// SAFETY: `MonoFfmpegDecoder` owns its FFmpeg contexts exclusively and is only mutated via `&mut self`.
unsafe impl Send for InProcessDecoder {}

impl InProcessDecoder {
    fn try_open(dir: &Path, path: &Path) -> Option<io::Result<(Self, ffmpeg::AudioInfo)>> {
        if !in_process_available(Some(dir)) {
            return None;
        }
        let c_dir = CString::new(dir.to_string_lossy().as_ref()).ok()?;
        let c_path = match CString::new(path.to_string_lossy().as_ref()) {
            Ok(p) => p,
            Err(e) => return Some(Err(io::Error::new(io::ErrorKind::InvalidInput, e))),
        };
        let c_whitelist = CString::new(DEMUXER_WHITELIST).expect("static whitelist");
        let skip = id3v2_skip_bytes(path);

        let mut raw_handle: *mut MonoFfmpegDecoder = std::ptr::null_mut();
        let mut raw_info = MonoFfmpegAudioInfo {
            sample_rate: 0,
            channels: 0,
            bit_depth: 0,
            _pad: 0,
            duration_us: 0,
            bitrate: 0,
            demuxer: [0; 64],
        };
        let mut err_buf = [0 as c_char; 256];

        let rc = unsafe {
            mono_ff_open(
                c_dir.as_ptr(),
                c_path.as_ptr(),
                c_whitelist.as_ptr(),
                skip,
                &mut raw_handle,
                &mut raw_info,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if rc == -2 {
            // Shared libs unavailable after all; allow fallback to subprocess.
            return None;
        }
        if rc != 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Some(Err(io::Error::other(msg)));
        }

        let handle = NonNull::new(raw_handle)?;
        let demuxer = unsafe { CStr::from_ptr(raw_info.demuxer.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let trim_pcm = matches!(demuxer.as_str(), "asf" | "asf_o" | "mpc8");
        let channels = raw_info.channels.max(1) as usize;

        let info = ffmpeg::AudioInfo {
            demuxer,
            sample_rate: raw_info.sample_rate.max(1),
            channels: raw_info.channels.max(1),
            duration: (raw_info.duration_us > 0)
                .then(|| Duration::from_micros(raw_info.duration_us as u64)),
            bitrate: (raw_info.bitrate > 0).then_some(raw_info.bitrate as u64),
            bit_depth: (raw_info.bit_depth > 0).then_some(raw_info.bit_depth),
            tags: std::collections::HashMap::new(),
        };

        log::debug!(
            "opened in-process C FFmpeg decoder for {} ({} Hz, {}ch, demuxer={})",
            path.display(),
            info.sample_rate,
            info.channels,
            info.demuxer
        );

        Some(Ok((
            Self {
                handle,
                channels,
                trim_pcm,
                buf: vec![0.0; IN_PROCESS_CHUNK_FRAMES * channels],
                cursor: 0,
                len: 0,
            },
            info,
        )))
    }

    fn next_sample(&mut self) -> Option<f32> {
        if self.cursor < self.len {
            let s = self.buf[self.cursor];
            self.cursor += 1;
            return Some(s);
        }
        let mut out_frames = 0usize;
        let rc = unsafe {
            mono_ff_read_f32(
                self.handle.as_ptr(),
                self.buf.as_mut_ptr(),
                IN_PROCESS_CHUNK_FRAMES,
                &mut out_frames,
            )
        };
        if rc != 0 || out_frames == 0 {
            self.cursor = 0;
            self.len = 0;
            return None;
        }
        self.cursor = 1;
        self.len = out_frames * self.channels;
        Some(self.buf[0])
    }

    fn seek(&mut self, position: Duration) -> io::Result<()> {
        self.cursor = 0;
        self.len = 0;
        let pos_us = position.as_micros().min(i64::MAX as u128) as i64;
        let rc = unsafe { mono_ff_seek(self.handle.as_ptr(), pos_us, i32::from(self.trim_pcm)) };
        if rc != 0 {
            return Err(io::Error::other("in-process FFmpeg av_seek_frame failed"));
        }
        Ok(())
    }
}

impl Drop for InProcessDecoder {
    fn drop(&mut self) {
        unsafe { mono_ff_close(self.handle.as_ptr()) };
    }
}

struct DecodeProcess {
    child: Child,
    pcm: BufReader<ChildStdout>,
    first_sample: Option<f32>,
}

impl DecodeProcess {
    fn start(
        dir: &Path,
        path: &Path,
        info: &ffmpeg::AudioInfo,
        position: Duration,
    ) -> io::Result<Self> {
        let mut command = ffmpeg::command(dir, "ffmpeg");
        command.arg("-nostdin");
        // ASF and Musepack SV8 may report a successful demuxer seek while
        // decoding from a different position. Trim their decoded PCM instead.
        let trim_pcm = matches!(info.demuxer.as_str(), "asf" | "asf_o" | "mpc8");
        if !position.is_zero() && !trim_pcm {
            command.args(["-ss", &format!("{:.6}", position.as_secs_f64())]);
        }
        ffmpeg::input(&mut command, path)?;
        if !position.is_zero() && trim_pcm {
            let frame = (position.as_secs_f64() * f64::from(info.sample_rate)).round() as u64;
            command.args(["-af", &format!("atrim=start_sample={frame}")]);
        }
        let mut child = command
            .args([
                "-map",
                "0:a:0",
                "-ar",
                &info.sample_rate.to_string(),
                "-ac",
                &info.channels.to_string(),
                "-c:a",
                "pcm_f32le",
                "-f",
                "f32le",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let pcm = BufReader::new(child.stdout.take().expect("piped PCM output"));
        let mut decoder = Self {
            child,
            pcm,
            first_sample: None,
        };
        decoder.first_sample = Some(decoder.read_sample().map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                io::Error::new(io::ErrorKind::InvalidData, "No decoded audio samples")
            } else {
                error
            }
        })?);
        Ok(decoder)
    }

    fn read_sample(&mut self) -> io::Result<f32> {
        let mut bytes = [0; 4];
        self.pcm.read_exact(&mut bytes)?;
        Ok(f32::from_le_bytes(bytes))
    }
}

impl Drop for DecodeProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum DecoderBackend {
    InProcess(InProcessDecoder),
    Subprocess(DecodeProcess),
}

pub struct FfmpegSource {
    dir: PathBuf,
    path: PathBuf,
    info: ffmpeg::AudioInfo,
    decoder: Option<DecoderBackend>,
}

impl FfmpegSource {
    pub fn open(dir: PathBuf, path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        if let Some(res) = InProcessDecoder::try_open(&dir, &path) {
            match res {
                Ok((dec, info)) => {
                    return Ok(Self {
                        dir,
                        path,
                        info,
                        decoder: Some(DecoderBackend::InProcess(dec)),
                    });
                }
                Err(err) => {
                    log::warn!(
                        "in-process C FFmpeg open failed for {}, falling back to helper: {err}",
                        path.display()
                    );
                }
            }
        }
        let info = ffmpeg::probe(&dir, &path)?;
        let decoder = Some(DecoderBackend::Subprocess(DecodeProcess::start(
            &dir,
            &path,
            &info,
            Duration::ZERO,
        )?));
        Ok(Self {
            dir,
            path,
            info,
            decoder,
        })
    }
}

impl Iterator for FfmpegSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        match self.decoder.as_mut()? {
            DecoderBackend::InProcess(dec) => {
                let sample = dec.next_sample();
                if sample.is_none() {
                    self.decoder = None;
                }
                sample
            }
            DecoderBackend::Subprocess(decoder) => {
                if let Some(sample) = decoder.first_sample.take() {
                    return Some(sample);
                }
                match decoder.read_sample() {
                    Ok(sample) => Some(sample),
                    Err(_) => {
                        if let Ok(status) = decoder.child.wait()
                            && !status.success()
                        {
                            log::warn!(
                                "FFmpeg exited with {status} while decoding {}",
                                self.path.display()
                            );
                        }
                        self.decoder = None;
                        None
                    }
                }
            }
        }
    }
}

impl Source for FfmpegSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.info.channels
    }

    fn sample_rate(&self) -> u32 {
        self.info.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.info.duration
    }

    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        if self
            .info
            .duration
            .is_some_and(|duration| position >= duration)
        {
            self.decoder = None;
            return Ok(());
        }
        if let Some(DecoderBackend::InProcess(dec)) = self.decoder.as_mut() {
            return dec
                .seek(position)
                .map_err(|error| SeekError::Other(Box::new(error)));
        }
        let decoder = DecodeProcess::start(&self.dir, &self.path, &self.info, position)
            .map_err(|error| SeekError::Other(Box::new(error)))?;
        self.decoder = Some(DecoderBackend::Subprocess(decoder));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_id3v2_prefix_parser_handles_valid_and_invalid_headers() {
        // ID3v2.3 with syncsafe size 0x00 0x00 0x02 0x01 = 257 bytes -> total 267.
        let v23 = [b'I', b'D', b'3', 3, 0, 0, 0, 0, 2, 1];
        assert_eq!(
            unsafe { mono_ff_id3v2_prefix_bytes(v23.as_ptr(), v23.len()) },
            267
        );

        // ID3v2.4 with footer flag (0x10) adds 10 bytes.
        let v24 = [b'I', b'D', b'3', 4, 0, 0x10, 0, 0, 0, 16];
        assert_eq!(
            unsafe { mono_ff_id3v2_prefix_bytes(v24.as_ptr(), v24.len()) },
            36
        );

        // Non-ID3 or invalid syncsafe byte (>= 128) returns 0.
        let non_id3 = *b"MAC 123456";
        assert_eq!(
            unsafe { mono_ff_id3v2_prefix_bytes(non_id3.as_ptr(), non_id3.len()) },
            0
        );
        let bad_sync = [b'I', b'D', b'3', 3, 0, 0, 0, 0, 0x80, 1];
        assert_eq!(
            unsafe { mono_ff_id3v2_prefix_bytes(bad_sync.as_ptr(), bad_sync.len()) },
            0
        );
    }

    #[test]
    fn in_process_probe_never_panics() {
        let _avail = in_process_available(None);
        let _ver = in_process_version(None);
    }
}
