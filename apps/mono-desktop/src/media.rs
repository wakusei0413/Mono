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
                let cover = t.album.cover_url.as_deref().map(|u| {
                    if u.contains("music.126.net") || u.contains("music.163.com") {
                        format!("{u}?param=300y300")
                    } else if u.starts_with("http://")
                        || u.starts_with("https://")
                        || u.starts_with("file://")
                    {
                        u.to_string()
                    } else {
                        format!("file:///{}", u.replace('\\', "/"))
                    }
                });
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
