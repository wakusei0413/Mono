// Mono 3D Skeuomorphic Optical Crystal Cover — Single-Source WebGPU WGSL
//
// Sculpted pillow-domed optical crystal lens inspired by Windows Longhorn / Frutiger Aero:
// - Organic bowed squircle contour + continuous convex optical dome curvature
// - 3D luminance-driven relief parallax occlusion + sculpted bas-relief shading
// - Seamless local-edge-matched optical glass walls & rim lighting
// - Real-time raymarched floor reflection + soft contact shadow

struct CrystalParams {
    projection: vec4<f32>, // focal length, camera height, reserved
    // Rows of the 3x3 crystal-to-world rotation matrix.
    // rot_row0.w = shape_mode (0.0 = domed squircle crystal, 1.0 = domed crystal medallion)
    // rot_row1.w = content_mode (0.0 = cover texture, 1.0 = liked ruby heart, 2.0 = fallback crystal)
    // rot_row2.w = time_secs
    rot_row0: vec4<f32>,
    rot_row1: vec4<f32>,
    rot_row2: vec4<f32>,
    // xy = elastic drag offset in view space, zw = hover cursor (-1..1)
    offset_hover: vec4<f32>,
    // xyz = accent/tint sRGB, w = is_dark_theme (1.0 dark, 0.0 light)
    tint_theme: vec4<f32>,
    // xy = (width, height), z = hover_amount (0..1), w = cover_fade (0..1)
    viewport: vec4<f32>,
    // Real-time music telemetry: x = bass, y = mid, z = high, w = beat_pulse (0..1)
    audio_fx: vec4<f32>,
    // Sculptural motion: x = levitation bounce_y, y = floor caustic ripple phase (0..1),
    // z = ripple intensity (0..1), w = music_active (0..1)
    audio_motion: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: CrystalParams;
@group(0) @binding(1) var t_cover: texture_2d<f32>;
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

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return pow(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
}

fn rot_matrix() -> mat3x3<f32> {
    let r0 = params.rot_row0.xyz;
    let r1 = params.rot_row1.xyz;
    let r2 = params.rot_row2.xyz;
    return mat3x3<f32>(
        vec3<f32>(r0.x, r1.x, r2.x),
        vec3<f32>(r0.y, r1.y, r2.y),
        vec3<f32>(r0.z, r1.z, r2.z),
    );
}

fn world_to_local(v: vec3<f32>, m: mat3x3<f32>) -> vec3<f32> {
    return v * m;
}

fn local_to_world(v: vec3<f32>, m: mat3x3<f32>) -> vec3<f32> {
    return m * v;
}

// Iconic Windows Longhorn architectural glass-block contour:
// crisp subtle rounded corners with a gentle convex top/bottom arch and clean upright sides.
fn sd_squircle(p: vec2<f32>, radius: f32) -> f32 {
    let bowed = vec2<f32>(p.x, p.y * (1.0 - 0.035 * p.x * p.x));
    let corner = radius * 0.12;
    let q = abs(bowed) - vec2<f32>(radius - corner);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - corner;
}

// Sculpted 3D Windows Longhorn optical crystal block / medallion SDF:
// - Thickest along the center spine, tapering smoothly toward the left & right edges
// - Crisp, luminous optical glass bevel (`0.036`) framing clean translucent glass side walls
// - Works cleanly for both square Longhorn glass blocks and round crystal medallions
fn sd_crystal(p_in: vec3<f32>) -> f32 {
    let shape_mode = params.rot_row0.w;
    let bass = params.audio_fx.x;
    let beat = params.audio_fx.w;
    // Smooth, clearly legible harmonic breathing (~3-4.5% organic inhale).
    let breathe = 1.0 + bass * 0.028 + beat * 0.018;
    let p = p_in / breathe;

    let bevel = 0.036;
    var d_xy: f32;
    var z_half: f32;
    if (shape_mode > 0.5) {
        d_xy = length(p.xy) - 0.629;
        let r_n = clamp(dot(p.xy, p.xy) / (0.629 * 0.629), 0.0, 1.0);
        z_half = 0.072 + (0.085 + beat * 0.004) * (1.0 - r_n);
    } else {
        d_xy = sd_squircle(p.xy, 0.649);
        let x_n = clamp(abs(p.x) / 0.649, 0.0, 1.0);
        let arch_x = 1.0 - x_n * x_n;
        z_half = 0.072 + (0.085 + beat * 0.004) * arch_x;
    }

    let d_z = abs(p.z) - z_half;
    let d2 = vec2<f32>(d_xy, d_z);
    return (min(max(d2.x, d2.y), 0.0) + length(max(d2, vec2<f32>(0.0))) - bevel) * breathe;
}

fn calc_normal(p: vec3<f32>) -> vec3<f32> {
    let e = 0.0014;
    let k1 = vec3<f32>(1.0, -1.0, -1.0);
    let k2 = vec3<f32>(-1.0, -1.0, 1.0);
    let k3 = vec3<f32>(-1.0, 1.0, -1.0);
    let k4 = vec3<f32>(1.0, 1.0, 1.0);
    return normalize(
        k1 * sd_crystal(p + k1 * e) +
        k2 * sd_crystal(p + k2 * e) +
        k3 * sd_crystal(p + k3 * e) +
        k4 * sd_crystal(p + k4 * e)
    );
}

// 2D signed distance for a sculpted heart suspended inside the Liked Songs crystal.
fn sd_heart_2d(p_in: vec2<f32>) -> f32 {
    var p = vec2<f32>(abs(p_in.x), p_in.y + 0.48);
    if (p.y + p.x > 1.0) {
        return sqrt(dot(p - vec2<f32>(0.25, 0.75), p - vec2<f32>(0.25, 0.75))) - 0.35355339;
    }
    let d1 = dot(p - vec2<f32>(0.0, 1.0), p - vec2<f32>(0.0, 1.0));
    let m = 0.5 * max(p.x + p.y, 0.0);
    let d2 = dot(p - vec2<f32>(m, m), p - vec2<f32>(m, m));
    return sqrt(min(d1, d2)) * sign(p.x - p.y);
}

// Sample cover artwork with lightweight 2-tap softening for iGPU bandwidth efficiency.
fn sample_cover_tex(uv: vec2<f32>, softness: f32) -> vec3<f32> {
    let c_uv = clamp(uv, vec2<f32>(0.002), vec2<f32>(0.998));
    if (softness <= 0.001) {
        return srgb_to_linear(textureSampleLevel(t_cover, s_linear, c_uv, 0.0).rgb);
    }
    let o = softness * 0.85;
    let c0 = srgb_to_linear(textureSampleLevel(t_cover, s_linear, clamp(c_uv + vec2<f32>(o, o), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb);
    let c1 = srgb_to_linear(textureSampleLevel(t_cover, s_linear, clamp(c_uv - vec2<f32>(o, o), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb);
    return (c0 + c1) * 0.5;
}

// Sample the cover's actual local color at crystal-local XY coordinates (seamless edge clamp, no sticker cutout!).
fn sample_cover_local(local_xy: vec2<f32>, softness: f32) -> vec3<f32> {
    let content_mode = params.rot_row1.w;
    let art_radius = 0.635;
    let uv = vec2<f32>(local_xy.x / art_radius * 0.5 + 0.5, 0.5 - local_xy.y / art_radius * 0.5);

    if (content_mode > 1.5) {
        return vec3<f32>(0.72, 0.78, 0.82);
    }

    if (content_mode > 0.5) {
        let accent = srgb_to_linear(params.tint_theme.xyz);
        let bg_top = mix(vec3<f32>(0.48, 0.06, 0.18), accent * 0.92, 0.55);
        let bg_bot = mix(vec3<f32>(0.14, 0.02, 0.08), accent * 0.32, 0.5);
        var col = mix(bg_top, bg_bot, clamp(uv.y * 0.85 + uv.x * 0.2, 0.0, 1.0));
        let r2 = dot(local_xy, local_xy);
        col += vec3<f32>(0.78, 0.20, 0.34) * exp(-r2 * 4.5) * 0.65;
        let hd = sd_heart_2d(local_xy * 1.48);
        let heart_fill = 1.0 - smoothstep(-0.025, 0.015, hd);
        let heart_bevel = clamp(-hd * 4.2, 0.0, 1.0);
        let heart_glow = exp(-max(hd, 0.0) * 8.0) * 0.55;
        let heart_col = mix(vec3<f32>(1.0, 0.68, 0.78), vec3<f32>(1.0, 0.97, 0.99), pow(heart_bevel, 0.5));
        return mix(col, heart_col, heart_fill * 0.96) + vec3<f32>(1.0, 0.36, 0.52) * heart_glow;
    }

    let lin = sample_cover_tex(uv, softness);
    return lin;
}

// Perceptual relief height (0..1) derived from cover luminance.
fn sample_relief_height(local_xy: vec2<f32>) -> f32 {
    let content_mode = params.rot_row1.w;
    if (content_mode > 0.5 && content_mode < 1.5) {
        let hd = sd_heart_2d(local_xy * 1.48);
        let heart_h = clamp(-hd * 3.2, 0.0, 1.0);
        return pow(heart_h, 0.55) * 0.95;
    }
    let c = sample_cover_local(local_xy, 0.0);
    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let h = pow(clamp(luma * 1.18, 0.0, 1.0), 0.58);
    let edge_taper = 1.0 - smoothstep(0.48, 0.64, max(abs(local_xy.x), abs(local_xy.y)));
    return h * edge_taper;
}

// Sample the cover's exact local edge color at `local_xy`.
fn sample_local_edge_color(local_xy: vec2<f32>) -> vec3<f32> {
    let clamped = clamp(local_xy, vec2<f32>(-0.60), vec2<f32>(0.60));
    return sample_cover_local(clamped, 0.065);
}

// High-contrast studio + Longhorn optical environment map for crisp glass reflections.
fn sample_env(dir: vec3<f32>, hover_xy: vec2<f32>, hover_amt: f32, edge_col: vec3<f32>) -> vec3<f32> {
    let d = normalize(dir);
    let is_dark = params.tint_theme.w;
    let light_boost = mix(1.16, 1.0, is_dark);

    let sky = mix(vec3<f32>(0.002, 0.003, 0.005), edge_col * 0.07 + vec3<f32>(0.008), clamp(d.y * 0.5 + 0.5, 0.0, 1.0));

    let t_orb = params.rot_row2.w * 0.28;
    let music_active = params.audio_motion.w;
    let mid_e = params.audio_fx.y;
    let beat_e = params.audio_fx.w;
    let light_orbit_x = sin(t_orb) * 0.08 * music_active;
    let light_orbit_y = cos(t_orb * 0.7) * 0.035 * music_active;

    let key_dir = normalize(vec3<f32>(-0.46 + hover_xy.x * 0.34 * hover_amt + light_orbit_x, 0.66 - hover_xy.y * 0.20 * hover_amt + light_orbit_y, 0.62));
    let key_dot = max(dot(d, key_dir), 0.0);
    let key_boost = 1.0 + mid_e * 0.16 + beat_e * 0.22;
    let key_soft = pow(key_dot, 24.0) * 0.38 * key_boost;
    let key_sharp = pow(key_dot, 128.0) * 2.85 * key_boost;

    // Longhorn signature diagonal studio softbox ribbon sweeping across curved glass bevels.
    let arc_dot = dot(d, normalize(vec3<f32>(-0.24 + light_orbit_x * 0.5, 0.80, 0.55)));
    let aero_arc = smoothstep(0.84, 0.93, arc_dot) * smoothstep(0.996, 0.942, arc_dot) * 0.95;
    // Secondary crisp glass strip reflection on the opposite shoulder.
    let strip_dot = max(dot(d, normalize(vec3<f32>(0.62, 0.42, 0.66))), 0.0);
    let glass_strip = pow(strip_dot, 42.0) * 0.65;

    let edge_luma = max(edge_col.r, max(edge_col.g, edge_col.b));
    let rim_col = mix(vec3<f32>(0.72, 0.78, 0.86), edge_col / max(edge_luma, 0.12), clamp(edge_luma * 2.3, 0.20, 0.90));
    let rim_r = pow(max(dot(d, normalize(vec3<f32>(0.88, 0.14, 0.46))), 0.0), 16.0) * rim_col * 1.15;
    let rim_l = pow(max(dot(d, normalize(vec3<f32>(-0.88, 0.04, 0.47))), 0.0), 18.0) * rim_col * 1.02;

    return (sky + vec3<f32>(0.97, 0.99, 1.0) * (key_soft + key_sharp + aero_arc + glass_strip) + rim_r + rim_l) * light_boost;
}

// Fold coordinates at the crystal glass wall (`±limit`) to simulate Total Internal Reflection (TIR):
// rays refracting past the artwork boundary bounce back inside the crystal wall like real thick glass.
fn tir_fold_xy(xy: vec2<f32>, limit: f32) -> vec2<f32> {
    let a = abs(xy);
    let over = max(a - vec2<f32>(limit), vec2<f32>(0.0));
    let folded = max(a - over * 2.0, vec2<f32>(0.0));
    return sign(xy) * folded;
}

// Trace physical Snell refraction, 3D relief parallax, TIR internal glass wall mirroring,
// and Cauchy RGB chromatic dispersion — zero extra SDF raymarch steps for iGPU speed.
fn trace_crystal_interior(p_local: vec3<f32>, rd_local: vec3<f32>, ior: f32, n_local: vec3<f32>, is_reflection: bool) -> vec3<f32> {
    let t_dir = refract(rd_local, n_local, 1.0 / ior);
    let has_refract = length(t_dir) > 0.001;
    let ray_d = select(reflect(rd_local, n_local), normalize(t_dir), has_refract);

    // Optical path length through the crystal block (longer through oblique bevels & side walls).
    let inv_z = 1.0 / max(abs(ray_d.z), 0.20);
    let thickness = clamp(0.30 * inv_z, 0.24, 1.55);
    let shoulder = 1.0 - smoothstep(0.52, 0.96, abs(n_local.z));

    // Refracted intersection with the suspended artwork plane (`z = 0`), amplified slightly
    // through the optical dome & bevel so thick glass bending is unmistakably visible.
    let z_dist = abs(p_local.z) + 0.06;
    let plane_t = clamp(z_dist * inv_z, 0.04, 0.72);
    let refracted_xy = p_local.xy + ray_d.xy * plane_t;
    let tir_xy = tir_fold_xy(refracted_xy, 0.625);

    let local_edge = sample_local_edge_color(tir_xy);
    let edge_luma = max(local_edge.r, max(local_edge.g, local_edge.b));
    let local_glass_tint = mix(vec3<f32>(0.84, 0.90, 0.96), local_edge / max(edge_luma, 0.12), clamp(edge_luma * 2.1, 0.0, 0.76));
    // Beer-Lambert glass absorption: crystal stays clear straight-on, richer & deeper through thick side walls.
    let absorb = exp(-max(thickness - 0.36, 0.0) * (vec3<f32>(1.0) - local_glass_tint) * 2.1);

    // Floor reflection uses fast direct refracted lookup (skips POM to keep iGPU load low).
    if (is_reflection) {
        let refl_col = sample_cover_local(tir_xy, 0.015);
        return refl_col * absorb;
    }

    let view_sign = select(-1.0, 1.0, ray_d.z < 0.0);
    let relief_amp = 0.075;
    let z_top = relief_amp * view_sign;
    let z_bot = -relief_amp * view_sign;

    var relief_col = sample_cover_local(tir_xy, 0.012);
    var hit_xy = refracted_xy;
    var has_relief = false;

    if (abs(ray_d.z) > 0.14) {
        let t_top = (z_top - p_local.z) / ray_d.z;
        let t_bot = (z_bot - p_local.z) / ray_d.z;
        let t_start = max(t_top, 0.0);
        let t_end = min(t_bot, thickness);

        if (t_end > t_start) {
            let steps = 3;
            var prev_t = t_start;
            var prev_diff = 1.0;
            var hit_t = (t_start + t_end) * 0.5;
            var found = false;

            for (var s: i32 = 0; s <= steps; s = s + 1) {
                let frac = f32(s) / f32(steps);
                let cur_t = mix(t_start, t_end, frac);
                let cur_p = p_local + ray_d * cur_t;
                let h = sample_relief_height(tir_fold_xy(cur_p.xy, 0.625));
                let surf_z = mix(-relief_amp, relief_amp, h) * view_sign;
                let diff = (cur_p.z - surf_z) * view_sign;
                if (diff <= 0.0) {
                    let w = prev_diff / max(prev_diff - diff, 0.0001);
                    hit_t = mix(prev_t, cur_t, clamp(w, 0.0, 1.0));
                    found = true;
                    break;
                }
                prev_t = cur_t;
                prev_diff = diff;
            }
            if (!found) {
                hit_t = t_end;
            }

            let p_hit = p_local + ray_d * hit_t;
            hit_xy = p_hit.xy;
            let folded_hit = tir_fold_xy(hit_xy, 0.625);
            let radial = max(abs(hit_xy.x), abs(hit_xy.y));
            let edge_soft = smoothstep(0.60, 0.78, radial) * 0.032;
            relief_col = sample_cover_local(folded_hit, edge_soft);

            // Forward-difference relief gradient (3 taps).
            let eps = 0.020;
            let hc = sample_relief_height(folded_hit);
            let hx = sample_relief_height(tir_fold_xy(folded_hit + vec2<f32>(eps, 0.0), 0.625)) - hc;
            let hy = sample_relief_height(tir_fold_xy(folded_hit + vec2<f32>(0.0, eps), 0.625)) - hc;
            let n_relief = normalize(vec3<f32>(-hx * 3.6, -hy * 3.6, view_sign));
            let light_local = normalize(vec3<f32>(-0.42, 0.55, 0.72 * view_sign));
            let ndotl = max(dot(n_relief, light_local), 0.0);
            let relief_shade = 0.89 + 0.22 * ndotl;
            let relief_spec = pow(max(dot(reflect(-light_local, n_relief), -ray_d), 0.0), 20.0) * 0.13;
            relief_col = relief_col * relief_shade + relief_col * relief_spec;
            has_relief = true;
        }
    }

    // Physical Cauchy RGB dispersion along the actual refracted ray displacement (`hit_xy - p_local.xy`).
    let refr_delta = hit_xy - p_local.xy;
    let disp_strength = clamp(shoulder * 0.85 + length(refr_delta) * 2.2, 0.0, 1.0);
    if (disp_strength > 0.08) {
        let xy_r = tir_fold_xy(p_local.xy + refr_delta * 0.84, 0.625);
        let xy_b = tir_fold_xy(p_local.xy + refr_delta * 1.18, 0.625);
        let c_r = sample_cover_local(xy_r, 0.0).r;
        let c_b = sample_cover_local(xy_b, 0.0).b;
        let disp_col = vec3<f32>(c_r, relief_col.g, c_b);
        relief_col = mix(relief_col, disp_col, clamp(disp_strength * 0.68, 0.0, 0.78));
    }

    // Intersect the refracted ray with the thin cylindrical edge of a buried CD.
    // Gate by the incident view as well as the wall normal: bevels also face
    // sideways when the artwork is viewed head-on.
    let side_view = 1.0 - smoothstep(0.16, 0.91, abs(rd_local.z));
    if (params.rot_row1.w < 0.5 && side_view > 0.0 && shoulder > 0.0) {
        let radius = 0.575;
        let a = max(dot(ray_d.xy, ray_d.xy), 0.00001);
        let b = dot(p_local.xy, ray_d.xy);
        let c = dot(p_local.xy, p_local.xy) - radius * radius;
        let delta = b * b - a * c;
        if (delta > 0.0) {
            let t = (-b - sqrt(delta)) / a;
            if (t > 0.0 && t < thickness) {
                let hit = p_local + t * ray_d;
                let normal = hit.xy / radius;
                let facing = clamp(-dot(normal, ray_d.xy), 0.0, 1.0);
                let aa = clamp(1.5 / max(params.viewport.y, 1.0), 0.0015, 0.012);
                let rim = 1.0 - smoothstep(0.006 - aa, 0.006 + aa, abs(hit.z));
                let foil = 1.0 - smoothstep(0.0, 0.003 + aa, abs(hit.z - 0.003));
                let phase = dot(normal, vec2<f32>(0.8, 0.6)) * 9.0 + ray_d.z * 6.0;
                let silver = vec3<f32>(0.72, 0.79, 0.86)
                    + 0.12 * cos(vec3<f32>(phase) + vec3<f32>(0.0, 2.1, 4.2));
                let visibility = side_view * shoulder * smoothstep(0.0, 0.38, facing)
                    * clamp(params.viewport.w, 0.0, 1.0);
                relief_col = mix(relief_col, silver * (0.56 + 0.68 * foil), rim * visibility * 0.72);
            }
        }
    }

    // On steep side walls (TIR zone), blend folded internal reflection with deep luminous glass piping.
    let tir_zone = smoothstep(0.62, 0.86, max(abs(hit_xy.x), abs(hit_xy.y)));
    let wall_pipe = mix(relief_col, local_edge * 0.78 + relief_col * 0.36, select(0.55, tir_zone * 0.45, has_relief));

    // Crisp internal caustic transmission concentrated along the beveled glass shoulders & side walls.
    let caustic_pulse = 1.0 + params.audio_fx.x * 0.24 + params.audio_fx.w * 0.26;
    let edge_caustic = shoulder * smoothstep(0.32, 1.10, thickness) * (local_edge * 0.58 + local_glass_tint * 0.14) * caustic_pulse;

    // Subtle internal back-wall specular reflection caught inside the crystal block.
    let back_light = normalize(vec3<f32>(-0.38, 0.52, -0.76));
    let back_glint = pow(max(dot(ray_d, back_light), 0.0), 18.0) * shoulder * 0.35 * local_glass_tint;

    return wall_pipe * absorb + edge_caustic + back_glint;
}

fn march_crystal_aa(ro_local: vec3<f32>, rd_local: vec3<f32>, max_steps: i32, px_factor: f32) -> vec3<f32> {
    let b_dot = dot(ro_local, rd_local);
    let c_dot = dot(ro_local, ro_local) - 1.22 * 1.22;
    let disc = b_dot * b_dot - c_dot;
    if (disc <= 0.0) {
        return vec3<f32>(0.0, -1.0, 0.0);
    }
    let sqrt_d = sqrt(disc);
    var t = max(0.0, -b_dot - sqrt_d);
    let t_max = -b_dot + sqrt_d;
    var grazed = 0.0;
    for (var i: i32 = 0; i < max_steps; i = i + 1) {
        let p = ro_local + rd_local * t;
        let d = sd_crystal(p);
        if (d < 0.0008) {
            return vec3<f32>(1.0, t, grazed);
        }
        // Flag any ray passing within ~2.2 pixels of the silhouette for adaptive 4x RGSS.
        if (d < max(t * px_factor * 2.2, 0.003)) {
            grazed = 1.0;
        }
        t += d * 0.76;
        if (t > t_max) {
            break;
        }
    }
    return vec3<f32>(0.0, -1.0, grazed);
}

fn march_crystal(ro_local: vec3<f32>, rd_local: vec3<f32>, max_steps: i32) -> vec2<f32> {
    let b_dot = dot(ro_local, rd_local);
    let c_dot = dot(ro_local, ro_local) - 1.22 * 1.22;
    let disc = b_dot * b_dot - c_dot;
    if (disc <= 0.0) {
        return vec2<f32>(0.0, -1.0);
    }
    let sqrt_d = sqrt(disc);
    var t = max(0.0, -b_dot - sqrt_d);
    let t_max = -b_dot + sqrt_d;
    for (var i: i32 = 0; i < max_steps; i = i + 1) {
        let p = ro_local + rd_local * t;
        let d = sd_crystal(p);
        if (d < 0.0012) {
            return vec2<f32>(1.0, t);
        }
        t += d * 0.80;
        if (t > t_max) {
            break;
        }
    }
    return vec2<f32>(0.0, -1.0);
}

fn shade_crystal_hit(
    p_local: vec3<f32>,
    rd_local: vec3<f32>,
    rd_world: vec3<f32>,
    m: mat3x3<f32>,
    hover_xy: vec2<f32>,
    hover_amt: f32,
    is_reflection: bool,
) -> vec3<f32> {
    let n_local = calc_normal(p_local);
    let n_world = normalize(local_to_world(n_local, m));
    let v_world = -rd_world;

    let ndotv = max(dot(n_world, v_world), 0.0);
    let fresnel = 0.025 + 0.975 * pow(1.0 - ndotv, 4.8);
    let shoulder = 1.0 - smoothstep(0.55, 0.985, abs(n_local.z));

    // Physical Snell refraction + TIR internal wall mirroring + Cauchy RGB dispersion (computed inside trace_crystal_interior).
    let high_e = params.audio_fx.z;
    let beat_e = params.audio_fx.w;
    let interior_col = trace_crystal_interior(p_local, rd_local, 1.54, n_local, is_reflection);

    let local_edge = sample_local_edge_color(p_local.xy);
    let refl_world = reflect(rd_world, n_world);
    let env_col = sample_env(refl_world, hover_xy, hover_amt, local_edge);

    let dome_gloss_dir = normalize(vec3<f32>(-0.30 + hover_xy.x * 0.16 * hover_amt, 0.58, 0.75));
    let dome_h = max(dot(n_world, dome_gloss_dir), 0.0);
    let curved_crescent = smoothstep(0.925, 0.985, dome_h) * 0.15;

    let glint_dir = normalize(vec3<f32>(-0.42 + hover_xy.x * 0.22 * hover_amt, 0.62, 0.66));
    let wet_glint = pow(max(dot(n_world, glint_dir), 0.0), 68.0) * 0.92;

    let rim_sheen = pow(1.0 - ndotv, 4.2) * (0.20 + 0.85 * shoulder);
    let edge_luma = max(local_edge.r, max(local_edge.g, local_edge.b));
    let rim_tint = mix(vec3<f32>(0.90, 0.94, 0.98), local_edge / max(edge_luma, 0.12), clamp(edge_luma * 2.0, 0.0, 0.62));

    let refl_weight = clamp(fresnel * 0.90, 0.0, 0.90);
    var col = interior_col * (1.0 - refl_weight * 0.52) + env_col * (refl_weight + shoulder * 0.10);
    col += vec3<f32>(0.95, 0.98, 1.0) * (curved_crescent + wet_glint) + rim_tint * (rim_sheen * 0.55);

    if (!is_reflection) {
        let prism_phase = dot(n_world, vec3<f32>(0.55, 0.72, 0.42)) * 4.6 + params.rot_row2.w * 0.35 * params.audio_motion.w;
        let prism_rgb = 0.5 + 0.5 * cos(prism_phase + vec3<f32>(0.0, 2.1, 4.2));
        let prism_gain = 0.24 + high_e * 0.12 + beat_e * 0.12;
        col += prism_rgb * shoulder * pow(1.0 - ndotv, 3.8) * prism_gain;
    }

    col = col / (vec3<f32>(1.0) + col * 0.14);
    return col;
}

struct RaySample {
    rgba: vec4<f32>,
    is_edge: bool,
};

fn shade_ray_ex(uv_ndc: vec2<f32>, detect_edge: bool) -> RaySample {
    let m = rot_matrix();
    let drag_off = params.offset_hover.xy;
    let hover_xy = params.offset_hover.zw;
    let hover_amt = params.viewport.z;
    let is_dark = params.tint_theme.w;
    let bounce_y = params.audio_motion.x;

    let cam_pos = vec3<f32>(-drag_off.x, params.projection.y - drag_off.y, 2.26);
    let crystal_origin = vec3<f32>(0.0, bounce_y, 0.0);
    let fov = params.projection.x;
    let px_factor = 2.0 / (fov * max(params.viewport.y, 1.0));
    let rd_world = normalize(vec3<f32>(uv_ndc.x, uv_ndc.y, -fov));

    let ro_local = world_to_local(cam_pos - crystal_origin, m);
    let rd_local = normalize(world_to_local(rd_world, m));

    let primary = march_crystal_aa(ro_local, rd_local, 28, px_factor);
    if (primary.x > 0.5) {
        let p_local = ro_local + rd_local * primary.y;
        let col = shade_crystal_hit(p_local, rd_local, rd_world, m, hover_xy, hover_amt, false);
        var edge = false;
        if (detect_edge) {
            let n_world = normalize(local_to_world(calc_normal(p_local), m));
            let ndotv = abs(dot(n_world, -rd_world));
            edge = (ndotv < 0.36) || (primary.z > 0.5);
        }
        // Composite the artwork inside a persistent translucent shell.
        let ink = select(clamp(params.viewport.w, 0.0, 1.0), 0.0, params.rot_row1.w > 1.5);
        if (ink < 1.0 && (params.rot_row1.w < 0.5 || params.rot_row1.w > 1.5)) {
            let normal = calc_normal(p_local);
            let grazing = 1.0 - clamp(dot(normal, -rd_local), 0.0, 1.0);
            let bevel = 1.0 - smoothstep(0.53, 0.99, abs(normal.z));
            let light = pow(max(dot(normal, normalize(vec3<f32>(-0.32, 0.52, 0.79))), 0.0), 24.0);
            let glass_a = 0.095 + 0.19 * bevel + 0.39 * grazing * grazing + 0.23 * light;
            let glass = mix(vec3<f32>(0.76, 0.84, 0.90), vec3<f32>(1.0),
                            clamp(light + grazing + normal.y * 0.36, 0.0, 1.0));
            let alpha = mix(glass_a, 1.0, ink);
            let rgb = mix(glass * glass_a, linear_to_srgb(col), ink) / alpha;
            return RaySample(vec4<f32>(rgb, alpha), edge);
        }
        return RaySample(vec4<f32>(linear_to_srgb(col), 1.0), edge);
    }

    // Zero-cost analytical atmospheric light scatter around the crystal (fades cleanly to 0 before stage border).
    let stage_edge = max(abs(uv_ndc.x), abs(uv_ndc.y));
    let stage_fade = smoothstep(0.95, 0.46, stage_edge);
    let accent_lin = srgb_to_linear(params.tint_theme.xyz);
    let scatter_srgb = linear_to_srgb(mix(accent_lin * 1.15, vec3<f32>(0.92, 0.96, 1.0), 0.16));
    let audio_glow = 1.0 + params.audio_fx.x * 0.35 + params.audio_fx.w * 0.28;

    var bg = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    if (stage_fade > 0.001) {
        let p_aura = uv_ndc - vec2<f32>(drag_off.x * 0.95, bounce_y * 0.95);
        var d_aura: f32;
        if (params.rot_row0.w > 0.5) {
            d_aura = length(p_aura) - 0.58;
        } else {
            d_aura = sd_squircle(p_aura, 0.60);
        }
        let halo_a = exp(-max(d_aura, 0.0) * 6.0) * stage_fade * mix(0.10, 0.22, is_dark) * audio_glow;
        if (halo_a > 0.002) {
            bg = vec4<f32>(scatter_srgb, clamp(halo_a, 0.0, 0.30));
        }
    }

    let floor_y = -0.78;
    if (rd_world.y < -0.015) {
        let t_floor = (floor_y - cam_pos.y) / rd_world.y;
        if (t_floor > 0.0 && t_floor < 14.0) {
            let p_floor = cam_pos + rd_world * t_floor;
            let fx = p_floor.x + drag_off.x;
            let fz = p_floor.z;

            // Shadow softens gently as the crystal breathes upward.
            let lift_soft = 1.0 + max(bounce_y, 0.0) * 3.0;
            let shadow_d = length(vec2<f32>(fx * 1.15, fz * 1.45)) / lift_soft;
            let shadow_alpha = exp(-shadow_d * shadow_d * 3.4) * mix(0.22, 0.38, is_dark) / (1.0 + max(bounce_y, 0.0) * 1.5);

            // Soft transmitted optical caustic light pool cast onto the satin floor beneath the crystal.
            let caustic_d = length(vec2<f32>(fx * 0.90, (fz - 0.14) * 1.20));
            let caustic_alpha = exp(-caustic_d * caustic_d * 2.5) * stage_fade * mix(0.09, 0.20, is_dark) * audio_glow;

            let refl_ro_world = vec3<f32>(p_floor.x, floor_y + 0.002, p_floor.z);
            let refl_rd_world = normalize(vec3<f32>(rd_world.x, -rd_world.y, rd_world.z));
            let refl_ro_local = world_to_local(refl_ro_world - crystal_origin, m);
            let refl_rd_local = normalize(world_to_local(refl_rd_world, m));

            let refl_hit = march_crystal(refl_ro_local, refl_rd_local, 12);
            var refl_rgb = vec3<f32>(0.0);
            var refl_alpha = 0.0;
            if (refl_hit.x > 0.5) {
                let p_refl = refl_ro_local + refl_rd_local * refl_hit.y;
                let r_lin = shade_crystal_hit(p_refl, refl_rd_local, refl_rd_world, m, hover_xy, hover_amt, true);
                refl_rgb = linear_to_srgb(r_lin);
                let dist_fade = exp(-refl_hit.y * 1.95) * smoothstep(-0.99, -0.74, uv_ndc.y);
                refl_alpha = clamp(dist_fade * mix(0.34, 0.44, is_dark), 0.0, 0.46);
            }

            let shadow_col = vec3<f32>(0.01, 0.02, 0.04);
            let floor_a = clamp(shadow_alpha + refl_alpha + caustic_alpha, 0.0, 0.72);
            if (floor_a > 0.002) {
                let sr_a = shadow_alpha + refl_alpha;
                let mix_t = refl_alpha / max(sr_a, 0.001);
                var floor_rgb = mix(shadow_col, refl_rgb, clamp(mix_t, 0.0, 1.0));
                let c_t = caustic_alpha / max(floor_a, 0.001);
                floor_rgb = clamp(mix(floor_rgb, scatter_srgb, c_t) + scatter_srgb * caustic_alpha * 0.45, vec3<f32>(0.0), vec3<f32>(1.0));
                // Composite floor over ambient atmospheric halo cleanly.
                let out_a = floor_a + bg.a * (1.0 - floor_a);
                let out_rgb = (floor_rgb * floor_a + bg.rgb * bg.a * (1.0 - floor_a)) / max(out_a, 0.001);
                bg = vec4<f32>(clamp(out_rgb, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(out_a, 0.0, 0.75));
            }
        }
    }

    return RaySample(bg, detect_edge && (primary.z > 0.5));
}

@fragment
fn ps_crystal_cover(input: VsOut) -> @location(0) vec4<f32> {
    let inv_res = vec2<f32>(1.0 / max(params.viewport.x, 1.0), 1.0 / max(params.viewport.y, 1.0));
    let base_ndc = vec2<f32>(input.uv.x * 2.0 - 1.0, 1.0 - input.uv.y * 2.0);
    let step_ndc = inv_res * 2.0;

    // Adaptive Edge-Only 4x Rotated-Grid SSAA:
    // ~95% of pixels (crystal interior & empty background) execute 1 ray;
    // only silhouette/rim pixels take 3 extra sub-pixel samples for razor-smooth edges.
    let s0 = shade_ray_ex(base_ndc + vec2<f32>(-0.375, -0.125) * step_ndc, true);
    if (!s0.is_edge) {
        return s0.rgba;
    }

    let s1 = shade_ray_ex(base_ndc + vec2<f32>( 0.125, -0.375) * step_ndc, false).rgba;
    let s2 = shade_ray_ex(base_ndc + vec2<f32>( 0.375,  0.125) * step_ndc, false).rgba;
    let s3 = shade_ray_ex(base_ndc + vec2<f32>(-0.125,  0.375) * step_ndc, false).rgba;

    let premul = s0.rgba.rgb * s0.rgba.a + s1.rgb * s1.a + s2.rgb * s2.a + s3.rgb * s3.a;
    let a = (s0.rgba.a + s1.a + s2.a + s3.a) * 0.25;
    if (a <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(clamp(premul / (a * 4.0), vec3<f32>(0.0), vec3<f32>(1.0)), clamp(a, 0.0, 1.0));
}
