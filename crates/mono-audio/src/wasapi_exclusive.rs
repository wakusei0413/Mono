//! Native Windows WASAPI Exclusive (Bit-Perfect) audio output stream.
//!
//! Bypasses the Windows Audio Engine mixer (`AUDCLNT_SHAREMODE_EXCLUSIVE`) and
//! negotiates the track's native sample rate and highest bit-exact PCM format
//! supported by the hardware DAC, pulling samples from a `rodio::mixer::Mixer`.

#![cfg(target_os = "windows")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use parking_lot::Mutex;
use rodio::mixer::{Mixer, MixerSource};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_SHAREMODE_EXCLUSIVE,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, DEVICE_STATE_ACTIVE, IAudioClient, IAudioRenderClient,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eConsole, eRender,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, STGM_READ,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, SetEvent, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
    WaitForSingleObject,
};

/// Wire sample format negotiated with the DAC in WASAPI Exclusive mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclusiveWireFormat {
    Int32,
    Int24In32,
    Int24Packed,
    Float32,
    Int16,
}

impl ExclusiveWireFormat {
    pub fn bit_depth(self) -> u8 {
        match self {
            ExclusiveWireFormat::Int32 | ExclusiveWireFormat::Float32 => 32,
            ExclusiveWireFormat::Int24In32 | ExclusiveWireFormat::Int24Packed => 24,
            ExclusiveWireFormat::Int16 => 16,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExclusiveWireFormat::Int32 => "PCM 32-bit",
            ExclusiveWireFormat::Int24In32 => "PCM 24-bit (32-bit)",
            ExclusiveWireFormat::Int24Packed => "PCM 24-bit",
            ExclusiveWireFormat::Float32 => "Float 32-bit",
            ExclusiveWireFormat::Int16 => "PCM 16-bit",
        }
    }

    fn container_bits(self) -> u16 {
        match self {
            ExclusiveWireFormat::Int32
            | ExclusiveWireFormat::Int24In32
            | ExclusiveWireFormat::Float32 => 32,
            ExclusiveWireFormat::Int24Packed => 24,
            ExclusiveWireFormat::Int16 => 16,
        }
    }

    fn valid_bits(self) -> u16 {
        self.bit_depth() as u16
    }
}

struct OwnedEvent(HANDLE);

// SAFETY: Win32 auto-reset event handles may be waited on and signaled across threads;
// `CloseHandle` runs exactly once when the final `Arc<OwnedEvent>` drops.
unsafe impl Send for OwnedEvent {}
unsafe impl Sync for OwnedEvent {}

impl OwnedEvent {
    fn create() -> Result<Self, String> {
        unsafe { CreateEventW(None, false, false, None) }
            .map(Self)
            .map_err(|e| format!("CreateEventW failed: {e}"))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Active native WASAPI Exclusive output stream backed by a `rodio::mixer::Mixer`.
pub struct WasapiExclusiveStream {
    mixer: Mixer,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    event: Arc<OwnedEvent>,
    thread: Option<JoinHandle<()>>,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub wire_format: ExclusiveWireFormat,
}

impl WasapiExclusiveStream {
    /// Open a WASAPI Exclusive stream on `wanted_device` (or the system default
    /// render endpoint) at the exact `target_rate` and `target_channels`.
    pub fn open(
        wanted_device: Option<&str>,
        target_rate: u32,
        target_channels: u16,
    ) -> Result<Self, String> {
        let rate = target_rate.max(8_000);
        let channels = target_channels.clamp(1, 8);
        let (mixer, mixer_source) = rodio::mixer::mixer(channels, rate);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_thread = alive.clone();
        let last_error = Arc::new(Mutex::new(None));
        let last_error_thread = last_error.clone();
        let event = Arc::new(OwnedEvent::create()?);
        let event_thread = event.clone();
        let wanted = wanted_device.map(str::to_string);

        let (init_tx, init_rx) =
            std::sync::mpsc::sync_channel::<Result<(String, ExclusiveWireFormat), String>>(1);

        let thread = std::thread::Builder::new()
            .name("mono-wasapi-exclusive".into())
            .spawn(move || {
                wasapi_render_thread(
                    wanted,
                    rate,
                    channels,
                    mixer_source,
                    stop_thread,
                    alive_thread,
                    last_error_thread,
                    event_thread,
                    init_tx,
                );
            })
            .map_err(|e| format!("spawn WASAPI thread failed: {e}"))?;

        match init_rx.recv() {
            Ok(Ok((device_name, wire_format))) => Ok(Self {
                mixer,
                stop,
                alive,
                last_error,
                event,
                thread: Some(thread),
                device_name,
                sample_rate: rate,
                channels,
                wire_format,
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err("WASAPI exclusive thread exited during initialization".into())
            }
        }
    }

    pub fn mixer(&self) -> &Mixer {
        &self.mixer
    }

    /// `false` once the render thread has terminated (e.g. DAC unplugged or
    /// exclusive session invalidated by another process).
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Reason the render thread terminated unexpectedly, if any.
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().clone()
    }
}

impl Drop for WasapiExclusiveStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.event.signal();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // `self.event` drops strictly after the render thread has joined.
    }
}

struct ComGuard(bool);
impl ComGuard {
    fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(format!("CoInitializeEx failed: {hr:?}"))
        }
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn friendly_name(device: &IMMDevice) -> Option<String> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let mut prop = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let name = prop.to_string();
        let _ = PropVariantClear(&mut prop);
        let trimmed = name.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
}

fn find_device(wanted: Option<&str>) -> Result<(IMMDevice, String), String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("IMMDeviceEnumerator failed: {e}"))?;

        if let Some(target) = wanted
            && let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
        {
            let count = collection.GetCount().unwrap_or(0);
            for idx in 0..count {
                if let Ok(dev) = collection.Item(idx)
                    && let Some(name) = friendly_name(&dev)
                    && name == target
                {
                    return Ok((dev, name));
                }
            }
        }

        let dev = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| format!("GetDefaultAudioEndpoint failed: {e}"))?;
        let name = friendly_name(&dev).unwrap_or_else(|| "Default Audio Device".into());
        Ok((dev, name))
    }
}

fn build_extensible(
    sample_rate: u32,
    channels: u16,
    fmt: ExclusiveWireFormat,
) -> WAVEFORMATEXTENSIBLE {
    let bits = fmt.container_bits();
    let block_align = channels * (bits / 8);
    let avg_bytes = sample_rate * block_align as u32;
    let channel_mask = match channels {
        1 => 0x0000_0004, // SPEAKER_FRONT_CENTER
        2 => 0x0000_0003, // SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT
        n => (1u32 << n.min(18)) - 1,
    };
    let sub_format = match fmt {
        ExclusiveWireFormat::Float32 => KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        _ => KSDATAFORMAT_SUBTYPE_PCM,
    };
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes,
            nBlockAlign: block_align,
            wBitsPerSample: bits,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: fmt.valid_bits(),
        },
        dwChannelMask: channel_mask,
        SubFormat: sub_format,
    }
}

fn build_pcm16_plain(sample_rate: u32, channels: u16) -> WAVEFORMATEX {
    let block_align = channels * 2;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: channels,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * block_align as u32,
        nBlockAlign: block_align,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

enum NegotiatedFormat {
    Extensible(WAVEFORMATEXTENSIBLE, ExclusiveWireFormat),
    PlainPcm16(WAVEFORMATEX),
}

impl NegotiatedFormat {
    fn as_ptr(&self) -> *const WAVEFORMATEX {
        match self {
            NegotiatedFormat::Extensible(ext, _) => &ext.Format as *const WAVEFORMATEX,
            NegotiatedFormat::PlainPcm16(plain) => plain as *const WAVEFORMATEX,
        }
    }

    fn wire_format(&self) -> ExclusiveWireFormat {
        match self {
            NegotiatedFormat::Extensible(_, wf) => *wf,
            NegotiatedFormat::PlainPcm16(_) => ExclusiveWireFormat::Int16,
        }
    }
}

fn negotiate_format(
    client: &IAudioClient,
    sample_rate: u32,
    channels: u16,
) -> Result<NegotiatedFormat, String> {
    let order = [
        ExclusiveWireFormat::Int32,
        ExclusiveWireFormat::Int24In32,
        ExclusiveWireFormat::Int24Packed,
        ExclusiveWireFormat::Float32,
        ExclusiveWireFormat::Int16,
    ];
    for wf in order {
        let ext = build_extensible(sample_rate, channels, wf);
        let hr =
            unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &ext.Format, None) };
        if hr.is_ok() {
            return Ok(NegotiatedFormat::Extensible(ext, wf));
        }
    }
    // Some legacy USB DACs only accept plain WAVEFORMATEX for 16-bit PCM.
    let plain = build_pcm16_plain(sample_rate, channels);
    let hr = unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &plain, None) };
    if hr.is_ok() {
        return Ok(NegotiatedFormat::PlainPcm16(plain));
    }
    Err(format!(
        "DAC does not support {sample_rate} Hz / {channels}ch in WASAPI Exclusive mode"
    ))
}

fn init_exclusive_client(
    device: &IMMDevice,
    sample_rate: u32,
    channels: u16,
) -> Result<(IAudioClient, ExclusiveWireFormat, u32), String> {
    unsafe {
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("Activate IAudioClient failed: {e}"))?;
        let fmt = negotiate_format(&client, sample_rate, channels)?;
        let mut default_period = 0i64;
        let mut min_period = 0i64;
        client
            .GetDevicePeriod(Some(&mut default_period), Some(&mut min_period))
            .map_err(|e| format!("GetDevicePeriod failed: {e}"))?;
        let period = default_period.max(100_000); // >= 10 ms (100ns units)

        match client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            period,
            period,
            fmt.as_ptr(),
            None,
        ) {
            Ok(()) => {
                let frames = client
                    .GetBufferSize()
                    .map_err(|e| format!("GetBufferSize failed: {e}"))?;
                Ok((client, fmt.wire_format(), frames))
            }
            Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                // MSDN alignment retry procedure for exclusive mode.
                let frames = client
                    .GetBufferSize()
                    .map_err(|e| format!("GetBufferSize (align) failed: {e}"))?;
                drop(client);
                let aligned_period =
                    ((10_000_000.0 * frames as f64 / sample_rate as f64) + 0.5) as i64;
                let client2: IAudioClient = device
                    .Activate(CLSCTX_ALL, None)
                    .map_err(|e| format!("Re-activate IAudioClient failed: {e}"))?;
                client2
                    .Initialize(
                        AUDCLNT_SHAREMODE_EXCLUSIVE,
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        aligned_period,
                        aligned_period,
                        fmt.as_ptr(),
                        None,
                    )
                    .map_err(|e| format!("WASAPI Exclusive Initialize (aligned) failed: {e}"))?;
                let frames2 = client2
                    .GetBufferSize()
                    .map_err(|e| format!("GetBufferSize (aligned) failed: {e}"))?;
                Ok((client2, fmt.wire_format(), frames2))
            }
            Err(e) => Err(format!("WASAPI Exclusive Initialize failed: {e}")),
        }
    }
}

struct AliveGuard(Arc<AtomicBool>);
impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[allow(clippy::too_many_arguments)]
fn wasapi_render_thread(
    wanted: Option<String>,
    sample_rate: u32,
    channels: u16,
    mut source: MixerSource,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    event: Arc<OwnedEvent>,
    init_tx: std::sync::mpsc::SyncSender<Result<(String, ExclusiveWireFormat), String>>,
) {
    let _alive = AliveGuard(alive);
    let _com = match ComGuard::init() {
        Ok(g) => g,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };

    let (device, device_name) = match find_device(wanted.as_deref()) {
        Ok(d) => d,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };

    let (client, wire_format, buffer_frames) =
        match init_exclusive_client(&device, sample_rate, channels) {
            Ok(v) => v,
            Err(e) => {
                let _ = init_tx.send(Err(e));
                return;
            }
        };

    if let Err(e) = unsafe { client.SetEventHandle(event.raw()) } {
        let _ = init_tx.send(Err(format!("SetEventHandle failed: {e}")));
        return;
    }

    let render_client: IAudioRenderClient = match unsafe { client.GetService() } {
        Ok(rc) => rc,
        Err(e) => {
            let _ = init_tx.send(Err(format!("GetService<IAudioRenderClient> failed: {e}")));
            return;
        }
    };

    // Pre-fill initial buffer before starting the hardware stream.
    let prefill_res: Result<(), String> = unsafe {
        match render_client.GetBuffer(buffer_frames) {
            Ok(buf) => {
                write_samples(
                    buf,
                    buffer_frames as usize * channels as usize,
                    wire_format,
                    &mut source,
                );
                render_client
                    .ReleaseBuffer(buffer_frames, 0)
                    .map_err(|e| format!("WASAPI pre-fill ReleaseBuffer failed: {e}"))
            }
            Err(e) => Err(format!("WASAPI pre-fill GetBuffer failed: {e}")),
        }
    };
    if let Err(e) = prefill_res {
        let _ = init_tx.send(Err(e));
        return;
    }

    if let Err(e) = unsafe { client.Start() } {
        let _ = init_tx.send(Err(format!("IAudioClient::Start failed: {e}")));
        return;
    }

    let _ = init_tx.send(Ok((device_name, wire_format)));

    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }

    let samples_per_buf = buffer_frames as usize * channels as usize;
    while !stop.load(Ordering::Acquire) {
        let wait = unsafe { WaitForSingleObject(event.raw(), 100) };
        if stop.load(Ordering::Acquire) {
            break;
        }
        if wait != WAIT_OBJECT_0 {
            continue;
        }
        unsafe {
            match render_client.GetBuffer(buffer_frames) {
                Ok(buf) => {
                    write_samples(buf, samples_per_buf, wire_format, &mut source);
                    if let Err(e) = render_client.ReleaseBuffer(buffer_frames, 0) {
                        log::warn!(
                            "WASAPI Exclusive ReleaseBuffer failed (device lost/preempted): {e}"
                        );
                        *last_error.lock() = Some(format!("WASAPI Exclusive stream lost: {e}"));
                        break;
                    }
                }
                Err(e) => {
                    log::warn!("WASAPI Exclusive GetBuffer failed (device lost/preempted): {e}");
                    *last_error.lock() = Some(format!("WASAPI Exclusive stream lost: {e}"));
                    break;
                }
            }
        }
    }

    unsafe {
        let _ = client.Stop();
    }
}

#[inline]
unsafe fn write_samples(
    dst: *mut u8,
    count: usize,
    fmt: ExclusiveWireFormat,
    source: &mut MixerSource,
) {
    match fmt {
        ExclusiveWireFormat::Float32 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut f32, count) };
            for slot in out {
                *slot = source.next().unwrap_or(0.0).clamp(-1.0, 1.0);
            }
        }
        ExclusiveWireFormat::Int32 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut i32, count) };
            for slot in out {
                let s = source.next().unwrap_or(0.0).clamp(-1.0, 1.0);
                *slot = crate::pcm(s as f64, 32);
            }
        }
        ExclusiveWireFormat::Int24In32 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut i32, count) };
            for slot in out {
                let s = source.next().unwrap_or(0.0).clamp(-1.0, 1.0);
                let v24 = crate::pcm(s as f64, 24);
                *slot = v24 << 8;
            }
        }
        ExclusiveWireFormat::Int24Packed => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst, count * 3) };
            for i in 0..count {
                let s = source.next().unwrap_or(0.0).clamp(-1.0, 1.0);
                let v24 = crate::pcm(s as f64, 24);
                let bytes = v24.to_le_bytes();
                let off = i * 3;
                out[off] = bytes[0];
                out[off + 1] = bytes[1];
                out[off + 2] = bytes[2];
            }
        }
        ExclusiveWireFormat::Int16 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut i16, count) };
            for slot in out {
                let s = source.next().unwrap_or(0.0).clamp(-1.0, 1.0);
                *slot = crate::pcm(s as f64, 16) as i16;
            }
        }
    }
}
