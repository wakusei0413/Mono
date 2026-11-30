//! System-wide global hotkeys (via `global-hotkey`).
//!
//! Uses `Ctrl+Alt+<Key>` bindings so they never collide with Windows IME
//! switching (`Ctrl+Space`), system menus (`Alt+Space`), or common editor
//! shortcuts. Can be toggled on/off in Settings.

use std::collections::HashMap;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use rust_i18n::t;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    TogglePlay,
    PrevTrack,
    NextTrack,
    VolumeUp,
    VolumeDown,
    ToggleWindow,
}

pub fn shortcut_labels() -> Vec<(&'static str, String)> {
    vec![
        ("Ctrl + Alt + P", t!("hotkeys.play_pause").to_string()),
        ("Ctrl + Alt + ←", t!("hotkeys.previous").to_string()),
        ("Ctrl + Alt + →", t!("hotkeys.next").to_string()),
        ("Ctrl + Alt + ↑", t!("hotkeys.volume_up").to_string()),
        ("Ctrl + Alt + ↓", t!("hotkeys.volume_down").to_string()),
        ("Ctrl + Alt + M", t!("hotkeys.toggle_window").to_string()),
    ]
}

pub struct GlobalHotkeys {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    actions: HashMap<u32, HotkeyAction>,
    enabled: bool,
}

impl GlobalHotkeys {
    pub fn new(enabled: bool) -> Option<Self> {
        let manager = match GlobalHotKeyManager::new() {
            Ok(m) => m,
            Err(e) => {
                log::warn!("global hotkeys unavailable: {e}");
                return None;
            }
        };
        let mut this = Self {
            manager,
            registered: Vec::new(),
            actions: HashMap::new(),
            enabled: false,
        };
        if enabled {
            this.set_enabled(true);
        }
        Some(this)
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if enabled {
            let mods = Some(Modifiers::CONTROL | Modifiers::ALT);
            let specs = [
                (Code::KeyP, HotkeyAction::TogglePlay),
                (Code::ArrowLeft, HotkeyAction::PrevTrack),
                (Code::ArrowRight, HotkeyAction::NextTrack),
                (Code::ArrowUp, HotkeyAction::VolumeUp),
                (Code::ArrowDown, HotkeyAction::VolumeDown),
                (Code::KeyM, HotkeyAction::ToggleWindow),
            ];
            for (code, action) in specs {
                let hk = HotKey::new(mods, code);
                match self.manager.register(hk) {
                    Ok(()) => {
                        self.actions.insert(hk.id(), action);
                        self.registered.push(hk);
                    }
                    Err(e) => log::warn!("failed to register global hotkey {code:?}: {e}"),
                }
            }
        } else {
            for hk in self.registered.drain(..) {
                let _ = self.manager.unregister(hk);
            }
            self.actions.clear();
        }
    }

    pub fn drain(&self) -> Vec<HotkeyAction> {
        let mut out = Vec::new();
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.state == HotKeyState::Pressed
                && let Some(&action) = self.actions.get(&ev.id)
            {
                out.push(action);
            }
        }
        out
    }
}

impl Drop for GlobalHotkeys {
    fn drop(&mut self) {
        self.set_enabled(false);
    }
}
