//! System-wide global hotkeys (via `global-hotkey`).
//!
//! Defaults are `Ctrl+Alt+<Key>` so they never collide with Windows IME
//! switching (`Ctrl+Space`), system menus (`Alt+Space`), or common editor
//! shortcuts. Every action can be rebound or cleared in Settings; overrides are
//! persisted in `Settings::hotkey_bindings`.

use std::collections::{BTreeMap, HashMap};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui_kit::Keystroke;
use rust_i18n::t;

/// Persisted overrides: action key -> hotkey string (empty = no shortcut).
/// Actions without an entry use their default.
pub type Bindings = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    TogglePlay,
    PrevTrack,
    NextTrack,
    VolumeUp,
    VolumeDown,
    ToggleWindow,
}

impl HotkeyAction {
    pub const ALL: [Self; 6] = [
        Self::TogglePlay,
        Self::PrevTrack,
        Self::NextTrack,
        Self::VolumeUp,
        Self::VolumeDown,
        Self::ToggleWindow,
    ];

    /// Stable key used in the persisted settings.
    pub fn key(self) -> &'static str {
        match self {
            Self::TogglePlay => "play_pause",
            Self::PrevTrack => "previous",
            Self::NextTrack => "next",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
            Self::ToggleWindow => "toggle_window",
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::TogglePlay => t!("hotkeys.play_pause"),
            Self::PrevTrack => t!("hotkeys.previous"),
            Self::NextTrack => t!("hotkeys.next"),
            Self::VolumeUp => t!("hotkeys.volume_up"),
            Self::VolumeDown => t!("hotkeys.volume_down"),
            Self::ToggleWindow => t!("hotkeys.toggle_window"),
        }
        .into_owned()
    }

    pub fn default_hotkey(self) -> HotKey {
        let code = match self {
            Self::TogglePlay => Code::KeyP,
            Self::PrevTrack => Code::ArrowLeft,
            Self::NextTrack => Code::ArrowRight,
            Self::VolumeUp => Code::ArrowUp,
            Self::VolumeDown => Code::ArrowDown,
            Self::ToggleWindow => Code::KeyM,
        };
        HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), code)
    }

    /// The effective hotkey, or `None` when the user cleared it.
    pub fn hotkey(self, bindings: &Bindings) -> Option<HotKey> {
        match bindings.get(self.key()) {
            None => Some(self.default_hotkey()),
            Some(raw) if raw.is_empty() => None,
            Some(raw) => Some(raw.parse().unwrap_or_else(|e| {
                log::warn!("invalid hotkey {raw:?} for {}: {e}", self.key());
                self.default_hotkey()
            })),
        }
    }

    /// The value to persist for `hotkey`; `None` when it is the default.
    pub fn override_for(self, hotkey: Option<HotKey>) -> Option<String> {
        match hotkey {
            Some(hk) if hk == self.default_hotkey() => None,
            Some(hk) => Some(hk.to_string()),
            None => Some(String::new()),
        }
    }
}

/// Another action already using `hotkey`.
pub fn conflict(action: HotkeyAction, hotkey: HotKey, bindings: &Bindings) -> Option<HotkeyAction> {
    HotkeyAction::ALL
        .into_iter()
        .find(|other| *other != action && other.hotkey(bindings) == Some(hotkey))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureError {
    /// A plain key would be swallowed in every other app.
    NeedsModifier,
    /// Not a key that can be registered, or one the system needs (Alt+F4).
    Unsupported,
}

/// Converts a key press recorded in the settings window into a hotkey.
pub fn from_keystroke(keystroke: &Keystroke) -> Result<HotKey, CaptureError> {
    let m = &keystroke.modifiers;
    let mut mods = Modifiers::empty();
    mods.set(Modifiers::CONTROL, m.control);
    mods.set(Modifiers::ALT, m.alt);
    mods.set(Modifiers::SHIFT, m.shift);
    mods.set(Modifiers::META, m.platform);

    let code = if let Some(code) = pressed_numpad_key(&keystroke.key) {
        code
    } else {
        // GPUI reports Shift+1 as "!" without the shift modifier.
        let key = match unshifted(&keystroke.key) {
            Some(base) => {
                mods |= Modifiers::SHIFT;
                base
            }
            None => keystroke.key.as_str(),
        };
        key.parse::<HotKey>()
            .map_err(|_| CaptureError::Unsupported)?
            .key
    };

    if !mods.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META)
        && !is_function_key(code)
    {
        return Err(CaptureError::NeedsModifier);
    }
    if code == Code::F4 && mods == Modifiers::ALT {
        return Err(CaptureError::Unsupported);
    }
    Ok(HotKey::new(Some(mods), code))
}

fn is_function_key(code: Code) -> bool {
    code.to_string()
        .strip_prefix('F')
        .is_some_and(|n| n.parse::<u8>().is_ok())
}

fn unshifted(key: &str) -> Option<&'static str> {
    Some(match key {
        "!" => "1",
        "@" => "2",
        "#" => "3",
        "$" => "4",
        "%" => "5",
        "^" => "6",
        "&" => "7",
        "*" => "8",
        "(" => "9",
        ")" => "0",
        "_" => "-",
        "+" => "=",
        "{" => "[",
        "}" => "]",
        "|" => "\\",
        ":" => ";",
        "\"" => "'",
        "<" => ",",
        ">" => ".",
        "?" => "/",
        "~" => "`",
        _ => return None,
    })
}

/// GPUI reports numpad keys as plain characters, but Windows registers them as
/// separate virtual keys, so look at which physical key is down.
#[cfg(windows)]
fn pressed_numpad_key(key: &str) -> Option<Code> {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    let (vk, code) = match key {
        "0" => (0x60, Code::Numpad0),
        "1" => (0x61, Code::Numpad1),
        "2" => (0x62, Code::Numpad2),
        "3" => (0x63, Code::Numpad3),
        "4" => (0x64, Code::Numpad4),
        "5" => (0x65, Code::Numpad5),
        "6" => (0x66, Code::Numpad6),
        "7" => (0x67, Code::Numpad7),
        "8" => (0x68, Code::Numpad8),
        "9" => (0x69, Code::Numpad9),
        "*" => (0x6A, Code::NumpadMultiply),
        "+" => (0x6B, Code::NumpadAdd),
        "-" => (0x6D, Code::NumpadSubtract),
        "." => (0x6E, Code::NumpadDecimal),
        "/" => (0x6F, Code::NumpadDivide),
        _ => return None,
    };
    // SAFETY: reads this thread's key state; no pointers involved.
    (unsafe { GetKeyState(vk) } < 0).then_some(code)
}

#[cfg(not(windows))]
fn pressed_numpad_key(_: &str) -> Option<Code> {
    None
}

fn modifier_labels(control: bool, alt: bool, shift: bool, meta: bool) -> Vec<String> {
    let meta_name = if cfg!(target_os = "macos") {
        "Cmd"
    } else if cfg!(windows) {
        "Win"
    } else {
        "Super"
    };
    [
        (control, "Ctrl"),
        (alt, "Alt"),
        (shift, "Shift"),
        (meta, meta_name),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .map(|(_, name)| name.to_string())
    .collect()
}

/// Display text such as `Ctrl + Alt + P`.
pub fn display(hotkey: HotKey) -> String {
    let mut parts = modifier_labels(
        hotkey.mods.contains(Modifiers::CONTROL),
        hotkey.mods.contains(Modifiers::ALT),
        hotkey.mods.contains(Modifiers::SHIFT),
        hotkey.mods.contains(Modifiers::META),
    );
    parts.push(key_label(hotkey.key));
    parts.join(" + ")
}

/// Display text for the modifiers held so far while recording (`Ctrl + Alt + …`).
pub fn display_partial(m: &gpui_kit::Modifiers) -> Option<String> {
    let mut parts = modifier_labels(m.control, m.alt, m.shift, m.platform);
    if parts.is_empty() {
        return None;
    }
    parts.push("…".into());
    Some(parts.join(" + "))
}

fn key_label(code: Code) -> String {
    let symbol = match code {
        Code::ArrowLeft => "←",
        Code::ArrowRight => "→",
        Code::ArrowUp => "↑",
        Code::ArrowDown => "↓",
        Code::Minus => "-",
        Code::Equal => "=",
        Code::BracketLeft => "[",
        Code::BracketRight => "]",
        Code::Backslash => "\\",
        Code::Semicolon => ";",
        Code::Quote => "'",
        Code::Comma => ",",
        Code::Period => ".",
        Code::Slash => "/",
        Code::Backquote => "`",
        Code::NumpadMultiply => "Num *",
        Code::NumpadAdd => "Num +",
        Code::NumpadSubtract => "Num -",
        Code::NumpadDecimal => "Num .",
        Code::NumpadDivide => "Num /",
        _ => "",
    };
    if !symbol.is_empty() {
        return symbol.to_string();
    }
    let name = code.to_string();
    if let Some(n) = name.strip_prefix("Numpad") {
        return format!("Num {n}");
    }
    name.strip_prefix("Key")
        .or_else(|| name.strip_prefix("Digit"))
        .unwrap_or(&name)
        .to_string()
}

pub struct GlobalHotkeys {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    actions: HashMap<u32, HotkeyAction>,
    /// Bindings currently registered; `None` while disabled.
    applied: Option<Bindings>,
    failed: Vec<HotkeyAction>,
}

impl GlobalHotkeys {
    pub fn new() -> Option<Self> {
        match GlobalHotKeyManager::new() {
            Ok(manager) => Some(Self {
                manager,
                registered: Vec::new(),
                actions: HashMap::new(),
                applied: None,
                failed: Vec::new(),
            }),
            Err(e) => {
                log::warn!("global hotkeys unavailable: {e}");
                None
            }
        }
    }

    /// Registers exactly `bindings` (`None` = nothing). A no-op when unchanged.
    pub fn apply(&mut self, bindings: Option<&Bindings>) {
        if self.applied.as_ref() == bindings {
            return;
        }
        for hk in self.registered.drain(..) {
            let _ = self.manager.unregister(hk);
        }
        self.actions.clear();
        self.failed.clear();
        self.applied = bindings.cloned();
        let Some(bindings) = bindings else {
            return;
        };
        for action in HotkeyAction::ALL {
            let Some(hk) = action.hotkey(bindings) else {
                continue;
            };
            match self.manager.register(hk) {
                Ok(()) => {
                    self.actions.insert(hk.id(), action);
                    self.registered.push(hk);
                }
                Err(e) => {
                    log::warn!("failed to register global hotkey {hk}: {e}");
                    self.failed.push(action);
                }
            }
        }
    }

    /// Actions whose hotkey is taken by another program.
    pub fn failed(&self) -> &[HotkeyAction] {
        &self.failed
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
        self.apply(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(raw: &'static str) -> Result<HotKey, CaptureError> {
        from_keystroke(&Keystroke::parse(raw).unwrap())
    }

    #[test]
    fn captures_and_displays_combinations() {
        for (raw, shown) in [
            ("ctrl-alt-p", "Ctrl + Alt + P"),
            ("ctrl-shift-left", "Ctrl + Shift + ←"),
            ("ctrl-!", "Ctrl + Shift + 1"),
            ("alt-`", "Alt + `"),
            ("ctrl-pageup", "Ctrl + PageUp"),
            ("ctrl-space", "Ctrl + Space"),
            ("f9", "F9"),
        ] {
            assert_eq!(display(capture(raw).unwrap()), shown, "{raw}");
        }
    }

    #[test]
    fn rejects_plain_keys_and_system_combinations() {
        assert_eq!(capture("p"), Err(CaptureError::NeedsModifier));
        assert_eq!(capture("shift-p"), Err(CaptureError::NeedsModifier));
        assert_eq!(capture("space"), Err(CaptureError::NeedsModifier));
        assert_eq!(capture("alt-f4"), Err(CaptureError::Unsupported));
        assert_eq!(capture("ctrl-menu"), Err(CaptureError::Unsupported));
    }

    #[test]
    fn overrides_round_trip_through_settings() {
        let action = HotkeyAction::TogglePlay;
        assert_eq!(action.override_for(Some(action.default_hotkey())), None);
        for raw in ["ctrl-shift-k", "ctrl-,", "alt-]", "f13", "ctrl-delete"] {
            let hk = capture(raw).unwrap();
            let bindings =
                Bindings::from([(action.key().into(), action.override_for(Some(hk)).unwrap())]);
            assert_eq!(action.hotkey(&bindings), Some(hk), "{raw}");
        }
        let cleared = Bindings::from([(action.key().into(), action.override_for(None).unwrap())]);
        assert_eq!(action.hotkey(&cleared), None);
        let broken = Bindings::from([(action.key().into(), "nonsense+".into())]);
        assert_eq!(action.hotkey(&broken), Some(action.default_hotkey()));
    }

    #[test]
    fn detects_conflicts_with_other_actions_only() {
        let next = HotkeyAction::NextTrack;
        let play = HotkeyAction::TogglePlay;
        let hk = next.default_hotkey();
        assert_eq!(conflict(play, hk, &Bindings::new()), Some(next));
        assert_eq!(conflict(next, hk, &Bindings::new()), None);
        let cleared = Bindings::from([(next.key().into(), String::new())]);
        assert_eq!(conflict(play, hk, &cleared), None);
    }
}
