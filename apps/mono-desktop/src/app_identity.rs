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

    let icon = mono_core::storage::data_dir().join("mono.png");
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

#[cfg(not(windows))]
pub fn register() {}
