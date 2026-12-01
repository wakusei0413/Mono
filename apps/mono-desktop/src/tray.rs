//! System tray icon & context menu (via `tray-icon`).
//!
//! Created on the main UI thread so Windows dispatches tray messages through
//! GPUI's native event loop. Polled alongside SMTC in `MonoApp::pump_system`.

use mono_core::{Track, TrackKey};
use rust_i18n::t;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const ICON_PNG: &[u8] = include_bytes!("../assets/mono.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    ToggleMiniPlayer,
    ToggleDesktopLyrics,
    ToggleDesktopLyricsLock,
    TogglePlay,
    Next,
    Prev,
    Quit,
}

pub struct TrayController {
    tray: TrayIcon,
    now_playing_item: MenuItem,
    play_pause_item: MenuItem,
    prev_item: MenuItem,
    next_item: MenuItem,
    mini_item: MenuItem,
    lyrics_item: MenuItem,
    lock_lyrics_item: MenuItem,
    show_item: MenuItem,
    quit_item: MenuItem,
    id_show: MenuId,
    id_mini: MenuId,
    id_lyrics: MenuId,
    id_lock_lyrics: MenuId,
    id_toggle: MenuId,
    id_prev: MenuId,
    id_next: MenuId,
    id_quit: MenuId,
    shown_track: Option<TrackKey>,
    shown_playing: Option<bool>,
    shown_lyrics_state: Option<(bool, bool)>,
}

impl TrayController {
    pub fn new() -> Option<Self> {
        let icon = load_icon()?;

        let now_playing_item = MenuItem::new(
            format!("Mono · {}", t!("tray.nothing_playing")),
            false,
            None,
        );
        let play_pause_item = MenuItem::new(t!("tray.play_pause"), true, None);
        let prev_item = MenuItem::new(t!("tray.previous"), true, None);
        let next_item = MenuItem::new(t!("tray.next"), true, None);
        let mini_item = MenuItem::new(t!("tray.mini_player"), true, None);
        let lyrics_item = MenuItem::new(t!("tray.desktop_lyrics"), true, None);
        let lock_lyrics_item = MenuItem::new(t!("tray.lock_lyrics"), false, None);
        let show_item = MenuItem::new(t!("tray.show_window"), true, None);
        let quit_item = MenuItem::new(t!("tray.quit"), true, None);

        let id_show = show_item.id().clone();
        let id_mini = mini_item.id().clone();
        let id_lyrics = lyrics_item.id().clone();
        let id_lock_lyrics = lock_lyrics_item.id().clone();
        let id_toggle = play_pause_item.id().clone();
        let id_prev = prev_item.id().clone();
        let id_next = next_item.id().clone();
        let id_quit = quit_item.id().clone();

        let menu = Menu::new();
        let _ = menu.append(&now_playing_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&play_pause_item);
        let _ = menu.append(&prev_item);
        let _ = menu.append(&next_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&mini_item);
        let _ = menu.append(&lyrics_item);
        let _ = menu.append(&lock_lyrics_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&show_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit_item);

        let tray = match TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(t!("tray.tooltip"))
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .build()
        {
            Ok(t) => t,
            Err(e) => {
                log::warn!("system tray unavailable: {e}");
                return None;
            }
        };

        Some(Self {
            tray,
            now_playing_item,
            play_pause_item,
            prev_item,
            next_item,
            mini_item,
            lyrics_item,
            lock_lyrics_item,
            show_item,
            quit_item,
            id_show,
            id_mini,
            id_lyrics,
            id_lock_lyrics,
            id_toggle,
            id_prev,
            id_next,
            id_quit,
            shown_track: None,
            shown_playing: None,
            shown_lyrics_state: None,
        })
    }

    pub fn drain(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            match ev {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => actions.push(TrayAction::ShowWindow),
                _ => {}
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.id_show {
                actions.push(TrayAction::ShowWindow);
            } else if ev.id == self.id_mini {
                actions.push(TrayAction::ToggleMiniPlayer);
            } else if ev.id == self.id_lyrics {
                actions.push(TrayAction::ToggleDesktopLyrics);
            } else if ev.id == self.id_lock_lyrics {
                actions.push(TrayAction::ToggleDesktopLyricsLock);
            } else if ev.id == self.id_toggle {
                actions.push(TrayAction::TogglePlay);
            } else if ev.id == self.id_prev {
                actions.push(TrayAction::Prev);
            } else if ev.id == self.id_next {
                actions.push(TrayAction::Next);
            } else if ev.id == self.id_quit {
                actions.push(TrayAction::Quit);
            }
        }
        actions
    }

    pub fn sync_desktop_lyrics(&mut self, open: bool, locked: bool) {
        if self.shown_lyrics_state == Some((open, locked)) {
            return;
        }
        self.shown_lyrics_state = Some((open, locked));
        self.lock_lyrics_item.set_enabled(open);
        self.lock_lyrics_item.set_text(if locked {
            t!("tray.unlock_lyrics")
        } else {
            t!("tray.lock_lyrics")
        });
    }

    pub fn sync(&mut self, track: Option<&Track>, playing: bool) {
        let key = track.map(|t| t.key.clone());
        if key != self.shown_track {
            self.shown_track = key;
            let (tooltip, label) = match track {
                Some(t) => {
                    let artist = t.artist_names();
                    let summary = if artist.is_empty() {
                        t.name.clone()
                    } else {
                        format!("{} - {artist}", t.name)
                    };
                    (format!("Mono · {summary}"), summary)
                }
                None => (
                    t!("tray.tooltip").to_string(),
                    format!("Mono · {}", t!("tray.nothing_playing")),
                ),
            };
            let _ = self.tray.set_tooltip(Some(&tooltip));
            self.now_playing_item.set_text(label);
        }
        if self.shown_playing != Some(playing) {
            self.shown_playing = Some(playing);
            self.play_pause_item.set_text(if playing {
                t!("tray.pause")
            } else {
                t!("tray.play")
            });
        }
    }

    /// Re-apply all labels after a UI language change.
    pub fn retranslate(&mut self) {
        let _ = self.tray.set_tooltip(Some(t!("tray.tooltip")));
        self.now_playing_item
            .set_text(format!("Mono · {}", t!("tray.nothing_playing")));
        self.play_pause_item.set_text(t!("tray.play_pause"));
        self.prev_item.set_text(t!("tray.previous"));
        self.next_item.set_text(t!("tray.next"));
        self.mini_item.set_text(t!("tray.mini_player"));
        self.lyrics_item.set_text(t!("tray.desktop_lyrics"));
        self.show_item.set_text(t!("tray.show_window"));
        self.quit_item.set_text(t!("tray.quit"));
        // Force the next sync to rewrite the now-playing line and the
        // play/pause verb in the new language.
        self.shown_track = None;
        self.shown_playing = None;
        self.shown_lyrics_state = None;
    }
}

fn load_icon() -> Option<Icon> {
    let img = image::load_from_memory(ICON_PNG).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}
