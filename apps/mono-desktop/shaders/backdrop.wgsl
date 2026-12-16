// Mono GPU Visual Effects — Single-Source WebGPU WGSL
//
// Compiled and executed across Windows (DX12 / Vulkan), macOS (Metal), and
// Linux (Vulkan) at runtime via `wgpu`. No separate HLSL or MSL copies needed.

struct BackdropParams {
    u_base: vec4<f32>,       // xyz = base Oklab, w = seed_angle
    u_primary: vec4<f32>,    // xyz = primary Oklab, w = time_secs
    u_secondary: vec4<f32>,  // xyz = secondary Oklab, w = motion_amount
    u_accent: vec4<f32>,     // xyz = accent Oklab, w = audio_energy
    u_viewport: vec4<f32>,   // xy = (width, height), zw = (1/width, 1/height)
    u_blur: vec4<f32>,       // xy = blur direction, z = sigma, w = reserved
};

@group(0) @binding(0) var<uniform> params: BackdropParams;
@group(0) @binding(1) var t_source: texture_2d<f32>;
@group(0) @binding(2) var s_linear: sampler;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> VsOut {
    var o: VsOut;
    let uv = vec2<f32>(f32((vid << 1u) & 2u), f32(vid & 2u));
    o.uv = uv;
    o.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return o;
}

fn oklab_to_linear_rgb(c: vec3<f32>) -> vec3<f32> {
    let l_ = c.x + 0.39633778 * c.y + 0.21580376 * c.z;
    let m_ = c.x - 0.105561346 * c.y - 0.06385417 * c.z;
    let s_ = c.x - 0.08948418 * c.y - 1.2914855 * c.z;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    return vec3<f32>(
         4.0767417 * l - 3.3077116 * m + 0.23096994 * s,
        -1.2684380 * l + 2.6097574 * m - 0.34131938 * s,
        -0.0041960863 * l - 0.7034186 * m + 1.7076147 * s,
    );
}

fn linear_to_srgb_ch(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if (x <= 0.0031308) {
        return 12.92 * x;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

fn oklab_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lin = oklab_to_linear_rgb(c);
    return vec3<f32>(
        linear_to_srgb_ch(lin.x),
        linear_to_srgb_ch(lin.y),
        linear_to_srgb_ch(lin.z),
    );
}

fn ign_triangular(p: vec2<f32>) -> f32 {
    let n1 = fract(52.982918 * fract(0.06711056 * p.x + 0.00583715 * p.y));
    let n2 = fract(52.982918 * fract(0.06711056 * (p.x + 17.0) + 0.00583715 * (p.y + 31.0)));
    return n1 - n2;
}

fn eval_lobe(uv: vec2<f32>, center: vec2<f32>, radius: vec2<f32>, angle: f32, strength: f32) -> f32 {
    let d = uv - center;
    let ca = cos(angle);
    let sa = sin(angle);
    let rx = d.x * ca + d.y * sa;
    let ry = -d.x * sa + d.y * ca;
    let q = vec2<f32>(rx / radius.x, ry / radius.y);
    let d2 = dot(q, q);
    return strength * exp(-d2);
}

@fragment
fn ps_mesh_backdrop(input: VsOut) -> @location(0) vec4<f32> {
    let uv = input.uv;
    let seed_angle = params.u_base.w;
    let t = params.u_primary.w;
    let motion = params.u_secondary.w;

    let jx = cos(seed_angle) * 0.045;
    let jy = sin(seed_angle) * 0.040;

    let drift1_x = sin(t * 0.23 + seed_angle) * 0.055 * motion;
    let drift1_y = cos(t * 0.19 - seed_angle * 0.7) * 0.045 * motion;
    let drift2_x = cos(t * 0.17 + seed_angle * 1.3) * 0.060 * motion;
    let drift2_y = sin(t * 0.21 + 1.1) * 0.050 * motion;
    let drift3_x = sin(t * 0.29 - 0.6) * 0.050 * motion;
    let drift3_y = cos(t * 0.25 + seed_angle) * 0.040 * motion;
    let rot_drift = sin(t * 0.13) * 0.18 * motion;

    let base_col = params.u_base.xyz;
    let primary_col = params.u_primary.xyz;
    let secondary_col = params.u_secondary.xyz;
    let accent_col = params.u_accent.xyz;
    let bridge_col = mix(primary_col, accent_col, 0.5);

    let base_chroma = length(base_col.yz);
    let base_hue = atan2(base_col.z, base_col.y);
    let shadow_l = clamp(base_col.x * 0.72, 0.10, 0.16);
    let shadow_c = base_chroma * 0.75;
    let deep_shadow = vec3<f32>(shadow_l, shadow_c * cos(base_hue), shadow_c * sin(base_hue));

    var w_sum: f32 = 0.52;
    var lab_sum: vec3<f32> = base_col * 0.52;

    let w0 = eval_lobe(
        uv,
        vec2<f32>(0.24 + jx + drift1_x, 0.40 + jy + drift1_y),
        vec2<f32>(0.56, 0.64),
        -0.35 + rot_drift,
        1.35,
    );
    w_sum += w0;
    lab_sum += primary_col * w0;

    let w1 = eval_lobe(
        uv,
        vec2<f32>(0.78 - jx * 0.8 + drift2_x, 0.66 - jy + drift2_y),
        vec2<f32>(0.64, 0.58),
        0.42 - rot_drift * 0.8,
        1.15,
    );
    w_sum += w1;
    lab_sum += secondary_col * w1;

    let w2 = eval_lobe(
        uv,
        vec2<f32>(0.74 + jy + drift3_x, 0.18 - jx * 0.5 + drift3_y),
        vec2<f32>(0.52, 0.46),
        -0.55 + rot_drift * 0.6,
        0.88,
    );
    w_sum += w2;
    lab_sum += accent_col * w2;

    let w3 = eval_lobe(
        uv,
        vec2<f32>(0.44 - jy * 0.6 - drift3_x * 0.5, 0.22 + jx * 0.6 + drift1_y * 0.5),
        vec2<f32>(0.46, 0.42),
        0.25 - rot_drift * 0.5,
        0.45,
    );
    w_sum += w3;
    lab_sum += bridge_col * w3;

    let w4 = eval_lobe(
        uv,
        vec2<f32>(0.16, 0.94),
        vec2<f32>(0.62, 0.40),
        0.15,
        0.95,
    );
    w_sum += w4;
    lab_sum += deep_shadow * w4;

    var mixed = lab_sum / w_sum;

    let bottom_veil = smoothstep(0.66, 1.0, uv.y) * 0.19;
    let top_veil = (1.0 - smoothstep(0.0, 0.16, uv.y)) * 0.05;
    let right_calm = smoothstep(0.42, 0.96, uv.x) * 0.08;
    let vp = (uv - vec2<f32>(0.46, 0.45)) * 1.15;
    let vignette = min(dot(vp, vp) * 0.16, 0.18);
    let shade = clamp(1.0 - bottom_veil - top_veil - right_calm - vignette, 0.55, 1.0);

    mixed = vec3<f32>(
        mixed.x * shade,
        mixed.y * (0.85 + 0.15 * shade),
        mixed.z * (0.85 + 0.15 * shade),
    );

    let srgb = oklab_to_srgb(mixed);
    let px_coord = floor(input.position.xy);
    let dither = ign_triangular(px_coord) * (1.25 / 255.0);
    return vec4<f32>(clamp(srgb + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

fn separable_gaussian_blur(uv: vec2<f32>, step_dir: vec2<f32>, sigma: f32) -> vec4<f32> {
    let inv_two_sigma2 = 0.5 / max(sigma * sigma, 0.0001);
    var acc = textureSample(t_source, s_linear, uv);
    var weight_sum: f32 = 1.0;

    for (var i: i32 = 1; i <= 11; i = i + 1) {
        let fi = f32(i);
        let w = exp(-(fi * fi) * inv_two_sigma2);
        let off = step_dir * fi;
        acc += textureSample(t_source, s_linear, uv + off) * w;
        acc += textureSample(t_source, s_linear, uv - off) * w;
        weight_sum += 2.0 * w;
    }

    return vec4<f32>(acc.rgb / weight_sum, 1.0);
}

@fragment
fn ps_blur_h(input: VsOut) -> @location(0) vec4<f32> {
    return separable_gaussian_blur(input.uv, vec2<f32>(params.u_viewport.z, 0.0), params.u_blur.z);
}

@fragment
fn ps_blur_v(input: VsOut) -> @location(0) vec4<f32> {
    return separable_gaussian_blur(input.uv, vec2<f32>(0.0, params.u_viewport.w), params.u_blur.z);
}

@fragment
fn ps_ambient_wave(input: VsOut) -> @location(0) vec4<f32> {
    let uv = input.uv;
    let t = params.u_primary.w;
    let energy = clamp(params.u_accent.w, 0.0, 1.0);
    let amp = 0.035 + 0.085 * energy;

    let c_primary = oklab_to_srgb(params.u_primary.xyz);
    let c_accent = oklab_to_srgb(params.u_accent.xyz);

    let wave1 = 0.50 + amp * sin(uv.x * 7.5 + t * 1.9) * cos(uv.x * 2.3 - t * 0.7);
    let wave2 = 0.50 + amp * 0.75 * sin(uv.x * 11.0 - t * 2.4 + 1.3);

    let d1 = abs(uv.y - wave1);
    let d2 = abs(uv.y - wave2);

    let glow1 = exp(-d1 * 42.0) * 0.75 + exp(-d1 * 12.0) * 0.25;
    let glow2 = exp(-d2 * 48.0) * 0.65 + exp(-d2 * 14.0) * 0.20;

    let edge = smoothstep(0.0, 0.14, uv.x) * smoothstep(1.0, 0.86, uv.x);
    let rgb = (c_primary * glow1 + c_accent * glow2) * edge;
    let alpha = clamp((glow1 * 0.7 + glow2 * 0.55) * edge, 0.0, 1.0);
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), alpha);
}
