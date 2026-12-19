// Cross-platform WGSL shader for Mono's unified lyrics pipeline.
// Runs identically on Windows (DX12 / Vulkan), macOS (Metal), and Linux (Vulkan).
//
// Input packing:
// - `t_src`:   Bgra8Unorm where `.r` = crisp foreground alpha, `.g` = glow emission alpha
// - `t_bloom`: Bgra8Unorm where `.r` = outer/line Gaussian blur, `.g` = inner Gaussian blur
//
// Visual math ported from N20xDuli/AM-Light (MIT License, Copyright (c) 2026 N20xDuli):
// - Simultaneous dual-sigma separable Gaussian bloom (`outer_sigma`, `inner_sigma`)
// - SOURCE_OVER bloom layering (never clips dense CJK ideographs to solid white)
// - Exact cubic smoothstep vertical edge fade with 3 DIP safety apron

struct LyricsParams {
    // (width, height, sigma_a (outer/line), sigma_b (inner))
    u_size_sigma: vec4<f32>,
    // (outer_alpha, inner_alpha, mode [0=active dual-bloom, 1=blurred-line], has_fade)
    u_bloom_mode: vec4<f32>,
    // (fade_top_local, fade_bot_local, top_fade_dip, bot_fade_dip)
    u_fade: vec4<f32>,
    // (dir_x, dir_y, src_channel [0=.g emission for active, 1=.r line for inactive], 0)
    u_pass: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: LyricsParams;
@group(0) @binding(1) var t_src: texture_2d<f32>;
@group(0) @binding(2) var t_bloom: texture_2d<f32>;
@group(0) @binding(3) var s_linear: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

fn gauss_weight(dist: f32, sigma: f32) -> f32 {
    if (sigma <= 0.05) {
        return select(0.0, 1.0, abs(dist) < 0.01);
    }
    let s = dist / sigma;
    return exp(-0.5 * s * s);
}

// Separable 1D dual-channel Gaussian blur.
// Stores sigma_a blur in `.r` and sigma_b blur in `.g`.
// For horizontal pass (`dir.x > 0.5`), reads `t_src`.
// For vertical pass (`dir.y > 0.5`), reads `t_bloom` (the horizontal intermediate).
@fragment
fn ps_lyrics_blur(in: VsOut) -> @location(0) vec4<f32> {
    let w = max(params.u_size_sigma.x, 1.0);
    let h = max(params.u_size_sigma.y, 1.0);
    let sigma_a = params.u_size_sigma.z;
    let sigma_b = params.u_size_sigma.w;
    let dir = params.u_pass.xy;
    let texel = dir / vec2<f32>(w, h);
    let is_vertical = dir.y > 0.5;
    let read_r = params.u_pass.z > 0.5;

    let max_sigma = max(sigma_a, sigma_b);
    if (max_sigma <= 0.05) {
        let s = select(textureSampleLevel(t_src, s_linear, in.uv, 0.0),
                       textureSampleLevel(t_bloom, s_linear, in.uv, 0.0), is_vertical);
        let a = select(s.g, s.r, read_r || is_vertical);
        let b = select(s.g, s.r, read_r);
        return vec4<f32>(a, select(b, s.g, is_vertical), 0.0, 1.0);
    }

    // Clamp tap radius at 24 texels with 2-texel bilinear step for wide outer blooms (zero banding).
    let radius = min(ceil(max_sigma * 2.5), 48.0);
    let step_px = select(1.0, 2.0, radius > 20.0);
    let steps = i32(ceil(radius / step_px));

    var sum_a = 0.0;
    var sum_b = 0.0;
    var norm_a = 0.0;
    var norm_b = 0.0;

    for (var i = -steps; i <= steps; i = i + 1) {
        let offset_px = f32(i) * step_px;
        let wa = gauss_weight(offset_px, sigma_a);
        let wb = gauss_weight(offset_px, sigma_b);
        let uv = clamp(in.uv + texel * offset_px, vec2<f32>(0.0), vec2<f32>(1.0));
        let s = select(
            textureSampleLevel(t_src, s_linear, uv, 0.0),
            textureSampleLevel(t_bloom, s_linear, uv, 0.0),
            is_vertical,
        );
        let va = select(select(s.g, s.r, read_r), s.r, is_vertical);
        let vb = select(select(s.g, s.r, read_r), s.g, is_vertical);
        sum_a = sum_a + va * wa;
        sum_b = sum_b + vb * wb;
        norm_a = norm_a + wa;
        norm_b = norm_b + wb;
    }

    let out_a = select(0.0, sum_a / norm_a, norm_a > 0.0001);
    let out_b = select(0.0, sum_b / norm_b, norm_b > 0.0001);
    return vec4<f32>(out_a, out_b, 0.0, 1.0);
}

fn eval_vertical_fade(y_px: f32) -> f32 {
    if (params.u_bloom_mode.w < 0.5) {
        return 1.0;
    }
    let top = params.u_fade.x;
    let bot = params.u_fade.y;
    let top_fade = max(params.u_fade.z, 1.0);
    let bot_fade = max(params.u_fade.w, 1.0);
    let guard = 3.0;

    let t_u = clamp((y_px - (top + guard)) / max(top_fade - guard, 1.0), 0.0, 1.0);
    let b_u = clamp(((bot - guard) - y_px) / max(bot_fade - guard, 1.0), 0.0, 1.0);
    // Exact cubic smoothstep S(u) = u^2 * (3 - 2u)
    let st_t = t_u * t_u * (3.0 - 2.0 * t_u);
    let st_b = b_u * b_u * (3.0 - 2.0 * b_u);
    return clamp(st_t * st_b, 0.0, 1.0);
}

// Outputs straight-alpha pure-white BGRA8 (`rgb = 1.0`, `a = final_alpha`) matching
// GPUI's `D3D11_BLEND_SRC_ALPHA` / Metal / Vulkan sprite compositor.
@fragment
fn ps_lyrics_composite(in: VsOut) -> @location(0) vec4<f32> {
    let mode = params.u_bloom_mode.z;
    let y_px = in.uv.y * params.u_size_sigma.y;
    let fade = eval_vertical_fade(y_px);

    if (mode > 0.5) {
        // Inactive blurred line mode: `.r` holds blurred line coverage.
        let line_a = textureSampleLevel(t_bloom, s_linear, in.uv, 0.0).r;
        let a = clamp(line_a * fade, 0.0, 1.0);
        return vec4<f32>(1.0, 1.0, 1.0, a);
    }

    // Active line mode: pure linear dual-sigma Gaussian bloom -> crisp foreground via SOURCE_OVER.
    // Never apply gamma-lifting `pow()` to Gaussian tails — linear exponential falloff guarantees
    // a velvety, borderless optical halo that dissolves invisibly into the ambient backdrop.
    let fg_a = clamp(textureSampleLevel(t_src, s_linear, in.uv, 0.0).r, 0.0, 1.0);
    let bloom = textureSampleLevel(t_bloom, s_linear, in.uv, 0.0);
    let outer_a = clamp(bloom.r * params.u_bloom_mode.x, 0.0, 0.65);
    let inner_a = clamp(bloom.g * params.u_bloom_mode.y, 0.0, 0.75);

    var a = outer_a;
    a = inner_a + a * (1.0 - inner_a);
    a = fg_a + a * (1.0 - fg_a);
    a = clamp(a * fade, 0.0, 1.0);
    return vec4<f32>(1.0, 1.0, 1.0, a);
}
