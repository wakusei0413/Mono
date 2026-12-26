//! Core `wgpu` FX engine lifecycle, adapter/device initialization, and shared
//! render-pass / readback helpers.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::backdrop::{BackdropState, create_backdrop_pipeline};
use crate::crystal::{CrystalState, create_crystal_pipeline};
use crate::lyrics_fx::{LyricsState, create_lyrics_pipeline};

pub(crate) struct WgpuFxEngine {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) sampler: wgpu::Sampler,
    pub(crate) backdrop: BackdropState,
    pub(crate) crystal: CrystalState,
    pub(crate) lyrics: LyricsState,
}

static ENGINE: Mutex<Option<(u64, Option<WgpuFxEngine>)>> = Mutex::new(None);
static ENGINE_READY: AtomicBool = AtomicBool::new(false);
static DEVICE_GENERATION: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
// Serialize GPU tests that share the global ENGINE / DEVICE_GENERATION state.
pub(crate) static GPU_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Invalidate the cached adapter after the host display device is recreated.
/// The next background FX job recreates the device and its resource caches.
pub fn set_device_generation(generation: u64) {
    DEVICE_GENERATION.store(generation, Ordering::Release);
}

/// Returns true if the cross-platform `wgpu` WGSL shader backend is initialized and ready,
/// without ever blocking the caller. Use this on the UI thread so cold-start GPU init
/// never stalls animations or window transitions.
pub fn is_ready() -> bool {
    ENGINE_READY.load(Ordering::Acquire)
}

/// Returns true if the cross-platform `wgpu` WGSL shader backend is ready.
/// Initializes the engine on first call (prefer background threads or tests;
/// use [`is_ready`] on the UI thread).
pub fn is_available() -> bool {
    engine().is_some()
}

pub(crate) fn align_bytes_per_row(width: u32) -> u32 {
    let unpadded = width.saturating_mul(4);
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    unpadded.div_ceil(align) * align
}

pub(crate) fn create_fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    fragment_entry: &str,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_fullscreen"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment_entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Bgra8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_engine() -> Option<WgpuFxEngine> {
    // The FX engine is opportunistic (the UI has complete CPU fallbacks), so a
    // panic in wgpu or a shader/pipeline validation failure must never take
    // down the desktop process.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(create_engine_inner)) {
        Ok(engine) => engine,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown panic");
            log::error!("wgpu FX engine initialization failed: {message}");
            None
        }
    }
}

fn instance_backends() -> wgpu::Backends {
    #[cfg(all(test, windows))]
    {
        // CI registers SwiftShader's Vulkan ICD for the Windows GPU tests.
        wgpu::Backends::VULKAN
    }
    #[cfg(all(not(test), windows))]
    {
        // Do NOT enable Vulkan on Windows: wgpu initializes every requested
        // backend inside the process, and older Intel/AMD Vulkan ICDs
        // (e.g. Intel HD Graphics 620) can crash or misbehave right after
        // startup, killing the whole app without a Rust panic. Direct3D 12
        // ships with Windows 10+ and avoids loading third-party Vulkan ICDs.
        wgpu::Backends::DX12
    }
    #[cfg(not(windows))]
    {
        wgpu::Backends::all()
    }
}

fn create_engine_inner() -> Option<WgpuFxEngine> {
    #[cfg(windows)]
    if std::env::var("MONO_FORCE_WARP").is_ok_and(|value| value == "1") {
        return None;
    }
    let backends = instance_backends();
    let descriptor = wgpu::InstanceDescriptor {
        backends,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    };
    let instance = wgpu::Instance::new(descriptor);

    let adapter = pollster::block_on(async {
        let primary = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: false,
                compatible_surface: None,
                ..Default::default()
            })
            .await
            .ok();
        // Tests (SwiftShader) and non-Windows desktops may legitimately use a
        // software adapter. On Windows production builds WARP/Basic Render
        // Driver is rejected because DX12 shader translation on WARP has known
        // driver/validation failures; the CPU visual fallback is safer.
        let allow_software = cfg!(any(test, not(windows)));
        if let Some(adapter) = &primary
            && (allow_software || adapter.get_info().device_type != wgpu::DeviceType::Cpu)
        {
            return Some(adapter.clone());
        }
        // A backend can return a software adapter even for a non-fallback
        // request. Check the other enabled backends before accepting it.
        if let Some(hardware) = instance
            .enumerate_adapters(backends)
            .await
            .into_iter()
            .filter(|adapter| adapter.get_info().device_type != wgpu::DeviceType::Cpu)
            .min_by_key(|adapter| adapter.get_info().device_type != wgpu::DeviceType::IntegratedGpu)
        {
            return Some(hardware);
        }
        if allow_software {
            return primary.or(instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    force_fallback_adapter: true,
                    compatible_surface: None,
                    ..Default::default()
                })
                .await
                .ok());
        }
        match primary {
            Some(adapter) => log::info!(
                "GPU FX disabled: only a software adapter is available ({:?})",
                adapter.get_info()
            ),
            None => log::warn!("GPU FX disabled: no hardware GPU adapter (backends={backends:?})"),
        }
        None
    })?;
    #[cfg(test)]
    eprintln!("GPU test adapter: {:?}", adapter.get_info());

    let info = adapter.get_info();
    #[cfg(test)]
    let has_ts = adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY)
        && adapter
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
        && adapter
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
    #[cfg(test)]
    let required_features = if has_ts {
        wgpu::Features::TIMESTAMP_QUERY
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
    } else {
        wgpu::Features::empty()
    };
    #[cfg(not(test))]
    let required_features = wgpu::Features::empty();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("mono-gpu-fx"),
        required_features,
        required_limits:
            wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .ok()?;

    // wgpu's default uncaptured-error handler panics. This runs on a GPUI
    // background executor thread, where a panic can abort the task/executor;
    // install a logging handler instead and validate startup pipelines below.
    let handler: std::sync::Arc<dyn wgpu::UncapturedErrorHandler> =
        std::sync::Arc::new(|error| log::error!("wgpu FX uncaptured error: {error}"));
    device.on_uncaptured_error(handler);
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

    log::info!(
        "initialized wgpu WGSL shader FX engine (adapter={}, backend={:?}, type={:?})",
        info.name,
        info.backend,
        info.device_type
    );

    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("mono-backdrop-linear"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });

    let backdrop = create_backdrop_pipeline(&device);
    let crystal = create_crystal_pipeline(
        &adapter,
        &device,
        &queue,
        #[cfg(test)]
        has_ts,
    );
    let lyrics = create_lyrics_pipeline(&device);

    if let Some(error) = pollster::block_on(error_scope.pop()) {
        log::error!(
            "wgpu FX shader/pipeline validation failed on {} ({:?}): {error}",
            info.name,
            info.backend
        );
        return None;
    }

    Some(WgpuFxEngine {
        device,
        queue,
        sampler,
        backdrop,
        crystal,
        lyrics,
    })
}

pub(crate) fn engine() -> Option<parking_lot::MappedMutexGuard<'static, WgpuFxEngine>> {
    let mut cached = ENGINE.lock();
    let generation = DEVICE_GENERATION.load(Ordering::Acquire);
    if cached
        .as_ref()
        .is_none_or(|(previous, _)| *previous != generation)
    {
        let replacement = create_engine();
        ENGINE_READY.store(replacement.is_some(), Ordering::Release);
        *cached = Some((generation, replacement));
    }
    parking_lot::MutexGuard::try_map(cached, |cached| cached.as_mut()?.1.as_mut()).ok()
}

impl WgpuFxEngine {
    pub(crate) fn record_pass(
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        pipeline: &wgpu::RenderPipeline,
        bind_group: &wgpu::BindGroup,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    pub(crate) fn record_copy_to_staging(
        encoder: &mut wgpu::CommandEncoder,
        tex: &wgpu::Texture,
        buf: &wgpu::Buffer,
        width: u32,
        height: u32,
        padded_bytes_per_row: u32,
    ) {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    pub(crate) fn readback_buffer(
        &self,
        buf: &wgpu::Buffer,
        width: u32,
        height: u32,
        padded_bytes_per_row: u32,
    ) -> Option<Vec<u8>> {
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        if let Err(err) = self.device.poll(wgpu::PollType::wait_indefinitely()) {
            log::warn!("wgpu poll failed during readback: {err:?}");
            return None;
        }
        let ok = match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(res) => res.is_ok(),
            Err(err) => {
                log::warn!("wgpu readback timed out or disconnected: {err}");
                return None;
            }
        };
        if !ok {
            return None;
        }
        let row_bytes = (width as usize).checked_mul(4);
        let out_len = row_bytes.and_then(|rb| rb.checked_mul(height as usize));
        let stride = padded_bytes_per_row as usize;
        let max_end = row_bytes.and_then(|rb| {
            let h = height as usize;
            if h == 0 {
                Some(0)
            } else {
                (h - 1).checked_mul(stride)?.checked_add(rb)
            }
        });
        let (Some(row_bytes), Some(out_len), Some(max_end)) = (row_bytes, out_len, max_end) else {
            buf.unmap();
            return None;
        };
        let Ok(mapped) = slice.get_mapped_range() else {
            buf.unmap();
            return None;
        };
        if max_end > mapped.len() {
            drop(mapped);
            buf.unmap();
            return None;
        }
        // Avoid zero-filling the full multi-megabyte readback buffer before overwriting every row.
        let mut out = Vec::with_capacity(out_len);
        for y in 0..(height as usize) {
            let src_start = y * stride;
            let src_end = src_start + row_bytes;
            out.extend_from_slice(&mapped[src_start..src_end]);
        }
        drop(mapped);
        buf.unmap();
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backdrop::{render_ambient_wave, render_backdrop};
    use crate::crystal::{CRYSTAL_OVERSCAN, CrystalRenderParams, render_crystal_cover};
    use crate::lyrics_fx::{LyricsGpuParams, render_lyrics_line};
    use crate::palette::{BackdropPalette, render_mesh_bgra_cpu};

    #[test]
    fn wgpu_wgsl_backdrop_matches_cpu_reference_and_blurs_on_gpu() {
        let _guard = GPU_TEST_LOCK.lock();
        assert!(
            is_available(),
            "wgpu hardware or software fallback adapter should be available"
        );
        let palette = BackdropPalette::default_neutral();
        let w = 192;
        let h = 120;

        let gpu = render_backdrop(&palette, w, h, 0.0, 0.0, true, 3.6)
            .expect("wgpu backdrop rendering must succeed");
        let cpu = render_mesh_bgra_cpu(&palette, w, h);

        assert_eq!(gpu.mesh_bgra.len(), cpu.len());
        assert!(gpu.mesh_bgra.chunks_exact(4).all(|px| px[3] == 255));

        let mut max_diff = 0i32;
        let mut mean_diff = 0u64;
        for (&g, &c) in gpu.mesh_bgra.iter().zip(cpu.iter()) {
            let d = (g as i32 - c as i32).abs();
            max_diff = max_diff.max(d);
            mean_diff += d as u64;
        }
        let avg = mean_diff as f64 / cpu.len() as f64;
        assert!(
            max_diff <= 4 && avg < 1.0,
            "wgpu WGSL mesh diverged from CPU reference: max_diff={max_diff}, avg={avg:.3}"
        );

        let glass = gpu.glass_bgra.expect("wgpu frost blur must be returned");
        assert_eq!(glass.len(), cpu.len());
        assert!(glass.chunks_exact(4).all(|px| px[3] == 255));

        // Animated flowing mesh at t=5.0 must visibly differ from t=0.0.
        let flow = render_backdrop(&palette, w, h, 5.0, 1.0, false, 3.6)
            .expect("wgpu flowing backdrop must succeed");
        assert_ne!(
            flow.mesh_bgra, gpu.mesh_bgra,
            "animated wgpu flow frame should advance with time"
        );

        // Ambient waveform shader produces a valid BGRA buffer with luminous pixels.
        let wave = render_ambient_wave(&palette, 192, 48, 1.25, 0.8)
            .expect("wgpu ambient waveform must succeed");
        assert_eq!(wave.len(), 192 * 48 * 4);
        assert!(
            wave.chunks_exact(4).any(|px| px[3] > 20),
            "waveform ribbon should produce visible luminous pixels"
        );

        set_device_generation(1);
        let recovered = render_backdrop(&palette, w, h, 0.0, 0.0, true, 3.6)
            .expect("backdrop must render after host device recreation");
        assert_eq!(ENGINE.lock().as_ref().unwrap().0, 1);
        assert_eq!(recovered.mesh_bgra, gpu.mesh_bgra);
        assert_eq!(recovered.glass_bgra.as_deref(), Some(glass.as_slice()));

        // 3D crystal cover shader compiles and renders a transparent-backed crystal block.
        let mut glass_params = CrystalRenderParams {
            overscan: 1.0,
            rot: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            round_shape: false,
            content_mode: 1,
            time_secs: 0.0,
            drag_offset: [0.0, 0.0],
            hover_pos: [0.0, 0.0],
            hover_amount: 0.0,
            cover_fade: 1.0,
            accent_rgb: [0.95, 0.25, 0.42],
            is_dark: true,
            audio_fx: [0.4, 0.3, 0.2, 0.5],
            audio_motion: [0.03, 0.25, 0.6, 1.0],
        };
        glass_params.content_mode = 2;
        let glass = render_crystal_cover(128, 128, &glass_params, None).unwrap();
        let face = glass[(64 * 128 + 64) * 4 + 3];
        assert!((8..80).contains(&face), "glass face alpha: {face}");
        assert!(glass.chunks_exact(4).any(|p| p[3] > face + 30));
        assert_eq!(glass[3], 0);

        // At full beat and oblique yaw the near corners must fit inside the
        // expanded render target. Ignore the translucent floor reflection.
        glass_params.overscan = CRYSTAL_OVERSCAN;
        glass_params.content_mode = 1;
        glass_params.audio_fx = [1.0; 4];
        glass_params.drag_offset = [0.04, -0.05];
        for angle in (0..360).step_by(15) {
            let (sn, cs) = (angle as f32).to_radians().sin_cos();
            glass_params.rot = [[cs, 0., sn], [0., 1., 0.], [-sn, 0., cs]];
            let frame = render_crystal_cover(128, 128, &glass_params, None).unwrap();
            assert_eq!(frame[(64 * 128 + 64) * 4 + 3], 255);
            for (i, pixel) in frame.chunks_exact(4).enumerate() {
                if pixel[3] > 240 {
                    assert!(
                        (2..126).contains(&(i % 128)) && (2..126).contains(&(i / 128)),
                        "crystal reached render target edge at {angle} degrees"
                    );
                }
            }
        }

        let crystal = render_crystal_cover(
            128,
            128,
            &CrystalRenderParams {
                overscan: 1.0,
                rot: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                round_shape: false,
                content_mode: 1,
                time_secs: 0.0,
                drag_offset: [0.0, 0.0],
                hover_pos: [0.0, 0.0],
                hover_amount: 0.0,
                cover_fade: 1.0,
                accent_rgb: [0.95, 0.25, 0.42],
                is_dark: true,
                audio_fx: [0.4, 0.3, 0.2, 0.5],
                audio_motion: [0.03, 0.25, 0.6, 1.0],
            },
            None,
        )
        .expect("wgpu 3D crystal rendering must succeed");
        assert_eq!(crystal.len(), 128 * 128 * 4);
        assert_eq!(
            crystal[3], 0,
            "top-left corner outside crystal must be transparent"
        );
        let center = (64 * 128 + 64) * 4;
        assert_eq!(crystal[center + 3], 255, "center of crystal must be opaque");

        // Unified cross-platform lyrics WGSL shader: dual-sigma bloom, DoF blur, and edge fade.
        let lw = 128u32;
        let lh = 96u32;
        let mut src = vec![0u8; (lw * lh * 4) as usize];
        for y in 40..56 {
            for x in 48..80 {
                let i = ((y * lw + x) * 4) as usize;
                src[i + 1] = 220; // emission (.g)
                src[i + 2] = 255; // crisp fg (.r)
                src[i + 3] = 255;
            }
        }
        let active_out = render_lyrics_line(
            lw,
            lh,
            &src,
            &LyricsGpuParams {
                sigma_a: 10.0,
                sigma_b: 4.5,
                outer_alpha: 0.35,
                inner_alpha: 0.25,
                is_blurred_line: false,
                fade: Some([0.0, lh as f32, 20.0, 20.0]),
            },
        )
        .expect("wgpu active lyrics bloom pass must succeed");
        assert_eq!(active_out.len(), src.len());
        // Center stays crisp white, and halo spills outside the glyph box.
        assert!(active_out[((48 * lw + 64) * 4 + 3) as usize] > 240);
        assert!(active_out[((36 * lw + 64) * 4 + 3) as usize] > 10);
        // Top fade apron reaches zero alpha.
        assert_eq!(active_out[3], 0);

        let blurred_out = render_lyrics_line(
            lw,
            lh,
            &src,
            &LyricsGpuParams {
                sigma_a: 4.0,
                sigma_b: 0.0,
                outer_alpha: 0.0,
                inner_alpha: 0.0,
                is_blurred_line: true,
                fade: None,
            },
        )
        .expect("wgpu inactive blurred lyrics pass must succeed");
        assert!(blurred_out[((37 * lw + 64) * 4 + 3) as usize] > 15);
    }
}
