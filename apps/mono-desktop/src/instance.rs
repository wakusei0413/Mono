//! Global single-instance guard for Mono.
//!
//! Only one Mono desktop instance is allowed to run at a time regardless of
//! launch source (installed binary, shortcut, debug build, or different data
//! directory). Launching a second instance focuses/restores the existing main
//! window and exits immediately.
//!
//! Set `MONO_ALLOW_MULTIPLE=1` explicitly only for isolated dev/test runs.

/// Holds the OS single-instance lock (and wake event) for the lifetime of the process.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    mutex: windows::Win32::Foundation::HANDLE,
    #[cfg(windows)]
    activate_event: Option<windows::Win32::Foundation::HANDLE>,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.mutex);
            if let Some(ev) = self.activate_event {
                let _ = windows::Win32::Foundation::CloseHandle(ev);
            }
        }
    }
}

#[cfg(windows)]
const GLOBAL_MUTEX: &str = "Local\\Mono.Desktop.SingleInstance";
#[cfg(windows)]
const ACTIVATE_EVENT: &str = "Local\\Mono.Desktop.SingleInstance.Activate";
#[cfg(windows)]
const MAIN_WINDOW_PROP: windows::core::PCWSTR = windows::core::w!("Mono.Desktop.MainWindow");

#[cfg(windows)]
static ACTIVATE_HANDLE: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[cfg(windows)]
fn mutex_name() -> String {
    if std::env::var("MONO_ALLOW_MULTIPLE").is_ok_and(|v| v == "1") {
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
        return format!("Local\\Mono.Desktop.Instance.{hash:016x}");
    }
    GLOBAL_MUTEX.to_string()
}

/// Try to claim the single-instance lock. Returns `None` if another Mono
/// instance is already running (after restoring/focusing its main window).
#[cfg(windows)]
pub fn acquire() -> Option<SingleInstanceGuard> {
    use std::sync::atomic::Ordering;
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, SetEvent,
    };
    use windows::core::HSTRING;

    let name = mutex_name();
    let allow_multiple = name != GLOBAL_MUTEX;
    let mutex = unsafe { CreateMutexW(None, false, &HSTRING::from(&name)) }.ok()?;
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists || (!allow_multiple && focus_existing_window()) {
        log::info!("another Mono instance is already running ({name}); focusing it and exiting");
        if already_exists {
            focus_existing_window();
        }
        if let Ok(ev) =
            unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(ACTIVATE_EVENT)) }
        {
            unsafe {
                let _ = SetEvent(ev);
                let _ = CloseHandle(ev);
            }
        }
        unsafe {
            let _ = CloseHandle(mutex);
        }
        return None;
    }

    let activate_event = if name == GLOBAL_MUTEX {
        unsafe { CreateEventW(None, false, false, &HSTRING::from(ACTIVATE_EVENT)) }.ok()
    } else {
        None
    };
    if let Some(ev) = activate_event {
        ACTIVATE_HANDLE.store(ev.0 as isize, Ordering::Relaxed);
    }

    Some(SingleInstanceGuard {
        mutex,
        activate_event,
    })
}

/// Tag the main application window so a second instance can reliably locate
/// and restore it (ignoring tray helper windows, WebView2 hosts, and popups).
#[cfg(windows)]
pub fn register_main_window(window: &gpui_kit::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::Win32::UI::WindowsAndMessaging::SetPropW;

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(h.hwnd.get() as *mut _);
    unsafe {
        let _ = SetPropW(hwnd, MAIN_WINDOW_PROP, Some(HANDLE(1 as _)));
    }
}

/// Returns `true` if a second instance requested this window to come forward.
#[cfg(windows)]
pub fn poll_activate_request() -> bool {
    use std::sync::atomic::Ordering;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::WaitForSingleObject;

    let raw = ACTIVATE_HANDLE.load(Ordering::Relaxed);
    if raw == 0 {
        return false;
    }
    let handle = HANDLE(raw as *mut _);
    unsafe { WaitForSingleObject(handle, 0) == WAIT_OBJECT_0 }
}

#[cfg(windows)]
fn focus_existing_window() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetPropW,
        GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
        SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };
    use windows::core::{BOOL, PWSTR};

    struct Search {
        self_pid: u32,
        tagged: Option<(HWND, u32)>,
        fallback: Option<(HWND, u32)>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(lparam.0 as *mut Search);
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == search.self_pid {
                return BOOL(1);
            }

            // Primary match: explicitly tagged Mono main window (works regardless of exe path/name).
            if !GetPropW(hwnd, MAIN_WINDOW_PROP).is_invalid() {
                search.tagged = Some((hwnd, pid));
                return BOOL(0);
            }

            // Fallback match for an older running Mono build without the prop:
            // unowned app window belonging to a `mono*.exe` process.
            if search.fallback.is_some() {
                return BOOL(1);
            }
            if GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid()) {
                return BOOL(1);
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) != 0 || (ex & WS_EX_APPWINDOW.0) == 0 {
                return BOOL(1);
            }
            if !IsIconic(hwnd).as_bool() {
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_err()
                    || (rect.right - rect.left) < 400
                    || (rect.bottom - rect.top) < 300
                {
                    return BOOL(1);
                }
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
            let is_mono_exe = std::path::Path::new(&path).file_stem().is_some_and(|stem| {
                let s = stem.to_string_lossy();
                s == "mono" || s.starts_with("mono.") || s.starts_with("mono-")
            });
            if is_mono_exe {
                search.fallback = Some((hwnd, pid));
            }
            BOOL(1)
        }
    }

    let mut search = Search {
        self_pid: std::process::id(),
        tagged: None,
        fallback: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut search as *mut Search as isize));
        if let Some((hwnd, pid)) = search.tagged.or(search.fallback) {
            let _ = AllowSetForegroundWindow(pid);
            let cmd = if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(hwnd, cmd);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            true
        } else {
            false
        }
    }
}

#[cfg(not(windows))]
pub fn acquire() -> Option<SingleInstanceGuard> {
    Some(SingleInstanceGuard {})
}

#[cfg(not(windows))]
pub fn register_main_window(_window: &gpui_kit::Window) {}

#[cfg(not(windows))]
pub fn poll_activate_request() -> bool {
    false
}
