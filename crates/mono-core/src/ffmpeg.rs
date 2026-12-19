//! Shared discovery and metadata probing for the optional local FFmpeg decoder.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "ape", "wv", "dsf", "dff", "mpc", "mpp", "mp+", "tak", "wma", "asf", "ac3", "eac3", "ec3",
    "dts", "dtshd", "dtsma",
];

// Restrict the helper to audio inputs rather than playlist/nested demuxers.
const DEMUXERS: &str = "ape,wv,dsf,iff,mpc,mpc8,tak,asf,asf_o,ac3,eac3,dts,dtshd,spdif,wav,aiff";

pub fn handles(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext))
        })
}

pub fn tools_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundled = exe.parent()?.join("ffmpeg");
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::iter::once(bundled)
        .chain(std::env::split_paths(&path))
        .filter(|dir| dir.is_absolute())
        .find(|dir| {
            ["ffmpeg", "ffprobe"]
                .iter()
                .all(|name| binary(dir, name).is_file())
        })
}

fn binary(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

pub fn command(dir: &Path, name: &str) -> Command {
    let mut command = Command::new(binary(dir, name));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command.stdin(Stdio::null()).args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        DEMUXERS,
    ]);
    command
}

pub fn input(command: &mut Command, path: &Path) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    // APE and Musepack demuxers expect their signature at the start of the
    // stream even when an ID3v2 tag precedes it in the file.
    let packed_audio = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["ape", "mpc", "mpp", "mp+"]
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext))
        });
    if packed_audio {
        let mut header = [0; 10];
        if File::open(&path)?.read_exact(&mut header).is_ok()
            && &header[..3] == b"ID3"
            && (2..=4).contains(&header[3])
            && header[6..].iter().all(|&byte| byte < 128)
        {
            let tag_size = header[6..]
                .iter()
                .fold(0u32, |size, &byte| (size << 7) | u32::from(byte));
            let footer_size = if header[3] == 4 && header[5] & 0x10 != 0 {
                10
            } else {
                0
            };
            command.args([
                "-skip_initial_bytes",
                &(10 + tag_size + footer_size).to_string(),
            ]);
        }
    }
    command.arg("-i").arg(&path);
    Ok(())
}

#[derive(Default, Deserialize)]
struct Tags {
    #[serde(default)]
    tags: HashMap<String, String>,
}

#[derive(Deserialize)]
struct Format {
    format_name: String,
    duration: Option<String>,
    bit_rate: Option<String>,
    #[serde(flatten)]
    metadata: Tags,
}

#[derive(Deserialize)]
struct Stream {
    sample_rate: String,
    channels: u16,
    duration: Option<String>,
    bit_rate: Option<String>,
    bits_per_raw_sample: Option<String>,
    bits_per_sample: Option<u8>,
    #[serde(flatten)]
    metadata: Tags,
}

#[derive(Deserialize)]
struct ProbeOutput {
    streams: Vec<Stream>,
    format: Format,
}

pub struct AudioInfo {
    pub demuxer: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration: Option<Duration>,
    pub bitrate: Option<u64>,
    pub bit_depth: Option<u8>,
    pub tags: HashMap<String, String>,
}

const FFPROBE_TIMEOUT: Duration = Duration::from_secs(15);

fn run_with_timeout(mut command: Command, timeout: Duration) -> io::Result<Output> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout_handle = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "ffprobe timed out",
                ));
            }
            None => std::thread::sleep(Duration::from_millis(15)),
        }
    };
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

pub fn probe(dir: &Path, path: &Path) -> io::Result<AudioInfo> {
    let mut command = command(dir, "ffprobe");
    command.args([
            "-select_streams", "a:0",
            "-show_entries",
            "stream=sample_rate,channels,duration,bit_rate,bits_per_raw_sample,bits_per_sample:stream_tags:format=format_name,duration,bit_rate:format_tags",
            "-of", "json",
        ]);
    input(&mut command, path)?;
    let output = run_with_timeout(command, FFPROBE_TIMEOUT)?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim(),
        ));
    }
    let output: ProbeOutput = serde_json::from_slice(&output.stdout)?;
    let stream = output
        .streams
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "No audio stream"))?;
    let sample_rate = stream
        .sample_rate
        .parse()
        .ok()
        .filter(|&rate| rate > 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid audio sample rate"))?;
    if stream.channels == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid audio channel count",
        ));
    }
    let duration = stream
        .duration
        .iter()
        .chain(&output.format.duration)
        .filter_map(|value| value.parse().ok())
        .filter_map(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .find(|duration| !duration.is_zero());
    let bitrate = stream
        .bit_rate
        .iter()
        .chain(&output.format.bit_rate)
        .find_map(|value| value.parse().ok().filter(|&rate| rate > 0));
    let bit_depth = stream
        .bits_per_raw_sample
        .and_then(|value| value.parse().ok())
        .filter(|&bits| bits > 0)
        .or(stream.bits_per_sample.filter(|&bits| bits > 0));
    let tags = output
        .format
        .metadata
        .tags
        .into_iter()
        .chain(stream.metadata.tags)
        .map(|(key, value)| (key.to_ascii_lowercase(), value))
        .collect();
    Ok(AudioInfo {
        demuxer: output.format.format_name,
        sample_rate,
        channels: stream.channels,
        duration,
        bitrate,
        bit_depth,
        tags,
    })
}
