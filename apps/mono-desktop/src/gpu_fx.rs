//! Cross-platform GPU shader visual-effects backend powered by `wgpu` and a
//! single WGSL shader source (`shaders/backdrop.wgsl`).
//!
//! Runs natively across Windows (DX12 / Vulkan), macOS (Metal), and Linux
//! (Vulkan) with zero platform-specific shader copies and zero `unsafe` code:
//! - Pass 1 (`ps_mesh_backdrop`): 5-lobe rotated elliptical Oklab Gaussian
//!   flowing mesh gradient with readability shaping, vignette, and IGN dithering.
//! - Pass 2 & 3 (`ps_blur_h` / `ps_blur_v`): Two-pass separable Gaussian blur
//!   for the frosted player-bar glass strip.
//! - Ambient waveform (`ps_ambient_wave`): Luminous audio waveform ribbons.

use std::sync::OnceLock;

use bytemuck::{Pod, Zeroable};
use parking_lot::Mutex;

use crate::backdrop::BackdropPalette;

/// Single cross-platform WGSL shader source shared across DX12, Metal, and Vulkan.
pub const WGSL_SOURCE: &str = include_str!("../shaders/backdrop.wgsl");

/// Output buffers produced by the GPU shader pipeline (BGRA8 byte order for GPUI `RenderImage`).
pub struct GpuBackdropOutput {
    pub mesh_bgra: Vec<u8>,
    pub glass_bgra: Option<Vec<u8>>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BackdropParams {
    u_base: [f32; 4],
    u_primary: [f32; 4],
    u_secondary: [f32; 4],
    u_accent: [f32; 4],
    u_viewport: [f32; 4],
    u_blur: [f32; 4],
}

struct TargetSet {
    width: u32,
    height: u32,
    padded_bytes_per_row: u32,
    tex_a: wgpu::Texture,
    view_a: wgpu::TextureView,
    _tex_b: wgpu::Texture,
    view_b: wgpu::TextureView,
    bg_blur_from_a: wgpu::BindGroup,
    bg_blur_from_b: wgpu::BindGroup,
    staging_mesh: wgpu::Buffer,
    staging_glass: wgpu::Buffer,
}

struct WgpuFxEngine {
    device: wgpu::Device,
    queue: wgpu::Queue,
    uniform_buf: wgpu::Buffer,
    sampler: wgpu::Sampler,
    bg_uniform_only: wgpu::BindGroup,
    blur_bgl: wgpu::BindGroupLayout,
    pipeline_mesh: wgpu::RenderPipeline,
    pipeline_blur_h: wgpu::RenderPipeline,
    pipeline_blur_v: wgpu::RenderPipeline,
    pipeline_wave: wgpu::RenderPipeline,
    targets: Option<TargetSet>,
}

static ENGINE: OnceLock<Option<Mutex<WgpuFxEngine>>> = OnceLock::new();

fn align_bytes_per_row(width: u32) -> u32 {
    let unpadded = width.saturating_mul(4);
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    unpadded.div_ceil(align) * align
}

fn create_pipeline(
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
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());

    let adapter = pollster::block_on(async {
        let primary = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: false,
                compatible_surface: None,
                ..Default::default()
            })
            .await;
        if let Ok(adapter) = primary {
            return Some(adapter);
        }
        instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: true,
                compatible_surface: None,
                ..Default::default()
            })
            .await
            .ok()
    })?;

    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("mono-gpu-fx"),
        required_features: wgpu::Features::empty(),
        required_limits:
            wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .ok()?;

    log::info!(
        "initialized wgpu WGSL shader FX engine (adapter={}, backend={:?}, type={:?})",
        info.name,
        info.backend,
        info.device_type
    );

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mono-backdrop-wgsl"),
        source: wgpu::ShaderSource::Wgsl(WGSL_SOURCE.into()),
    });

    let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mono-backdrop-params"),
        size: std::mem::size_of::<BackdropParams>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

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

    let uniform_only_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("mono-backdrop-uniform-bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });

    let blur_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("mono-backdrop-blur-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });

    let bg_uniform_only = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mono-backdrop-uniform-bg"),
        layout: &uniform_only_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform_buf.as_entire_binding(),
        }],
    });

    let uniform_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mono-backdrop-uniform-layout"),
        bind_group_layouts: &[Some(&uniform_only_bgl)],
        immediate_size: 0,
    });

    let blur_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mono-backdrop-blur-layout"),
        bind_group_layouts: &[Some(&blur_bgl)],
        immediate_size: 0,
    });

    let pipeline_mesh = create_pipeline(
        &device,
        "mono-mesh-pipeline",
        &uniform_layout,
        &shader,
        "ps_mesh_backdrop",
    );
    let pipeline_blur_h = create_pipeline(
        &device,
        "mono-blur-h-pipeline",
        &blur_layout,
        &shader,
        "ps_blur_h",
    );
    let pipeline_blur_v = create_pipeline(
        &device,
        "mono-blur-v-pipeline",
        &blur_layout,
        &shader,
        "ps_blur_v",
    );
    let pipeline_wave = create_pipeline(
        &device,
        "mono-wave-pipeline",
        &uniform_layout,
        &shader,
        "ps_ambient_wave",
    );

    Some(WgpuFxEngine {
        device,
        queue,
        uniform_buf,
        sampler,
        bg_uniform_only,
        blur_bgl,
        pipeline_mesh,
        pipeline_blur_h,
        pipeline_blur_v,
        pipeline_wave,
        targets: None,
    })
}

fn engine() -> Option<&'static Mutex<WgpuFxEngine>> {
    ENGINE
        .get_or_init(|| create_engine().map(Mutex::new))
        .as_ref()
}

impl WgpuFxEngine {
    fn ensure_targets(&mut self, width: u32, height: u32) -> &TargetSet {
        let needs_rebuild = self
            .targets
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height);
        if needs_rebuild {
            let tex_desc = wgpu::TextureDescriptor {
                label: Some("mono-backdrop-rt"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            };
            let tex_a = self.device.create_texture(&tex_desc);
            let tex_b = self.device.create_texture(&tex_desc);
            let view_a = tex_a.create_view(&wgpu::TextureViewDescriptor::default());
            let view_b = tex_b.create_view(&wgpu::TextureViewDescriptor::default());

            let make_blur_bg = |label: &str, view: &wgpu::TextureView| {
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &self.blur_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.uniform_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                })
            };

            let bg_blur_from_a = make_blur_bg("mono-blur-from-a", &view_a);
            let bg_blur_from_b = make_blur_bg("mono-blur-from-b", &view_b);

            let padded_bytes_per_row = align_bytes_per_row(width);
            let buf_size = (padded_bytes_per_row as u64) * (height as u64);
            let make_staging = |label: &str| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: buf_size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                })
            };
            let staging_mesh = make_staging("mono-backdrop-staging-mesh");
            let staging_glass = make_staging("mono-backdrop-staging-glass");

            self.targets = Some(TargetSet {
                width,
                height,
                padded_bytes_per_row,
                tex_a,
                view_a,
                _tex_b: tex_b,
                view_b,
                bg_blur_from_a,
                bg_blur_from_b,
                staging_mesh,
                staging_glass,
            });
        }
        self.targets.as_ref().expect("targets just initialized")
    }

    fn record_pass(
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

    fn record_copy_to_staging(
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

    fn readback_buffer(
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
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let ok = rx.recv().ok()?.is_ok();
        if !ok {
            return None;
        }
        let Ok(mapped) = slice.get_mapped_range() else {
            buf.unmap();
            return None;
        };
        let row_bytes = (width as usize) * 4;
        let stride = padded_bytes_per_row as usize;
        let mut out = vec![0u8; row_bytes * (height as usize)];
        for y in 0..(height as usize) {
            let src_start = y * stride;
            let dst_start = y * row_bytes;
            out[dst_start..dst_start + row_bytes]
                .copy_from_slice(&mapped[src_start..src_start + row_bytes]);
        }
        drop(mapped);
        buf.unmap();
        Some(out)
    }
}

fn build_params(
    palette: &BackdropPalette,
    width: u32,
    height: u32,
    time_secs: f32,
    motion_amount: f32,
    energy: f32,
    blur_sigma: f32,
) -> BackdropParams {
    BackdropParams {
        u_base: [
            palette.base.l,
            palette.base.a,
            palette.base.b,
            palette.seed_angle,
        ],
        u_primary: [
            palette.primary.l,
            palette.primary.a,
            palette.primary.b,
            time_secs,
        ],
        u_secondary: [
            palette.secondary.l,
            palette.secondary.a,
            palette.secondary.b,
            motion_amount,
        ],
        u_accent: [palette.accent.l, palette.accent.a, palette.accent.b, energy],
        u_viewport: [
            width as f32,
            height as f32,
            1.0 / width.max(1) as f32,
            1.0 / height.max(1) as f32,
        ],
        u_blur: [0.0, 0.0, blur_sigma, 0.0],
    }
}

/// Returns true if the cross-platform `wgpu` WGSL shader backend is ready.
pub fn is_available() -> bool {
    engine().is_some()
}

/// Render the Oklab Gaussian mesh backdrop (and optional two-pass GPU blurred
/// frosted glass) into BGRA8 pixel buffers using the single WGSL shader via `wgpu`.
pub fn render_backdrop(
    palette: &BackdropPalette,
    width: u32,
    height: u32,
    time_secs: f32,
    motion_amount: f32,
    frost: bool,
    blur_sigma: f32,
) -> Option<GpuBackdropOutput> {
    if width == 0 || height == 0 {
        return None;
    }
    let mut eng = engine()?.lock();
    eng.ensure_targets(width, height);

    let params = build_params(
        palette,
        width,
        height,
        time_secs,
        motion_amount,
        0.0,
        blur_sigma,
    );
    eng.queue
        .write_buffer(&eng.uniform_buf, 0, bytemuck::bytes_of(&params));

    let targets = eng.targets.as_ref()?;
    let padded = targets.padded_bytes_per_row;
    let mut encoder = eng
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mono-backdrop-encoder"),
        });

    // Pass 1: Oklab flowing mesh -> tex_a
    WgpuFxEngine::record_pass(
        &mut encoder,
        &targets.view_a,
        &eng.pipeline_mesh,
        &eng.bg_uniform_only,
    );
    WgpuFxEngine::record_copy_to_staging(
        &mut encoder,
        &targets.tex_a,
        &targets.staging_mesh,
        width,
        height,
        padded,
    );

    // Pass 2 & 3: Separable GPU Gaussian blur (tex_a -> tex_b -> tex_a) in the same submission.
    if frost {
        WgpuFxEngine::record_pass(
            &mut encoder,
            &targets.view_b,
            &eng.pipeline_blur_h,
            &targets.bg_blur_from_a,
        );
        WgpuFxEngine::record_pass(
            &mut encoder,
            &targets.view_a,
            &eng.pipeline_blur_v,
            &targets.bg_blur_from_b,
        );
        WgpuFxEngine::record_copy_to_staging(
            &mut encoder,
            &targets.tex_a,
            &targets.staging_glass,
            width,
            height,
            padded,
        );
    }

    eng.queue.submit(std::iter::once(encoder.finish()));

    let mesh_bgra = eng.readback_buffer(&targets.staging_mesh, width, height, padded)?;
    let glass_bgra = if frost {
        eng.readback_buffer(&targets.staging_glass, width, height, padded)
    } else {
        None
    };

    Some(GpuBackdropOutput {
        mesh_bgra,
        glass_bgra,
    })
}

/// Render the luminous ambient audio waveform ribbon shader into a BGRA8 buffer.
#[allow(dead_code)]
pub fn render_ambient_wave(
    palette: &BackdropPalette,
    width: u32,
    height: u32,
    time_secs: f32,
    energy: f32,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let mut eng = engine()?.lock();
    eng.ensure_targets(width, height);

    let params = build_params(palette, width, height, time_secs, 1.0, energy, 0.0);
    eng.queue
        .write_buffer(&eng.uniform_buf, 0, bytemuck::bytes_of(&params));

    let targets = eng.targets.as_ref()?;
    let padded = targets.padded_bytes_per_row;
    let mut encoder = eng
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mono-wave-encoder"),
        });

    WgpuFxEngine::record_pass(
        &mut encoder,
        &targets.view_a,
        &eng.pipeline_wave,
        &eng.bg_uniform_only,
    );
    WgpuFxEngine::record_copy_to_staging(
        &mut encoder,
        &targets.tex_a,
        &targets.staging_mesh,
        width,
        height,
        padded,
    );

    eng.queue.submit(std::iter::once(encoder.finish()));
    eng.readback_buffer(&targets.staging_mesh, width, height, padded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backdrop::{BackdropPalette, render_mesh_bgra_cpu};

    #[test]
    fn wgpu_wgsl_backdrop_matches_cpu_reference_and_blurs_on_gpu() {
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
    }
}
