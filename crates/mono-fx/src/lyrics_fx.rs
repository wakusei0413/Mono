//! Unified cross-platform lyrics optical bloom, depth-of-field blur, and
//! vertical edge-fade GPU pipeline.

use bytemuck::{Pod, Zeroable};

use crate::engine::{WgpuFxEngine, align_bytes_per_row, create_fullscreen_pipeline, engine};

/// Single cross-platform WGSL shader source for the unified lyrics bloom, blur, and fade pipeline.
pub const LYRICS_WGSL_SOURCE: &str = include_str!("../shaders/lyrics.wgsl");

/// Parameters for rendering a single lyric line through the cross-platform WGSL shader.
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

pub(crate) struct LyricsState {
    bgl: wgpu::BindGroupLayout,
    ub_h: wgpu::Buffer,
    ub_v: wgpu::Buffer,
    ub_comp: wgpu::Buffer,
    pipeline_blur: wgpu::RenderPipeline,
    pipeline_comp: wgpu::RenderPipeline,
    target_pool: Vec<LyricsTargetSet>,
}

pub(crate) fn create_lyrics_pipeline(device: &wgpu::Device) -> LyricsState {
    let lyrics_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mono-lyrics-wgsl"),
        source: wgpu::ShaderSource::Wgsl(LYRICS_WGSL_SOURCE.into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let lyrics_ub_desc = |label| wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<LyricsUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    };
    let ub_h = device.create_buffer(&lyrics_ub_desc("mono-lyrics-ub-h"));
    let ub_v = device.create_buffer(&lyrics_ub_desc("mono-lyrics-ub-v"));
    let ub_comp = device.create_buffer(&lyrics_ub_desc("mono-lyrics-ub-comp"));
    let pipeline_blur = create_fullscreen_pipeline(
        device,
        "mono-lyrics-blur-pipeline",
        &lyrics_layout,
        &lyrics_shader,
        "ps_lyrics_blur",
    );
    let pipeline_comp = create_fullscreen_pipeline(
        device,
        "mono-lyrics-comp-pipeline",
        &lyrics_layout,
        &lyrics_shader,
        "ps_lyrics_composite",
    );

    LyricsState {
        bgl,
        ub_h,
        ub_v,
        ub_comp,
        pipeline_blur,
        pipeline_comp,
        target_pool: Vec::new(),
    }
}

impl LyricsState {
    fn acquire_target(
        &mut self,
        device: &wgpu::Device,
        sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) -> usize {
        if let Some(pos) = self
            .target_pool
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
        let rt_bind = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let tex_src = device.create_texture(&desc(
            "mono-lyrics-src",
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        ));
        let tex_tmp = device.create_texture(&desc("mono-lyrics-tmp", rt_bind));
        let tex_bloom = device.create_texture(&desc("mono-lyrics-bloom", rt_bind));
        let tex_out = device.create_texture(&desc(
            "mono-lyrics-out",
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        ));
        let view_src = tex_src.create_view(&wgpu::TextureViewDescriptor::default());
        let view_tmp = tex_tmp.create_view(&wgpu::TextureViewDescriptor::default());
        let view_bloom = tex_bloom.create_view(&wgpu::TextureViewDescriptor::default());
        let view_out = tex_out.create_view(&wgpu::TextureViewDescriptor::default());

        let make_bg = |label, ub: &wgpu::Buffer, bloom_view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.bgl,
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
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        let bg_blur_h = make_bg("mono-lyrics-bg-h", &self.ub_h, &view_bloom);
        let bg_blur_v = make_bg("mono-lyrics-bg-v", &self.ub_v, &view_tmp);
        let bg_comp = make_bg("mono-lyrics-bg-comp", &self.ub_comp, &view_bloom);

        let padded_bytes_per_row = align_bytes_per_row(width);
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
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
        if self.target_pool.len() >= 8 {
            self.target_pool.remove(0);
        }
        self.target_pool.push(entry);
        self.target_pool.len() - 1
    }
}

/// Render a single lyric line through the unified cross-platform WGSL pipeline
/// (dual-sigma optical bloom, depth-of-field Gaussian blur, and cubic smoothstep
/// vertical edge fade). `src_bgra` packs `[0, emission_alpha, fg_alpha, 255]`.
pub fn render_lyrics_line(
    width: u32,
    height: u32,
    src_bgra: &[u8],
    params: &LyricsGpuParams,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || src_bgra.len() != (width as usize) * (height as usize) * 4 {
        return None;
    }
    let mut eng_guard = engine()?;
    let eng = &mut *eng_guard;
    let slot = eng
        .lyrics
        .acquire_target(&eng.device, &eng.sampler, width, height);
    let target_src = &eng.lyrics.target_pool[slot].tex_src;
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
        .write_buffer(&eng.lyrics.ub_h, 0, bytemuck::bytes_of(&ub_h));
    eng.queue
        .write_buffer(&eng.lyrics.ub_v, 0, bytemuck::bytes_of(&ub_v));
    eng.queue
        .write_buffer(&eng.lyrics.ub_comp, 0, bytemuck::bytes_of(&ub_comp));

    let t = &eng.lyrics.target_pool[slot];
    let padded = t.padded_bytes_per_row;
    let mut encoder = eng
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mono-lyrics-encoder"),
        });

    WgpuFxEngine::record_pass(
        &mut encoder,
        &t.view_tmp,
        &eng.lyrics.pipeline_blur,
        &t.bg_blur_h,
    );
    WgpuFxEngine::record_pass(
        &mut encoder,
        &t.view_bloom,
        &eng.lyrics.pipeline_blur,
        &t.bg_blur_v,
    );
    WgpuFxEngine::record_pass(
        &mut encoder,
        &t.view_out,
        &eng.lyrics.pipeline_comp,
        &t.bg_comp,
    );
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
