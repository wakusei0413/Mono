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

pub mod palette;
pub use palette::{
    BackdropPalette, Oklab, oklab_to_linear_rgb, oklab_to_srgb_f32, render_mesh_bgra_cpu,
    srgb_u8_to_oklab,
};

/// Single cross-platform WGSL shader source shared across DX12, Metal, and Vulkan.
pub const WGSL_SOURCE: &str = include_str!("../shaders/backdrop.wgsl");
/// Single cross-platform WGSL shader source for the interactive 3D skeuomorphic crystal cover.
pub const CRYSTAL_WGSL_SOURCE: &str = include_str!("../shaders/crystal.wgsl");
/// Single cross-platform WGSL shader source for the unified lyrics bloom, blur, and fade pipeline.
pub const LYRICS_WGSL_SOURCE: &str = include_str!("../shaders/lyrics.wgsl");

/// Parameters for rendering a single lyric line through the cross-platform WGSL shader.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub struct LyricsGpuParams {
    /// Outer bloom sigma (active mode) or line depth-of-field blur sigma (inactive mode).
    pub sigma_a: f32,
    /// Inner tight halo sigma (active mode).
    pub sigma_b: f32,
    pub outer_alpha: f32,
    pub inner_alpha: f32,
    /// `false` = active line (dual-sigma bloom + foreground); `true` = inactive blurred line.
    pub is_blurred_line: bool,
    /// Optional `[fade_top_local, fade_bot_local, top_fade_dip, bot_fade_dip]`.
    pub fade: Option<[f32; 4]>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LyricsUniforms {
    u_size_sigma: [f32; 4],
    u_bloom_mode: [f32; 4],
    u_fade: [f32; 4],
    u_pass: [f32; 4],
}

#[allow(dead_code)]
struct LyricsTargetSet {
    alloc_w: u32,
    alloc_h: u32,
    tex_src: wgpu::Texture,
    _view_src: wgpu::TextureView,
    _tex_tmp: wgpu::Texture,
    view_tmp: wgpu::TextureView,
    _tex_bloom: wgpu::Texture,
    view_bloom: wgpu::TextureView,
    tex_out: wgpu::Texture,
    view_out: wgpu::TextureView,
    bg_blur_h: wgpu::BindGroup,
    bg_blur_v: wgpu::BindGroup,
    bg_comp: wgpu::BindGroup,
    staging: wgpu::Buffer,
    padded_bytes_per_row: u32,
}

/// Parameters for rendering a single frame of the 3D skeuomorphic crystal cover.
#[derive(Clone, Copy, Debug)]
pub struct CrystalRenderParams {
    pub overscan: f32,
    /// 3x3 crystal-to-world rotation matrix in row-major order.
    pub rot: [[f32; 3]; 3],
    /// `false` = rounded beveled crystal slab; `true` = beveled crystal medallion/disc.
    pub round_shape: bool,
    /// `0` = album cover texture, `1` = liked ruby heart crystal, `2` = fallback frosted crystal.
    pub content_mode: u8,
    pub time_secs: f32,
    /// Elastic drag displacement in normalized view space.
    pub drag_offset: [f32; 2],
    /// Hover cursor position in normalized local coordinates (`-1.0..1.0`).
    pub hover_pos: [f32; 2],
    pub hover_amount: f32,
    pub cover_fade: f32,
    /// Theme accent color in sRGB (`0.0..1.0`).
    pub accent_rgb: [f32; 3],
    pub is_dark: bool,
    /// Real-time audio telemetry: `[bass, mid, high, beat_pulse]` (`0.0..=1.0`).
    pub audio_fx: [f32; 4],
    /// Sculptural motion: `[bounce_y, ripple_phase, ripple_amp, music_active]`.
    pub audio_motion: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CrystalUniforms {
    projection: [f32; 4],
    rot_row0: [f32; 4],
    rot_row1: [f32; 4],
    rot_row2: [f32; 4],
    offset_hover: [f32; 4],
    tint_theme: [f32; 4],
    viewport: [f32; 4],
    audio_fx: [f32; 4],
    audio_motion: [f32; 4],
}

struct CrystalTarget {
    width: u32,
    height: u32,
    padded_bytes_per_row: u32,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    staging: wgpu::Buffer,
}

struct CrystalCoverTex {
    key: u64,
    width: u32,
    height: u32,
    _tex: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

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
    crystal_uniform_buf: wgpu::Buffer,
    pipeline_crystal: wgpu::RenderPipeline,
    crystal_target: Option<CrystalTarget>,
    crystal_cover: Option<CrystalCoverTex>,
    #[allow(dead_code)]
    lyrics_bgl: wgpu::BindGroupLayout,
    #[allow(dead_code)]
    lyrics_ub_h: wgpu::Buffer,
    #[allow(dead_code)]
    lyrics_ub_v: wgpu::Buffer,
    #[allow(dead_code)]
    lyrics_ub_comp: wgpu::Buffer,
    #[allow(dead_code)]
    pipeline_lyrics_blur: wgpu::RenderPipeline,
    #[allow(dead_code)]
    pipeline_lyrics_comp: wgpu::RenderPipeline,
    #[allow(dead_code)]
    lyrics_target_pool: Vec<LyricsTargetSet>,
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
    #[cfg(windows)]
    if std::env::var("MONO_FORCE_WARP").is_ok_and(|value| value == "1") {
        return None;
    }
    #[cfg(all(test, windows))]
    let descriptor = wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    };
    #[cfg(all(test, not(windows)))]
    let descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    #[cfg(not(test))]
    let descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    let instance = wgpu::Instance::new(descriptor);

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
    #[cfg(test)]
    eprintln!("GPU test adapter: {:?}", adapter.get_info());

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

    let crystal_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mono-crystal-wgsl"),
        source: wgpu::ShaderSource::Wgsl(CRYSTAL_WGSL_SOURCE.into()),
    });
    let crystal_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mono-crystal-params"),
        size: std::mem::size_of::<CrystalUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let pipeline_crystal = create_pipeline(
        &device,
        "mono-crystal-pipeline",
        &blur_layout,
        &crystal_shader,
        "ps_crystal_cover",
    );

    let lyrics_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mono-lyrics-wgsl"),
        source: wgpu::ShaderSource::Wgsl(LYRICS_WGSL_SOURCE.into()),
    });
    let lyrics_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("mono-lyrics-bgl"),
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
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let lyrics_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mono-lyrics-layout"),
        bind_group_layouts: &[Some(&lyrics_bgl)],
        immediate_size: 0,
    });
    let lyrics_ub_desc = |label| wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<LyricsUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    };
    let lyrics_ub_h = device.create_buffer(&lyrics_ub_desc("mono-lyrics-ub-h"));
    let lyrics_ub_v = device.create_buffer(&lyrics_ub_desc("mono-lyrics-ub-v"));
    let lyrics_ub_comp = device.create_buffer(&lyrics_ub_desc("mono-lyrics-ub-comp"));
    let pipeline_lyrics_blur = create_pipeline(
        &device,
        "mono-lyrics-blur-pipeline",
        &lyrics_layout,
        &lyrics_shader,
        "ps_lyrics_blur",
    );
    let pipeline_lyrics_comp = create_pipeline(
        &device,
        "mono-lyrics-comp-pipeline",
        &lyrics_layout,
        &lyrics_shader,
        "ps_lyrics_composite",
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
        crystal_uniform_buf,
        pipeline_crystal,
        crystal_target: None,
        crystal_cover: None,
        lyrics_bgl,
        lyrics_ub_h,
        lyrics_ub_v,
        lyrics_ub_comp,
        pipeline_lyrics_blur,
        pipeline_lyrics_comp,
        lyrics_target_pool: Vec::new(),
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

    fn ensure_crystal_target(&mut self, width: u32, height: u32) {
        let needs_rebuild = self
            .crystal_target
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height);
        if needs_rebuild {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mono-crystal-rt"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let padded_bytes_per_row = align_bytes_per_row(width);
            let buf_size = (padded_bytes_per_row as u64) * (height as u64);
            let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mono-crystal-staging"),
                size: buf_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.crystal_target = Some(CrystalTarget {
                width,
                height,
                padded_bytes_per_row,
                tex,
                view,
                staging,
            });
        }
    }

    fn ensure_crystal_cover(&mut self, cover: Option<(u64, u32, u32, &[u8])>) {
        const FALLBACK_KEY: u64 = 0;
        let (key, width, height, bytes): (u64, u32, u32, &[u8]) = match cover {
            Some((k, w, h, b))
                if w > 0
                    && h > 0
                    && (w as usize)
                        .checked_mul(h as usize)
                        .and_then(|px| px.checked_mul(4))
                        .is_some_and(|need| b.len() >= need) =>
            {
                (k.max(1), w, h, b)
            }
            _ => (FALLBACK_KEY, 1, 1, &[24u8, 20, 18, 255]),
        };

        let needs_upload = self
            .crystal_cover
            .as_ref()
            .is_none_or(|c| c.key != key || c.width != width || c.height != height);
        if !needs_upload {
            return;
        }

        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mono-crystal-cover-tex"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let Some(byte_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return;
        };
        let Some(bytes_per_row) = width.checked_mul(4) else {
            return;
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &bytes[..byte_len],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mono-crystal-bg"),
            layout: &self.blur_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.crystal_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.crystal_cover = Some(CrystalCoverTex {
            key,
            width,
            height,
            _tex: tex,
            bind_group,
        });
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
        let Ok(mapped) = slice.get_mapped_range() else {
            buf.unmap();
            return None;
        };
        let row_bytes = (width as usize).checked_mul(4)?;
        let out_len = row_bytes.checked_mul(height as usize)?;
        let stride = padded_bytes_per_row as usize;
        let mut out = vec![0u8; out_len];
        for y in 0..(height as usize) {
            let src_start = y.checked_mul(stride)?;
            let src_end = src_start.checked_add(row_bytes)?;
            let dst_start = y.checked_mul(row_bytes)?;
            let dst_end = dst_start.checked_add(row_bytes)?;
            if src_end > mapped.len() || dst_end > out.len() {
                drop(mapped);
                buf.unmap();
                return None;
            }
            out[dst_start..dst_end].copy_from_slice(&mapped[src_start..src_end]);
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

/// Returns true if the cross-platform `wgpu` WGSL shader backend is initialized and ready,
/// without ever blocking the caller. Use this on the UI thread so cold-start GPU init
/// never stalls animations or window transitions.
pub fn is_ready() -> bool {
    ENGINE.get().is_some_and(Option::is_some)
}

/// Returns true if the cross-platform `wgpu` WGSL shader backend is ready.
/// Initializes the engine on first call (prefer background threads or tests;
/// use [`is_ready`] on the UI thread).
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

// Extend the render target and the displayed quad by the same fixed
// factor. This preserves the original perspective at every rotation.
pub const CRYSTAL_OVERSCAN: f32 = 1.25;

/// Render a 3D skeuomorphic optical crystal cover into a transparent BGRA8 buffer.
///
/// `cover` is `Some((cache_key, width, height, bgra_pixels))` when album art is ready;
/// repeated frames with the same `cache_key` reuse the uploaded GPU texture directly.
pub fn render_crystal_cover(
    width: u32,
    height: u32,
    params: &CrystalRenderParams,
    cover: Option<(u64, u32, u32, &[u8])>,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let mut eng = engine()?.lock();
    eng.ensure_crystal_target(width, height);
    eng.ensure_crystal_cover(cover);

    let uniforms = CrystalUniforms {
        projection: [2.16 / params.overscan.max(1.0), 0.04, 0.0, 0.0],
        rot_row0: [
            params.rot[0][0],
            params.rot[0][1],
            params.rot[0][2],
            if params.round_shape { 1.0 } else { 0.0 },
        ],
        rot_row1: [
            params.rot[1][0],
            params.rot[1][1],
            params.rot[1][2],
            params.content_mode as f32,
        ],
        rot_row2: [
            params.rot[2][0],
            params.rot[2][1],
            params.rot[2][2],
            params.time_secs,
        ],
        offset_hover: [
            params.drag_offset[0],
            params.drag_offset[1],
            params.hover_pos[0],
            params.hover_pos[1],
        ],
        tint_theme: [
            params.accent_rgb[0],
            params.accent_rgb[1],
            params.accent_rgb[2],
            if params.is_dark { 1.0 } else { 0.0 },
        ],
        viewport: [
            width as f32,
            height as f32,
            params.hover_amount,
            params.cover_fade,
        ],
        audio_fx: params.audio_fx,
        audio_motion: params.audio_motion,
    };
    eng.queue
        .write_buffer(&eng.crystal_uniform_buf, 0, bytemuck::bytes_of(&uniforms));

    let target = eng.crystal_target.as_ref()?;
    let cover_bg = &eng.crystal_cover.as_ref()?.bind_group;
    let padded = target.padded_bytes_per_row;
    let mut encoder = eng
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mono-crystal-encoder"),
        });

    WgpuFxEngine::record_pass(&mut encoder, &target.view, &eng.pipeline_crystal, cover_bg);
    WgpuFxEngine::record_copy_to_staging(
        &mut encoder,
        &target.tex,
        &target.staging,
        width,
        height,
        padded,
    );

    eng.queue.submit(std::iter::once(encoder.finish()));
    eng.readback_buffer(&target.staging, width, height, padded)
}

impl WgpuFxEngine {
    #[allow(dead_code)]
    fn acquire_lyrics_target(&mut self, width: u32, height: u32) -> usize {
        if let Some(pos) = self
            .lyrics_target_pool
            .iter()
            .position(|t| t.alloc_w == width && t.alloc_h == height)
        {
            return pos;
        }
        let desc = |label, extra_usage: wgpu::TextureUsages| wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: extra_usage,
            view_formats: &[],
        };
        let rt_bind = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING;
        let tex_src = self.device.create_texture(&desc(
            "mono-lyrics-src",
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        ));
        let tex_tmp = self.device.create_texture(&desc("mono-lyrics-tmp", rt_bind));
        let tex_bloom = self.device.create_texture(&desc("mono-lyrics-bloom", rt_bind));
        let tex_out = self.device.create_texture(&desc(
            "mono-lyrics-out",
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        ));
        let view_src = tex_src.create_view(&wgpu::TextureViewDescriptor::default());
        let view_tmp = tex_tmp.create_view(&wgpu::TextureViewDescriptor::default());
        let view_bloom = tex_bloom.create_view(&wgpu::TextureViewDescriptor::default());
        let view_out = tex_out.create_view(&wgpu::TextureViewDescriptor::default());

        let make_bg = |label, ub: &wgpu::Buffer, bloom_view: &wgpu::TextureView| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.lyrics_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: ub.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view_src),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(bloom_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            })
        };
        let bg_blur_h = make_bg("mono-lyrics-bg-h", &self.lyrics_ub_h, &view_bloom);
        let bg_blur_v = make_bg("mono-lyrics-bg-v", &self.lyrics_ub_v, &view_tmp);
        let bg_comp = make_bg("mono-lyrics-bg-comp", &self.lyrics_ub_comp, &view_bloom);

        let padded_bytes_per_row = align_bytes_per_row(width);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mono-lyrics-staging"),
            size: (padded_bytes_per_row as u64) * (height as u64),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let entry = LyricsTargetSet {
            alloc_w: width,
            alloc_h: height,
            tex_src,
            _view_src: view_src,
            _tex_tmp: tex_tmp,
            view_tmp,
            _tex_bloom: tex_bloom,
            view_bloom,
            tex_out,
            view_out,
            bg_blur_h,
            bg_blur_v,
            bg_comp,
            staging,
            padded_bytes_per_row,
        };
        if self.lyrics_target_pool.len() >= 8 {
            self.lyrics_target_pool.remove(0);
        }
        self.lyrics_target_pool.push(entry);
        self.lyrics_target_pool.len() - 1
    }
}

/// Render a single lyric line through the unified cross-platform WGSL pipeline
/// (dual-sigma optical bloom, depth-of-field Gaussian blur, and cubic smoothstep
/// vertical edge fade). `src_bgra` packs `[0, emission_alpha, fg_alpha, 255]`.
#[allow(dead_code)]
pub fn render_lyrics_line(
    width: u32,
    height: u32,
    src_bgra: &[u8],
    params: &LyricsGpuParams,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || src_bgra.len() != (width as usize) * (height as usize) * 4 {
        return None;
    }
    let mut eng = engine()?.lock();
    let slot = eng.acquire_lyrics_target(width, height);
    let target_src = &eng.lyrics_target_pool[slot].tex_src;
    eng.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: target_src,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        src_bgra,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    let (has_fade, fade_vec) = match params.fade {
        Some(f) => (1.0, f),
        None => (0.0, [0.0, height as f32, 1.0, 1.0]),
    };
    let mode = if params.is_blurred_line { 1.0 } else { 0.0 };
    let base_bloom = [params.outer_alpha, params.inner_alpha, mode, has_fade];
    let size_sigma = [width as f32, height as f32, params.sigma_a, params.sigma_b];
    let src_ch = if params.is_blurred_line { 1.0 } else { 0.0 };

    let ub_h = LyricsUniforms {
        u_size_sigma: size_sigma,
        u_bloom_mode: base_bloom,
        u_fade: fade_vec,
        u_pass: [1.0, 0.0, src_ch, 0.0],
    };
    let ub_v = LyricsUniforms {
        u_size_sigma: size_sigma,
        u_bloom_mode: base_bloom,
        u_fade: fade_vec,
        u_pass: [0.0, 1.0, src_ch, 0.0],
    };
    let ub_comp = LyricsUniforms {
        u_size_sigma: size_sigma,
        u_bloom_mode: base_bloom,
        u_fade: fade_vec,
        u_pass: [0.0, 0.0, src_ch, 0.0],
    };
    eng.queue
        .write_buffer(&eng.lyrics_ub_h, 0, bytemuck::bytes_of(&ub_h));
    eng.queue
        .write_buffer(&eng.lyrics_ub_v, 0, bytemuck::bytes_of(&ub_v));
    eng.queue
        .write_buffer(&eng.lyrics_ub_comp, 0, bytemuck::bytes_of(&ub_comp));

    let t = &eng.lyrics_target_pool[slot];
    let padded = t.padded_bytes_per_row;
    let mut encoder = eng
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mono-lyrics-encoder"),
        });

    WgpuFxEngine::record_pass(&mut encoder, &t.view_tmp, &eng.pipeline_lyrics_blur, &t.bg_blur_h);
    WgpuFxEngine::record_pass(&mut encoder, &t.view_bloom, &eng.pipeline_lyrics_blur, &t.bg_blur_v);
    WgpuFxEngine::record_pass(&mut encoder, &t.view_out, &eng.pipeline_lyrics_comp, &t.bg_comp);
    WgpuFxEngine::record_copy_to_staging(
        &mut encoder,
        &t.tex_out,
        &t.staging,
        width,
        height,
        padded,
    );
    eng.queue.submit(std::iter::once(encoder.finish()));
    eng.readback_buffer(&t.staging, width, height, padded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{BackdropPalette, render_mesh_bgra_cpu};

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
            assert_eq!(frame[(64*128+64)*4+3], 255);
            for (i, pixel) in frame.chunks_exact(4).enumerate() {
                if pixel[3] > 240 {
                    assert!((2..126).contains(&(i%128)) && (2..126).contains(&(i/128)),
                        "crystal reached render target edge at {angle} degrees");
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
