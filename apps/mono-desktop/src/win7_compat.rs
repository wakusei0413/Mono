//! Decoupled Windows 7 SP1 / Windows 8.x runtime compatibility module.
//!
//! All app-level compatibility guards for legacy Windows live here so that:
//! - Windows 10/11 runs 100% of the modern code path untouched;
//! - Dropping Windows 7 support in the future is as simple as deleting this
//!   module and removing `compat/win7/` + the `[patch.crates-io]` entry.

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::UI::WindowsAndMessaging::SetProcessDPIAware;
    use windows::core::{PCSTR, PCWSTR, w};

    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;

    static OS_VERSION: OnceLock<(u32, u32, u32)> = OnceLock::new();

    /// Returns the real Windows kernel `(major, minor, build)` via `ntdll!RtlGetVersion`
    /// (unaffected by manifest compatibility lies).
    pub fn os_version() -> (u32, u32, u32) {
        *OS_VERSION.get_or_init(|| unsafe {
            let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else {
                return (10, 0, 0);
            };
            let Some(proc) = GetProcAddress(ntdll, PCSTR(c"RtlGetVersion".as_ptr().cast())) else {
                return (10, 0, 0);
            };
            let rtl_get_version: RtlGetVersionFn = std::mem::transmute(proc);
            let mut info = RtlOsVersionInfoW {
                dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
                sz_csd_version: [0; 128],
            };
            if rtl_get_version(&mut info) == 0 {
                (
                    info.dw_major_version,
                    info.dw_minor_version,
                    info.dw_build_number,
                )
            } else {
                (10, 0, 0)
            }
        })
    }

    /// True on Windows 7 SP1 (`6.1`), Windows 8 (`6.2`), and Windows 8.1 (`6.3`).
    pub fn is_legacy_windows() -> bool {
        os_version().0 < 10
    }

    /// True specifically on Windows 7 (`6.1`) or earlier.
    pub fn is_win7() -> bool {
        let (maj, min, _) = os_version();
        maj < 6 || (maj == 6 && min <= 1)
    }

    /// Look up an optional Win32 procedure dynamically from an already-loaded system DLL.
    pub unsafe fn get_proc(module: PCWSTR, symbol: &std::ffi::CStr) -> Option<*const c_void> {
        let hmod: HMODULE = unsafe { GetModuleHandleW(module) }.ok()?;
        let proc = unsafe { GetProcAddress(hmod, PCSTR(symbol.as_ptr().cast())) }?;
        Some(proc as *const c_void)
    }

    /// Early startup initialization — call before GPUI initializes DirectX / windows.
    pub fn init() {
        let (maj, min, build) = os_version();
        if is_legacy_windows() {
            log::info!("Windows legacy compatibility mode active (NT {maj}.{min}.{build})");
            if is_win7() {
                // DirectComposition (`dcomp.dll`) does not exist on Windows 7.
                // Force GPUI's HWND SwapChain path so rendering uses DXGI 1.1 / D3D11.
                if std::env::var_os("GPUI_DISABLE_DIRECT_COMPOSITION").is_none() {
                    // SAFETY: called single-threaded at process startup before spawning workers.
                    unsafe {
                        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1");
                    }
                }
                // Fallback DPI awareness for Windows 7 (PerMonitorV2 is Win10 1703+).
                unsafe {
                    let _ = SetProcessDPIAware();
                }
            }
        }
    }

    // --------------------------------------------------------- combase -> ole32 thunks
    // `windows-core` / `windows-rs` imports `CoTaskMemAlloc`, `CoTaskMemFree`, and
    // `CoCreateFreeThreadedMarshaler` from `combase.dll` (introduced in Windows 8).
    // On Windows 7 SP1 these exact exports live in `ole32.dll` (and on Windows 8/10/11
    // `ole32.dll` still exports and forwards them to `combase.dll`). Providing the
    // `__imp_*` thunks here in the main binary object eliminates `combase.dll` from
    // the PE import table completely so `mono.exe` loads cleanly on Windows 7 SP1.

    unsafe fn ole32_proc(symbol: &std::ffi::CStr) -> Option<*const c_void> {
        use windows::Win32::System::LibraryLoader::LoadLibraryW;
        let hmod = unsafe {
            GetModuleHandleW(w!("ole32.dll"))
                .or_else(|_| LoadLibraryW(w!("ole32.dll")))
                .ok()?
        };
        let proc = unsafe { GetProcAddress(hmod, PCSTR(symbol.as_ptr().cast())) }?;
        Some(proc as *const c_void)
    }

    unsafe extern "system" fn thunk_co_task_mem_alloc(cb: usize) -> *mut c_void {
        type FnType = unsafe extern "system" fn(usize) -> *mut c_void;
        static PROC: OnceLock<Option<FnType>> = OnceLock::new();
        let Some(f) = *PROC.get_or_init(|| unsafe {
            ole32_proc(c"CoTaskMemAlloc").map(|p| std::mem::transmute::<*const c_void, FnType>(p))
        }) else {
            return std::ptr::null_mut();
        };
        unsafe { f(cb) }
    }

    unsafe extern "system" fn thunk_co_task_mem_free(pv: *const c_void) {
        type FnType = unsafe extern "system" fn(*const c_void);
        static PROC: OnceLock<Option<FnType>> = OnceLock::new();
        let Some(f) = *PROC.get_or_init(|| unsafe {
            ole32_proc(c"CoTaskMemFree").map(|p| std::mem::transmute::<*const c_void, FnType>(p))
        }) else {
            return;
        };
        unsafe { f(pv) }
    }

    unsafe extern "system" fn thunk_co_create_free_threaded_marshaler(
        punk_outer: *mut c_void,
        ppunk_marshal: *mut *mut c_void,
    ) -> i32 {
        const E_FAIL: i32 = 0x8000_4005_u32 as i32;
        type FnType = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
        static PROC: OnceLock<Option<FnType>> = OnceLock::new();
        let Some(f) = *PROC.get_or_init(|| unsafe {
            ole32_proc(c"CoCreateFreeThreadedMarshaler")
                .map(|p| std::mem::transmute::<*const c_void, FnType>(p))
        }) else {
            return E_FAIL;
        };
        unsafe { f(punk_outer, ppunk_marshal) }
    }

    #[cfg(target_arch = "x86_64")]
    #[used]
    #[unsafe(export_name = "__imp_CoTaskMemAlloc")]
    pub(super) static IMP_CO_TASK_MEM_ALLOC: unsafe extern "system" fn(usize) -> *mut c_void =
        thunk_co_task_mem_alloc;

    #[cfg(target_arch = "x86_64")]
    #[used]
    #[unsafe(export_name = "__imp_CoTaskMemFree")]
    pub(super) static IMP_CO_TASK_MEM_FREE: unsafe extern "system" fn(*const c_void) =
        thunk_co_task_mem_free;

    #[cfg(target_arch = "x86_64")]
    #[used]
    #[unsafe(export_name = "__imp_CoCreateFreeThreadedMarshaler")]
    static IMP_CO_CREATE_FREE_THREADED_MARSHALER: unsafe extern "system" fn(
        *mut c_void,
        *mut *mut c_void,
    ) -> i32 = thunk_co_create_free_threaded_marshaler;
}

#[cfg(target_os = "windows")]
pub use imp::{get_proc, init, is_legacy_windows, is_win7, os_version};

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
pub fn is_legacy_windows() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
pub fn is_win7() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn init() {}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::imp;

    #[test]
    fn os_version_reports_valid_windows_nt_version() {
        let (maj, _min, build) = imp::os_version();
        assert!(maj >= 6, "expected Windows NT 6+, got {maj}");
        assert!(build > 0, "expected non-zero Windows build number");
    }

    #[test]
    fn ole32_co_task_mem_thunks_round_trip() {
        unsafe {
            let p = (imp::IMP_CO_TASK_MEM_ALLOC)(64);
            assert!(!p.is_null());
            std::ptr::write_bytes(p.cast::<u8>(), 0xAB, 64);
            (imp::IMP_CO_TASK_MEM_FREE)(p);
        }
    }
}
