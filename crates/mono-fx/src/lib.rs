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

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bytemuck::{Pod, Zeroable};
use parking_lot::Mutex;

pub mod crystal_mesh;
pub mod palette;
pub use palette::{
    BackdropPalette, Oklab, oklab_to_linear_rgb, oklab_to_srgb_f32, render_mesh_bgra_cpu,
    srgb_u8_to_oklab,
};

/// Single cross-platform WGSL shader source shared across DX12, Metal, and Vulkan.
pub const WGSL_SOURCE: &str = include_str!("../shaders/backdrop.wgsl");
/// Single cross-platform WGSL shader source for the hardware-rasterized 3D crystal cover.
pub const CRYSTAL_WGSL_SOURCE: &str = include_str!("../shaders/crystal.wgsl");
/// Unpremultiply linear MSAA resolve shader converting to straight-alpha sRGB `Bgra8Unorm`.
const CRYSTAL_RESOLVE_WGSL_SOURCE: &str = include_str!("../shaders/crystal_resolve.wgsl");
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
    _tex_msaa: Option<wgpu::Texture>,
    view_msaa: Option<wgpu::TextureView>,
    _tex_depth: wgpu::Texture,
    view_depth: wgpu::TextureView,
    _tex_resolved: wgpu::Texture,
    view_resolved: wgpu::TextureView,
    _tex_halo: wgpu::Texture,
    view_halo: wgpu::TextureView,
    tex_out: wgpu::Texture,
    view_out: wgpu::TextureView,
    bg_resolve: wgpu::BindGroup,
    staging: wgpu::Buffer,
}

struct CrystalMeshGpu {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    index_count: u32,
}

struct CrystalCoverTex {
    key: u64,
    width: u32,
    height: u32,
    #[cfg(test)]
    mip_levels: u32,
    _tex: wgpu::Texture,
    _relief_tex: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

#[cfg(test)]
struct CrystalGpuTimer {
    query_set: wgpu::QuerySet,
    resolve_buf: wgpu::Buffer,
    read_buf: wgpu::Buffer,
    period_ns: f32,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
struct CrystalTimingBreakdown {
    pass_msaa_ms: f64,
    floor_ms: f64,
    pass_unpremul_ms: f64,
    copy_ms: f64,
    total_gpu_ms: f64,
    wall_ms: f64,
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
    crystal_bgl: wgpu::BindGroupLayout,
    crystal_resolve_bgl: wgpu::BindGroupLayout,
    crystal_sampler: wgpu::Sampler,
    crystal_sample_count: u32,
    #[cfg(test)]
    crystal_anisotropy: u16,
    pipeline_crystal_floor: wgpu::RenderPipeline,
    pipeline_crystal_refl: wgpu::RenderPipeline,
    pipeline_crystal_primary: wgpu::RenderPipeline,
    pipeline_crystal_primary_opaque: wgpu::RenderPipeline,
    pipeline_crystal_resolve: wgpu::RenderPipeline,
    crystal_mesh_squircle: CrystalMeshGpu,
    crystal_mesh_medallion: CrystalMeshGpu,
    crystal_targets: Vec<CrystalTarget>,
    crystal_cover: Option<CrystalCoverTex>,
    #[cfg(test)]
    crystal_timer: Option<CrystalGpuTimer>,
    #[cfg(test)]
    last_crystal_timing: Option<CrystalTimingBreakdown>,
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

static ENGINE: Mutex<Option<(u64, Option<WgpuFxEngine>)>> = Mutex::new(None);
static ENGINE_READY: AtomicBool = AtomicBool::new(false);
static DEVICE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Invalidate the cached adapter after the host display device is recreated.
/// The next background FX job recreates the device and its resource caches.
pub fn set_device_generation(generation: u64) {
    DEVICE_GENERATION.store(generation, Ordering::Release);
}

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
        if let Ok(adapter) = &primary
            && adapter.get_info().device_type != wgpu::DeviceType::Cpu
        {
            return Some(adapter.clone());
        }
        // A backend can return a software adapter even for a non-fallback
        // request. Check the other enabled backends before accepting it.
        if let Some(hardware) = instance
            .enumerate_adapters(wgpu::Backends::all())
            .await
            .into_iter()
            .filter(|adapter| adapter.get_info().device_type != wgpu::DeviceType::Cpu)
            .min_by_key(|adapter| adapter.get_info().device_type != wgpu::DeviceType::IntegratedGpu)
        {
            return Some(hardware);
        }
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

    // Dedicated crystal cover sampler: hardware trilinear + anisotropic filtering when supported.
    // Guarded against downlevel adapters (e.g. WebGL2) that lack ANISOTROPIC_FILTERING.
    let crystal_anisotropy = if adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::ANISOTROPIC_FILTERING)
    {
        4
    } else {
        1
    };
    let crystal_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("mono-crystal-trilinear-aniso"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: crystal_anisotropy,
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
    let crystal_resolve_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mono-crystal-resolve-wgsl"),
        source: wgpu::ShaderSource::Wgsl(CRYSTAL_RESOLVE_WGSL_SOURCE.into()),
    });
    let crystal_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mono-crystal-params"),
        size: std::mem::size_of::<CrystalUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let crystal_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("mono-crystal-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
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
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let crystal_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mono-crystal-layout"),
        bind_group_layouts: &[Some(&crystal_bgl)],
        immediate_size: 0,
    });

    let crystal_resolve_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("mono-crystal-resolve-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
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
    let crystal_resolve_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mono-crystal-resolve-layout"),
        bind_group_layouts: &[Some(&crystal_resolve_bgl)],
        immediate_size: 0,
    });

    let supports_msaa4 = adapter
        .get_texture_format_features(wgpu::TextureFormat::Bgra8UnormSrgb)
        .flags
        .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4)
        && adapter
            .get_texture_format_features(wgpu::TextureFormat::Depth16Unorm)
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4);
    let crystal_sample_count = if supports_msaa4 { 4 } else { 1 };

    let crystal_ms_state = wgpu::MultisampleState {
        count: crystal_sample_count,
        mask: !0,
        alpha_to_coverage_enabled: false,
    };
    let crystal_vert_attrs = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 0,
            format: wgpu::VertexFormat::Float32x3,
        },
        wgpu::VertexAttribute {
            offset: 12,
            shader_location: 1,
            format: wgpu::VertexFormat::Float32x3,
        },
    ];
    let crystal_vb_layout = [Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<crystal_mesh::CrystalVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &crystal_vert_attrs,
    })];
    let premul_target = [Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let opaque_target = [Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    })];

    let pipeline_crystal_floor = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("mono-crystal-floor-pipeline"),
        layout: Some(&crystal_layout),
        vertex: wgpu::VertexState {
            module: &crystal_shader,
            entry_point: Some("vs_floor_quad"),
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
            module: &crystal_shader,
            entry_point: Some("ps_floor_halo"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &opaque_target,
        }),
        multiview_mask: None,
        cache: None,
    });

    let make_mesh_pipeline = |label: &str,
                              vs: &str,
                              fs: &str,
                              cull_mode: wgpu::Face,
                              targets: &[Option<wgpu::ColorTargetState>]|
     -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&crystal_layout),
            vertex: wgpu::VertexState {
                module: &crystal_shader,
                entry_point: Some(vs),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &crystal_vb_layout,
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(cull_mode),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth16Unorm,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: crystal_ms_state,
            fragment: Some(wgpu::FragmentState {
                module: &crystal_shader,
                entry_point: Some(fs),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets,
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let pipeline_crystal_refl = make_mesh_pipeline(
        "mono-crystal-refl-pipeline",
        "vs_crystal_refl",
        "ps_crystal_refl",
        wgpu::Face::Front,
        &premul_target,
    );
    let pipeline_crystal_primary = make_mesh_pipeline(
        "mono-crystal-primary-pipeline",
        "vs_crystal_primary",
        "ps_crystal_primary",
        wgpu::Face::Back,
        &premul_target,
    );
    let pipeline_crystal_primary_opaque = make_mesh_pipeline(
        "mono-crystal-primary-opaque-pipeline",
        "vs_crystal_primary",
        "ps_crystal_primary",
        wgpu::Face::Back,
        &opaque_target,
    );
    let pipeline_crystal_resolve = create_pipeline(
        &device,
        "mono-crystal-resolve-pipeline",
        &crystal_resolve_layout,
        &crystal_resolve_shader,
        "ps_unpremul_resolve",
    );

    let upload_mesh = |label: &str, round_shape: bool| -> CrystalMeshGpu {
        let data = crystal_mesh::build_crystal_mesh(round_shape);
        let vb_bytes = bytemuck::cast_slice(&data.vertices);
        let ib_bytes = bytemuck::cast_slice(&data.indices);
        let vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: vb_bytes.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ib = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: ib_bytes.len() as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&vb, 0, vb_bytes);
        queue.write_buffer(&ib, 0, ib_bytes);
        CrystalMeshGpu {
            vb,
            ib,
            index_count: data.indices.len() as u32,
        }
    };
    let crystal_mesh_squircle = upload_mesh("mono-crystal-mesh-squircle", false);
    let crystal_mesh_medallion = upload_mesh("mono-crystal-mesh-medallion", true);

    #[cfg(test)]
    let crystal_timer = has_ts.then(|| {
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("mono-crystal-ts-queries"),
            ty: wgpu::QueryType::Timestamp,
            count: 8,
        });
        let resolve_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mono-crystal-ts-resolve"),
            size: 8 * 8,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mono-crystal-ts-read"),
            size: 8 * 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        CrystalGpuTimer {
            query_set,
            resolve_buf,
            read_buf,
            period_ns: queue.get_timestamp_period(),
        }
    });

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
        crystal_bgl,
        crystal_resolve_bgl,
        crystal_sampler,
        crystal_sample_count,
        #[cfg(test)]
        crystal_anisotropy,
        pipeline_crystal_floor,
        pipeline_crystal_refl,
        pipeline_crystal_primary,
        pipeline_crystal_primary_opaque,
        pipeline_crystal_resolve,
        crystal_mesh_squircle,
        crystal_mesh_medallion,
        crystal_targets: Vec::new(),
        crystal_cover: None,
        #[cfg(test)]
        crystal_timer,
        #[cfg(test)]
        last_crystal_timing: None,
        lyrics_bgl,
        lyrics_ub_h,
        lyrics_ub_v,
        lyrics_ub_comp,
        pipeline_lyrics_blur,
        pipeline_lyrics_comp,
        lyrics_target_pool: Vec::new(),
    })
}

fn engine() -> Option<parking_lot::MappedMutexGuard<'static, WgpuFxEngine>> {
    let mut cached = ENGINE.lock();
    let generation = DEVICE_GENERATION.load(Ordering::Acquire);
    if cached.as_ref().is_none_or(|(previous, _)| *previous != generation) {
        let replacement = create_engine();
        ENGINE_READY.store(replacement.is_some(), Ordering::Release);
        *cached = Some((generation, replacement));
    }
    parking_lot::MutexGuard::try_map(cached, |cached| cached.as_mut()?.1.as_mut()).ok()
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

    fn ensure_crystal_target(&mut self, width: u32, height: u32) -> usize {
        if let Some(pos) = self
            .crystal_targets
            .iter()
            .position(|t| t.width == width && t.height == height)
        {
            // Keep most-recently-used slot at the back of the 2-slot cache.
            let last = self.crystal_targets.len() - 1;
            if pos != last {
                self.crystal_targets.swap(pos, last);
            }
            return last;
        }
        if self.crystal_targets.len() >= 2 {
            self.crystal_targets.remove(0);
        }
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let (tex_msaa, view_msaa) = if self.crystal_sample_count > 1 {
            let t = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mono-crystal-msaa"),
                size,
                mip_level_count: 1,
                sample_count: self.crystal_sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8UnormSrgb,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let v = t.create_view(&wgpu::TextureViewDescriptor::default());
            (Some(t), Some(v))
        } else {
            (None, None)
        };
        let tex_depth = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mono-crystal-depth"),
            size,
            mip_level_count: 1,
            sample_count: self.crystal_sample_count,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth16Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view_depth = tex_depth.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_resolved = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mono-crystal-resolved"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view_resolved = tex_resolved.create_view(&wgpu::TextureViewDescriptor::default());
        // 1/4-resolution linear halo/shadow/caustic target (16x fewer pixels, zero MSAA cost).
        let halo_size = wgpu::Extent3d {
            width: (width / 4).max(1),
            height: (height / 4).max(1),
            depth_or_array_layers: 1,
        };
        let tex_halo = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mono-crystal-halo"),
            size: halo_size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view_halo = tex_halo.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_out = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mono-crystal-rt"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view_out = tex_out.create_view(&wgpu::TextureViewDescriptor::default());
        let bg_resolve = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mono-crystal-resolve-bg"),
            layout: &self.crystal_resolve_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view_resolved),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view_halo),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let padded_bytes_per_row = align_bytes_per_row(width);
        let buf_size = (padded_bytes_per_row as u64) * (height as u64);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mono-crystal-staging"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.crystal_targets.push(CrystalTarget {
            width,
            height,
            padded_bytes_per_row,
            _tex_msaa: tex_msaa,
            view_msaa,
            _tex_depth: tex_depth,
            view_depth,
            _tex_resolved: tex_resolved,
            view_resolved,
            _tex_halo: tex_halo,
            view_halo,
            tex_out,
            view_out,
            bg_resolve,
            staging,
        });
        self.crystal_targets.len() - 1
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

        let Some(byte_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return;
        };
        let Some(bytes_per_row) = width.checked_mul(4) else {
            return;
        };

        let mip_levels = cover_mip_level_count(width, height);
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mono-crystal-cover-tex"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: mip_levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // Hardware sRGB->linear decode ensures gamma-correct trilinear + anisotropic filtering.
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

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

        let (mips, relief_w, relief_h, relief_rgba) =
            generate_cover_mips_and_relief(width, height, &bytes[..byte_len]);
        for (i, (mw, mh, data)) in mips.iter().enumerate() {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: (i as u32) + 1,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(mw * 4),
                    rows_per_image: Some(*mh),
                },
                wgpu::Extent3d {
                    width: *mw,
                    height: *mh,
                    depth_or_array_layers: 1,
                },
            );
        }

        let relief_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mono-crystal-relief-tex"),
            size: wgpu::Extent3d {
                width: relief_w,
                height: relief_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &relief_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &relief_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(relief_w * 4),
                rows_per_image: Some(relief_h),
            },
            wgpu::Extent3d {
                width: relief_w,
                height: relief_h,
                depth_or_array_layers: 1,
            },
        );

        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let relief_view = relief_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mono-crystal-bg"),
            layout: &self.crystal_bgl,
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
                    resource: wgpu::BindingResource::Sampler(&self.crystal_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&relief_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.crystal_cover = Some(CrystalCoverTex {
            key,
            width,
            height,
            #[cfg(test)]
            mip_levels,
            _tex: tex,
            _relief_tex: relief_tex,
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
        // Avoid zero-filling the full multi-megabyte readback buffer before overwriting every row.
        let mut out = Vec::with_capacity(out_len);
        for y in 0..(height as usize) {
            let src_start = y.checked_mul(stride)?;
            let src_end = src_start.checked_add(row_bytes)?;
            if src_end > mapped.len() {
                drop(mapped);
                buf.unmap();
                return None;
            }
            out.extend_from_slice(&mapped[src_start..src_end]);
        }
        drop(mapped);
        buf.unmap();
        Some(out)
    }
}

fn cover_mip_level_count(width: u32, height: u32) -> u32 {
    let max_dim = width.max(height).max(1);
    max_dim.ilog2() + 1
}

fn srgb_u8_to_linear_lut() -> [f32; 256] {
    let mut lut = [0.0f32; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let c = i as f32 / 255.0;
        *slot = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
    }
    lut
}

#[inline]
fn linear_to_srgb_u8(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Pre-bake a smooth relief height + central-difference gradient texture (`Rgba8Unorm`:
/// `R = height`, `G = dh/dx`, `B = dh/dy`, `A = 255`) from a band-limited linear mip buffer.
/// Two gentle separable `[0.25, 0.5, 0.25]` passes turn sharp text/line edges into sculpted
/// rounded-glass mounds for dramatic `RELIEF_AMP = 0.075` 7-step POM with zero barcode striping.
fn bake_relief_from_linear(width: usize, height: usize, lin_pm: &[[f32; 4]]) -> (u32, u32, Vec<u8>) {
    const ART_RADIUS: f32 = 0.635;
    const GRAD_RANGE: f32 = 0.55;

    let mut heights = vec![0.0f32; width * height];
    for y in 0..height {
        let ly = (0.5 - (y as f32 + 0.5) / height as f32) * 2.0 * ART_RADIUS;
        for x in 0..width {
            let p = lin_pm[y * width + x];
            let a = p[3].max(1e-4);
            let r = p[0] / a;
            let g = p[1] / a;
            let b = p[2] / a;
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let h = (luma * 1.18).clamp(0.0, 1.0).powf(0.58);
            let lx = ((x as f32 + 0.5) / width as f32 - 0.5) * 2.0 * ART_RADIUS;
            let edge_taper = 1.0 - smoothstep(0.48, 0.64, lx.abs().max(ly.abs()));
            heights[y * width + x] = h * edge_taper;
        }
    }

    // Two gentle separable [0.25, 0.5, 0.25] passes keep deep sculpted relief silky without ringing.
    let mut tmp = vec![0.0f32; width * height];
    for _ in 0..2 {
        for y in 0..height {
            let row = y * width;
            for x in 0..width {
                let xl = x.saturating_sub(1);
                let xr = (x + 1).min(width - 1);
                tmp[row + x] =
                    0.25 * heights[row + xl] + 0.5 * heights[row + x] + 0.25 * heights[row + xr];
            }
        }
        for y in 0..height {
            let yu = y.saturating_sub(1) * width;
            let yc = y * width;
            let yd = (y + 1).min(height - 1) * width;
            for x in 0..width {
                heights[yc + x] = 0.25 * tmp[yu + x] + 0.5 * tmp[yc + x] + 0.25 * tmp[yd + x];
            }
        }
    }

    let mut out = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let y_up = y.saturating_sub(1);
        let y_dn = (y + 1).min(height - 1);
        for x in 0..width {
            let x_lt = x.saturating_sub(1);
            let x_rt = (x + 1).min(width - 1);
            let hc = heights[y * width + x];
            let hx = (heights[y * width + x_rt] - heights[y * width + x_lt]) * 0.5;
            let hy = (heights[y_up * width + x] - heights[y_dn * width + x]) * 0.5;
            out.push((hc * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8);
            out.push(((hx / GRAD_RANGE * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8);
            out.push(((hy / GRAD_RANGE * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0 + 0.5).floor() as u8);
            out.push(255);
        }
    }
    (width as u32, height as u32, out)
}

type CoverMipsAndRelief = (Vec<(u32, u32, Vec<u8>)>, u32, u32, Vec<u8>);

/// Generate mip levels `1..N` in linear light from BGRA8 sRGB level-0 pixels,
/// and bake a smooth ~256px relief height+gradient map from the matching band-limited mip.
fn generate_cover_mips_and_relief(
    width: u32,
    height: u32,
    level0_bgra: &[u8],
) -> CoverMipsAndRelief {
    let mip_count = cover_mip_level_count(width, height);
    let lut = srgb_u8_to_linear_lut();
    let mut sw = width as usize;
    let mut sh = height as usize;
    let mut src_lin = Vec::with_capacity(sw * sh);
    for px in level0_bgra[..sw * sh * 4].chunks_exact(4) {
        let a = px[3] as f32 / 255.0;
        src_lin.push([
            lut[px[2] as usize] * a,
            lut[px[1] as usize] * a,
            lut[px[0] as usize] * a,
            a,
        ]);
    }

    let mut relief: Option<(u32, u32, Vec<u8>)> = None;
    if sw.max(sh) <= 256 {
        relief = Some(bake_relief_from_linear(sw, sh, &src_lin));
    }

    let mut out = Vec::with_capacity((mip_count.saturating_sub(1)) as usize);
    for _ in 1..mip_count {
        let dw = (sw / 2).max(1);
        let dh = (sh / 2).max(1);
        let mut dst_lin = Vec::with_capacity(dw * dh);
        let mut dst_bgra = Vec::with_capacity(dw * dh * 4);

        for dy in 0..dh {
            let sy0 = dy * 2;
            let sy_end = if dy + 1 == dh { sh } else { (sy0 + 2).min(sh) };
            for dx in 0..dw {
                let sx0 = dx * 2;
                let sx_end = if dx + 1 == dw { sw } else { (sx0 + 2).min(sw) };
                let mut sum = [0.0f32; 4];
                let mut count = 0.0f32;
                for sy in sy0..sy_end {
                    let row = sy * sw;
                    for sx in sx0..sx_end {
                        let p = src_lin[row + sx];
                        sum[0] += p[0];
                        sum[1] += p[1];
                        sum[2] += p[2];
                        sum[3] += p[3];
                        count += 1.0;
                    }
                }
                let inv = 1.0 / count;
                let avg = [sum[0] * inv, sum[1] * inv, sum[2] * inv, sum[3] * inv];
                dst_lin.push(avg);

                let (r, g, b) = if avg[3] > 0.0001 {
                    (avg[0] / avg[3], avg[1] / avg[3], avg[2] / avg[3])
                } else {
                    (0.0, 0.0, 0.0)
                };
                dst_bgra.push(linear_to_srgb_u8(b));
                dst_bgra.push(linear_to_srgb_u8(g));
                dst_bgra.push(linear_to_srgb_u8(r));
                dst_bgra.push((avg[3] * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8);
            }
        }

        if relief.is_none() && dw.max(dh) <= 256 {
            relief = Some(bake_relief_from_linear(dw, dh, &dst_lin));
        }

        out.push((dw as u32, dh as u32, dst_bgra));
        sw = dw;
        sh = dh;
        src_lin = dst_lin;
    }

    let (rw, rh, rbytes) = relief.unwrap_or_else(|| bake_relief_from_linear(sw, sh, &src_lin));
    (out, rw, rh, rbytes)
}

#[cfg(test)]
fn generate_cover_mips_bgra(width: u32, height: u32, level0_bgra: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
    generate_cover_mips_and_relief(width, height, level0_bgra).0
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
    ENGINE_READY.load(Ordering::Acquire)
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
    let mut eng = engine()?;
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
    let mut eng = engine()?;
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
    let mut eng = engine()?;
    let target_slot = eng.ensure_crystal_target(width, height);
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

    let target = eng.crystal_targets.get(target_slot)?;
    let cover_bg = &eng.crystal_cover.as_ref()?.bind_group;
    let mesh = if params.round_shape {
        &eng.crystal_mesh_medallion
    } else {
        &eng.crystal_mesh_squircle
    };
    let padded = target.padded_bytes_per_row;
    let mut encoder = eng
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mono-crystal-encoder"),
        });

    #[cfg(test)]
    let wall_t0 = std::time::Instant::now();
    #[cfg(test)]
    let timer_ref = eng.crystal_timer.as_ref();

    // Pass 1a (1/4-res, no MSAA): ambient halo + floor shadow + caustic pool.
    // Skipped for content_mode==2 so fallback glass center alpha matches the raymarcher spec.
    {
        #[cfg(test)]
        let ts_writes = timer_ref.map(|tm| wgpu::RenderPassTimestampWrites {
            query_set: &tm.query_set,
            beginning_of_pass_write_index: Some(6),
            end_of_pass_write_index: Some(7),
        });
        #[cfg(not(test))]
        let ts_writes = None;

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mono-crystal-halo-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view_halo,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: ts_writes,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if params.content_mode != 2 {
            pass.set_pipeline(&eng.pipeline_crystal_floor);
            pass.set_bind_group(0, cover_bg, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    // Pass 1b (MSAA 4x when supported): mirrored reflection + primary crystal mesh only.
    // Use StoreOp::Discard on the MSAA attachment after resolving so Gen12 never flushes 22.6 MB to DRAM.
    {
        let (color_view, resolve_target, color_store) = match target.view_msaa.as_ref() {
            Some(msaa_v) => (msaa_v, Some(&target.view_resolved), wgpu::StoreOp::Discard),
            None => (&target.view_resolved, None, wgpu::StoreOp::Store),
        };
        #[cfg(test)]
        let ts_writes = timer_ref.map(|tm| wgpu::RenderPassTimestampWrites {
            query_set: &tm.query_set,
            beginning_of_pass_write_index: Some(0),
            end_of_pass_write_index: Some(1),
        });
        #[cfg(not(test))]
        let ts_writes = None;

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mono-crystal-msaa-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: color_store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.view_depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: ts_writes,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        // Draw 1: mirrored floor reflection mesh (depth [0.5, 1.0], front-culled).
        pass.set_pipeline(&eng.pipeline_crystal_refl);
        pass.set_bind_group(0, cover_bg, &[]);
        pass.set_vertex_buffer(0, mesh.vb.slice(..));
        pass.set_index_buffer(mesh.ib.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);

        // Draw 2: primary crystal mesh (depth [0.0, 0.5], back-culled).
        let use_opaque = params.content_mode == 1
            || params.content_mode == 2
            || (params.content_mode == 0 && params.cover_fade >= 0.999);
        pass.set_pipeline(if use_opaque {
            &eng.pipeline_crystal_primary_opaque
        } else {
            &eng.pipeline_crystal_primary
        });
        pass.set_bind_group(0, cover_bg, &[]);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);
    }

    // Pass 2: unpremultiply linear Bgra8UnormSrgb resolve -> straight-alpha sRGB Bgra8Unorm.
    {
        #[cfg(test)]
        let ts_writes = timer_ref.map(|tm| wgpu::RenderPassTimestampWrites {
            query_set: &tm.query_set,
            beginning_of_pass_write_index: Some(2),
            end_of_pass_write_index: Some(3),
        });
        #[cfg(not(test))]
        let ts_writes = None;

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mono-crystal-unpremul-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view_out,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: ts_writes,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&eng.pipeline_crystal_resolve);
        pass.set_bind_group(0, &target.bg_resolve, &[]);
        pass.draw(0..3, 0..1);
    }

    #[cfg(test)]
    if let Some(tm) = timer_ref {
        encoder.write_timestamp(&tm.query_set, 4);
    }
    WgpuFxEngine::record_copy_to_staging(
        &mut encoder,
        &target.tex_out,
        &target.staging,
        width,
        height,
        padded,
    );
    #[cfg(test)]
    if let Some(tm) = timer_ref {
        encoder.write_timestamp(&tm.query_set, 5);
        encoder.resolve_query_set(&tm.query_set, 0..8, &tm.resolve_buf, 0);
        encoder.copy_buffer_to_buffer(&tm.resolve_buf, 0, &tm.read_buf, 0, 8 * 8);
    }

    eng.queue.submit(std::iter::once(encoder.finish()));
    let pixels = eng.readback_buffer(&target.staging, width, height, padded)?;

    #[cfg(test)]
    {
        let wall_ms = wall_t0.elapsed().as_secs_f64() * 1000.0;
        if let Some(tm) = eng.crystal_timer.as_ref() {
            let slice = tm.read_buf.slice(..);
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            let _ = eng.device.poll(wgpu::PollType::wait_indefinitely());
            if rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok()
                && let Ok(mapped) = slice.get_mapped_range()
            {
                let ts: &[u64] = bytemuck::cast_slice(&mapped);
                let to_ms = |a: u64, b: u64| {
                    b.saturating_sub(a) as f64 * tm.period_ns as f64 / 1_000_000.0
                };
                let pass_msaa_ms = to_ms(ts[0], ts[1]);
                let floor_ms = to_ms(ts[6], ts[7]);
                let pass_unpremul_ms = to_ms(ts[2], ts[3]);
                let copy_ms = to_ms(ts[4], ts[5]);
                let total_gpu_ms = floor_ms + pass_msaa_ms + pass_unpremul_ms + copy_ms;
                drop(mapped);
                tm.read_buf.unmap();
                eng.last_crystal_timing = Some(CrystalTimingBreakdown {
                    pass_msaa_ms,
                    floor_ms,
                    pass_unpremul_ms,
                    copy_ms,
                    total_gpu_ms,
                    wall_ms,
                });
            }
        }
    }

    Some(pixels)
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
    let mut eng = engine()?;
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

    // Serialize GPU tests that share the global ENGINE / DEVICE_GENERATION state.
    static GPU_TEST_LOCK: Mutex<()> = Mutex::new(());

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

    #[test]
    fn crystal_mipmap_chain_preserves_linear_average_and_handles_odd_sizes() {
        assert_eq!(cover_mip_level_count(1, 1), 1);
        assert_eq!(cover_mip_level_count(2, 2), 2);
        assert_eq!(cover_mip_level_count(1000, 1000), 10);
        assert_eq!(cover_mip_level_count(1024, 1024), 11);

        // 2x2 checkerboard of black (0) and white (255):
        // linear average is 0.5 -> ~188 sRGB (NOT 128 gamma-space darkened!).
        let checker = [
            0u8, 0, 0, 255, 255, 255, 255, 255,
            255, 255, 255, 255, 0, 0, 0, 255,
        ];
        let mips = generate_cover_mips_bgra(2, 2, &checker);
        assert_eq!(mips.len(), 1);
        let (mw, mh, data) = &mips[0];
        assert_eq!((*mw, *mh), (1, 1));
        assert_eq!(data[3], 255);
        for ch in &data[..3] {
            assert!(
                (186..=190).contains(ch),
                "expected linear-light midpoint ~188 sRGB, got {ch}"
            );
        }

        // Odd non-power-of-two cover produces valid chain down to 1x1.
        let (ow, oh) = (301u32, 257u32);
        let mut odd = Vec::with_capacity((ow * oh * 4) as usize);
        for y in 0..oh {
            for x in 0..ow {
                odd.extend_from_slice(&[(x % 255) as u8, (y % 255) as u8, 128, 255]);
            }
        }
        let odd_mips = generate_cover_mips_bgra(ow, oh, &odd);
        assert_eq!(odd_mips.len(), (cover_mip_level_count(ow, oh) - 1) as usize);
        let last = odd_mips.last().unwrap();
        assert_eq!((last.0, last.1), (1, 1));
        assert_eq!(last.2.len(), 4);
        assert_eq!(last.2[3], 255);
    }

    #[test]
    fn crystal_textured_mip_aniso_reflection_aa_and_target_cache() {
        let _guard = GPU_TEST_LOCK.lock();
        assert!(is_available());

        // High-contrast 256x256 procedural test cover with fine lines & bright center block.
        let cw = 256u32;
        let ch = 256u32;
        let mut cover = Vec::with_capacity((cw * ch * 4) as usize);
        for y in 0..ch {
            for x in 0..cw {
                let is_line = (x % 16 == 0) || (y % 16 == 0);
                let is_center = (96..160).contains(&x) && (96..160).contains(&y);
                let (r, g, b) = if is_center {
                    (240u8, 244, 248)
                } else if is_line {
                    (245, 200, 90)
                } else {
                    (70, 28, 86)
                };
                cover.extend_from_slice(&[b, g, r, 255]);
            }
        }

        let (sn, cs) = 24.0f32.to_radians().sin_cos();
        let params = CrystalRenderParams {
            overscan: CRYSTAL_OVERSCAN,
            rot: [[cs, 0.0, sn], [0.0, 1.0, 0.0], [-sn, 0.0, cs]],
            round_shape: false,
            content_mode: 0,
            time_secs: 0.0,
            drag_offset: [0.0, 0.0],
            hover_pos: [0.0, 0.0],
            hover_amount: 0.0,
            cover_fade: 1.0,
            accent_rgb: [0.85, 0.25, 0.55],
            is_dark: true,
            audio_fx: [0.2, 0.2, 0.2, 0.2],
            audio_motion: [0.02, 0.25, 0.5, 1.0],
        };

        let size_a = 256u32;
        let size_b = 192u32;
        let frame_a = render_crystal_cover(size_a, size_a, &params, Some((9001, cw, ch, &cover)))
            .expect("textured crystal render at 256x256 must succeed");
        let _frame_b = render_crystal_cover(size_b, size_b, &params, Some((9001, cw, ch, &cover)))
            .expect("textured crystal render at 192x192 must succeed");

        // Verify mipmap chain, anisotropy clamp, and 2-slot target cache.
        {
            let eng = engine().expect("engine available");
            let tex = eng.crystal_cover.as_ref().expect("cover uploaded");
            eprintln!(
                "Crystal cover: mip_levels={}, anisotropy={}x, cached_targets={}",
                tex.mip_levels,
                eng.crystal_anisotropy,
                eng.crystal_targets.len()
            );
            assert_eq!(tex.mip_levels, cover_mip_level_count(cw, ch));
            assert!(eng.crystal_anisotropy == 4 || eng.crystal_anisotropy == 1);
            assert_eq!(eng.crystal_targets.len(), 2);
            let dims: Vec<(u32, u32)> = eng
                .crystal_targets
                .iter()
                .map(|t| (t.width, t.height))
                .collect();
            assert!(dims.contains(&(size_a, size_a)) && dims.contains(&(size_b, size_b)));
        }

        // Outer quad border must fade smoothly to zero alpha (no boxy glow clipping).
        let w = size_a as usize;
        for i in 0..w {
            assert_eq!(frame_a[i * 4 + 3], 0, "top edge alpha clipped at x={i}");
            assert_eq!(
                frame_a[((w - 1) * w + i) * 4 + 3],
                0,
                "bottom edge alpha clipped at x={i}"
            );
            assert_eq!(frame_a[(i * w) * 4 + 3], 0, "left edge alpha clipped at y={i}");
            assert_eq!(
                frame_a[(i * w + (w - 1)) * 4 + 3],
                0,
                "right edge alpha clipped at y={i}"
            );
        }

        // Verify reflection AA produces smooth intermediate alpha transitions (not binary 0->100 cliff).
        let mut mid_alpha_count = 0usize;
        let mut refl_transition_steps = 0usize;
        let mut sharp_cliffs = 0usize;
        for y in (w * 72 / 100)..(w - 2) {
            for x in 2..(w - 2) {
                let a = frame_a[(y * w + x) * 4 + 3];
                let a_up = frame_a[((y - 1) * w + x) * 4 + 3];
                if (4..=250).contains(&a) {
                    mid_alpha_count += 1;
                }
                let diff = (a as i32 - a_up as i32).abs();
                if a_up < 8 && a > 40 {
                    // Reflection top edge step from background shadow/transparent into reflection.
                    if a < 90 {
                        refl_transition_steps += 1;
                    } else {
                        sharp_cliffs += 1;
                    }
                }
                let _ = diff;
            }
        }
        assert!(
            mid_alpha_count > 100,
            "expected smooth intermediate alpha in reflection region, got {mid_alpha_count}"
        );
        assert!(
            sharp_cliffs == 0 || refl_transition_steps > sharp_cliffs,
            "reflection top edge appears aliased: smooth={refl_transition_steps}, cliffs={sharp_cliffs}"
        );
    }

    #[test]
    fn crystal_edge_on_halo_and_1188_timing() {
        let _guard = GPU_TEST_LOCK.lock();
        assert!(is_available());

        // High-contrast 512x512 procedural cover (white text-like blocks + thin gold grid).
        let cw = 512u32;
        let ch = 512u32;
        let mut cover = Vec::with_capacity((cw * ch * 4) as usize);
        for y in 0..ch {
            for x in 0..cw {
                let is_line = (x % 32 == 0) || (y % 32 == 0);
                let is_band = (220..292).contains(&y) && (100..412).contains(&x) && (x % 28 < 18);
                let (r, g, b) = if is_band {
                    (250u8, 250, 252)
                } else if is_line {
                    (245, 200, 90)
                } else {
                    (66, 26, 82)
                };
                cover.extend_from_slice(&[b, g, r, 255]);
            }
        }

        // Edge-on 80-degree yaw test (same pose that exposed square glow & wall sparkle).
        let (sn, cs) = 80.0f32.to_radians().sin_cos();
        let edge_params = CrystalRenderParams {
            overscan: CRYSTAL_OVERSCAN,
            rot: [[cs, 0.0, sn], [0.0, 1.0, 0.0], [-sn, 0.0, cs]],
            round_shape: false,
            content_mode: 0,
            time_secs: 0.0,
            drag_offset: [0.0, 0.0],
            hover_pos: [0.0, 0.0],
            hover_amount: 0.0,
            cover_fade: 1.0,
            accent_rgb: [0.85, 0.25, 0.55],
            is_dark: true,
            audio_fx: [0.3, 0.3, 0.3, 0.3],
            audio_motion: [0.01, 0.25, 0.5, 1.0],
        };

        let sz = 256u32;
        let edge_frame = render_crystal_cover(sz, sz, &edge_params, Some((9002, cw, ch, &cover)))
            .expect("edge-on render must succeed");
        let w = sz as usize;
        // At 80° yaw the crystal slab is narrow horizontally. With the old unrotated square glow,
        // pixels far to the left/right (e.g. x=0.22w / x=0.78w at y=0.5h) stayed near peak halo alpha;
        // with the rotation-aware elliptical Gaussian halo they fade smoothly toward zero.
        let side_y = w / 2;
        let mid_right = edge_frame[(side_y * w + (w * 72 / 100)) * 4 + 3];
        let far_right = edge_frame[(side_y * w + (w * 86 / 100)) * 4 + 3];
        let near_side = edge_frame[(side_y * w + (w * 60 / 100)) * 4 + 3];
        eprintln!("Edge-on 80° halo alphas: near={near_side}, mid={mid_right}, far={far_right}");
        assert!(
            far_right <= 4,
            "edge-on halo should fade out cleanly far from slab, got alpha={far_right}"
        );
        assert!(
            mid_right < near_side,
            "edge-on halo must fall off smoothly away from rotated slab: near={near_side}, mid={mid_right}"
        );

        // Hardware GPU timestamp breakdown at 1188x1188 across front/angled/edge-on poses.
        let hi = 1188u32;
        let sample_count = engine().unwrap().crystal_sample_count;
        eprintln!("Crystal rasterizer MSAA sample_count={sample_count}x");
        // One-time GPU boost-clock warmup before measuring all 5 angles fairly.
        for _ in 0..60 {
            let _ = render_crystal_cover(hi, hi, &edge_params, Some((9002, cw, ch, &cover))).unwrap();
        }
        for deg in [0.0f32, 15.0, 45.0, 70.0, 80.0] {
            let (sn, cs) = deg.to_radians().sin_cos();
            let p = CrystalRenderParams {
                rot: [[cs, 0.0, sn], [0.0, 1.0, 0.0], [-sn, 0.0, cs]],
                ..edge_params
            };
            // Warm up target allocation & boost GPU clocks so timestamps reflect steady-state drag.
            for _ in 0..20 {
                let _ = render_crystal_cover(hi, hi, &p, Some((9002, cw, ch, &cover))).unwrap();
            }
            let iters = 30u32;
            let mut sum_msaa = 0.0f64;
            let mut sum_flr = 0.0f64;
            let mut sum_unpremul = 0.0f64;
            let mut sum_copy = 0.0f64;
            let mut sum_gpu = 0.0f64;
            let mut sum_wall = 0.0f64;
            let mut have_ts = false;
            let t0 = std::time::Instant::now();
            for _ in 0..iters {
                let _ = render_crystal_cover(hi, hi, &p, Some((9002, cw, ch, &cover))).unwrap();
                if let Some(tm) = engine().unwrap().last_crystal_timing {
                    have_ts = true;
                    sum_msaa += tm.pass_msaa_ms;
                    sum_flr += tm.floor_ms;
                    sum_unpremul += tm.pass_unpremul_ms;
                    sum_copy += tm.copy_ms;
                    sum_gpu += tm.total_gpu_ms;
                    sum_wall += tm.wall_ms;
                }
            }
            let avg_loop_ms = t0.elapsed().as_secs_f64() * 1000.0 / iters as f64;
            if have_ts {
                let msaa = sum_msaa / iters as f64;
                let unp = sum_unpremul / iters as f64;
                let cpy = sum_copy / iters as f64;
                let gpu = sum_gpu / iters as f64;
                let wall = sum_wall / iters as f64;
                let pct = gpu / 12.12 * 100.0;
                eprintln!(
                    "1188x1188 yaw={deg:>4.0}°: halo={:.3}ms, msaa={msaa:.3}ms, unp={unp:.3}ms, cpy={cpy:.3}ms, GPU={gpu:.3}ms (~{pct:.1}% @82.5Hz), wall={wall:.2}ms",
                    sum_flr / iters as f64,
                );
            } else {
                eprintln!("1188x1188 yaw={deg:>4.0}°: wall={avg_loop_ms:.2}ms (no TIMESTAMP_QUERY)");
            }
        }
        // Check medallion shape too.
        let med_params = CrystalRenderParams {
            round_shape: true,
            ..edge_params
        };
        let med = render_crystal_cover(256, 256, &med_params, Some((9002, cw, ch, &cover))).unwrap();
        assert_eq!(med[(128 * 256 + 128) * 4 + 3], 255);
    }
}
