use anyhow::{Context, Result};
#[cfg(debug_assertions)]
use gpui_util::ResultExt;
use itertools::Itertools;
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::{
            D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL,
            D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
        },
        Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_DEBUG,
            D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS, D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS,
            D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
        },
        Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1},
    },
};
use windows::core::Interface;

pub(crate) fn try_to_recover_from_device_lost<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    (0..5)
        .map(|i| {
            if i > 0 {
                // Add a small delay before retrying
                std::thread::sleep(std::time::Duration::from_millis(100 + i * 10));
            }
            f()
        })
        .find_or_last(Result::is_ok)
        .unwrap()
        .context("DirectXRenderer failed to recover from lost device after multiple attempts")
}

#[derive(Clone)]
pub(crate) struct DirectXDevices {
    pub(crate) adapter: IDXGIAdapter1,
    pub(crate) dxgi_factory: IDXGIFactory1,
    pub(crate) device: ID3D11Device,
    pub(crate) device_context: ID3D11DeviceContext,
}

impl DirectXDevices {
    pub(crate) fn new() -> Result<Self> {
        if !std::env::var("MONO_FORCE_WARP").is_ok_and(|value| value == "1") {
            match Self::hardware() {
                Ok(devices) => return Ok(devices),
                Err(err) => log::warn!("Hardware rendering unavailable ({err:#}), trying WARP"),
            }
        }
        Self::warp().context("Creating Direct3D WARP software renderer")
    }

    fn hardware() -> Result<Self> {
        let factory = get_dxgi_factory().context("Creating DXGI factory")?;
        let debug = check_debug_layer_available();
        for index in 0.. {
            let adapter = unsafe { factory.EnumAdapters1(index)? };
            match get_device(Some(&adapter), debug) {
                Ok((device, device_context)) => {
                    if let Ok(desc) = unsafe { adapter.GetDesc1() } {
                        log::info!(
                            "Using GPU: {}",
                            String::from_utf16_lossy(&desc.Description).trim_end_matches('\0')
                        );
                    }
                    return Ok(Self {
                        adapter,
                        dxgi_factory: factory,
                        device,
                        device_context,
                    });
                }
                Err(err) => log::warn!("Skipping DXGI adapter {index}: {err:#}"),
            }
        }
        unreachable!()
    }

    fn warp() -> Result<Self> {
        // WARP can work even when DXGI enumerates no physical adapters.
        let (device, device_context) = get_device(None, false)?;
        let dxgi: IDXGIDevice = device.cast()?;
        let adapter: IDXGIAdapter1 = unsafe { dxgi.GetAdapter()? }.cast()?;
        let dxgi_factory = unsafe { adapter.GetParent::<IDXGIFactory1>()? };
        log::info!("Using Direct3D WARP (CPU rendering)");
        Ok(Self {
            adapter,
            dxgi_factory,
            device,
            device_context,
        })
    }
}

#[inline]
fn check_debug_layer_available() -> bool {
    #[cfg(debug_assertions)]
    {
        // Only enable the heavy D3D11 SDK debug layers when explicitly asked,
        // keeping everyday debug runs lean on RAM and CPU.
        if !std::env::var("GPUI_D3D11_DEBUG").is_ok_and(|v| v == "1") {
            return false;
        }
        use windows::Win32::Graphics::Dxgi::{DXGIGetDebugInterface1, IDXGIInfoQueue};

        unsafe { DXGIGetDebugInterface1::<IDXGIInfoQueue>(0) }
            .log_err()
            .is_some()
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

#[inline]
fn get_dxgi_factory() -> Result<IDXGIFactory1> {
    // `CreateDXGIFactory1` works natively on Windows 7 SP1 through Windows 11
    // (avoiding Win8.1+ `CreateDXGIFactory2` and Win10 1803+ `IDXGIFactory6`).
    unsafe { Ok(CreateDXGIFactory1()?) }
}

fn get_device(
    adapter: Option<&IDXGIAdapter>,
    debug_layer_available: bool,
) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let driver = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        D3D_DRIVER_TYPE_WARP
    };
    let mut context = None;
    let mut feature_level = D3D_FEATURE_LEVEL::default();
    let mut device: Option<ID3D11Device> = None;
    let device_flags = if debug_layer_available {
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_DEBUG
    } else {
        D3D11_CREATE_DEVICE_BGRA_SUPPORT
    };
    let mut create = |levels: &[D3D_FEATURE_LEVEL]| unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            HMODULE::default(),
            device_flags,
            Some(levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut feature_level),
            Some(&mut context),
        )
    };
    // The original Windows 7 runtime rejects the entire list if it contains 11.1.
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
    ];
    match create(&levels) {
        Err(err) if err.code() == windows::Win32::Foundation::E_INVALIDARG => create(&levels[1..])?,
        result => result?,
    }
    let device = device.context("Missing D3D11 device")?;
    let context = context.context("Missing D3D11 context")?;
    // Structured buffers are mandatory from feature level 11.0 onwards.
    if feature_level != D3D_FEATURE_LEVEL_10_1 {
        return Ok((device, context));
    }
    let mut data = D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS::default();
    unsafe {
        device
            .CheckFeatureSupport(
                D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS,
                &mut data as *mut _ as _,
                std::mem::size_of::<D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS>() as u32,
            )
            .context("Checking GPU device feature support")?;
    }
    if data
        .ComputeShaders_Plus_RawAndStructuredBuffers_Via_Shader_4_x
        .as_bool()
    {
        Ok((device, context))
    } else {
        Err(anyhow::anyhow!(
            "Required feature StructuredBuffer is not supported by GPU/driver"
        ))
    }
}
