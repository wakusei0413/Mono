//! System media controls: Windows SMTC (media keys, lock screen, taskbar
//! flyout), macOS Now Playing and Linux MPRIS through `souvlaki`.

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use gpui_kit::Window;
use mono_audio::{PlaybackState, Status};
use mono_core::{Track, TrackKey};
#[cfg(target_os = "windows")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};

pub use souvlaki::SeekDirection;

pub struct MediaKeys {
    controls: MediaControls,
    events: Receiver<MediaControlEvent>,
    shown_track: Option<TrackKey>,
    /// (state kind, position in 2s buckets) last published.
    shown_playback: Option<(u8, u64)>,
}

impl MediaKeys {
    pub fn new(window: &Window) -> Option<Self> {
        // Windows SMTC (`souvlaki`) relies on WinRT APIs introduced in Windows 10;
        // on Windows 7/8 skip SMTC cleanly while keeping Win32 global hotkeys active.
        if crate::win7_compat::is_legacy_windows() {
            log::info!("skipping WinRT SMTC on legacy Windows; Win32 media hotkeys remain active");
            return None;
        }
        #[cfg(target_os = "windows")]
        let hwnd = match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut std::ffi::c_void),
            _ => None,
        };
        #[cfg(not(target_os = "windows"))]
        let hwnd = {
            let _ = window;
            None
        };

        let config = PlatformConfig {
            display_name: "Mono",
            dbus_name: "mono",
            hwnd,
        };
        let mut controls = match MediaControls::new(config) {
            Ok(c) => c,
            Err(e) => {
                log::warn!("system media controls unavailable: {e:?}");
                return None;
            }
        };
        let (tx, rx) = channel();
        if let Err(e) = controls.attach(move |event| {
            let _ = tx.send(event);
        }) {
            log::warn!("system media controls: attach failed: {e:?}");
            return None;
        }
        Some(Self {
            controls,
            events: rx,
            shown_track: None,
            shown_playback: None,
        })
    }

    pub fn drain(&self) -> Vec<MediaControlEvent> {
        self.events.try_iter().collect()
    }

    /// Publish the current track and playback state (cheap when unchanged).
    pub fn sync(&mut self, track: Option<&Track>, status: &Status) {
        let key = track.map(|t| t.key.clone());
        if key != self.shown_track {
            self.shown_track = key;
            self.shown_playback = None;
            if let Some(t) = track {
                let artist = t.artist_names();
                let cover = t.album.cover_url.as_deref().map(smtc_cover_url);
                let _ = self.controls.set_metadata(MediaMetadata {
                    title: Some(&t.name),
                    artist: Some(&artist),
                    album: Some(&t.album.name),
                    cover_url: cover.as_deref(),
                    duration: Some(Duration::from_millis(t.duration_ms)),
                });
            }
        }

        let progress = Some(MediaPosition(status.position));
        let (kind, playback) = match (&status.state, track.is_some()) {
            (_, false) => (0, MediaPlayback::Stopped),
            (PlaybackState::Playing | PlaybackState::Loading, _) => {
                (1, MediaPlayback::Playing { progress })
            }
            _ => (2, MediaPlayback::Paused { progress }),
        };
        let stamp = (kind, status.position.as_secs() / 2);
        if self.shown_playback != Some(stamp) {
            self.shown_playback = Some(stamp);
            let _ = self.controls.set_playback(playback);
        }
    }
}

/// Format a track cover URL for OS media controls (300x300 square crop where supported).
fn smtc_cover_url(u: &str) -> String {
    if u.contains("music.126.net") || u.contains("music.163.com") {
        let base = u.split('?').next().unwrap_or(u);
        format!("{base}?param=300y300")
    } else if u.contains("hdslb.com") && !u.contains('?') {
        let base = u.split('@').next().unwrap_or(u);
        format!("{base}@300w_300h_1c.jpg")
    } else if u.starts_with("http://") || u.starts_with("https://") || u.starts_with("file://") {
        u.to_string()
    } else {
        format!("file:///{}", u.replace('\\', "/"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smtc_cover_url_crops_netease_and_bilibili() {
        assert_eq!(
            smtc_cover_url("https://p1.music.126.net/abc/123.jpg"),
            "https://p1.music.126.net/abc/123.jpg?param=300y300"
        );
        assert_eq!(
            smtc_cover_url("https://i0.hdslb.com/bfs/archive/abc.jpg"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg@300w_300h_1c.jpg"
        );
        assert_eq!(
            smtc_cover_url("https://i0.hdslb.com/bfs/archive/abc.jpg@640w_400h.webp"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg@300w_300h_1c.jpg"
        );
        assert_eq!(
            smtc_cover_url("C:\\Music\\cover.png"),
            "file:///C:/Music/cover.png"
        );
    }
}
