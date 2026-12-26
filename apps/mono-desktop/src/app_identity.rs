//! Give the unpackaged app an identity Windows can display.
//!
//! The system media flyout (SMTC) shows "未知应用" for a process without an
//! AppUserModelID. We set an explicit AUMID before any window is created and
//! register its display name and icon under HKCU, which is how unpackaged
//! Win32 apps are named in the media flyout and notifications.

#[cfg(windows)]
pub fn register() {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    use windows::core::HSTRING;

    const KEY: &str = r"Software\Classes\AppUserModelId\Mono.Desktop";

    let icon = mono_core::storage::data_dir().join("mono-turntable.png");
    let embedded = include_bytes!("../assets/mono.png");
    let needs_write = std::fs::read(&icon).map_or(true, |existing| existing != embedded);
    if needs_write {
        let _ = std::fs::write(&icon, embedded);
    }

    let set = |name: &str, value: &str| {
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let err = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(KEY),
                &HSTRING::from(name),
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            )
        };
        if err.is_err() {
            log::warn!("app identity: failed to set {name}: {err:?}");
        }
    };
    set("DisplayName", "Mono");
    set("IconUri", &icon.to_string_lossy());

    if let Err(e) =
        unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(crate::updater::AUMID)) }
    {
        log::warn!("app identity: {e}");
    }
}

#[cfg(windows)]
pub fn set_window_icons(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW, PostMessageW, WM_SETICON,
    };
    use windows::core::PCWSTR;

    // winresource embeds the application's icon group as resource 1.
    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
        return;
    };
    for (kind, size) in [(ICON_BIG, 48), (ICON_SMALL, 24)] {
        // Shared resource handles stay valid after the window finishes opening.
        unsafe {
            match LoadImageW(
                Some(module.into()),
                PCWSTR(1 as _),
                IMAGE_ICON,
                size,
                size,
                LR_SHARED,
            ) {
                Ok(icon) => {
                    let _ = PostMessageW(
                        Some(hwnd),
                        WM_SETICON,
                        WPARAM(kind as usize),
                        LPARAM(icon.0 as isize),
                    );
                }
                Err(err) => log::warn!("loading Mono window icon: {err}"),
            }
        }
    }
}

#[cfg(not(windows))]
pub fn register() {}
