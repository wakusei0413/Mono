//! Opening audio files from the system shell: launch arguments, handing them to
//! an instance that is already running, and the Windows "Open with" entries.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Files and folders passed on the command line (Explorer runs `mono.exe "%1"`).
pub fn launch_paths() -> Vec<PathBuf> {
    std::env::args_os()
        .skip(1)
        .filter(|arg| !arg.to_string_lossy().starts_with("--"))
        .filter_map(|arg| std::path::absolute(arg).ok())
        .filter(|path| path.exists())
        .collect()
}

/// Ask the running instance to open this process's launch files. It may still
/// be starting up, or busy with the other files of the same selection.
pub fn forward_to_running_instance() {
    let paths = launch_paths();
    if paths.is_empty() {
        return;
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let command = mono_runtime::Command::Open(paths.clone());
        let error = match rt.block_on(mono_runtime::ipc::send(command)) {
            Ok(reply) if reply["ok"] == true => return,
            Ok(reply) if reply["error"] != "player busy" => {
                log::warn!("running Mono refused to open files: {}", reply["error"]);
                return;
            }
            Ok(_) => "player busy".to_owned(),
            Err(e) => format!("{e:#}"),
        };
        if Instant::now() >= deadline {
            log::warn!("could not hand files to the running Mono: {error}");
            return;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

/// Page of the Windows settings app listing the formats Mono can open.
pub const DEFAULT_APPS_URL: &str = "ms-settings:defaultapps?registeredAppUser=Mono";

/// Debug builds leave the system alone unless the user flips a switch: they
/// open a console window and their path is not permanent.
pub const MANAGED_AT_STARTUP: bool = cfg!(windows) && !cfg!(debug_assertions);

#[cfg(windows)]
pub use registry::{claim_defaults, formats_opened_elsewhere, release_defaults, set_registered};

#[cfg(not(windows))]
mod unsupported {
    pub fn set_registered(_enabled: bool) -> Result<(), String> {
        Ok(())
    }
    pub fn claim_defaults() -> Result<(), String> {
        Ok(())
    }
    pub fn release_defaults() -> Result<(), String> {
        Ok(())
    }
    pub fn formats_opened_elsewhere() -> Vec<&'static str> {
        Vec::new()
    }
}
#[cfg(not(windows))]
pub use unsupported::*;

/// Per-user registration.
///
/// `set_registered` only offers Mono as a choice. `claim_defaults` also makes it
/// the default, but a format whose app the user once picked in Windows is
/// protected by the system: only the user can change it, in Windows settings.
#[cfg(windows)]
mod registry {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use rust_i18n::t;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW,
        RegSetKeyValueW,
    };
    use windows::Win32::UI::Shell::{
        ASSOCF_NONE, ASSOCSTR_PROGID, AssocQueryStringW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
        SHChangeNotify,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    const PROG_ID: &str = "Mono.AudioFile";
    const PROG_KEY: &str = r"Software\Classes\Mono.AudioFile";
    const CAPABILITIES: &str = r"Software\Mono\Capabilities";
    /// What each format's per-user default was before Mono took over.
    const PREVIOUS: &str = r"Software\Mono\PreviousDefaults";
    const REGISTERED_APPS: &str = r"Software\RegisteredApplications";

    fn open_with_key(ext: &str) -> String {
        format!(r"Software\Classes\.{ext}\OpenWithProgids")
    }

    fn class_key(ext: &str) -> String {
        format!(r"Software\Classes\.{ext}")
    }

    /// Every format Mono may have registered, even if FFmpeg has gone since.
    fn known_extensions() -> Vec<&'static str> {
        let mut exts = mono_provider_local::openable_extensions();
        for ext in mono_core::ffmpeg::AUDIO_EXTENSIONS {
            if !exts.contains(ext) {
                exts.push(ext);
            }
        }
        exts
    }

    fn get(key: &str, name: &str) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut size = std::mem::size_of_val(&buf) as u32;
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        }
        .is_ok()
        .then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
    }

    /// Set by every registry write that changed something.
    static CHANGED: AtomicBool = AtomicBool::new(false);

    /// Run one registration step at a time. Explorer rebuilds its icons when it
    /// is told about new associations, so only tell it when there are any.
    fn apply(step: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let result = step();
        if CHANGED.swap(false, Ordering::Relaxed) {
            unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
        }
        result
    }

    /// Register Mono and make it the per-user default of every format,
    /// remembering the previous defaults.
    pub fn claim_defaults() -> Result<(), String> {
        apply(|| {
            register()?;
            for ext in mono_provider_local::openable_extensions() {
                let key = class_key(ext);
                let current = get(&key, "").unwrap_or_default();
                if current != PROG_ID {
                    set(PREVIOUS, ext, &current)?;
                    set(&key, "", PROG_ID)?;
                }
            }
            Ok(())
        })
    }

    /// Give the formats back to the apps that had them before.
    pub fn release_defaults() -> Result<(), String> {
        apply(restore_defaults)
    }

    fn restore_defaults() -> Result<(), String> {
        for ext in known_extensions() {
            let key = class_key(ext);
            // Another app may have taken the format over since.
            if get(&key, "").as_deref() != Some(PROG_ID) {
                continue;
            }
            match get(PREVIOUS, ext).filter(|previous| !previous.is_empty()) {
                Some(previous) => set(&key, "", &previous)?,
                None => remove_value(&key, "")?,
            }
        }
        remove_tree(PREVIOUS)
    }

    /// Formats that a double-click still opens in another app.
    pub fn formats_opened_elsewhere() -> Vec<&'static str> {
        let mut exts = mono_provider_local::openable_extensions();
        exts.retain(|ext| {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let found = unsafe {
                AssocQueryStringW(
                    ASSOCF_NONE,
                    ASSOCSTR_PROGID,
                    &HSTRING::from(format!(".{ext}")),
                    PCWSTR::null(),
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                )
            };
            found.is_err()
                || String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]) != PROG_ID
        });
        exts
    }

    fn check(err: WIN32_ERROR) -> Result<(), String> {
        if err.is_ok() {
            CHANGED.store(true, Ordering::Relaxed);
        }
        if err.is_ok() || err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            Ok(())
        } else {
            Err(err.to_hresult().message())
        }
    }

    fn set(key: &str, name: &str, value: &str) -> Result<(), String> {
        if get(key, name).as_deref() == Some(value) {
            return Ok(());
        }
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(name),
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            )
        })
    }

    fn remove_value(key: &str, name: &str) -> Result<(), String> {
        check(unsafe {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name))
        })
    }

    fn remove_tree(key: &str) -> Result<(), String> {
        check(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) })
    }

    pub fn set_registered(enabled: bool) -> Result<(), String> {
        apply(if enabled { register } else { unregister })
    }

    fn register() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe.display();
        let icon = format!("\"{exe}\",0");
        set(PROG_KEY, "", &t!("settings.audio_file"))?;
        set(&format!(r"{PROG_KEY}\DefaultIcon"), "", &icon)?;
        set(
            &format!(r"{PROG_KEY}\shell\open\command"),
            "",
            &format!("\"{exe}\" \"%1\""),
        )?;
        set(CAPABILITIES, "ApplicationName", "Mono")?;
        set(CAPABILITIES, "ApplicationDescription", "Mono")?;
        set(CAPABILITIES, "ApplicationIcon", &icon)?;
        for ext in mono_provider_local::openable_extensions() {
            set(&open_with_key(ext), PROG_ID, "")?;
            set(
                &format!(r"{CAPABILITIES}\FileAssociations"),
                &format!(".{ext}"),
                PROG_ID,
            )?;
        }
        set(REGISTERED_APPS, "Mono", CAPABILITIES)
    }

    fn unregister() -> Result<(), String> {
        remove_value(REGISTERED_APPS, "Mono")?;
        restore_defaults()?;
        for ext in known_extensions() {
            remove_value(&open_with_key(ext), PROG_ID)?;
        }
        remove_tree(CAPABILITIES)?;
        remove_tree(PROG_KEY)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Registry::{
            HKEY, RegCloseKey, RegCreateKeyW, RegOverridePredefKey,
        };

        /// Runs against a scratch key standing in for HKCU, so the real
        /// associations of this machine are never touched.
        #[test]
        fn registers_and_removes_only_its_own_entries() {
            let scratch = format!(r"Software\Mono.Test.{}", std::process::id());
            let mut root = HKEY::default();
            unsafe {
                RegCreateKeyW(HKEY_CURRENT_USER, &HSTRING::from(&scratch), &mut root)
                    .ok()
                    .unwrap();
                RegOverridePredefKey(HKEY_CURRENT_USER, Some(root))
                    .ok()
                    .unwrap();
            }
            let mp3 = open_with_key("mp3");
            let run = || {
                set(&mp3, "Other.Player", "")?;
                set(r"Software\Classes\.mp3", "", "Other.Player")?;
                set(&class_key("flac"), "", "Other.Player")?;
                claim_defaults()?;
                CHANGED.store(false, Ordering::Relaxed);
                register()?;
                assert!(
                    !CHANGED.load(Ordering::Relaxed),
                    "unchanged entries were rewritten"
                );
                claim_defaults()?; // Must not forget the original defaults.
                let claimed = ["mp3", "flac", "wav"].map(|e| get(&class_key(e), ""));
                // Another player takes FLAC over afterwards.
                set(&class_key("flac"), "", "Third.Player")?;
                let command = get(&format!(r"{PROG_KEY}\shell\open\command"), "");
                let added = get(&mp3, PROG_ID).is_some();
                unregister()?;
                unregister()?; // Already gone: still fine.
                Ok::<_, String>((command, added, claimed))
            };
            let result = run();
            let left = (
                get(&mp3, PROG_ID),
                get(PROG_KEY, ""),
                get(REGISTERED_APPS, "Mono"),
                get(CAPABILITIES, "ApplicationName"),
            );
            let other = (
                get(&mp3, "Other.Player"),
                get(r"Software\Classes\.mp3", ""),
                get(&class_key("flac"), ""),
                get(&class_key("wav"), ""),
            );
            unsafe {
                let _ = RegOverridePredefKey(HKEY_CURRENT_USER, None);
                let _ = RegCloseKey(root);
            }
            remove_tree(&scratch).unwrap();

            let (command, added, claimed) = result.unwrap();
            assert_eq!(
                claimed,
                [const { Some(PROG_ID) }; 3].map(|v| v.map(str::to_owned))
            );
            assert!(command.unwrap().ends_with("\" \"%1\""));
            assert!(added);
            assert_eq!(left, (None, None, None, None));
            assert_eq!(
                other,
                (
                    Some(String::new()),
                    Some("Other.Player".into()),
                    Some("Third.Player".into()),
                    None
                )
            );
        }
    }
}
