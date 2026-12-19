//! Native cross-platform Spotify audio streaming & lyrics via `librespot`.
//!
//! - **Premium accounts**: resolves the Spotify CDN URL (`storage-resolve`) and
//!   16-byte AES-128-CTR decryption key (`audio_key`) in parallel, returning a
//!   standard [`StreamSource`] that flows through `mono-audio`'s native engine
//!   (EQ, ReplayGain, speed, gapless/crossfade, disk cache, prefetch, WASAPI
//!   Exclusive / ASIO, Signal Path, and full cross-platform support).
//! - **Free accounts**: never connects a `librespot` Access Point session
//!   (avoiding `librespot-core`'s process exit on non-premium catalogues) and
//!   returns a clear error so Mono seamlessly substitutes audio from another
//!   signed-in platform.

use anyhow::{Result, anyhow, bail};
use librespot_core::authentication::Credentials;
use librespot_core::cdn_url::CdnUrl;
use librespot_core::{FileId, Session, SpotifyId, SpotifyUri};
use librespot_metadata::audio::{AudioFileFormat, AudioItem};
use librespot_metadata::lyrics::{Lyrics as SpotifyLyrics, SyncType};
use mono_core::{LyricLine, Lyrics, Quality, StreamDecrypt, StreamSource, now_ms, unsupported};
use rust_i18n::t;

use crate::client::{Client, librespot_session_config};

/// Spotify's fixed AES-128-CTR initialization vector for CDN audio files.
pub const SPOTIFY_AUDIO_AES_IV: [u8; 16] = [
    0x72, 0xe0, 0x67, 0xfb, 0xdd, 0xcb, 0xcf, 0x77, 0xeb, 0xe8, 0xbc, 0x64, 0x3f, 0x63, 0x0d, 0x93,
];

/// Spotify prepends a 167-byte (`0xa7`) custom metadata header before Ogg Vorbis
/// containers; `mono-audio` strips it transparently via `StreamSource::body_offset`.
pub const SPOTIFY_OGG_HEADER_END: u64 = 0xa7;

/// Fallback CDN URL lifetime when the resolved URL doesn't embed an expiry timestamp.
const DEFAULT_CDN_TTL_MS: u64 = 15 * 60 * 1000;

pub struct AudioEngine {
    session: tokio::sync::Mutex<Option<Session>>,
    /// Per-process verification of `product == "premium"` via `/v1/me`.
    /// Must be `Some(true)` before `Session::connect` is ever called.
    verified_premium: tokio::sync::Mutex<Option<bool>>,
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioEngine {
    pub fn new() -> Self {
        Self {
            session: tokio::sync::Mutex::new(None),
            verified_premium: tokio::sync::Mutex::new(None),
        }
    }

    /// Record a freshly verified account tier (e.g. right after OAuth login or `current_user`).
    pub fn set_verified_premium(&self, premium: bool) {
        if let Ok(mut guard) = self.verified_premium.try_lock() {
            *guard = Some(premium);
        }
    }

    /// Shut down any active `librespot` session (on logout or re-login).
    pub fn reset(&self) {
        if let Ok(mut guard) = self.session.try_lock()
            && let Some(s) = guard.take()
        {
            s.shutdown();
        }
        if let Ok(mut guard) = self.verified_premium.try_lock() {
            *guard = None;
        }
    }

    /// Verify account tier via `/v1/me` (at least once per process) without ever
    /// touching `librespot` for Free accounts.
    pub async fn ensure_premium(&self, api: &Client) -> Result<bool> {
        if !api.has_oauth() {
            bail!(t!("error.oauth_required").into_owned());
        }
        let mut verified = self.verified_premium.lock().await;
        if let Some(p) = *verified {
            return Ok(p);
        }
        let (_, is_premium) = api.fetch_oauth_me().await?;
        *verified = Some(is_premium);
        Ok(is_premium)
    }

    async fn get_session(&self, api: &Client) -> Result<Session> {
        if !self.ensure_premium(api).await? {
            bail!(t!("error.premium_required").into_owned());
        }
        let mut slot = self.session.lock().await;
        if let Some(existing) = slot.as_ref()
            && !existing.is_invalid()
        {
            return Ok(existing.clone());
        }
        let token = api.oauth_access_token(false).await?;
        let session = Session::new(librespot_session_config(), None);
        session
            .connect(Credentials::with_access_token(token), false)
            .await
            .map_err(|e| anyhow!(t!("error.librespot_connect_failed", error = e).into_owned()))?;
        *slot = Some(session.clone());
        Ok(session)
    }

    async fn drop_session(&self, dead: &Session) {
        let mut slot = self.session.lock().await;
        if slot
            .as_ref()
            .is_some_and(|s| s.session_id() == dead.session_id())
            && let Some(s) = slot.take()
        {
            s.shutdown();
        }
    }

    /// Resolve a playable CDN [`StreamSource`] + AES-128-CTR key for `track_id`.
    pub async fn resolve_stream(
        &self,
        api: &Client,
        track_id: &str,
        quality: Quality,
    ) -> Result<StreamSource> {
        let spotify_id = SpotifyId::from_base62(track_id)
            .map_err(|_| anyhow!(t!("error.invalid_track_id").into_owned()))?;

        let session = self.get_session(api).await?;
        match resolve_with_session(&session, spotify_id, quality).await {
            Ok(source) => Ok(source),
            Err(first_err) if session.is_invalid() => {
                log::warn!("spotify librespot session dropped, reconnecting: {first_err:#}");
                self.drop_session(&session).await;
                let fresh = self.get_session(api).await?;
                resolve_with_session(&fresh, spotify_id, quality).await
            }
            Err(e) => Err(e),
        }
    }

    /// Fetch official synced lyrics via `spclient` for Premium OAuth sessions.
    /// Free / cookie-only sessions return `Unsupported` so Mono falls back to
    /// cross-platform lyrics automatically.
    pub async fn fetch_lyrics(&self, api: &Client, track_id: &str) -> Result<Lyrics> {
        if !api.has_oauth() {
            return unsupported("unsupported.lyrics");
        }
        if !self.ensure_premium(api).await.unwrap_or(false) {
            return unsupported("unsupported.lyrics");
        }
        let spotify_id = SpotifyId::from_base62(track_id)
            .map_err(|_| anyhow!(t!("error.invalid_track_id").into_owned()))?;
        let session = self.get_session(api).await?;
        let raw = match SpotifyLyrics::get(&session, &spotify_id).await {
            Ok(l) => l,
            Err(_) => return Ok(Lyrics::default()),
        };
        Ok(convert_lyrics(raw))
    }
}

async fn resolve_with_session(
    session: &Session,
    spotify_id: SpotifyId,
    quality: Quality,
) -> Result<StreamSource> {
    let uri = SpotifyUri::Track { id: spotify_id };
    let mut item = AudioItem::get_file(session, uri)
        .await
        .map_err(|e| anyhow!("{e}"))?;
    let mut effective_id = spotify_id;

    // If the requested track isn't playable in this region, try Spotify's relinked alternatives.
    if pick_file(&item.files, quality).is_none()
        && let Some(alts) = item.alternatives.clone()
    {
        for alt_uri in alts.0 {
            if let SpotifyUri::Track { id: alt_id } = alt_uri
                && let Ok(alt_item) = AudioItem::get_file(session, alt_uri).await
                && pick_file(&alt_item.files, quality).is_some()
            {
                item = alt_item;
                effective_id = alt_id;
                break;
            }
        }
    }

    let (file_format, file_id) = pick_file(&item.files, quality)
        .ok_or_else(|| anyhow!(t!("error.no_audio_file").into_owned()))?;

    let cdn_req = CdnUrl::new(file_id);
    let (cdn_res, key_res) = tokio::join!(
        cdn_req.resolve_audio(session),
        session.audio_key().request(effective_id, file_id),
    );

    let cdn = cdn_res.map_err(|e| anyhow!("{e}"))?;
    let urls = cdn
        .try_get_urls()
        .map_err(|_| anyhow!(t!("error.no_cdn_url").into_owned()))?;
    let url = urls
        .first()
        .copied()
        .ok_or_else(|| anyhow!(t!("error.no_cdn_url").into_owned()))?
        .to_string();

    let key = key_res.map_err(|e| anyhow!(t!("error.audio_key_failed", error = e).into_owned()))?;

    let (format_str, bitrate, delivered_quality, body_offset) = describe_format(file_format);
    let expires_at = Some(now_ms() + DEFAULT_CDN_TTL_MS);

    Ok(StreamSource {
        url,
        headers: Vec::new(),
        expires_at,
        bitrate,
        size: 0,
        format: format_str.into(),
        trial: false,
        quality: Some(delivered_quality),
        range_start_ms: None,
        range_end_ms: None,
        duration_ms: (item.duration_ms > 0).then_some(item.duration_ms as u64),
        gain_mb: None,
        album_gain_mb: None,
        sample_rate: None,
        bit_depth: None,
        channels: None,
        decrypt: Some(StreamDecrypt::Aes128Ctr {
            key: key.0,
            iv: SPOTIFY_AUDIO_AES_IV,
        }),
        body_offset,
    })
}

fn pick_file(
    files: &librespot_metadata::audio::AudioFiles,
    quality: Quality,
) -> Option<(AudioFileFormat, FileId)> {
    let preference: &[AudioFileFormat] = match quality {
        Quality::Standard => &[
            AudioFileFormat::OGG_VORBIS_160,
            AudioFileFormat::OGG_VORBIS_96,
            AudioFileFormat::OGG_VORBIS_320,
            AudioFileFormat::MP3_160,
            AudioFileFormat::MP3_96,
            AudioFileFormat::MP3_256,
            AudioFileFormat::MP3_320,
        ],
        Quality::Higher | Quality::Lossless | Quality::HiRes => &[
            AudioFileFormat::OGG_VORBIS_320,
            AudioFileFormat::OGG_VORBIS_160,
            AudioFileFormat::OGG_VORBIS_96,
            AudioFileFormat::MP3_320,
            AudioFileFormat::MP3_256,
            AudioFileFormat::MP3_160,
            AudioFileFormat::MP3_96,
        ],
    };
    for &fmt in preference {
        if let Some(&id) = files.get(&fmt) {
            return Some((fmt, id));
        }
    }
    None
}

fn describe_format(fmt: AudioFileFormat) -> (&'static str, u64, Quality, u64) {
    match fmt {
        AudioFileFormat::OGG_VORBIS_320 => {
            ("ogg", 320_000, Quality::Higher, SPOTIFY_OGG_HEADER_END)
        }
        AudioFileFormat::OGG_VORBIS_160 => {
            ("ogg", 160_000, Quality::Standard, SPOTIFY_OGG_HEADER_END)
        }
        AudioFileFormat::OGG_VORBIS_96 => {
            ("ogg", 96_000, Quality::Standard, SPOTIFY_OGG_HEADER_END)
        }
        AudioFileFormat::MP3_320 => ("mp3", 320_000, Quality::Higher, 0),
        AudioFileFormat::MP3_256 => ("mp3", 256_000, Quality::Higher, 0),
        AudioFileFormat::MP3_160 | AudioFileFormat::MP3_160_ENC => {
            ("mp3", 160_000, Quality::Standard, 0)
        }
        AudioFileFormat::MP3_96 => ("mp3", 96_000, Quality::Standard, 0),
        _ => ("ogg", 160_000, Quality::Standard, SPOTIFY_OGG_HEADER_END),
    }
}

fn convert_lyrics(raw: SpotifyLyrics) -> Lyrics {
    let synced = raw.lyrics.sync_type == SyncType::LineSynced;
    let lines = raw
        .lyrics
        .lines
        .into_iter()
        .filter(|l| !l.words.trim().is_empty())
        .map(|l| {
            let start = if synced {
                l.start_time_ms.parse::<u64>().unwrap_or(0)
            } else {
                0
            };
            let end = l.end_time_ms.parse::<u64>().unwrap_or(0);
            LyricLine {
                time_ms: start,
                duration_ms: end.saturating_sub(start),
                text: l.words,
                words: Vec::new(),
                translation: None,
                romaji: None,
                is_duet_secondary: false,
                bg_text: None,
                bg_words: Vec::new(),
            }
        })
        .collect();
    Lyrics { lines }
}

#[cfg(test)]
mod tests {
    use super::*;
    use librespot_metadata::audio::AudioFiles;
    use std::collections::HashMap;

    #[test]
    fn picks_quality_and_ogg_offset() {
        let mut map = HashMap::new();
        map.insert(AudioFileFormat::OGG_VORBIS_96, FileId([1u8; 20]));
        map.insert(AudioFileFormat::OGG_VORBIS_160, FileId([2u8; 20]));
        map.insert(AudioFileFormat::OGG_VORBIS_320, FileId([3u8; 20]));
        let files = AudioFiles(map);

        let (fmt, _) = pick_file(&files, Quality::Higher).unwrap();
        assert_eq!(fmt, AudioFileFormat::OGG_VORBIS_320);
        let (ext, br, q, off) = describe_format(fmt);
        assert_eq!((ext, br, q, off), ("ogg", 320_000, Quality::Higher, 0xa7));

        let (fmt, _) = pick_file(&files, Quality::Standard).unwrap();
        assert_eq!(fmt, AudioFileFormat::OGG_VORBIS_160);
        let (ext, br, q, off) = describe_format(fmt);
        assert_eq!((ext, br, q, off), ("ogg", 160_000, Quality::Standard, 0xa7));

        // Lossless/HiRes gracefully resolves to 320 kbps Ogg (librespot ceiling).
        let (fmt, _) = pick_file(&files, Quality::Lossless).unwrap();
        assert_eq!(fmt, AudioFileFormat::OGG_VORBIS_320);
    }
}
