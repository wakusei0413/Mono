//! Single-instance guard scoped to `mono_core::storage::data_dir()`.
//!
//! Prevents concurrent instances from racing on SQLite / WebView2 profiles
//! (especially during auto-update restarts or double-launching from shortcuts),
//! while still allowing separate `MONO_DATA_DIR` test instances to run
//! side-by-side.

/// Holds the OS single-instance lock for the lifetime of the process.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

fn mutex_name() -> String {
    // Stable FNV-1a hash of the canonicalized data dir so distinct
    // `MONO_DATA_DIR` profiles do not block each other.
    let dir = mono_core::storage::data_dir();
    let norm = dir
        .canonicalize()
        .unwrap_or(dir)
        .to_string_lossy()
        .to_lowercase();
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in norm.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("Local\\Mono.Desktop.Instance.{hash:016x}")
}

/// Try to claim the single-instance lock. Returns `None` if another instance
/// for the same data directory is already running (after attempting to bring
/// its window to the foreground).
#[cfg(windows)]
pub fn acquire() -> Option<SingleInstanceGuard> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::HSTRING;

    let name = mutex_name();
    let handle = unsafe { CreateMutexW(None, false, &HSTRING::from(&name)) }.ok()?;
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        log::info!("another Mono instance is already running ({name}); focusing it and exiting");
        focus_existing_window();
        unsafe {
            let _ = CloseHandle(handle);
        }
        return None;
    }
    Some(SingleInstanceGuard { handle })
}

#[cfg(windows)]
fn focus_existing_window() {
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsIconic, SW_RESTORE, SW_SHOW,
        SetForegroundWindow, ShowWindow,
    };
    use windows::core::{BOOL, PWSTR};

    struct Search {
        self_pid: u32,
        self_exe: String,
    }

    let self_exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_else(|| "mono.exe".to_string());

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let search = &*(lparam.0 as *const Search);
            // Skip owned tool/popup windows.
            if GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid()) {
                return BOOL(1);
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == search.self_pid {
                return BOOL(1);
            }
            let Ok(proc_handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return BOOL(1);
            };
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                proc_handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(proc_handle);
            if !ok {
                return BOOL(1);
            }
            let path = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
            let matches = std::path::Path::new(&path)
                .file_name()
                .is_some_and(|n| n.to_string_lossy() == search.self_exe);
            if !matches {
                return BOOL(1);
            }
            let cmd = if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(hwnd, cmd);
            let _ = SetForegroundWindow(hwnd);
            BOOL(0) // Stop enumerating once restored.
        }
    }

    let search = Search {
        self_pid: std::process::id(),
        self_exe,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&search as *const Search as isize));
    }
}

#[cfg(not(windows))]
pub fn acquire() -> Option<SingleInstanceGuard> {
    let _ = mutex_name();
    Some(SingleInstanceGuard {})
}
