//! Decoupled Windows 7 SP1 / Windows 8.x runtime compatibility helpers for `gpui-pre-windows`.
//!
//! Eliminates static imports of Win8/Win10-only symbols (`GetDpiForWindow`,
//! `GetSystemMetricsForDpi`, `GetDpiForMonitor`, `RegisterSuspendResumeNotification`,
//! `UnregisterSuspendResumeNotification`, `GetPointerType`, `DCompositionCreateDevice`)
//! by resolving them dynamically at runtime and falling back cleanly on Windows 7 SP1.

use std::ffi::{CStr, c_void};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::DirectComposition::IDCompositionDevice;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, HMONITOR, LOGPIXELSX, LOGPIXELSY, ReleaseDC};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::HPOWERNOTIFY;
use windows::Win32::UI::HiDpi::{MDT_EFFECTIVE_DPI, MONITOR_DPI_TYPE};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, POINTER_INPUT_TYPE, REGISTER_NOTIFICATION_FLAGS, SYSTEM_METRICS_INDEX,
    USER_DEFAULT_SCREEN_DPI,
};
use windows::core::{BOOL, GUID, HRESULT, Interface, PCSTR, PCWSTR, w};

unsafe fn get_loaded_proc(module: PCWSTR, symbol: &CStr) -> Option<*const c_void> {
    let hmod: HMODULE = unsafe { GetModuleHandleW(module) }.ok()?;
    let proc = unsafe { GetProcAddress(hmod, PCSTR(symbol.as_ptr().cast())) }?;
    Some(proc as *const c_void)
}

unsafe fn load_proc(module: PCWSTR, symbol: &CStr) -> Option<*const c_void> {
    let hmod: HMODULE = unsafe { LoadLibraryW(module) }.ok()?;
    let proc = unsafe { GetProcAddress(hmod, PCSTR(symbol.as_ptr().cast())) }?;
    Some(proc as *const c_void)
}

/// System DPI fallback via GDI `GetDeviceCaps(LOGPIXELSX)` (works since Windows 2000).
fn system_dpi_gdi() -> (u32, u32) {
    unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() {
            return (USER_DEFAULT_SCREEN_DPI, USER_DEFAULT_SCREEN_DPI);
        }
        let x = GetDeviceCaps(Some(dc), LOGPIXELSX);
        let y = GetDeviceCaps(Some(dc), LOGPIXELSY);
        ReleaseDC(None, dc);
        (
            if x > 0 { x as u32 } else { USER_DEFAULT_SCREEN_DPI },
            if y > 0 { y as u32 } else { USER_DEFAULT_SCREEN_DPI },
        )
    }
}

/// Dynamic replacement for `user32!GetDpiForWindow` (Win10 1607+), falling back
/// to system DPI on Windows 7 / 8.x.
pub(crate) fn get_dpi_for_window(hwnd: HWND) -> u32 {
    type FnType = unsafe extern "system" fn(HWND) -> u32;
    static PROC: OnceLock<Option<FnType>> = OnceLock::new();
    let func = *PROC.get_or_init(|| unsafe {
        get_loaded_proc(w!("user32.dll"), c"GetDpiForWindow").map(|p| std::mem::transmute(p))
    });
    if let Some(f) = func {
        let dpi = unsafe { f(hwnd) };
        if dpi > 0 {
            return dpi;
        }
    }
    system_dpi_gdi().0
}

/// Dynamic replacement for `shcore!GetDpiForMonitor` (Win8.1+), falling back
/// to system DPI on Windows 7.
pub(crate) fn get_dpi_for_monitor(monitor: HMONITOR) -> (u32, u32) {
    type FnType = unsafe extern "system" fn(HMONITOR, MONITOR_DPI_TYPE, *mut u32, *mut u32) -> HRESULT;
    static PROC: OnceLock<Option<FnType>> = OnceLock::new();
    let func = *PROC.get_or_init(|| unsafe {
        load_proc(w!("shcore.dll"), c"GetDpiForMonitor").map(|p| std::mem::transmute(p))
    });
    if let Some(f) = func {
        let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
        let hr = unsafe { f(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        if hr.is_ok() && dpi_x > 0 && dpi_y > 0 {
            return (dpi_x, dpi_y);
        }
    }
    system_dpi_gdi()
}

/// Dynamic replacement for `user32!GetSystemMetricsForDpi` (Win10 1607+), falling back
/// to `GetSystemMetrics` on Windows 7 / 8.x.
pub(crate) fn get_system_metrics_for_dpi(index: SYSTEM_METRICS_INDEX, dpi: u32) -> i32 {
    type FnType = unsafe extern "system" fn(SYSTEM_METRICS_INDEX, u32) -> i32;
    static PROC: OnceLock<Option<FnType>> = OnceLock::new();
    let func = *PROC.get_or_init(|| unsafe {
        get_loaded_proc(w!("user32.dll"), c"GetSystemMetricsForDpi").map(|p| std::mem::transmute(p))
    });
    if let Some(f) = func {
        return unsafe { f(index, dpi) };
    }
    let base = unsafe { GetSystemMetrics(index) };
    let sys_dpi = system_dpi_gdi().0.max(1);
    if dpi > 0 && dpi != sys_dpi {
        ((base as i64 * dpi as i64) / sys_dpi as i64) as i32
    } else {
        base
    }
}

/// Dynamic replacement for `user32!RegisterSuspendResumeNotification` (Win8+).
pub(crate) fn register_suspend_resume_notification(
    recipient: HANDLE,
    flags: REGISTER_NOTIFICATION_FLAGS,
) -> Result<HPOWERNOTIFY> {
    type FnType = unsafe extern "system" fn(HANDLE, REGISTER_NOTIFICATION_FLAGS) -> HPOWERNOTIFY;
    static PROC: OnceLock<Option<FnType>> = OnceLock::new();
    let func = *PROC.get_or_init(|| unsafe {
        get_loaded_proc(w!("user32.dll"), c"RegisterSuspendResumeNotification")
            .map(|p| std::mem::transmute(p))
    });
    let Some(f) = func else {
        anyhow::bail!("RegisterSuspendResumeNotification is unavailable on Windows 7");
    };
    let handle = unsafe { f(recipient, flags) };
    if handle.is_invalid() {
        Err(anyhow::anyhow!(std::io::Error::last_os_error()))
    } else {
        Ok(handle)
    }
}

/// Dynamic replacement for `user32!UnregisterSuspendResumeNotification` (Win8+).
pub(crate) fn unregister_suspend_resume_notification(handle: HPOWERNOTIFY) -> Result<()> {
    type FnType = unsafe extern "system" fn(HPOWERNOTIFY) -> BOOL;
    static PROC: OnceLock<Option<FnType>> = OnceLock::new();
    let func = *PROC.get_or_init(|| unsafe {
        get_loaded_proc(w!("user32.dll"), c"UnregisterSuspendResumeNotification")
            .map(|p| std::mem::transmute(p))
    });
    let Some(f) = func else {
        return Ok(());
    };
    if unsafe { f(handle) }.as_bool() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(std::io::Error::last_os_error()))
    }
}

/// Dynamic replacement for `user32!GetPointerType` (Win8+).
pub(crate) fn get_pointer_type(pointer_id: u32, ptype: *mut POINTER_INPUT_TYPE) -> bool {
    type FnType = unsafe extern "system" fn(u32, *mut POINTER_INPUT_TYPE) -> BOOL;
    static PROC: OnceLock<Option<FnType>> = OnceLock::new();
    let func = *PROC.get_or_init(|| unsafe {
        get_loaded_proc(w!("user32.dll"), c"GetPointerType").map(|p| std::mem::transmute(p))
    });
    match func {
        Some(f) => unsafe { f(pointer_id, ptype).as_bool() },
        None => false,
    }
}

type DCompositionCreateDeviceFn =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;

fn dcomp_proc() -> Option<DCompositionCreateDeviceFn> {
    static PROC: OnceLock<Option<DCompositionCreateDeviceFn>> = OnceLock::new();
    *PROC.get_or_init(|| unsafe {
        load_proc(w!("dcomp.dll"), c"DCompositionCreateDevice").map(|p| std::mem::transmute(p))
    })
}

/// Returns `true` if `dcomp.dll!DCompositionCreateDevice` is available (Windows 8+).
pub(crate) fn is_direct_composition_available() -> bool {
    dcomp_proc().is_some()
}

/// Dynamically invoke `dcomp.dll!DCompositionCreateDevice` with zero static `dcomp.dll` import.
pub(crate) fn dcomposition_create_device(
    dxgi_device: &IDXGIDevice,
) -> Result<IDCompositionDevice> {
    let f = dcomp_proc().context("dcomp.dll!DCompositionCreateDevice unavailable on Windows 7")?;
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { f(dxgi_device.as_raw(), &IDCompositionDevice::IID, &mut out) };
    hr.ok().context("DCompositionCreateDevice failed")?;
    if out.is_null() {
        anyhow::bail!("DCompositionCreateDevice returned null");
    }
    Ok(unsafe { IDCompositionDevice::from_raw(out) })
}
