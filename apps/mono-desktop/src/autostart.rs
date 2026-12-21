//! Launch Mono at Windows sign-in.
//!
//! Uses the per-user `Run` registry key so no administrator rights are needed.
//! Velopack-installed builds point at the stable `Update.exe` launcher (which
//! survives app updates) and forward `--autostart` so Mono starts quietly in
//! the tray instead of opening a window on the desktop.

/// True when this process was launched by the OS at sign-in.
pub fn launched_at_boot() -> bool {
    std::env::args().skip(1).any(|arg| arg == "--autostart")
}

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE_NAME: &str = "Mono";

/// Enable or disable launch-at-sign-in. Returns an error string on failure so
/// the UI can surface it; ERROR_FILE_NOT_FOUND while deleting means "already
/// disabled" and is treated as success.
#[cfg(windows)]
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
    };
    use windows::core::HSTRING;

    // Debug builds on Windows use the console subsystem so `cargo run` prints
    // logs to the terminal. Never let them write (or overwrite/delete) the
    // per-user `Run` key, or Windows will spawn a black console window on
    // sign-in instead of launching the installed GUI build silently.
    if cfg!(debug_assertions) {
        log::debug!("autostart: skipping Run registry update in debug build (enabled={enabled})");
        return Ok(());
    }

    const ERROR_FILE_NOT_FOUND: u32 = 2;

    unsafe {
        let result = if enabled {
            let command = launch_command();
            let data: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from(VALUE_NAME),
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            )
        } else {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from(VALUE_NAME),
            )
        };
        if result.is_err() && (enabled || result.0 != ERROR_FILE_NOT_FOUND) {
            return Err(format!("registry error {}: {result:?}", result.0));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_enabled(_enabled: bool) -> Result<(), String> {
    Ok(())
}

/// Command stored in the Run key. Installed builds use Velopack's launcher so
/// the entry keeps working after the app updates itself to a new version dir.
#[cfg(windows)]
fn launch_command() -> String {
    use velopack::locator::{self, LocationContext};

    if let Ok(loc) = locator::auto_locate_app_manifest(LocationContext::FromCurrentExe) {
        let updater = loc.get_update_path();
        if updater.exists() {
            let main = loc.get_main_exe_path();
            let name = main.file_name().unwrap_or_default().to_string_lossy();
            // Velopack 1.x Update.exe syntax: `start <exe> -- <app args>`.
            return format!(
                "\"{}\" start \"{}\" -- --autostart",
                updater.display(),
                name
            );
        }
    }

    // Unpacked / dev build: launch the running executable directly.
    let exe = std::env::current_exe().unwrap_or_else(|_| "mono.exe".into());
    format!("\"{}\" --autostart", exe.display())
}

/// Apply the persisted preference at startup so the entry is created on first
/// run and its command is refreshed after an update moves the installed exe.
pub fn sync(enabled: bool) -> Result<(), String> {
    set_enabled(enabled)
}
