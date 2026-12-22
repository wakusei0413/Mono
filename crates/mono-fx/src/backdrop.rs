//! Oklab mesh backdrop, frosted-glass separable Gaussian blur, and ambient
//! audio waveform GPU pipeline.

use bytemuck::{Pod, Zeroable};

use crate::engine::{WgpuFxEngine, align_bytes_per_row, create_fullscreen_pipeline, engine};
use crate::palette::BackdropPalette;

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

pub(crate) struct BackdropState {
    uniform_buf: wgpu::Buffer,
    bg_uniform_only: wgpu::BindGroup,
    blur_bgl: wgpu::BindGroupLayout,
    pipeline_mesh: wgpu::RenderPipeline,
    pipeline_blur_h: wgpu::RenderPipeline,
    pipeline_blur_v: wgpu::RenderPipeline,
    pipeline_wave: wgpu::RenderPipeline,
    targets: Option<TargetSet>,
}

pub(crate) fn create_backdrop_pipeline(device: &wgpu::Device) -> BackdropState {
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

    let pipeline_mesh = create_fullscreen_pipeline(
        device,
        "mono-mesh-pipeline",
        &uniform_layout,
        &shader,
        "ps_mesh_backdrop",
    );
    let pipeline_blur_h = create_fullscreen_pipeline(
        device,
        "mono-blur-h-pipeline",
        &blur_layout,
        &shader,
        "ps_blur_h",
    );
    let pipeline_blur_v = create_fullscreen_pipeline(
        device,
        "mono-blur-v-pipeline",
        &blur_layout,
        &shader,
        "ps_blur_v",
    );
    let pipeline_wave = create_fullscreen_pipeline(
        device,
        "mono-wave-pipeline",
        &uniform_layout,
        &shader,
        "ps_ambient_wave",
    );

    BackdropState {
        uniform_buf,
        bg_uniform_only,
        blur_bgl,
        pipeline_mesh,
        pipeline_blur_h,
        pipeline_blur_v,
        pipeline_wave,
        targets: None,
    }
}

impl BackdropState {
    fn ensure_targets(
        &mut self,
        device: &wgpu::Device,
        sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) -> &TargetSet {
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
            let tex_a = device.create_texture(&tex_desc);
            let tex_b = device.create_texture(&tex_desc);
            let view_a = tex_a.create_view(&wgpu::TextureViewDescriptor::default());
            let view_b = tex_b.create_view(&wgpu::TextureViewDescriptor::default());

            let make_blur_bg = |label: &str, view: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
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
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                    ],
                })
            };

            let bg_blur_from_a = make_blur_bg("mono-blur-from-a", &view_a);
            let bg_blur_from_b = make_blur_bg("mono-blur-from-b", &view_b);

            let padded_bytes_per_row = align_bytes_per_row(width);
            let buf_size = (padded_bytes_per_row as u64) * (height as u64);
            let make_staging = |label: &str| {
                device.create_buffer(&wgpu::BufferDescriptor {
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
    let mut eng_guard = engine()?;
    let eng = &mut *eng_guard;
    eng.backdrop
        .ensure_targets(&eng.device, &eng.sampler, width, height);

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
        .write_buffer(&eng.backdrop.uniform_buf, 0, bytemuck::bytes_of(&params));

    let targets = eng.backdrop.targets.as_ref()?;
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
        &eng.backdrop.pipeline_mesh,
        &eng.backdrop.bg_uniform_only,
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
            &eng.backdrop.pipeline_blur_h,
            &targets.bg_blur_from_a,
        );
        WgpuFxEngine::record_pass(
            &mut encoder,
            &targets.view_a,
            &eng.backdrop.pipeline_blur_v,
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
    let mut eng_guard = engine()?;
    let eng = &mut *eng_guard;
    eng.backdrop
        .ensure_targets(&eng.device, &eng.sampler, width, height);

    let params = build_params(palette, width, height, time_secs, 1.0, energy, 0.0);
    eng.queue
        .write_buffer(&eng.backdrop.uniform_buf, 0, bytemuck::bytes_of(&params));

    let targets = eng.backdrop.targets.as_ref()?;
    let padded = targets.padded_bytes_per_row;
    let mut encoder = eng
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mono-wave-encoder"),
        });

    WgpuFxEngine::record_pass(
        &mut encoder,
        &targets.view_a,
        &eng.backdrop.pipeline_wave,
        &eng.backdrop.bg_uniform_only,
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
