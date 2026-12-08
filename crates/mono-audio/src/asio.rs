//! Native pure-Rust Windows ASIO (Audio Stream Input/Output) backend.
//!
//! Discovers installed ASIO drivers from `HKLM\SOFTWARE\ASIO`, instantiates the
//! driver's in-process COM object (`CoCreateInstance` with CLSID as IID), negotiates
//! the track's native sample rate and hardware PCM/float buffer format directly
//! with the DAC, and pulls samples from a `rodio::mixer::Mixer` with zero heap
//! allocations on the real-time ASIO callback thread.
//!
//! Pure Rust — requires no Steinberg C++ SDK or LLVM/bindgen at build time.

#![cfg(all(target_os = "windows", target_arch = "x86_64"))]

use std::ffi::{c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use parking_lot::{Mutex, RwLock};
use rodio::mixer::{Mixer, MixerSource};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, RPC_E_CHANGED_MODE, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSIDFromString, COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey,
    RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetDesktopWindow, MSG,
    MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW,
    TranslateMessage, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{GUID, HRESULT, PCWSTR, PWSTR};

// ------------------------------------------------------------------ ASIO ABI

const ASE_OK: i32 = 0;
const ASE_SUCCESS: i32 = 0x3f48_47a0;

const K_ASIO_SELECTOR_SUPPORTED: i32 = 1;
const K_ASIO_ENGINE_VERSION: i32 = 2;
const K_ASIO_RESET_REQUEST: i32 = 3;
const K_ASIO_BUFFER_SIZE_CHANGE: i32 = 4;
const K_ASIO_RESYNC_REQUEST: i32 = 5;
const K_ASIO_LATENCIES_CHANGED: i32 = 6;
const K_ASIO_SUPPORTS_TIME_INFO: i32 = 7;

/// ASIO sample format reported by `IASIO::getChannelInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsioSampleType {
    Int16Msb,
    Int24Msb,
    Int32Msb,
    Float32Msb,
    Float64Msb,
    Int16Lsb,
    Int24Lsb,
    Int32Lsb,
    Float32Lsb,
    Float64Lsb,
    Int32Lsb16,
    Int32Lsb18,
    Int32Lsb20,
    Int32Lsb24,
}

impl AsioSampleType {
    pub fn from_raw(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Int16Msb),
            1 => Some(Self::Int24Msb),
            2 => Some(Self::Int32Msb),
            3 => Some(Self::Float32Msb),
            4 => Some(Self::Float64Msb),
            16 => Some(Self::Int16Lsb),
            17 => Some(Self::Int24Lsb),
            18 => Some(Self::Int32Lsb),
            19 => Some(Self::Float32Lsb),
            20 => Some(Self::Float64Lsb),
            24 => Some(Self::Int32Lsb16),
            25 => Some(Self::Int32Lsb18),
            26 => Some(Self::Int32Lsb20),
            27 => Some(Self::Int32Lsb24),
            _ => None,
        }
    }

    pub fn bit_depth(self) -> u8 {
        match self {
            Self::Int16Msb | Self::Int16Lsb | Self::Int32Lsb16 => 16,
            Self::Int32Lsb18 => 18,
            Self::Int32Lsb20 => 20,
            Self::Int24Msb | Self::Int24Lsb | Self::Int32Lsb24 => 24,
            Self::Int32Msb | Self::Int32Lsb | Self::Float32Msb | Self::Float32Lsb => 32,
            Self::Float64Msb | Self::Float64Lsb => 64,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Int16Msb | Self::Int16Lsb => "ASIO PCM 16-bit",
            Self::Int24Msb | Self::Int24Lsb => "ASIO PCM 24-bit",
            Self::Int32Lsb24 => "ASIO PCM 24-bit (32-bit)",
            Self::Int32Lsb20 => "ASIO PCM 20-bit (32-bit)",
            Self::Int32Lsb18 => "ASIO PCM 18-bit (32-bit)",
            Self::Int32Lsb16 => "ASIO PCM 16-bit (32-bit)",
            Self::Int32Msb | Self::Int32Lsb => "ASIO PCM 32-bit",
            Self::Float32Msb | Self::Float32Lsb => "ASIO Float 32-bit",
            Self::Float64Msb | Self::Float64Lsb => "ASIO Float 64-bit",
        }
    }
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct AsioBufferInfo {
    is_input: i32,
    channel_num: i32,
    buffers: [*mut c_void; 2],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct AsioChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    channel_group: i32,
    sample_type: i32,
    name: [u8; 32],
}

#[repr(C, packed(4))]
struct AsioCallbacks {
    buffer_switch: unsafe extern "C" fn(double_buffer_index: i32, direct_process: i32),
    sample_rate_changed: unsafe extern "C" fn(sample_rate: f64),
    asio_message:
        unsafe extern "C" fn(selector: i32, value: i32, message: *mut c_void, opt: *mut f64) -> i32,
    buffer_switch_time_info: unsafe extern "C" fn(
        params: *mut c_void,
        double_buffer_index: i32,
        direct_process: i32,
    ) -> *mut c_void,
}

/// Binary-exact COM vtable for `IASIO` on Windows x86_64.
#[repr(C)]
struct AsioVtbl {
    query_interface: unsafe extern "system" fn(
        this: *mut AsioRaw,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT,
    add_ref: unsafe extern "system" fn(this: *mut AsioRaw) -> u32,
    release: unsafe extern "system" fn(this: *mut AsioRaw) -> u32,
    init: unsafe extern "system" fn(this: *mut AsioRaw, sys_handle: *mut c_void) -> i32,
    get_driver_name: unsafe extern "system" fn(this: *mut AsioRaw, name: *mut c_char),
    get_driver_version: unsafe extern "system" fn(this: *mut AsioRaw) -> i32,
    get_error_message: unsafe extern "system" fn(this: *mut AsioRaw, string: *mut c_char),
    start: unsafe extern "system" fn(this: *mut AsioRaw) -> i32,
    stop: unsafe extern "system" fn(this: *mut AsioRaw) -> i32,
    get_channels: unsafe extern "system" fn(
        this: *mut AsioRaw,
        num_input: *mut i32,
        num_output: *mut i32,
    ) -> i32,
    get_latencies: unsafe extern "system" fn(
        this: *mut AsioRaw,
        input_latency: *mut i32,
        output_latency: *mut i32,
    ) -> i32,
    get_buffer_size: unsafe extern "system" fn(
        this: *mut AsioRaw,
        min_size: *mut i32,
        max_size: *mut i32,
        preferred_size: *mut i32,
        granularity: *mut i32,
    ) -> i32,
    can_sample_rate: unsafe extern "system" fn(this: *mut AsioRaw, sample_rate: f64) -> i32,
    get_sample_rate: unsafe extern "system" fn(this: *mut AsioRaw, sample_rate: *mut f64) -> i32,
    set_sample_rate: unsafe extern "system" fn(this: *mut AsioRaw, sample_rate: f64) -> i32,
    get_clock_sources: unsafe extern "system" fn(
        this: *mut AsioRaw,
        clocks: *mut c_void,
        num_sources: *mut i32,
    ) -> i32,
    set_clock_source: unsafe extern "system" fn(this: *mut AsioRaw, reference: i32) -> i32,
    get_sample_position:
        unsafe extern "system" fn(this: *mut AsioRaw, s_pos: *mut i64, t_stamp: *mut i64) -> i32,
    get_channel_info:
        unsafe extern "system" fn(this: *mut AsioRaw, info: *mut AsioChannelInfo) -> i32,
    create_buffers: unsafe extern "system" fn(
        this: *mut AsioRaw,
        buffer_infos: *mut AsioBufferInfo,
        num_channels: i32,
        buffer_size: i32,
        callbacks: *const AsioCallbacks,
    ) -> i32,
    dispose_buffers: unsafe extern "system" fn(this: *mut AsioRaw) -> i32,
    control_panel: unsafe extern "system" fn(this: *mut AsioRaw) -> i32,
    future: unsafe extern "system" fn(this: *mut AsioRaw, selector: i32, opt: *mut c_void) -> i32,
    output_ready: unsafe extern "system" fn(this: *mut AsioRaw) -> i32,
}

#[repr(C)]
struct AsioRaw {
    vtbl: *const AsioVtbl,
}

impl AsioRaw {
    #[inline]
    unsafe fn vtbl(&self) -> &AsioVtbl {
        unsafe { &*self.vtbl }
    }

    unsafe fn last_error(this: *mut Self) -> String {
        let mut buf = [0u8; 128];
        unsafe { ((*this).vtbl().get_error_message)(this, buf.as_mut_ptr().cast::<c_char>()) };
        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let text = String::from_utf8_lossy(&buf[..nul]);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            "unknown ASIO driver error".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

fn asio_err_str(code: i32) -> &'static str {
    match code {
        0 => "ASE_OK",
        0x3f48_47a0 => "ASE_SUCCESS",
        -1000 => "ASE_NotPresent (device not connected)",
        -999 => "ASE_HWMalfunction",
        -998 => "ASE_InvalidParameter",
        -997 => "ASE_InvalidMode",
        -996 => "ASE_SPNotAdvancing",
        -995 => "ASE_NoClock",
        -994 => "ASE_NoMemory",
        _ => "ASE_Error",
    }
}

// ------------------------------------------------------------ driver registry

/// Installed ASIO driver entry discovered from `HKLM\SOFTWARE\ASIO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsioDriverInfo {
    pub name: String,
    pub clsid: GUID,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_reg_string(key: HKEY, value_name: &str) -> Option<String> {
    let wname = to_wide(value_name);
    let mut size_bytes: u32 = 0;
    let err = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            PCWSTR(wname.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size_bytes),
        )
    };
    if err.is_err() || size_bytes < 2 {
        return None;
    }
    let mut buf = vec![0u16; (size_bytes as usize).div_ceil(2)];
    let err = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            PCWSTR(wname.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            Some(&mut size_bytes),
        )
    };
    if err.is_err() {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn clsid_has_inproc_server(clsid_str: &str) -> bool {
    let sub = to_wide(&format!("CLSID\\{clsid_str}\\InprocServer32"));
    let mut key = HKEY::default();
    let ok = unsafe {
        RegOpenKeyExW(
            HKEY_CLASSES_ROOT,
            PCWSTR(sub.as_ptr()),
            Some(0),
            KEY_READ,
            &mut key,
        )
    }
    .is_ok();
    if ok {
        let has_dll = read_reg_string(key, "").is_some();
        unsafe {
            let _ = RegCloseKey(key);
        }
        has_dll
    } else {
        false
    }
}

/// Enumerate all valid installed ASIO drivers registered on this Windows machine.
pub fn list_drivers() -> Vec<AsioDriverInfo> {
    let root_path = to_wide("SOFTWARE\\ASIO");
    let mut root = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(root_path.as_ptr()),
            Some(0),
            KEY_READ,
            &mut root,
        )
    }
    .is_err()
    {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut idx: u32 = 0;
    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let res = unsafe {
            RegEnumKeyExW(
                root,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if res.is_err() {
            break;
        }
        idx += 1;

        let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let sub_wide = to_wide(&sub_name);
        let mut sub_key = HKEY::default();
        if unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR(sub_wide.as_ptr()),
                Some(0),
                KEY_READ,
                &mut sub_key,
            )
        }
        .is_err()
        {
            continue;
        }

        let clsid_str = read_reg_string(sub_key, "CLSID");
        let desc = read_reg_string(sub_key, "Description");
        unsafe {
            let _ = RegCloseKey(sub_key);
        }

        let Some(clsid_str) = clsid_str else {
            continue;
        };
        if !clsid_has_inproc_server(&clsid_str) {
            continue;
        }
        let wclsid = to_wide(&clsid_str);
        let Ok(clsid) = (unsafe { CLSIDFromString(PCWSTR(wclsid.as_ptr())) }) else {
            continue;
        };
        let display_name = desc.unwrap_or(sub_name);
        if !out.iter().any(|d: &AsioDriverInfo| d.name == display_name) {
            out.push(AsioDriverInfo {
                name: display_name,
                clsid,
            });
        }
    }

    unsafe {
        let _ = RegCloseKey(root);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// ----------------------------------------------------------- sample encoding

#[inline]
fn write_channel_samples(
    dst: *mut c_void,
    sample_type: AsioSampleType,
    interleaved: &[f32],
    num_channels: usize,
    ch: usize,
    frames: usize,
) {
    match sample_type {
        AsioSampleType::Int16Lsb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 2) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0);
                let v = (s * 32_767.0).round() as i16;
                out[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
            }
        }
        AsioSampleType::Int16Msb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 2) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0);
                let v = (s * 32_767.0).round() as i16;
                out[i * 2..i * 2 + 2].copy_from_slice(&v.to_be_bytes());
            }
        }
        AsioSampleType::Int24Lsb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 3) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                let v = (s * 8_388_607.0).round() as i32;
                let b = v.to_le_bytes();
                out[i * 3] = b[0];
                out[i * 3 + 1] = b[1];
                out[i * 3 + 2] = b[2];
            }
        }
        AsioSampleType::Int24Msb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 3) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                let v = (s * 8_388_607.0).round() as i32;
                let b = v.to_be_bytes();
                out[i * 3] = b[1];
                out[i * 3 + 1] = b[2];
                out[i * 3 + 2] = b[3];
            }
        }
        AsioSampleType::Int32Lsb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 4) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                let v = (s * 2_147_483_647.0).round() as i32;
                out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        AsioSampleType::Int32Msb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 4) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                let v = (s * 2_147_483_647.0).round() as i32;
                out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
            }
        }
        AsioSampleType::Int32Lsb16 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 4) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0);
                let v = (s * 32_767.0).round() as i32;
                out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        AsioSampleType::Int32Lsb18 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 4) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                let v = (s * 131_071.0).round() as i32;
                out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        AsioSampleType::Int32Lsb20 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 4) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                let v = (s * 524_287.0).round() as i32;
                out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        AsioSampleType::Int32Lsb24 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 4) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                let v = (s * 8_388_607.0).round() as i32;
                out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        AsioSampleType::Float32Lsb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 4) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0);
                out[i * 4..i * 4 + 4].copy_from_slice(&s.to_le_bytes());
            }
        }
        AsioSampleType::Float32Msb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 4) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0);
                out[i * 4..i * 4 + 4].copy_from_slice(&s.to_be_bytes());
            }
        }
        AsioSampleType::Float64Lsb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 8) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                out[i * 8..i * 8 + 8].copy_from_slice(&s.to_le_bytes());
            }
        }
        AsioSampleType::Float64Msb => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst.cast::<u8>(), frames * 8) };
            for i in 0..frames {
                let s = interleaved[i * num_channels + ch].clamp(-1.0, 1.0) as f64;
                out[i * 8..i * 8 + 8].copy_from_slice(&s.to_be_bytes());
            }
        }
    }
}

// --------------------------------------------------------- callback plumbing

struct ChannelBuf {
    buffers: [usize; 2],
    sample_type: AsioSampleType,
}

struct CallbackState {
    mixer_source: Mutex<MixerSource>,
    scratch: Mutex<Vec<f32>>,
    channels: RwLock<Vec<ChannelBuf>>,
    buffer_size: usize,
    num_channels: usize,
    sample_rate: u32,
    driver_raw: usize,
    use_output_ready: AtomicBool,
    /// Set before tearing down buffers or if a driver unexpectedly signals a
    /// buffer-size change so `asio_buffer_switch` never touches invalid memory.
    stopping: AtomicBool,
    reset_requested: Arc<AtomicBool>,
}

// SAFETY: `CallbackState` only shares raw ASIO buffer pointers / driver pointer
// with the driver's real-time audio callback thread during the active lifetime
// between `createBuffers` and `disposeBuffers`.
unsafe impl Send for CallbackState {}
unsafe impl Sync for CallbackState {}

static ACTIVE_CALLBACK: RwLock<Option<Arc<CallbackState>>> = RwLock::new(None);

unsafe extern "C" fn asio_buffer_switch(double_buffer_index: i32, _direct_process: i32) {
    if double_buffer_index != 0 && double_buffer_index != 1 {
        return;
    }
    let buf_idx = double_buffer_index as usize;
    let Some(guard) = ACTIVE_CALLBACK.try_read() else {
        return;
    };
    let Some(state) = guard.as_ref() else {
        return;
    };
    if state.stopping.load(Ordering::Acquire) {
        return;
    }

    let total_samples = state.buffer_size * state.num_channels;
    let Some(mut scratch) = state.scratch.try_lock() else {
        return;
    };
    if scratch.len() < total_samples {
        scratch.resize(total_samples, 0.0);
    }

    if let Some(mut src) = state.mixer_source.try_lock() {
        for slot in &mut scratch[..total_samples] {
            *slot = src.next().unwrap_or(0.0);
        }
    } else {
        scratch[..total_samples].fill(0.0);
    }

    if let Some(chans) = state.channels.try_read() {
        for (ch, info) in chans.iter().enumerate() {
            let ptr = info.buffers[buf_idx] as *mut c_void;
            if !ptr.is_null() {
                write_channel_samples(
                    ptr,
                    info.sample_type,
                    &scratch[..total_samples],
                    state.num_channels,
                    ch,
                    state.buffer_size,
                );
            }
        }
    }

    if state.use_output_ready.load(Ordering::Relaxed) && state.driver_raw != 0 {
        let driver = state.driver_raw as *mut AsioRaw;
        unsafe {
            let _ = ((*driver).vtbl().output_ready)(driver);
        }
    }
}

unsafe extern "C" fn asio_sample_rate_changed(rate: f64) {
    log::info!("ASIO driver reported sample rate change: {rate} Hz");
    if rate >= 8_000.0
        && let Some(guard) = ACTIVE_CALLBACK.try_read()
        && let Some(state) = guard.as_ref()
        && (rate.round() as u32) != state.sample_rate
    {
        state.reset_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn asio_message(
    selector: i32,
    value: i32,
    _message: *mut c_void,
    _opt: *mut f64,
) -> i32 {
    match selector {
        K_ASIO_SELECTOR_SUPPORTED => match value {
            // Deliberately report `0` for `K_ASIO_BUFFER_SIZE_CHANGE` so
            // compliant drivers issue `K_ASIO_RESET_REQUEST` instead of
            // resizing buffers underneath an active callback.
            K_ASIO_ENGINE_VERSION
            | K_ASIO_RESET_REQUEST
            | K_ASIO_RESYNC_REQUEST
            | K_ASIO_LATENCIES_CHANGED
            | K_ASIO_SUPPORTS_TIME_INFO => 1,
            _ => 0,
        },
        K_ASIO_ENGINE_VERSION => 2,
        K_ASIO_RESET_REQUEST | K_ASIO_RESYNC_REQUEST => {
            if let Some(guard) = ACTIVE_CALLBACK.try_read()
                && let Some(state) = guard.as_ref()
            {
                state.reset_requested.store(true, Ordering::Release);
            }
            1
        }
        K_ASIO_BUFFER_SIZE_CHANGE => {
            // Defensive guard if a driver emits buffer-size change anyway:
            // immediately stop writing to old buffer pointers and request a full reset.
            if let Some(guard) = ACTIVE_CALLBACK.try_read()
                && let Some(state) = guard.as_ref()
            {
                state.stopping.store(true, Ordering::Release);
                state.reset_requested.store(true, Ordering::Release);
            }
            1
        }
        K_ASIO_LATENCIES_CHANGED | K_ASIO_SUPPORTS_TIME_INFO => 1,
        _ => 0,
    }
}

unsafe extern "C" fn asio_buffer_switch_time_info(
    params: *mut c_void,
    double_buffer_index: i32,
    direct_process: i32,
) -> *mut c_void {
    unsafe {
        asio_buffer_switch(double_buffer_index, direct_process);
    }
    params
}

static ASIO_CALLBACKS: AsioCallbacks = AsioCallbacks {
    buffer_switch: asio_buffer_switch,
    sample_rate_changed: asio_sample_rate_changed,
    asio_message,
    buffer_switch_time_info: asio_buffer_switch_time_info,
};

// ------------------------------------------------------------ AsioStream API

/// Active native Windows ASIO output stream backed by a `rodio::mixer::Mixer`.
pub struct AsioStream {
    mixer: Mixer,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    open_panel: Arc<AtomicBool>,
    reset_requested: Arc<AtomicBool>,
    event_raw: usize,
    thread: Option<JoinHandle<()>>,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_type: AsioSampleType,
    pub buffer_size: usize,
}

impl AsioStream {
    /// Open an ASIO output stream on `wanted_driver` (or the first installed
    /// ASIO driver) targeting `target_rate` Hz and `target_channels` channels.
    pub fn open(
        wanted_driver: Option<&str>,
        target_rate: u32,
        target_channels: u16,
    ) -> Result<Self, String> {
        let drivers = list_drivers();
        if drivers.is_empty() {
            return Err("No ASIO driver installed on this system".into());
        }
        let driver = if let Some(want) = wanted_driver.filter(|s| !s.is_empty()) {
            drivers
                .iter()
                .find(|d| d.name == want)
                .cloned()
                .ok_or_else(|| format!("ASIO driver '{want}' is not installed"))?
        } else {
            drivers[0].clone()
        };

        let rate = target_rate.max(8_000);
        let channels = target_channels.clamp(1, 8);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_thread = alive.clone();
        let open_panel = Arc::new(AtomicBool::new(false));
        let open_panel_thread = open_panel.clone();
        let reset_requested = Arc::new(AtomicBool::new(false));
        let reset_thread = reset_requested.clone();

        type InitOk = (Mixer, String, u32, u16, AsioSampleType, usize, usize);
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<InitOk, String>>(1);

        let thread = std::thread::Builder::new()
            .name("mono-asio".into())
            .spawn(move || {
                asio_sta_thread(
                    driver,
                    rate,
                    channels,
                    stop_thread,
                    alive_thread,
                    open_panel_thread,
                    reset_thread,
                    init_tx,
                );
            })
            .map_err(|e| format!("spawn ASIO thread failed: {e}"))?;

        match init_rx.recv() {
            Ok(Ok((
                mixer,
                device_name,
                sample_rate,
                channels,
                sample_type,
                buffer_size,
                event_raw,
            ))) => Ok(Self {
                mixer,
                stop,
                alive,
                open_panel,
                reset_requested,
                event_raw,
                thread: Some(thread),
                device_name,
                sample_rate,
                channels,
                sample_type,
                buffer_size,
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err("ASIO driver thread exited unexpectedly during initialization".into())
            }
        }
    }

    pub fn mixer(&self) -> &Mixer {
        &self.mixer
    }

    /// `false` once the ASIO STA host thread has exited.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Returns `true` once if the ASIO driver sent `kAsioResetRequest`
    /// (e.g., after changing buffer size or clock settings in its control panel).
    pub fn take_reset_request(&self) -> bool {
        self.reset_requested.swap(false, Ordering::AcqRel)
    }

    /// Ask the ASIO STA thread to open the driver's native control panel dialog.
    pub fn open_control_panel(&self) {
        self.open_panel.store(true, Ordering::Release);
        if self.event_raw != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(self.event_raw as *mut c_void));
            }
        }
    }
}

impl Drop for AsioStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if self.event_raw != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(self.event_raw as *mut c_void));
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct StaComGuard(bool);
impl StaComGuard {
    fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(format!("CoInitializeEx(STA) failed: {hr}"))
        }
    }
}
impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct DriverGuard(*mut AsioRaw);
impl Drop for DriverGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ((*self.0).vtbl().release)(self.0);
            }
        }
    }
}

struct AliveGuard(Arc<AtomicBool>);
impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Hidden process-owned HWND for `IASIO::init` and modal `controlPanel()`.
/// Falls back to `GetDesktopWindow()` only if window creation fails.
struct HostWindowGuard {
    hwnd: HWND,
    owned: bool,
}

unsafe extern "system" fn asio_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

impl HostWindowGuard {
    fn create() -> Self {
        let class_name = to_wide("MonoAsioHostWindow");
        let title = to_wide("Mono ASIO Host");
        if let Ok(hinstance) = unsafe { GetModuleHandleW(None) } {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(asio_host_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&wc);
            }
            if let Ok(hwnd) = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(hinstance.into()),
                    None,
                )
            } && !hwnd.0.is_null()
            {
                return Self { hwnd, owned: true };
            }
        }
        Self {
            hwnd: unsafe { GetDesktopWindow() },
            owned: false,
        }
    }
}

impl Drop for HostWindowGuard {
    fn drop(&mut self) {
        if self.owned && !self.hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn asio_sta_thread(
    driver_info: AsioDriverInfo,
    target_rate: u32,
    target_channels: u16,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    open_panel: Arc<AtomicBool>,
    reset_requested: Arc<AtomicBool>,
    init_tx: std::sync::mpsc::SyncSender<
        Result<(Mixer, String, u32, u16, AsioSampleType, usize, usize), String>,
    >,
) {
    let _alive = AliveGuard(alive);
    let _com = match StaComGuard::init() {
        Ok(g) => g,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };

    // Keep the hidden host window alive longer than `DriverGuard` (drop order is LIFO).
    let host_window = HostWindowGuard::create();

    // ASIO COM drivers use their own CLSID as both rclsid and riid.
    let raw_ptr: *mut AsioRaw = unsafe {
        let mut ppv: *mut c_void = std::ptr::null_mut();
        let hr = co_create_asio_raw(&driver_info.clsid, &mut ppv);
        if hr.is_err() || ppv.is_null() {
            let _ = init_tx.send(Err(format!(
                "Failed to load ASIO driver '{}': {hr}",
                driver_info.name
            )));
            return;
        }
        ppv.cast::<AsioRaw>()
    };
    let driver = DriverGuard(raw_ptr);

    let ok = unsafe { ((*driver.0).vtbl().init)(driver.0, host_window.hwnd.0) };
    if ok == 0 {
        let msg = unsafe { AsioRaw::last_error(driver.0) };
        let _ = init_tx.send(Err(format!(
            "ASIO driver '{}' init failed: {msg}",
            driver_info.name
        )));
        return;
    }

    // Query channel counts.
    let (mut in_ch, mut out_ch) = (0i32, 0i32);
    let err = unsafe { ((*driver.0).vtbl().get_channels)(driver.0, &mut in_ch, &mut out_ch) };
    if err != ASE_OK || out_ch <= 0 {
        let _ = init_tx.send(Err(format!(
            "ASIO '{}' has no output channels ({})",
            driver_info.name,
            asio_err_str(err)
        )));
        return;
    }
    let num_channels = target_channels.min(out_ch as u16).clamp(1, 8);

    // Negotiate sample rate: prefer the track's exact native rate for Bit-Perfect playback.
    let actual_rate = negotiate_sample_rate(driver.0, target_rate);
    let Some(actual_rate) = actual_rate else {
        let _ = init_tx.send(Err(format!(
            "ASIO '{}' failed to negotiate sample rate",
            driver_info.name
        )));
        return;
    };

    // Query buffer size.
    let (mut min_sz, mut max_sz, mut pref_sz, mut gran) = (0i32, 0i32, 0i32, 0i32);
    let err = unsafe {
        ((*driver.0).vtbl().get_buffer_size)(
            driver.0,
            &mut min_sz,
            &mut max_sz,
            &mut pref_sz,
            &mut gran,
        )
    };
    if err != ASE_OK {
        let _ = init_tx.send(Err(format!(
            "ASIO '{}' getBufferSize failed: {}",
            driver_info.name,
            asio_err_str(err)
        )));
        return;
    }
    let buffer_size = if pref_sz > 0 {
        pref_sz as usize
    } else if min_sz > 0 && max_sz >= min_sz {
        512usize.clamp(min_sz as usize, max_sz as usize)
    } else {
        512
    };

    // Inspect each output channel's native wire sample type.
    let mut chan_types = Vec::with_capacity(num_channels as usize);
    for ch in 0..num_channels as i32 {
        let mut info = AsioChannelInfo {
            channel: ch,
            is_input: 0,
            is_active: 0,
            channel_group: 0,
            sample_type: 0,
            name: [0; 32],
        };
        let err = unsafe { ((*driver.0).vtbl().get_channel_info)(driver.0, &mut info) };
        if err != ASE_OK {
            let _ = init_tx.send(Err(format!(
                "ASIO '{}' getChannelInfo({ch}) failed: {}",
                driver_info.name,
                asio_err_str(err)
            )));
            return;
        }
        let raw_type = info.sample_type;
        let Some(st) = AsioSampleType::from_raw(raw_type) else {
            let _ = init_tx.send(Err(format!(
                "ASIO '{}' uses unsupported sample type {raw_type}",
                driver_info.name
            )));
            return;
        };
        chan_types.push(st);
    }
    let primary_sample_type = chan_types[0];

    let (mixer, mixer_source) = rodio::mixer::mixer(num_channels, actual_rate);
    let cb_state = Arc::new(CallbackState {
        mixer_source: Mutex::new(mixer_source),
        scratch: Mutex::new(vec![0.0; buffer_size * num_channels as usize]),
        channels: RwLock::new(Vec::new()),
        buffer_size,
        num_channels: num_channels as usize,
        sample_rate: actual_rate,
        driver_raw: driver.0 as usize,
        use_output_ready: AtomicBool::new(false),
        stopping: AtomicBool::new(false),
        reset_requested,
    });

    // Install callback state before `createBuffers` because some drivers invoke `asioMessage` inside it.
    *ACTIVE_CALLBACK.write() = Some(cb_state.clone());

    let mut buffer_infos: Vec<AsioBufferInfo> = (0..num_channels as i32)
        .map(|ch| AsioBufferInfo {
            is_input: 0,
            channel_num: ch,
            buffers: [std::ptr::null_mut(); 2],
        })
        .collect();

    let err = unsafe {
        ((*driver.0).vtbl().create_buffers)(
            driver.0,
            buffer_infos.as_mut_ptr(),
            num_channels as i32,
            buffer_size as i32,
            &ASIO_CALLBACKS,
        )
    };
    if err != ASE_OK {
        *ACTIVE_CALLBACK.write() = None;
        let msg = unsafe { AsioRaw::last_error(driver.0) };
        let _ = init_tx.send(Err(format!(
            "ASIO '{}' createBuffers failed: {} ({msg})",
            driver_info.name,
            asio_err_str(err)
        )));
        return;
    }

    {
        let mut chans = cb_state.channels.write();
        for (i, bi) in buffer_infos.iter().enumerate() {
            let bufs = bi.buffers;
            chans.push(ChannelBuf {
                buffers: [bufs[0] as usize, bufs[1] as usize],
                sample_type: chan_types[i],
            });
        }
    }

    let supports_ready = unsafe { ((*driver.0).vtbl().output_ready)(driver.0) } == ASE_OK;
    cb_state
        .use_output_ready
        .store(supports_ready, Ordering::Relaxed);

    let err = unsafe { ((*driver.0).vtbl().start)(driver.0) };
    if err != ASE_OK {
        let msg = unsafe { AsioRaw::last_error(driver.0) };
        cb_state.stopping.store(true, Ordering::Release);
        *ACTIVE_CALLBACK.write() = None;
        unsafe {
            let _ = ((*driver.0).vtbl().dispose_buffers)(driver.0);
        }
        let _ = init_tx.send(Err(format!(
            "ASIO '{}' start failed: {} ({msg})",
            driver_info.name,
            asio_err_str(err)
        )));
        return;
    }

    let event = match unsafe { CreateEventW(None, false, false, None) } {
        Ok(h) => h,
        Err(e) => {
            cb_state.stopping.store(true, Ordering::Release);
            unsafe {
                let _ = ((*driver.0).vtbl().stop)(driver.0);
            }
            *ACTIVE_CALLBACK.write() = None;
            unsafe {
                let _ = ((*driver.0).vtbl().dispose_buffers)(driver.0);
            }
            let _ = init_tx.send(Err(format!("CreateEventW failed: {e}")));
            return;
        }
    };
    let event_raw = event.0 as usize;

    if init_tx
        .send(Ok((
            mixer,
            driver_info.name.clone(),
            actual_rate,
            num_channels,
            primary_sample_type,
            buffer_size,
            event_raw,
        )))
        .is_err()
    {
        cb_state.stopping.store(true, Ordering::Release);
        unsafe {
            let _ = ((*driver.0).vtbl().stop)(driver.0);
        }
        *ACTIVE_CALLBACK.write() = None;
        unsafe {
            let _ = ((*driver.0).vtbl().dispose_buffers)(driver.0);
            let _ = CloseHandle(event);
        }
        return;
    }

    // Pump STA messages while waiting for shutdown or control-panel requests.
    let handles = [event];
    while !stop.load(Ordering::Acquire) {
        let wait = unsafe { MsgWaitForMultipleObjects(Some(&handles), false, 200, QS_ALLINPUT) };
        if wait == WAIT_OBJECT_0 && open_panel.swap(false, Ordering::AcqRel) {
            unsafe {
                let _ = ((*driver.0).vtbl().control_panel)(driver.0);
            }
        }
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    // Tear down in strict order: silence callbacks -> stop driver -> drain &
    // clear `ACTIVE_CALLBACK` -> dispose hardware buffers -> close handle.
    cb_state.stopping.store(true, Ordering::Release);
    unsafe {
        let _ = ((*driver.0).vtbl().stop)(driver.0);
    }
    *ACTIVE_CALLBACK.write() = None;
    unsafe {
        let _ = ((*driver.0).vtbl().dispose_buffers)(driver.0);
        let _ = CloseHandle(event);
    }
    let _ = ASE_SUCCESS;
}

unsafe fn co_create_asio_raw(clsid: &GUID, ppv: *mut *mut c_void) -> HRESULT {
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoCreateInstance(
            rclsid: *const GUID,
            punkouter: *mut c_void,
            dwclscontext: u32,
            riid: *const GUID,
            ppv: *mut *mut c_void,
        ) -> HRESULT;
    }
    unsafe {
        CoCreateInstance(
            clsid as *const GUID,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER.0,
            clsid as *const GUID,
            ppv,
        )
    }
}

fn negotiate_sample_rate(driver: *mut AsioRaw, target_rate: u32) -> Option<u32> {
    let candidates = [
        target_rate as f64,
        48_000.0,
        44_100.0,
        96_000.0,
        88_200.0,
        192_000.0,
    ];
    for &rate in &candidates {
        let can = unsafe { ((*driver).vtbl().can_sample_rate)(driver, rate) };
        if can == ASE_OK {
            let set = unsafe { ((*driver).vtbl().set_sample_rate)(driver, rate) };
            if set == ASE_OK {
                return Some(rate.round() as u32);
            }
        }
    }
    // Last resort: use whatever sample rate the hardware is already locked to.
    let mut current = 0.0f64;
    if unsafe { ((*driver).vtbl().get_sample_rate)(driver, &mut current) } == ASE_OK
        && current >= 8_000.0
    {
        return Some(current.round() as u32);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn asio_abi_struct_sizes_and_offsets_match_x64_pack4() {
        assert_eq!(size_of::<AsioBufferInfo>(), 24);
        assert_eq!(offset_of!(AsioBufferInfo, is_input), 0);
        assert_eq!(offset_of!(AsioBufferInfo, channel_num), 4);
        assert_eq!(offset_of!(AsioBufferInfo, buffers), 8);

        assert_eq!(size_of::<AsioChannelInfo>(), 52);
        assert_eq!(offset_of!(AsioChannelInfo, sample_type), 16);
        assert_eq!(offset_of!(AsioChannelInfo, name), 20);

        assert_eq!(size_of::<AsioCallbacks>(), 32);
    }

    #[test]
    fn list_asio_drivers_never_panics() {
        let _ = list_drivers();
    }

    #[test]
    fn deinterleave_sample_encoders_are_bit_exact() {
        // Stereo interleaved: L = [1.0, -1.0], R = [0.5, 0.0]
        let interleaved = [1.0f32, 0.5, -1.0, 0.0];

        let mut buf16 = [0u8; 4];
        write_channel_samples(
            buf16.as_mut_ptr().cast(),
            AsioSampleType::Int16Lsb,
            &interleaved,
            2,
            0,
            2,
        );
        assert_eq!(i16::from_le_bytes([buf16[0], buf16[1]]), 32_767);
        assert_eq!(i16::from_le_bytes([buf16[2], buf16[3]]), -32_767);

        let mut buf24 = [0u8; 6];
        write_channel_samples(
            buf24.as_mut_ptr().cast(),
            AsioSampleType::Int24Lsb,
            &interleaved,
            2,
            0,
            2,
        );
        assert_eq!([buf24[0], buf24[1], buf24[2]], [0xFF, 0xFF, 0x7F]);
        assert_eq!([buf24[3], buf24[4], buf24[5]], [0x01, 0x00, 0x80]);

        let mut buf32 = [0u8; 8];
        write_channel_samples(
            buf32.as_mut_ptr().cast(),
            AsioSampleType::Int32Lsb,
            &interleaved,
            2,
            0,
            2,
        );
        assert_eq!(
            i32::from_le_bytes(buf32[0..4].try_into().unwrap()),
            2_147_483_647
        );
        assert_eq!(
            i32::from_le_bytes(buf32[4..8].try_into().unwrap()),
            -2_147_483_647
        );

        let mut buff32 = [0u8; 8];
        write_channel_samples(
            buff32.as_mut_ptr().cast(),
            AsioSampleType::Float32Lsb,
            &interleaved,
            2,
            1,
            2,
        );
        assert_eq!(f32::from_le_bytes(buff32[0..4].try_into().unwrap()), 0.5);
        assert_eq!(f32::from_le_bytes(buff32[4..8].try_into().unwrap()), 0.0);
    }

    #[test]
    fn asio_callbacks_handle_reset_buffer_size_and_rate_changes_safely() {
        // Declining K_ASIO_BUFFER_SIZE_CHANGE tells compliant drivers to issue a reset request.
        let supported = unsafe {
            asio_message(
                K_ASIO_SELECTOR_SUPPORTED,
                K_ASIO_BUFFER_SIZE_CHANGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(supported, 0);

        let (_, mixer_source) = rodio::mixer::mixer(2, 48_000);
        let reset = Arc::new(AtomicBool::new(false));
        let cb = Arc::new(CallbackState {
            mixer_source: Mutex::new(mixer_source),
            scratch: Mutex::new(vec![0.0; 512]),
            channels: RwLock::new(Vec::new()),
            buffer_size: 256,
            num_channels: 2,
            sample_rate: 48_000,
            driver_raw: 0,
            use_output_ready: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            reset_requested: reset.clone(),
        });
        *ACTIVE_CALLBACK.write() = Some(cb.clone());

        // Same sample rate should not trigger a reset.
        unsafe { asio_sample_rate_changed(48_000.0) };
        assert!(!reset.load(Ordering::Acquire));

        // Different sample rate must trigger a reset.
        unsafe { asio_sample_rate_changed(96_000.0) };
        assert!(reset.swap(false, Ordering::AcqRel));

        // Resync request must trigger a reset.
        unsafe {
            asio_message(
                K_ASIO_RESYNC_REQUEST,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
        assert!(reset.swap(false, Ordering::AcqRel));

        // Buffer-size change must both stop buffer writes immediately AND request reset.
        unsafe {
            asio_message(
                K_ASIO_BUFFER_SIZE_CHANGE,
                512,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
        assert!(cb.stopping.load(Ordering::Acquire));
        assert!(reset.load(Ordering::Acquire));

        *ACTIVE_CALLBACK.write() = None;
    }
}
