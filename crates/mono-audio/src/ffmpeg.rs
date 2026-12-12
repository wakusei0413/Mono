//! Local FFmpeg decoder streamed into the same PCM path as native sources.

use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::time::Duration;

use mono_core::ffmpeg;
use rodio::{Source, source::SeekError};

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

pub struct FfmpegSource {
    dir: PathBuf,
    path: PathBuf,
    info: ffmpeg::AudioInfo,
    decoder: Option<DecodeProcess>,
}

impl FfmpegSource {
    pub fn open(dir: PathBuf, path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let info = ffmpeg::probe(&dir, &path)?;
        let decoder = Some(DecodeProcess::start(&dir, &path, &info, Duration::ZERO)?);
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
        let decoder = self.decoder.as_mut()?;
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
        let decoder = DecodeProcess::start(&self.dir, &self.path, &self.info, position)
            .map_err(|error| SeekError::Other(Box::new(error)))?;
        self.decoder = Some(decoder);
        Ok(())
    }
}
