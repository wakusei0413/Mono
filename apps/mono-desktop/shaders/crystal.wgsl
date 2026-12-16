// Mono 3D Skeuomorphic Optical Crystal Cover — Single-Source WebGPU WGSL
//
// Sculpted pillow-domed optical crystal lens inspired by Windows Longhorn / Frutiger Aero:
// - Organic bowed squircle contour + continuous convex optical dome curvature
// - 3D luminance-driven relief parallax occlusion + sculpted bas-relief shading
// - Seamless local-edge-matched optical glass walls & rim lighting
// - Real-time raymarched floor reflection + soft contact shadow

struct CrystalParams {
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

// Gradient-normalized 2D squircle SDF (sleek gently bowed Longhorn sides & continuous corners).
fn sd_squircle(p: vec2<f32>, radius: f32) -> f32 {
    let a = max(abs(p) / radius, vec2<f32>(1e-5));
    let n = 5.4;
    let k0 = pow(pow(a.x, n) + pow(a.y, n), 1.0 / n);
    let k1 = pow(pow(a.x, n - 1.0) + pow(a.y, n - 1.0), 1.0 / (n - 1.0));
    return (k0 - 1.0) * radius * (k0 / max(k1, 1e-4));
}

// Sculpted 3D pillow-domed crystal SDF:
// - Continuously curved convex lens front & back faces (thicker at center, tapering gracefully)
// - Organic bowed squircle silhouette (or curved crystal disc for round artist avatars)
// - Lush rounded optical glass bevels with zero flat-to-edge creases
fn sd_crystal(p: vec3<f32>) -> f32 {
    let shape_mode = params.rot_row0.w;
    let r2 = dot(p.xy, p.xy);

    let dome = 0.132 * exp(-r2 * 1.45);
    let z_half = 0.082 + dome;
    let bevel = 0.080;

    var d_xy: f32;
    if (shape_mode > 0.5) {
        d_xy = length(p.xy) - 0.585;
    } else {
        d_xy = sd_squircle(p.xy, 0.605);
    }

    let d_z = abs(p.z) - z_half;
    let d2 = vec2<f32>(d_xy, d_z);
    return min(max(d2.x, d2.y), 0.0) + length(max(d2, vec2<f32>(0.0))) - bevel;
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

// Sample cover artwork with optional soft 5-tap blur for deep volumetric ambient light scattering.
fn sample_cover_tex(uv: vec2<f32>, softness: f32) -> vec3<f32> {
    let c_uv = clamp(uv, vec2<f32>(0.002), vec2<f32>(0.998));
    if (softness <= 0.001) {
        return srgb_to_linear(textureSampleLevel(t_cover, s_linear, c_uv, 0.0).rgb);
    }
    let o = softness;
    var acc = srgb_to_linear(textureSampleLevel(t_cover, s_linear, c_uv, 0.0).rgb) * 0.36;
    acc += srgb_to_linear(textureSampleLevel(t_cover, s_linear, clamp(c_uv + vec2<f32>(o, o), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb) * 0.16;
    acc += srgb_to_linear(textureSampleLevel(t_cover, s_linear, clamp(c_uv + vec2<f32>(-o, o), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb) * 0.16;
    acc += srgb_to_linear(textureSampleLevel(t_cover, s_linear, clamp(c_uv + vec2<f32>(o, -o), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb) * 0.16;
    acc += srgb_to_linear(textureSampleLevel(t_cover, s_linear, clamp(c_uv + vec2<f32>(-o, -o), vec2<f32>(0.002), vec2<f32>(0.998)), 0.0).rgb) * 0.16;
    return acc;
}

// Sample the cover's actual local color at crystal-local XY coordinates (seamless edge clamp, no sticker cutout!).
fn sample_cover_local(local_xy: vec2<f32>, softness: f32) -> vec3<f32> {
    let content_mode = params.rot_row1.w;
    let art_radius = 0.635;
    let uv = vec2<f32>(local_xy.x / art_radius * 0.5 + 0.5, 0.5 - local_xy.y / art_radius * 0.5);

    if (content_mode > 1.5) {
        let accent = srgb_to_linear(params.tint_theme.xyz);
        let grad = mix(
            vec3<f32>(0.05, 0.16, 0.34),
            accent * 0.55 + vec3<f32>(0.16, 0.42, 0.72),
            clamp(1.0 - uv.y * 0.75 + uv.x * 0.2, 0.0, 1.0)
        );
        let orb = exp(-dot(local_xy - vec2<f32>(0.02, 0.05), local_xy - vec2<f32>(0.02, 0.05)) * 7.5);
        let ring = smoothstep(0.038, 0.0, abs(length(local_xy) - 0.25));
        return grad + vec3<f32>(0.32, 0.72, 1.0) * (orb * 0.55 + ring * 0.55);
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
    let fade = clamp(params.viewport.w, 0.0, 1.0);
    let placeholder = vec3<f32>(0.05, 0.08, 0.12);
    return mix(placeholder, lin, fade);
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

// High-contrast studio + Frutiger Aero environment map for razor-clear optical crystal.
fn sample_env(dir: vec3<f32>, hover_xy: vec2<f32>, hover_amt: f32, edge_col: vec3<f32>) -> vec3<f32> {
    let d = normalize(dir);
    let is_dark = params.tint_theme.w;
    let light_boost = mix(1.16, 1.0, is_dark);

    let sky = mix(vec3<f32>(0.002, 0.003, 0.005), edge_col * 0.055 + vec3<f32>(0.006), clamp(d.y * 0.5 + 0.5, 0.0, 1.0));

    let key_dir = normalize(vec3<f32>(-0.46 + hover_xy.x * 0.34 * hover_amt, 0.66 - hover_xy.y * 0.20 * hover_amt, 0.62));
    let key_dot = max(dot(d, key_dir), 0.0);
    let key_soft = pow(key_dot, 30.0) * 0.32;
    let key_sharp = pow(key_dot, 128.0) * 2.55;

    let arc_dot = dot(d, normalize(vec3<f32>(-0.22, 0.82, 0.53)));
    let aero_arc = smoothstep(0.85, 0.935, arc_dot) * smoothstep(0.995, 0.945, arc_dot) * 0.82;

    let edge_luma = max(edge_col.r, max(edge_col.g, edge_col.b));
    let rim_col = mix(vec3<f32>(0.68, 0.74, 0.82), edge_col / max(edge_luma, 0.12), clamp(edge_luma * 2.2, 0.15, 0.88));
    let rim_r = pow(max(dot(d, normalize(vec3<f32>(0.86, 0.14, 0.49))), 0.0), 20.0) * rim_col * 0.95;
    let rim_l = pow(max(dot(d, normalize(vec3<f32>(-0.88, 0.02, 0.47))), 0.0), 22.0) * rim_col * 0.82;

    return (sky + vec3<f32>(0.97, 0.99, 1.0) * (key_soft + key_sharp + aero_arc) + rim_r + rim_l) * light_boost;
}

fn march_interior_thickness(p_enter: vec3<f32>, ray_d: vec3<f32>) -> f32 {
    var t = 0.04;
    for (var i: i32 = 0; i < 16; i = i + 1) {
        let p = p_enter + ray_d * t;
        let d = sd_crystal(p);
        if (d > 0.0) {
            return t;
        }
        t += max(-d * 0.75, 0.035);
        if (t > 1.45) {
            break;
        }
    }
    return t;
}

// Trace 3D relief-parallax interior + seamless local-edge-matched optical glass walls.
fn trace_crystal_interior(p_local: vec3<f32>, rd_local: vec3<f32>, ior: f32, n_local: vec3<f32>) -> vec3<f32> {
    let t_dir = refract(rd_local, n_local, 1.0 / ior);
    let has_refract = length(t_dir) > 0.001;
    let ray_d = select(reflect(rd_local, n_local), normalize(t_dir), has_refract);

    let thickness = march_interior_thickness(p_local, ray_d);
    let wall_p = p_local + ray_d * (thickness * 0.48);
    let local_edge = sample_local_edge_color(wall_p.xy);

    let edge_luma = max(local_edge.r, max(local_edge.g, local_edge.b));
    let local_glass_tint = mix(vec3<f32>(0.86, 0.90, 0.94), local_edge / max(edge_luma, 0.12), clamp(edge_luma * 2.0, 0.0, 0.72));
    let absorb = exp(-max(thickness - 0.52, 0.0) * (vec3<f32>(1.0) - local_glass_tint) * 2.6);

    let view_sign = select(-1.0, 1.0, ray_d.z < 0.0);
    let relief_amp = 0.095;
    let z_top = relief_amp * view_sign;
    let z_bot = -relief_amp * view_sign;

    var relief_col = local_edge;
    var hit_xy = wall_p.xy;
    var has_relief = false;

    if (abs(ray_d.z) > 0.06) {
        let t_top = (z_top - p_local.z) / ray_d.z;
        let t_bot = (z_bot - p_local.z) / ray_d.z;
        let t_start = max(t_top, 0.0);
        let t_end = min(t_bot, thickness);

        if (t_end > t_start) {
            let steps = 6;
            var prev_t = t_start;
            var prev_diff = 1.0;
            var hit_t = (t_start + t_end) * 0.5;
            var found = false;

            for (var s: i32 = 0; s <= steps; s = s + 1) {
                let frac = f32(s) / f32(steps);
                let cur_t = mix(t_start, t_end, frac);
                let cur_p = p_local + ray_d * cur_t;
                let h = sample_relief_height(cur_p.xy);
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
            let radial = max(abs(hit_xy.x), abs(hit_xy.y));
            let edge_soft = smoothstep(0.56, 0.72, radial) * 0.055;
            relief_col = sample_cover_local(hit_xy, edge_soft);

            let eps = 0.018;
            let hx = sample_relief_height(hit_xy + vec2<f32>(eps, 0.0)) - sample_relief_height(hit_xy - vec2<f32>(eps, 0.0));
            let hy = sample_relief_height(hit_xy + vec2<f32>(0.0, eps)) - sample_relief_height(hit_xy - vec2<f32>(0.0, eps));
            let n_relief = normalize(vec3<f32>(-hx * 2.1, -hy * 2.1, view_sign));
            let light_local = normalize(vec3<f32>(-0.42, 0.55, 0.72 * view_sign));
            let ndotl = max(dot(n_relief, light_local), 0.0);
            let relief_shade = 0.88 + 0.24 * ndotl;
            let relief_spec = pow(max(dot(reflect(-light_local, n_relief), -ray_d), 0.0), 20.0) * 0.14;
            relief_col = relief_col * relief_shade + relief_col * relief_spec;
            has_relief = true;
        }
    }

    let wall_blend = select(1.0, smoothstep(0.62, 0.80, max(abs(hit_xy.x), abs(hit_xy.y))) * 0.65, has_relief);
    let body_col = mix(relief_col, local_edge * 0.88, wall_blend);

    let shoulder = 1.0 - smoothstep(0.62, 0.96, abs(n_local.z));
    let edge_caustic = shoulder * smoothstep(0.45, 1.05, thickness) * (local_edge * 0.72 + local_glass_tint * 0.035);

    return body_col * absorb + edge_caustic;
}

fn march_crystal(ro_local: vec3<f32>, rd_local: vec3<f32>, max_steps: i32) -> vec2<f32> {
    let b_dot = dot(ro_local, rd_local);
    let c_dot = dot(ro_local, ro_local) - 1.18 * 1.18;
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
        if (d < 0.0008) {
            return vec2<f32>(1.0, t);
        }
        t += d * 0.74;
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

    // Single full 3D-relief POM interior trace + fast optical chromatic dispersion on curved bevels
    var interior_col = trace_crystal_interior(p_local, rd_local, 1.48, n_local);
    if (!is_reflection && shoulder > 0.12) {
        let disp_shift = n_local.xy * (0.018 * shoulder);
        let c_r = sample_cover_local(p_local.xy + disp_shift, 0.025).r;
        let c_b = sample_cover_local(p_local.xy - disp_shift, 0.025).b;
        let disp = vec3<f32>(c_r, interior_col.g, c_b);
        interior_col = mix(interior_col, disp, shoulder * 0.42);
    }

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
        let prism_phase = dot(n_world, vec3<f32>(0.55, 0.72, 0.42)) * 5.0;
        let prism_rgb = 0.5 + 0.5 * cos(prism_phase + vec3<f32>(0.0, 2.1, 4.2));
        col += prism_rgb * shoulder * pow(1.0 - ndotv, 3.8) * 0.30;
    }

    col = col / (vec3<f32>(1.0) + col * 0.14);
    return col;
}

fn shade_ray(uv_ndc: vec2<f32>) -> vec4<f32> {
    let m = rot_matrix();
    let drag_off = params.offset_hover.xy;
    let hover_xy = params.offset_hover.zw;
    let hover_amt = params.viewport.z;
    let is_dark = params.tint_theme.w;

    let cam_pos = vec3<f32>(-drag_off.x, 0.04 - drag_off.y, 2.26);
    let fov = 2.16;
    let rd_world = normalize(vec3<f32>(uv_ndc.x, uv_ndc.y, -fov));

    let ro_local = world_to_local(cam_pos, m);
    let rd_local = normalize(world_to_local(rd_world, m));

    let primary = march_crystal(ro_local, rd_local, 44);
    if (primary.x > 0.5) {
        let p_local = ro_local + rd_local * primary.y;
        let col = shade_crystal_hit(p_local, rd_local, rd_world, m, hover_xy, hover_amt, false);
        return vec4<f32>(linear_to_srgb(col), 1.0);
    }

    let floor_y = -0.78;
    if (rd_world.y < -0.015) {
        let t_floor = (floor_y - cam_pos.y) / rd_world.y;
        if (t_floor > 0.0 && t_floor < 14.0) {
            let p_floor = cam_pos + rd_world * t_floor;
            let fx = p_floor.x + drag_off.x;
            let fz = p_floor.z;

            let shadow_d = length(vec2<f32>(fx * 1.15, fz * 1.45));
            let shadow_alpha = exp(-shadow_d * shadow_d * 3.4) * mix(0.22, 0.40, is_dark);

            let refl_ro_world = vec3<f32>(p_floor.x, floor_y + 0.002, p_floor.z);
            let refl_rd_world = normalize(vec3<f32>(rd_world.x, -rd_world.y, rd_world.z));
            let refl_ro_local = world_to_local(refl_ro_world, m);
            let refl_rd_local = normalize(world_to_local(refl_rd_world, m));

            let refl_hit = march_crystal(refl_ro_local, refl_rd_local, 24);
            var refl_rgb = vec3<f32>(0.0);
            var refl_alpha = 0.0;
            if (refl_hit.x > 0.5) {
                let p_refl = refl_ro_local + refl_rd_local * refl_hit.y;
                let r_lin = shade_crystal_hit(p_refl, refl_rd_local, refl_rd_world, m, hover_xy, hover_amt, true);
                refl_rgb = linear_to_srgb(r_lin);
                let dist_fade = exp(-refl_hit.y * 2.15) * smoothstep(-0.99, -0.76, uv_ndc.y);
                refl_alpha = clamp(dist_fade * mix(0.32, 0.38, is_dark), 0.0, 0.42);
            }

            let shadow_col = vec3<f32>(0.01, 0.02, 0.04);
            let total_a = clamp(shadow_alpha + refl_alpha, 0.0, 0.68);
            if (total_a > 0.002) {
                let mix_t = refl_alpha / max(total_a, 0.001);
                let out_rgb = mix(shadow_col, refl_rgb, clamp(mix_t, 0.0, 1.0));
                return vec4<f32>(out_rgb, total_a);
            }
        }
    }

    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}

@fragment
fn ps_crystal_cover(input: VsOut) -> @location(0) vec4<f32> {
    let inv_res = vec2<f32>(1.0 / max(params.viewport.x, 1.0), 1.0 / max(params.viewport.y, 1.0));
    let base_ndc = vec2<f32>(input.uv.x * 2.0 - 1.0, 1.0 - input.uv.y * 2.0);
    let step_ndc = inv_res * 2.0;

    let o0 = vec2<f32>(-0.375, -0.125) * step_ndc;
    let o1 = vec2<f32>( 0.125, -0.375) * step_ndc;
    let o2 = vec2<f32>( 0.375,  0.125) * step_ndc;
    let o3 = vec2<f32>(-0.125,  0.375) * step_ndc;

    let s0 = shade_ray(base_ndc + o0);
    let s1 = shade_ray(base_ndc + o1);
    let s2 = shade_ray(base_ndc + o2);
    let s3 = shade_ray(base_ndc + o3);

    let premul = s0.rgb * s0.a + s1.rgb * s1.a + s2.rgb * s2.a + s3.rgb * s3.a;
    let a = (s0.a + s1.a + s2.a + s3.a) * 0.25;
    if (a <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(clamp(premul / (a * 4.0), vec3<f32>(0.0), vec3<f32>(1.0)), clamp(a, 0.0, 1.0));
}
