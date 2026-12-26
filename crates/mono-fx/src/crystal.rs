//! 3D skeuomorphic optical crystal cover GPU pipeline, mipmap/relief baking,
//! MSAA render targets, and unpremultiply resolve pass.

use bytemuck::{Pod, Zeroable};

use crate::crystal_mesh;
use crate::engine::{WgpuFxEngine, align_bytes_per_row, create_fullscreen_pipeline, engine};

/// Single cross-platform WGSL shader source for the hardware-rasterized 3D crystal cover.
pub const CRYSTAL_WGSL_SOURCE: &str = include_str!("../shaders/crystal.wgsl");
/// Unpremultiply linear MSAA resolve shader converting to straight-alpha sRGB `Bgra8Unorm`.
const CRYSTAL_RESOLVE_WGSL_SOURCE: &str = include_str!("../shaders/crystal_resolve.wgsl");

// Extend the render target and the displayed quad by the same fixed
// factor. This preserves the original perspective at every rotation.
pub const CRYSTAL_OVERSCAN: f32 = 1.25;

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

pub(crate) struct CrystalState {
    uniform_buf: wgpu::Buffer,
    bgl: wgpu::BindGroupLayout,
    resolve_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    sample_count: u32,
    #[cfg(test)]
    anisotropy: u16,
    pipeline_floor: wgpu::RenderPipeline,
    pipeline_refl: wgpu::RenderPipeline,
    pipeline_primary: wgpu::RenderPipeline,
    pipeline_primary_opaque: wgpu::RenderPipeline,
    pipeline_resolve: wgpu::RenderPipeline,
    mesh_squircle: CrystalMeshGpu,
    mesh_medallion: CrystalMeshGpu,
    targets: Vec<CrystalTarget>,
    cover: Option<CrystalCoverTex>,
    #[cfg(test)]
    timer: Option<CrystalGpuTimer>,
    #[cfg(test)]
    last_timing: Option<CrystalTimingBreakdown>,
}

pub(crate) fn create_crystal_pipeline(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    #[cfg(test)] has_ts: bool,
) -> CrystalState {
    // Dedicated crystal cover sampler: hardware trilinear + anisotropic filtering when supported.
    // Guarded against downlevel adapters (e.g. WebGL2) that lack ANISOTROPIC_FILTERING.
    let anisotropy = if adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::ANISOTROPIC_FILTERING)
    {
        4
    } else {
        1
    };
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("mono-crystal-trilinear-aniso"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: anisotropy,
        ..Default::default()
    });

    let crystal_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mono-crystal-wgsl"),
        source: wgpu::ShaderSource::Wgsl(CRYSTAL_WGSL_SOURCE.into()),
    });
    let crystal_resolve_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mono-crystal-resolve-wgsl"),
        source: wgpu::ShaderSource::Wgsl(CRYSTAL_RESOLVE_WGSL_SOURCE.into()),
    });
    let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mono-crystal-params"),
        size: std::mem::size_of::<CrystalUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });

    let resolve_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        bind_group_layouts: &[Some(&resolve_bgl)],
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
    let sample_count = if supports_msaa4 { 4 } else { 1 };

    let crystal_ms_state = wgpu::MultisampleState {
        count: sample_count,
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

    let pipeline_floor = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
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
    let pipeline_refl = make_mesh_pipeline(
        "mono-crystal-refl-pipeline",
        "vs_crystal_refl",
        "ps_crystal_refl",
        wgpu::Face::Front,
        &premul_target,
    );
    let pipeline_primary = make_mesh_pipeline(
        "mono-crystal-primary-pipeline",
        "vs_crystal_primary",
        "ps_crystal_primary",
        wgpu::Face::Back,
        &premul_target,
    );
    let pipeline_primary_opaque = make_mesh_pipeline(
        "mono-crystal-primary-opaque-pipeline",
        "vs_crystal_primary",
        "ps_crystal_primary",
        wgpu::Face::Back,
        &opaque_target,
    );
    let pipeline_resolve = create_fullscreen_pipeline(
        device,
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
    let mesh_squircle = upload_mesh("mono-crystal-mesh-squircle", false);
    let mesh_medallion = upload_mesh("mono-crystal-mesh-medallion", true);

    #[cfg(test)]
    let timer = has_ts.then(|| {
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

    CrystalState {
        uniform_buf,
        bgl,
        resolve_bgl,
        sampler,
        sample_count,
        #[cfg(test)]
        anisotropy,
        pipeline_floor,
        pipeline_refl,
        pipeline_primary,
        pipeline_primary_opaque,
        pipeline_resolve,
        mesh_squircle,
        mesh_medallion,
        targets: Vec::new(),
        cover: None,
        #[cfg(test)]
        timer,
        #[cfg(test)]
        last_timing: None,
    }
}

impl CrystalState {
    fn ensure_target(
        &mut self,
        device: &wgpu::Device,
        linear_sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) -> usize {
        if let Some(pos) = self
            .targets
            .iter()
            .position(|t| t.width == width && t.height == height)
        {
            // Keep most-recently-used slot at the back of the 2-slot cache.
            let last = self.targets.len() - 1;
            if pos != last {
                self.targets.swap(pos, last);
            }
            return last;
        }
        if self.targets.len() >= 2 {
            self.targets.remove(0);
        }
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let (tex_msaa, view_msaa) = if self.sample_count > 1 {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("mono-crystal-msaa"),
                size,
                mip_level_count: 1,
                sample_count: self.sample_count,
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
        let tex_depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("mono-crystal-depth"),
            size,
            mip_level_count: 1,
            sample_count: self.sample_count,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth16Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view_depth = tex_depth.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_resolved = device.create_texture(&wgpu::TextureDescriptor {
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
        let tex_halo = device.create_texture(&wgpu::TextureDescriptor {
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
        let tex_out = device.create_texture(&wgpu::TextureDescriptor {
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
        let bg_resolve = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mono-crystal-resolve-bg"),
            layout: &self.resolve_bgl,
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
                    resource: wgpu::BindingResource::Sampler(linear_sampler),
                },
            ],
        });
        let padded_bytes_per_row = align_bytes_per_row(width);
        let buf_size = (padded_bytes_per_row as u64) * (height as u64);
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mono-crystal-staging"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        self.targets.push(CrystalTarget {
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
        self.targets.len() - 1
    }

    fn ensure_cover(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        linear_sampler: &wgpu::Sampler,
        cover: Option<(u64, u32, u32, &[u8])>,
    ) {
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
            .cover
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
        let tex = device.create_texture(&wgpu::TextureDescriptor {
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

        queue.write_texture(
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
            queue.write_texture(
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

        let relief_tex = device.create_texture(&wgpu::TextureDescriptor {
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
        queue.write_texture(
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
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mono-crystal-bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&relief_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(linear_sampler),
                },
            ],
        });
        self.cover = Some(CrystalCoverTex {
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
fn bake_relief_from_linear(
    width: usize,
    height: usize,
    lin_pm: &[[f32; 4]],
) -> (u32, u32, Vec<u8>) {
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
fn generate_cover_mips_bgra(
    width: u32,
    height: u32,
    level0_bgra: &[u8],
) -> Vec<(u32, u32, Vec<u8>)> {
    generate_cover_mips_and_relief(width, height, level0_bgra).0
}

/// Extract a luminous, cover-harmonized optical crystal tint (sRGB 0..1) from
/// decoded BGRA8 pixels. Samples a coarse 16×16 grid (~5 µs) weighted by chroma² × luminance
/// so the crystal's glass body and rim reflections naturally match the cover's dominant color.
pub fn cover_tint(bytes: &[u8], w: usize, h: usize) -> [f32; 3] {
    const NEUTRAL: [f32; 3] = [0.88, 0.93, 0.98];
    if w == 0 || h == 0 || bytes.len() < w * h * 4 {
        return NEUTRAL;
    }

    let grid = 16usize;
    let mut sum_r = 0.0f32;
    let mut sum_g = 0.0f32;
    let mut sum_b = 0.0f32;
    let mut w_chroma_total = 0.0f32;
    let mut fallback_r = 0.0f32;
    let mut fallback_g = 0.0f32;
    let mut fallback_b = 0.0f32;
    let mut fallback_w = 0.0f32;

    for gy in 0..grid {
        let y = (gy * h + h / 2) / grid;
        let y = y.min(h - 1);
        for gx in 0..grid {
            let x = (gx * w + w / 2) / grid;
            let x = x.min(w - 1);
            let i = (y * w + x) * 4;
            let b = bytes[i] as f32 / 255.0;
            let g = bytes[i + 1] as f32 / 255.0;
            let r = bytes[i + 2] as f32 / 255.0;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let chroma = max_c - min_c;
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;

            // Favor vivid, mid-to-bright accent colors that define the cover's mood.
            let w_col = chroma * chroma * (0.20 + luma * 0.80);
            sum_r += r * w_col;
            sum_g += g * w_col;
            sum_b += b * w_col;
            w_chroma_total += w_col;

            let w_fb = 0.15 + luma;
            fallback_r += r * w_fb;
            fallback_g += g * w_fb;
            fallback_b += b * w_fb;
            fallback_w += w_fb;
        }
    }

    if w_chroma_total < 0.08 {
        // Monochrome / near-achromatic cover: stay clean diamond-clear crystal.
        if fallback_w > 0.0 {
            let r = fallback_r / fallback_w;
            let g = fallback_g / fallback_w;
            let b = fallback_b / fallback_w;
            let max_c = r.max(g).max(b).max(0.01);
            return [
                (0.85 + 0.15 * (r / max_c)).clamp(0.0, 1.0),
                (0.88 + 0.12 * (g / max_c)).clamp(0.0, 1.0),
                (0.92 + 0.08 * (b / max_c)).clamp(0.0, 1.0),
            ];
        }
        return NEUTRAL;
    }

    let r = sum_r / w_chroma_total;
    let g = sum_g / w_chroma_total;
    let b = sum_b / w_chroma_total;
    let max_c = r.max(g).max(b).max(0.01);
    // Normalize to full optical luminance and lift floors slightly so it behaves like
    // translucent tinted crystal glass rather than dark opaque pigment.
    let lift = |c: f32| (0.22 + 0.78 * (c / max_c)).clamp(0.0, 1.0);
    [lift(r), lift(g), lift(b)]
}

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
    let mut eng_guard = engine()?;
    let eng = &mut *eng_guard;
    let target_slot = eng
        .crystal
        .ensure_target(&eng.device, &eng.sampler, width, height);
    eng.crystal
        .ensure_cover(&eng.device, &eng.queue, &eng.sampler, cover);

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
        .write_buffer(&eng.crystal.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

    let target = eng.crystal.targets.get(target_slot)?;
    let cover_bg = &eng.crystal.cover.as_ref()?.bind_group;
    let mesh = if params.round_shape {
        &eng.crystal.mesh_medallion
    } else {
        &eng.crystal.mesh_squircle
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
    let timer_ref = eng.crystal.timer.as_ref();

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
            pass.set_pipeline(&eng.crystal.pipeline_floor);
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
        pass.set_pipeline(&eng.crystal.pipeline_refl);
        pass.set_bind_group(0, cover_bg, &[]);
        pass.set_vertex_buffer(0, mesh.vb.slice(..));
        pass.set_index_buffer(mesh.ib.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);

        // Draw 2: primary crystal mesh (depth [0.0, 0.5], back-culled).
        let use_opaque = params.content_mode == 1
            || params.content_mode == 2
            || (params.content_mode == 0 && params.cover_fade >= 0.999);
        pass.set_pipeline(if use_opaque {
            &eng.crystal.pipeline_primary_opaque
        } else {
            &eng.crystal.pipeline_primary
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
        pass.set_pipeline(&eng.crystal.pipeline_resolve);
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
        if let Some(tm) = eng.crystal.timer.as_ref() {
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
                let to_ms =
                    |a: u64, b: u64| b.saturating_sub(a) as f64 * tm.period_ns as f64 / 1_000_000.0;
                let pass_msaa_ms = to_ms(ts[0], ts[1]);
                let floor_ms = to_ms(ts[6], ts[7]);
                let pass_unpremul_ms = to_ms(ts[2], ts[3]);
                let copy_ms = to_ms(ts[4], ts[5]);
                let total_gpu_ms = floor_ms + pass_msaa_ms + pass_unpremul_ms + copy_ms;
                drop(mapped);
                tm.read_buf.unmap();
                eng.crystal.last_timing = Some(CrystalTimingBreakdown {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{GPU_TEST_LOCK, is_available};

    #[test]
    fn crystal_mipmap_chain_preserves_linear_average_and_handles_odd_sizes() {
        assert_eq!(cover_mip_level_count(1, 1), 1);
        assert_eq!(cover_mip_level_count(2, 2), 2);
        assert_eq!(cover_mip_level_count(1000, 1000), 10);
        assert_eq!(cover_mip_level_count(1024, 1024), 11);

        // 2x2 checkerboard of black (0) and white (255):
        // linear average is 0.5 -> ~188 sRGB (NOT 128 gamma-space darkened!).
        let checker = [
            0u8, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255,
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
            let tex = eng.crystal.cover.as_ref().expect("cover uploaded");
            eprintln!(
                "Crystal cover: mip_levels={}, anisotropy={}x, cached_targets={}",
                tex.mip_levels,
                eng.crystal.anisotropy,
                eng.crystal.targets.len()
            );
            assert_eq!(tex.mip_levels, cover_mip_level_count(cw, ch));
            assert!(eng.crystal.anisotropy == 4 || eng.crystal.anisotropy == 1);
            assert_eq!(eng.crystal.targets.len(), 2);
            let dims: Vec<(u32, u32)> = eng
                .crystal
                .targets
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
            assert_eq!(
                frame_a[(i * w) * 4 + 3],
                0,
                "left edge alpha clipped at y={i}"
            );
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
        let sample_count = engine().unwrap().crystal.sample_count;
        eprintln!("Crystal rasterizer MSAA sample_count={sample_count}x");
        // One-time GPU boost-clock warmup before measuring all 5 angles fairly.
        for _ in 0..60 {
            let _ =
                render_crystal_cover(hi, hi, &edge_params, Some((9002, cw, ch, &cover))).unwrap();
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
                if let Some(tm) = engine().unwrap().crystal.last_timing {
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
                eprintln!(
                    "1188x1188 yaw={deg:>4.0}°: wall={avg_loop_ms:.2}ms (no TIMESTAMP_QUERY)"
                );
            }
        }
        // Check medallion shape too.
        let med_params = CrystalRenderParams {
            round_shape: true,
            ..edge_params
        };
        let med =
            render_crystal_cover(256, 256, &med_params, Some((9002, cw, ch, &cover))).unwrap();
        assert_eq!(med[(128 * 256 + 128) * 4 + 3], 255);
    }
}
