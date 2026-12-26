use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::*;

use super::settings::SettingsWindow;

#[cfg(windows)]
use super::touchpad;

/// OS/window lifecycle and hardware integration state owned by `MonoApp`.
pub(super) struct SystemIntegration {
    /// System media controls (SMTC on Windows); `None` if unavailable.
    pub(super) media: Option<crate::media::MediaKeys>,
    /// System tray icon + context menu; `None` if unavailable.
    pub(super) tray: Option<crate::tray::TrayController>,
    /// System-wide global hotkeys; `None` if unavailable.
    pub(super) hotkeys: Option<crate::hotkeys::GlobalHotkeys>,
    pub(super) _touch: Option<crate::touch::WindowsTouch>,
    #[cfg(windows)]
    pub(super) touchpad: Option<touchpad::PlaybackSwipe>,
    /// Set to `true` when explicitly quitting (tray Exit / Ctrl+Q) so
    /// `on_window_should_close` allows the window to close.
    pub(super) force_quit: Rc<Cell<bool>>,
    /// Tracks whether the window was hidden to the tray.
    pub(super) window_hidden: Rc<Cell<bool>>,
    /// Tracks minimize/hide transitions for one-shot background memory trimming.
    pub(super) was_hidden: bool,
    /// True when the window was created with `show: false` (e.g. `--autostart`)
    /// so its first reveal applies GPUI's deferred `initial_placement` instead
    /// of flashing at `CW_USEDEFAULT` via `SW_SHOW`.
    pub(super) initial_show_pending: bool,
    /// Open standalone Settings window, if any (single-instance).
    pub(super) settings_window: Rc<Cell<Option<AnyWindowHandle>>>,
    /// The view in that window, to turn to one of its pages.
    pub(super) settings_view: Option<WeakEntity<SettingsWindow>>,
    /// Open standalone Accounts window, if any (single-instance).
    pub(super) accounts_window: Rc<Cell<Option<AnyWindowHandle>>>,
    pub(super) _system_poll: Task<()>,
}

#[cfg(target_os = "windows")]
pub(super) fn win32_hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(windows::Win32::Foundation::HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

pub(super) fn hide_window_to_tray(window: &mut Window, cx: &mut App) {
    #[cfg(target_os = "windows")]
    {
        let _ = cx;
        if let Some(hwnd) = win32_hwnd(window) {
            unsafe {
                // Async so Win32 doesn't synchronously re-enter `wnd_proc` while GPUI borrows `App`.
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindowAsync(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        cx.hide();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = cx;
        window.minimize_window();
    }
}

pub(super) fn show_window_from_tray(window: &mut Window, cx: &mut App) {
    #[cfg(target_os = "windows")]
    {
        if let Some(hwnd) = win32_hwnd(window) {
            use windows::Win32::UI::WindowsAndMessaging::{
                IsIconic, SW_RESTORE, SW_SHOW, ShowWindowAsync,
            };
            unsafe {
                let cmd = if IsIconic(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                };
                // Async so Win32 doesn't synchronously re-enter `wnd_proc` while GPUI borrows `App`.
                let _ = ShowWindowAsync(hwnd, cmd);
            }
        }
    }
    cx.activate(true);
    window.activate_window();
}

pub(super) fn is_window_hidden(window: &Window, hidden_flag: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        if let Some(hwnd) = win32_hwnd(window) {
            use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
            unsafe {
                return !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool();
            }
        }
    }
    let _ = window;
    hidden_flag
}

/// Ask the OS to reclaim unused working-set pages after caches have been trimmed.
pub(super) fn trim_process_working_set() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::System::Memory::{
            SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
}

#[cfg(windows)]
pub(super) fn glass_enabled() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    if crate::win7_compat::os_version().2 < 22621
        || std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION").is_ok_and(|v| v == "true" || v == "1")
    {
        return false;
    }
    let mut enabled = 0u32;
    let mut size = std::mem::size_of_val(&enabled) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut enabled).cast()),
            Some(&mut size),
        )
    };
    status.is_ok() && enabled == 1
}

#[cfg(not(windows))]
pub(super) fn glass_enabled() -> bool {
    false
}

pub(super) fn set_glass(window: &Window, enabled: bool) {
    window.set_background_appearance(if enabled {
        WindowBackgroundAppearance::MicaBackdrop
    } else {
        WindowBackgroundAppearance::Opaque
    });
}

/// Keep Windows DWM's light/dark backdrop tint (`DWMWA_USE_IMMERSIVE_DARK_MODE`)
/// in sync with Mono's active theme so Light Mode gets native Light Acrylic
/// instead of inheriting Dark Acrylic when Windows itself is in Dark Mode.
#[cfg(target_os = "windows")]
pub(super) fn sync_dwm_dark_mode(window: &Window, dark: bool) {
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let Some(hwnd) = win32_hwnd(window) else {
        return;
    };
    let enabled: i32 = i32::from(dark);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const enabled).cast(),
            std::mem::size_of_val(&enabled) as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) fn sync_dwm_dark_mode(_window: &Window, _dark: bool) {}
