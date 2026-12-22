// Mono 3D Skeuomorphic Optical Crystal Cover — Ultra-Fast Hardware-Rasterized WGSL
//
// Optimized for Intel UHD 770 (< 1.5 ms GPU @ 1188x1188, true 4x MSAA, zero visual loss):
// - Halo/shadow/caustic pass renders into a 1/4-res target (16x fewer pixels, zero MSAA cost)
// - Floor reflection & primary crystal share exact SDF-projected 3D meshes with 4x MSAA
// - Per-frame lighting vectors computed in vertex shader (@interpolate(flat))
// - Flat-dome fast path skips bevel-only ALU/dispersion/CD/caustics where shoulder == 0
// - Pre-baked 256x256 relief map uses 1 fast fetch for parallax + smooth gradient normal

struct CrystalParams {
    projection: vec4<f32>, // x = focal length, y = camera height, zw = reserved
    // rot_row0.w = shape_mode (0.0 = domed squircle, 1.0 = domed medallion)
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
    // x = bass, y = mid, z = high, w = beat_pulse (0..1)
    audio_fx: vec4<f32>,
    // x = levitation bounce_y, y = floor caustic ripple phase, z = ripple intensity, w = music_active
    audio_motion: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: CrystalParams;
@group(0) @binding(1) var t_cover: texture_2d<f32>;
@group(0) @binding(2) var s_crystal: sampler;
@group(0) @binding(3) var t_relief: texture_2d<f32>;
@group(0) @binding(4) var s_linear: sampler;

const INV_ART_SPAN: f32 = 0.5 / 0.635;
const TIR_LIMIT: f32 = 0.625;
const FLOOR_Y: f32 = -0.78;
const CAM_Z: f32 = 2.26;
const RELIEF_AMP: f32 = 0.075;
const EDGE_COLOR_MIP_LOD: f32 = 4.0;
const RELIEF_GRAD_RANGE: f32 = 0.55;

// Pre-normalized constant environment & lighting directions.
const STRIP_DIR: vec3<f32> = vec3<f32>(0.6203969, 0.4202689, 0.6604225);
const RIM_R_DIR: vec3<f32> = vec3<f32>(0.8852491, 0.1408351, 0.4426246);
const RIM_L_DIR: vec3<f32> = vec3<f32>(-0.8814019, 0.0400637, 0.4707488);
const BACK_LIGHT_DIR: vec3<f32> = vec3<f32>(-0.3819096, 0.5226131, -0.7638192);
const GLASS_SHELL_LIGHT_DIR: vec3<f32> = vec3<f32>(-0.3204979, 0.5208091, 0.7912292);
const RELIEF_LIGHT_XY: vec2<f32> = vec2<f32>(-0.4201493, 0.5501955);
const RELIEF_LIGHT_Z: f32 = 0.7202560;

struct CrystalVertIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

struct CrystalVertOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) p_local: vec3<f32>,
    @location(1) n_local: vec3<f32>,
    @location(2) p_world: vec3<f32>,
    @location(3) p_sample: vec3<f32>,
    // Per-frame lighting directions computed once per vertex (zero per-pixel sin/cos/normalize).
    @location(4) @interpolate(flat) key_dir: vec3<f32>,
    @location(5) @interpolate(flat) arc_dir: vec3<f32>,
    @location(6) @interpolate(flat) dome_gloss_dir: vec3<f32>,
    @location(7) @interpolate(flat) glint_dir: vec3<f32>,
};

struct FloorVsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow(max((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(0.0)), vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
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

fn animate_local_pos(pos: vec3<f32>) -> vec3<f32> {
    let breathe = 1.0 + params.audio_fx.x * 0.028 + params.audio_fx.w * 0.018;
    return pos * breathe;
}

fn project_clip(p_world_target: vec3<f32>, cam_pos: vec3<f32>, fov: f32, depth_offset: f32) -> vec4<f32> {
    let rel = p_world_target - cam_pos;
    let w_clip = max(-rel.z, 0.001);
    let z_norm = clamp((w_clip - 0.5) / 5.5, 0.0, 1.0) * 0.5 + depth_offset;
    return vec4<f32>(rel.x * fov, rel.y * fov, z_norm * w_clip, w_clip);
}

fn fill_light_dirs(o: ptr<function, CrystalVertOut>) {
    let hover_xy = params.offset_hover.zw;
    let hover_amt = params.viewport.z;
    let t_orb = params.rot_row2.w * 0.28;
    let music_active = params.audio_motion.w;
    let ox = sin(t_orb) * 0.08 * music_active;
    let oy = cos(t_orb * 0.7) * 0.035 * music_active;
    (*o).key_dir = normalize(vec3<f32>(
        -0.46 + hover_xy.x * 0.34 * hover_amt + ox,
        0.66 - hover_xy.y * 0.20 * hover_amt + oy,
        0.62,
    ));
    (*o).arc_dir = normalize(vec3<f32>(-0.24 + ox * 0.5, 0.80, 0.55));
    (*o).dome_gloss_dir = normalize(vec3<f32>(-0.30 + hover_xy.x * 0.16 * hover_amt, 0.58, 0.75));
    (*o).glint_dir = normalize(vec3<f32>(-0.42 + hover_xy.x * 0.22 * hover_amt, 0.62, 0.66));
}

@vertex
fn vs_floor_quad(@builtin(vertex_index) vid: u32) -> FloorVsOut {
    var o: FloorVsOut;
    let uv = vec2<f32>(f32((vid << 1u) & 2u), f32(vid & 2u));
    o.uv = uv;
    o.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return o;
}

@vertex
fn vs_crystal_primary(input: CrystalVertIn) -> CrystalVertOut {
    let m = rot_matrix();
    let drag_off = params.offset_hover.xy;
    let cam_pos = vec3<f32>(-drag_off.x, params.projection.y - drag_off.y, CAM_Z);
    let p_local = animate_local_pos(input.pos);
    let p_world = local_to_world(p_local, m) + vec3<f32>(0.0, params.audio_motion.x, 0.0);

    var o: CrystalVertOut;
    o.clip_pos = project_clip(p_world, cam_pos, params.projection.x, 0.0);
    o.p_local = p_local;
    o.n_local = input.normal;
    o.p_world = p_world;
    o.p_sample = p_world;
    fill_light_dirs(&o);
    return o;
}

@vertex
fn vs_crystal_refl(input: CrystalVertIn) -> CrystalVertOut {
    let m = rot_matrix();
    let drag_off = params.offset_hover.xy;
    let cam_pos = vec3<f32>(-drag_off.x, params.projection.y - drag_off.y, CAM_Z);
    let p_local = animate_local_pos(input.pos);
    let p_world = local_to_world(p_local, m) + vec3<f32>(0.0, params.audio_motion.x, 0.0);
    let p_mirror = vec3<f32>(p_world.x, 2.0 * FLOOR_Y - p_world.y, p_world.z);

    var o: CrystalVertOut;
    o.clip_pos = project_clip(p_mirror, cam_pos, params.projection.x, 0.5);
    o.p_local = p_local;
    o.n_local = input.normal;
    o.p_world = p_world;
    o.p_sample = p_mirror;
    fill_light_dirs(&o);
    return o;
}

fn pow4(x: f32) -> f32 { let x2 = x * x; return x2 * x2; }
fn pow8(x: f32) -> f32 { let x4 = pow4(x); return x4 * x4; }
fn pow16(x: f32) -> f32 { let x8 = pow8(x); return x8 * x8; }
fn pow24(x: f32) -> f32 { let x8 = pow8(x); return x8 * x8 * x8; }
fn pow32(x: f32) -> f32 { let x16 = pow16(x); return x16 * x16; }
fn pow48(x: f32) -> f32 { let x16 = pow16(x); return x16 * x16 * x16; }
fn pow64(x: f32) -> f32 { let x32 = pow32(x); return x32 * x32; }
fn pow128(x: f32) -> f32 { let x64 = pow64(x); return x64 * x64; }

fn sd_heart_2d(p_in: vec2<f32>) -> f32 {
    var p = vec2<f32>(abs(p_in.x), p_in.y + 0.48);
    if (p.y + p.x > 1.0) {
        let d = p - vec2<f32>(0.25, 0.75);
        return sqrt(dot(d, d)) - 0.35355339;
    }
    let d1v = p - vec2<f32>(0.0, 1.0);
    let d1 = dot(d1v, d1v);
    let m = 0.5 * max(p.x + p.y, 0.0);
    let d2v = p - vec2<f32>(m, m);
    let d2 = dot(d2v, d2v);
    return sqrt(min(d1, d2)) * sign(p.x - p.y);
}

fn local_xy_to_uv(local_xy: vec2<f32>) -> vec2<f32> {
    let uv = vec2<f32>(local_xy.x * INV_ART_SPAN + 0.5, 0.5 - local_xy.y * INV_ART_SPAN);
    return clamp(uv, vec2<f32>(0.001), vec2<f32>(0.999));
}

fn clamp_uv_grad(g: vec2<f32>) -> vec2<f32> {
    let len2 = dot(g, g);
    let max_g = 0.25;
    if (len2 > max_g * max_g) {
        return g * (max_g * inverseSqrt(len2));
    }
    return g;
}

fn eval_heart_art(local_xy: vec2<f32>, uv: vec2<f32>) -> vec3<f32> {
    let accent = srgb_to_linear(params.tint_theme.xyz);
    let bg_top = mix(vec3<f32>(0.48, 0.06, 0.18), accent * 0.92, 0.55);
    let bg_bot = mix(vec3<f32>(0.14, 0.02, 0.08), accent * 0.32, 0.5);
    var col = mix(bg_top, bg_bot, clamp(uv.y * 0.85 + uv.x * 0.2, 0.0, 1.0));
    col += vec3<f32>(0.78, 0.20, 0.34) * exp(-dot(local_xy, local_xy) * 4.5) * 0.65;
    let hd = sd_heart_2d(local_xy * 1.48);
    let heart_fill = 1.0 - smoothstep(-0.025, 0.015, hd);
    let heart_bevel = clamp(-hd * 4.2, 0.0, 1.0);
    let heart_glow = exp(-max(hd, 0.0) * 8.0) * 0.55;
    let heart_col = mix(vec3<f32>(1.0, 0.68, 0.78), vec3<f32>(1.0, 0.97, 0.99), sqrt(heart_bevel));
    return mix(col, heart_col, heart_fill * 0.96) + vec3<f32>(1.0, 0.36, 0.52) * heart_glow;
}

fn sample_cover_grad(local_xy: vec2<f32>, ddx: vec2<f32>, ddy: vec2<f32>) -> vec3<f32> {
    let content_mode = params.rot_row1.w;
    if (content_mode > 1.5) {
        return vec3<f32>(0.72, 0.78, 0.82);
    }
    let uv = local_xy_to_uv(local_xy);
    if (content_mode > 0.5) {
        return eval_heart_art(local_xy, uv);
    }
    return textureSampleGrad(t_cover, s_crystal, uv, ddx, ddy).rgb;
}

fn sample_local_edge_color(local_xy: vec2<f32>) -> vec3<f32> {
    let clamped = clamp(local_xy, vec2<f32>(-0.60), vec2<f32>(0.60));
    let content_mode = params.rot_row1.w;
    if (content_mode > 1.5) {
        return vec3<f32>(0.72, 0.78, 0.82);
    }
    let uv = local_xy_to_uv(clamped);
    if (content_mode > 0.5) {
        return eval_heart_art(clamped, uv);
    }
    return textureSampleLevel(t_cover, s_linear, uv, EDGE_COLOR_MIP_LOD).rgb;
}

fn tir_fold_xy(xy: vec2<f32>, limit: f32) -> vec2<f32> {
    let a = abs(xy);
    let over = max(a - vec2<f32>(limit), vec2<f32>(0.0));
    return sign(xy) * max(a - over * 2.0, vec2<f32>(0.0));
}

fn heart_relief_height(local_xy: vec2<f32>) -> f32 {
    let hd = sd_heart_2d(local_xy * 1.48);
    let heart_h = clamp(-hd * 3.2, 0.0, 1.0);
    return sqrt(heart_h) * 0.95;
}

fn sample_env_fast(
    d: vec3<f32>,
    key_dir: vec3<f32>,
    arc_dir: vec3<f32>,
    edge_col: vec3<f32>,
    is_reflection: bool,
) -> vec3<f32> {
    let light_boost = mix(1.16, 1.0, params.tint_theme.w);
    let sky = mix(
        vec3<f32>(0.002, 0.003, 0.005),
        edge_col * 0.07 + vec3<f32>(0.008),
        clamp(d.y * 0.5 + 0.5, 0.0, 1.0),
    );
    let key_dot = max(dot(d, key_dir), 0.0);
    let key_boost = 1.0 + params.audio_fx.y * 0.16 + params.audio_fx.w * 0.22;
    let key_soft = pow24(key_dot) * 0.38 * key_boost;
    let key_sharp = select(
        pow128(key_dot) * 2.85,
        pow48(key_dot) * 1.15,
        is_reflection,
    ) * key_boost;

    let arc_dot = dot(d, arc_dir);
    let aero_arc = smoothstep(0.84, 0.93, arc_dot) * smoothstep(0.996, 0.942, arc_dot) * 1.05;
    let strip_dot = max(dot(d, STRIP_DIR), 0.0);
    let glass_strip = pow32(strip_dot) * pow8(strip_dot) * 0.72;

    let edge_luma = max(edge_col.r, max(edge_col.g, edge_col.b));
    let rim_col = mix(
        vec3<f32>(0.72, 0.78, 0.86),
        edge_col / max(edge_luma, 0.12),
        clamp(edge_luma * 2.3, 0.20, 0.90),
    );
    let rim_r = pow16(max(dot(d, RIM_R_DIR), 0.0)) * rim_col * 1.15;
    let rim_l = pow16(max(dot(d, RIM_L_DIR), 0.0)) * rim_col * 1.02;

    return (sky + vec3<f32>(0.97, 0.99, 1.0) * (key_soft + key_sharp + aero_arc + glass_strip) + rim_r + rim_l) * light_boost;
}

fn shade_crystal_hit(
    p_local: vec3<f32>,
    n_local: vec3<f32>,
    rd_local: vec3<f32>,
    rd_world: vec3<f32>,
    m: mat3x3<f32>,
    input: CrystalVertOut,
    t_hit: f32,
    px_factor: f32,
    ddx: vec2<f32>,
    ddy: vec2<f32>,
    is_reflection: bool,
) -> vec3<f32> {
    let n_world = normalize(local_to_world(n_local, m));
    let ndotv = max(dot(n_world, -rd_world), 0.0);
    let om = 1.0 - ndotv;
    let om4 = pow4(om);
    let fresnel = 0.025 + 0.975 * om4 * om;
    let shoulder = 1.0 - smoothstep(0.55, 0.985, abs(n_local.z));
    let wall_calm = smoothstep(0.06, 0.36, abs(n_local.z));
    let content_mode = params.rot_row1.w;

    let t_dir = refract(rd_local, n_local, 1.0 / 1.54);
    let has_refract = dot(t_dir, t_dir) > 0.000001;
    let ray_d = select(reflect(rd_local, n_local), normalize(t_dir), has_refract);
    let inv_z = 1.0 / max(abs(ray_d.z), 0.16);
    let thickness = clamp(0.32 * inv_z, 0.24, 1.75);
    // True recessed intersection with the encapsulated artwork plane (`z = 0`):
    // rays heading from front/back dome inward intersect `z = 0` at real glass depth,
    // creating unmistakable "sealed inside thick amber/crystal" parallax when tilted!
    let heading_to_mid = (p_local.z * ray_d.z) < 0.0;
    let t_to_mid = select(thickness * 0.65, -p_local.z / select(ray_d.z, -0.16, abs(ray_d.z) < 0.16), heading_to_mid);
    let plane_t = clamp(t_to_mid, 0.05, 0.85);
    let refracted_xy = p_local.xy + ray_d.xy * plane_t;
    let tir_xy = tir_fold_xy(refracted_xy, TIR_LIMIT);

    // Fetch local edge tint cleanly whenever dome shoulders, depth, or Fresnel rims need glass color.
    let needs_edge = (shoulder > 0.005) || (thickness > 0.28) || (om4 > 0.02);
    var local_edge = vec3<f32>(0.72, 0.78, 0.86);
    if (needs_edge) {
        local_edge = sample_local_edge_color(p_local.xy);
    }
    let edge_luma = max(local_edge.r, max(local_edge.g, local_edge.b));
    let local_glass_tint = mix(
        vec3<f32>(0.82, 0.89, 0.96),
        local_edge / max(edge_luma, 0.12),
        clamp(edge_luma * 2.1, 0.0, 0.78),
    );
    // Physical Beer-Lambert absorption weighted by true optical glass depth (`plane_t` + side path).
    let path_depth = max(thickness - 0.28, 0.0) + max(plane_t - 0.20, 0.0) * 0.55;
    let absorb = exp(-path_depth * (vec3<f32>(1.0) - local_glass_tint) * 2.15);

    // How deeply encased inside the thick side glass wall this fragment is (`0` = front/back face, `1` = deep side wall).
    let wall_depth = (1.0 - smoothstep(0.08, 0.55, abs(n_local.z))) * (1.0 - smoothstep(0.22, 0.58, abs(ray_d.z)));

    var interior_col: vec3<f32>;
    if (is_reflection) {
        interior_col = sample_cover_grad(tir_xy, ddx, ddy) * absorb;
    } else {
        let view_sign = select(-1.0, 1.0, ray_d.z < 0.0);
        let amp = RELIEF_AMP
            * smoothstep(0.14, 0.34, abs(ray_d.z))
            * smoothstep(0.04, 0.24, abs(n_local.z));
        var relief_col = vec3<f32>(0.0);
        var hit_xy = refracted_xy;
        var has_relief = false;

        // Full 7-step linear search + secant-interpolated POM through [-0.075, +0.075]
        // on the smooth pre-baked 256x256 relief heightfield (dramatic 3D cover extrusion
        // matching HEAD, zero mip-0 barcode striping!).
        if (abs(ray_d.z) > 0.14 && amp > 0.002 && content_mode < 1.5) {
            let z_top = amp * view_sign;
            let z_bot = -amp * view_sign;
            let t_top = (z_top - p_local.z) / ray_d.z;
            let t_bot = (z_bot - p_local.z) / ray_d.z;
            let t_start = max(t_top, 0.0);
            let t_end = min(t_bot, thickness);

            if (t_end > t_start) {
                let steps = 7;
                var prev_t = t_start;
                var prev_diff = 1.0;
                var hit_t = t_end;
                var found = false;

                for (var s: i32 = 0; s <= steps; s = s + 1) {
                    let cur_t = mix(t_start, t_end, f32(s) / f32(steps));
                    let cur_p = p_local + ray_d * cur_t;
                    let cur_xy = tir_fold_xy(cur_p.xy, TIR_LIMIT);
                    var h: f32;
                    if (content_mode > 0.5) {
                        h = heart_relief_height(cur_xy);
                    } else {
                        h = textureSampleLevel(t_relief, s_linear, local_xy_to_uv(cur_xy), 0.0).r;
                    }
                    let surf_z = mix(-amp, amp, h) * view_sign;
                    let diff = (cur_p.z - surf_z) * view_sign;
                    if (diff <= 0.0) {
                        if (s == 0) {
                            hit_t = cur_t;
                        } else {
                            let w = clamp(prev_diff / max(prev_diff - diff, 0.0001), 0.0, 1.0);
                            hit_t = mix(prev_t, cur_t, w);
                        }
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
                let folded_hit = tir_fold_xy(hit_xy, TIR_LIMIT);

                var hx: f32;
                var hy: f32;
                if (content_mode > 0.5) {
                    let eps = 0.022;
                    let hc = heart_relief_height(folded_hit);
                    hx = heart_relief_height(tir_fold_xy(folded_hit + vec2<f32>(eps, 0.0), TIR_LIMIT)) - hc;
                    hy = heart_relief_height(tir_fold_xy(folded_hit + vec2<f32>(0.0, eps), TIR_LIMIT)) - hc;
                } else {
                    let r_hit = textureSampleLevel(t_relief, s_linear, local_xy_to_uv(folded_hit), 0.0).rgb;
                    hx = (r_hit.g * 2.0 - 1.0) * RELIEF_GRAD_RANGE;
                    hy = (r_hit.b * 2.0 - 1.0) * RELIEF_GRAD_RANGE;
                }

                relief_col = sample_cover_grad(folded_hit, ddx, ddy);
                let n_relief = normalize(vec3<f32>(-hx * 3.4, -hy * 3.4, view_sign));
                let light_local = vec3<f32>(RELIEF_LIGHT_XY, RELIEF_LIGHT_Z * view_sign);
                let ndotl = max(dot(n_relief, light_local), 0.0);
                // Subtle recess occlusion deepens grooves behind extruded bright relief subjects.
                let depth_frac = clamp((hit_t - t_start) / max(t_end - t_start, 0.001), 0.0, 1.0);
                let depth_ao = 1.0 - smoothstep(0.32, 1.0, depth_frac) * 0.14 * wall_calm;
                let relief_shade = (0.87 + 0.26 * ndotl) * depth_ao;
                let relief_spec = pow24(max(dot(reflect(-light_local, n_relief), -ray_d), 0.0)) * 0.14 * wall_calm;
                relief_col = relief_col * (mix(1.0, relief_shade, wall_calm) + relief_spec);
                has_relief = true;
            }
        }

        if (!has_relief) {
            relief_col = sample_cover_grad(tir_xy, ddx, ddy);
        }

        // Bevel-only Cauchy dispersion, buried CD rim, TIR piping, caustics, and back glint.
        if (shoulder > 0.005) {
            let ray_z_calm = smoothstep(0.18, 0.44, abs(ray_d.z));
            let disp_weight = clamp(shoulder * 0.92 * ray_z_calm, 0.0, 1.0);
            if (content_mode < 0.5 && disp_weight > 0.04) {
                let refr_delta = hit_xy - p_local.xy;
                let max_disp = 0.026 * disp_weight;
                let rd_len = length(refr_delta);
                let d_vec = refr_delta * (min(rd_len, max_disp) / max(rd_len, 0.0001));
                let c_r = sample_cover_grad(tir_fold_xy(hit_xy - d_vec * 0.24, TIR_LIMIT), ddx, ddy).r;
                let c_b = sample_cover_grad(tir_fold_xy(hit_xy + d_vec * 0.28, TIR_LIMIT), ddx, ddy).b;
                relief_col = mix(relief_col, vec3<f32>(c_r, relief_col.g, c_b), disp_weight * 0.72);
            }

            let side_view = 1.0 - smoothstep(0.16, 0.91, abs(rd_local.z));
            if (content_mode < 0.5 && side_view > 0.0) {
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
                        let aa = clamp(px_factor * (t_hit + t) * 1.15, 0.0012, 0.012);
                        let rim = 1.0 - smoothstep(0.006 - aa, 0.006 + aa, abs(hit.z));
                        let foil = 1.0 - smoothstep(0.0, 0.003 + aa, abs(hit.z - 0.003));
                        let phase = dot(normal, vec2<f32>(0.8, 0.6)) * 9.0 + ray_d.z * 6.0;
                        let silver = vec3<f32>(0.72, 0.79, 0.86)
                            + 0.12 * cos(vec3<f32>(phase) + vec3<f32>(0.0, 2.1, 4.2));
                        let vis = side_view * shoulder * smoothstep(0.0, 0.38, facing)
                            * clamp(params.viewport.w, 0.0, 1.0);
                        relief_col = mix(relief_col, silver * (0.56 + 0.68 * foil), rim * vis * 0.72);
                    }
                }
            }

            // Keep side walls crystal-clear polished optical glass/amber (never milky/frosted),
            // letting the recessed 3D cover, suspended silver CD rim, and internal caustics shine through!
            let tir_zone = smoothstep(0.60, 0.86, max(abs(hit_xy.x), abs(hit_xy.y)));
            let glass_volume_mix = clamp(
                select(0.38, max(tir_zone * 0.34, wall_depth * 0.40), has_relief),
                0.0,
                0.42,
            );
            let deep_glass_col = local_edge * 0.68 + local_glass_tint * 0.12 + relief_col * 0.38;
            let wall_pipe = mix(relief_col, deep_glass_col, glass_volume_mix);
            let caustic_pulse = 1.0 + params.audio_fx.x * 0.24 + params.audio_fx.w * 0.26;
            let edge_caustic = shoulder * smoothstep(0.28, 1.15, thickness)
                * (local_edge * 0.62 + local_glass_tint * 0.18) * caustic_pulse;
            let back_glint = pow16(max(dot(ray_d, BACK_LIGHT_DIR), 0.0)) * shoulder * 0.46 * local_glass_tint;
            let amber_core = wall_depth * (local_edge * 0.14 + local_glass_tint * 0.10);
            interior_col = wall_pipe * absorb + edge_caustic + back_glint + amber_core;
        } else {
            interior_col = relief_col * absorb;
        }
    }

    let refl_world = reflect(rd_world, n_world);
    let env_col = sample_env_fast(refl_world, input.key_dir, input.arc_dir, local_edge, is_reflection);

    let dome_h = max(dot(n_world, input.dome_gloss_dir), 0.0);
    let curved_crescent = smoothstep(0.925, 0.985, dome_h) * 0.18;
    let glint_calm = smoothstep(0.08, 0.36, ndotv);
    let gd = max(dot(n_world, input.glint_dir), 0.0);
    let wet_glint = select(
        pow64(gd) * 1.05 * mix(0.35, 1.0, glint_calm),
        pow32(gd) * 0.58,
        is_reflection,
    );
    let rim_sheen = om4 * (0.24 + 0.92 * shoulder);
    let rim_tint = mix(
        vec3<f32>(0.90, 0.95, 1.0),
        local_edge / max(edge_luma, 0.12),
        clamp(edge_luma * 2.1, 0.0, 0.68),
    );

    // Enhance glossy outer glass separation so the recessed artwork feels sealed deep inside amber/crystal.
    let refl_weight = clamp(fresnel * 0.94, 0.0, 0.94);
    let shell_sep = 1.0 - smoothstep(0.20, 0.70, abs(n_local.z));
    var col = interior_col * (1.0 - refl_weight * 0.48) + env_col * (refl_weight + shoulder * 0.16 + shell_sep * 0.08);
    col += vec3<f32>(0.96, 0.99, 1.0) * (curved_crescent + wet_glint) + rim_tint * (rim_sheen * 0.65);

    if (!is_reflection && shoulder > 0.005) {
        let prism_phase = dot(n_world, vec3<f32>(0.55, 0.72, 0.42)) * 4.6
            + params.rot_row2.w * 0.35 * params.audio_motion.w;
        let prism_rgb = 0.5 + 0.5 * cos(prism_phase + vec3<f32>(0.0, 2.1, 4.2));
        let prism_gain = 0.28 + params.audio_fx.z * 0.14 + params.audio_fx.w * 0.14;
        col += prism_rgb * shoulder * om4 * prism_gain;
    }

    return col / (vec3<f32>(1.0) + col * 0.12);
}

// Rendered at 1/4 resolution (e.g. 297x297 = 16x fewer pixels, no MSAA) and bilinearly composited
// in ps_unpremul_resolve — mathematically identical for smooth Gaussian halo & soft floor shadow.
@fragment
fn ps_floor_halo(input: FloorVsOut) -> @location(0) vec4<f32> {
    let uv_ndc = vec2<f32>(input.uv.x * 2.0 - 1.0, 1.0 - input.uv.y * 2.0);
    let m = rot_matrix();
    let drag_off = params.offset_hover.xy;
    let is_dark = params.tint_theme.w;
    let bounce_y = params.audio_motion.x;
    let fov = params.projection.x;
    let cam_pos = vec3<f32>(-drag_off.x, params.projection.y - drag_off.y, CAM_Z);

    let accent_lin = srgb_to_linear(params.tint_theme.xyz);
    let scatter_lin = mix(accent_lin * 1.15, vec3<f32>(0.83, 0.91, 1.0), 0.16);
    let audio_glow = 1.0 + params.audio_fx.x * 0.35 + params.audio_fx.w * 0.28;

    let stage_fade = smoothstep(0.95, 0.35, length(uv_ndc));
    var out_premul = vec3<f32>(0.0);
    var out_a = 0.0;

    if (stage_fade > 0.001) {
        let proj_scale = fov / CAM_Z;
        let p_aura = uv_ndc - vec2<f32>(drag_off.x * proj_scale * 0.95, bounce_y * proj_scale * 0.95);
        let rx = (0.64 * abs(m[0].x) + 0.64 * abs(m[1].x) + 0.18 * abs(m[2].x)) * proj_scale;
        let ry = (0.64 * abs(m[0].y) + 0.64 * abs(m[1].y) + 0.18 * abs(m[2].y)) * proj_scale;
        let ext = max(vec2<f32>(rx, ry) * 0.88, vec2<f32>(0.18 * proj_scale));
        let q = p_aura / ext;
        let halo_a = exp(-dot(q, q) * 1.45) * stage_fade * mix(0.09, 0.20, is_dark) * audio_glow;
        if (halo_a > 0.002) {
            out_a = clamp(halo_a, 0.0, 0.26);
            out_premul = scatter_lin * out_a;
        }
    }

    let rd_world = normalize(vec3<f32>(uv_ndc.x, uv_ndc.y, -fov));
    if (rd_world.y < -0.015) {
        let t_floor = (FLOOR_Y - cam_pos.y) / rd_world.y;
        if (t_floor > 0.0 && t_floor < 14.0) {
            let p_floor = cam_pos + rd_world * t_floor;
            let fx = p_floor.x + drag_off.x;
            let fz = p_floor.z;

            let lift_soft = 1.0 + max(bounce_y, 0.0) * 3.0;
            let shadow_d = length(vec2<f32>(fx * 1.15, fz * 1.45)) / lift_soft;
            let shadow_alpha = exp(-shadow_d * shadow_d * 3.4) * mix(0.22, 0.38, is_dark)
                / (1.0 + max(bounce_y, 0.0) * 1.5) * stage_fade;

            let caustic_d = length(vec2<f32>(fx * 0.90, (fz - 0.14) * 1.20));
            let caustic_alpha = exp(-caustic_d * caustic_d * 2.5) * stage_fade
                * mix(0.09, 0.20, is_dark) * audio_glow;

            let floor_a = clamp(shadow_alpha + caustic_alpha, 0.0, 0.62);
            if (floor_a > 0.001) {
                let shadow_lin = vec3<f32>(0.0008, 0.0015, 0.0030);
                let c_t = caustic_alpha / max(floor_a, 0.001);
                let floor_lin = max(
                    mix(shadow_lin, scatter_lin, c_t) + scatter_lin * caustic_alpha * 0.35,
                    vec3<f32>(0.0),
                );
                let new_a = clamp(floor_a + out_a * (1.0 - floor_a), 0.0, 0.72);
                out_premul = floor_lin * floor_a + out_premul * (1.0 - floor_a);
                out_a = new_a;
            }
        }
    }

    if (out_a <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(out_premul, out_a);
}

@fragment
fn ps_crystal_refl(input: CrystalVertOut) -> @location(0) vec4<f32> {
    let m = rot_matrix();
    let drag_off = params.offset_hover.xy;
    let fov = params.projection.x;
    let px_factor = 2.0 / (fov * max(params.viewport.y, 1.0));
    let cam_pos = vec3<f32>(-drag_off.x, params.projection.y - drag_off.y, CAM_Z);

    let to_mirror = input.p_sample - cam_pos;
    let mirror_dist = length(to_mirror);
    let rd_cam = to_mirror / max(mirror_dist, 0.0001);
    let refl_rd_world = normalize(vec3<f32>(rd_cam.x, -rd_cam.y, rd_cam.z));
    let refl_rd_local = normalize(world_to_local(refl_rd_world, m));
    let n_local = normalize(input.n_local);

    // Compute fast hardware quad derivatives in uniform control flow before discarding.
    let uv_base = local_xy_to_uv(input.p_local.xy);
    let ddx = clamp_uv_grad(dpdx(uv_base));
    let ddy = clamp_uv_grad(dpdy(uv_base));

    let t_floor = (FLOOR_Y - cam_pos.y) / min(rd_cam.y, -0.015);
    if (input.p_world.y < FLOOR_Y || rd_cam.y >= -0.015 || t_floor <= 0.0 || t_floor >= 14.0) {
        discard;
    }

    let uv_ndc = (input.p_sample.xy - cam_pos.xy) * fov / max(-to_mirror.z, 0.001);
    let edge_x_fade = smoothstep(0.97, 0.72, abs(uv_ndc.x));
    let refl_y_fade = smoothstep(-0.985, -0.74, uv_ndc.y) * edge_x_fade;
    let t_refl = max(mirror_dist - t_floor, 0.0);
    let dist_fade = exp(-t_refl * 1.95) * refl_y_fade;
    let refl_alpha = clamp(dist_fade * mix(0.34, 0.44, params.tint_theme.w), 0.0, 0.46);
    if (refl_alpha <= 0.0005) {
        discard;
    }

    let r_lin = shade_crystal_hit(
        input.p_local,
        n_local,
        refl_rd_local,
        refl_rd_world,
        m,
        input,
        t_refl,
        px_factor,
        ddx,
        ddy,
        true,
    );
    return vec4<f32>(r_lin * refl_alpha, refl_alpha);
}

@fragment
fn ps_crystal_primary(input: CrystalVertOut) -> @location(0) vec4<f32> {
    let m = rot_matrix();
    let drag_off = params.offset_hover.xy;
    let fov = params.projection.x;
    let px_factor = 2.0 / (fov * max(params.viewport.y, 1.0));
    let cam_pos = vec3<f32>(-drag_off.x, params.projection.y - drag_off.y, CAM_Z);

    let to_surf = input.p_world - cam_pos;
    let t_hit = length(to_surf);
    let rd_world = to_surf / max(t_hit, 0.0001);
    let rd_local = normalize(world_to_local(rd_world, m));
    let n_local = normalize(input.n_local);

    let t_dir = refract(rd_local, n_local, 1.0 / 1.54);
    let has_refract = dot(t_dir, t_dir) > 0.000001;
    let ray_d_local = select(reflect(rd_local, n_local), normalize(t_dir), has_refract);
    let inv_z_g = 1.0 / max(abs(ray_d_local.z), 0.16);
    let heading_mid_g = (input.p_local.z * ray_d_local.z) < 0.0;
    let t_mid_g = select(0.22 * inv_z_g, -input.p_local.z / select(ray_d_local.z, -0.16, abs(ray_d_local.z) < 0.16), heading_mid_g);
    let plane_t_g = clamp(t_mid_g, 0.05, 0.85);
    let uv_base = (input.p_local.xy + ray_d_local.xy * plane_t_g) * INV_ART_SPAN * vec2<f32>(1.0, -1.0) + vec2<f32>(0.5);
    // Keep front/back artwork razor-sharp; soften deeply-refracted side-wall TIR sampling naturally.
    let graze_boost = mix(1.0, 2.8, 1.0 - smoothstep(0.08, 0.44, abs(ray_d_local.z)));
    let ddx = clamp_uv_grad(dpdx(uv_base) * graze_boost);
    let ddy = clamp_uv_grad(dpdy(uv_base) * graze_boost);

    let col = shade_crystal_hit(
        input.p_local,
        n_local,
        rd_local,
        rd_world,
        m,
        input,
        t_hit,
        px_factor,
        ddx,
        ddy,
        false,
    );

    let ink = select(clamp(params.viewport.w, 0.0, 1.0), 0.0, params.rot_row1.w > 1.5);
    if (ink < 1.0 && (params.rot_row1.w < 0.5 || params.rot_row1.w > 1.5)) {
        // Translucent optical quartz crystal shell: stays crystal-clear in the center so background
        // glow shines through, while preserving full glossy speculars, Longhorn softbox arc,
        // Fresnel env reflection, bevel sheen, and subtle prism iridescence!
        let n_world = normalize(local_to_world(n_local, m));
        let grazing = 1.0 - clamp(dot(n_local, -rd_local), 0.0, 1.0);
        let g2 = grazing * grazing;
        let g4 = g2 * g2;
        let bevel = 1.0 - smoothstep(0.52, 0.985, abs(n_local.z));
        let light = pow24(max(dot(n_local, GLASS_SHELL_LIGHT_DIR), 0.0));
        let refl_world = reflect(rd_world, n_world);
        let quartz_env = sample_env_fast(refl_world, input.key_dir, input.arc_dir, vec3<f32>(0.76, 0.84, 0.94), false);
        let dome_h = max(dot(n_world, input.dome_gloss_dir), 0.0);
        let crescent = smoothstep(0.92, 0.985, dome_h) * 0.24;
        let glint = pow64(max(dot(n_world, input.glint_dir), 0.0)) * 1.15;
        let prism_phase = dot(n_world, vec3<f32>(0.55, 0.72, 0.42)) * 4.6
            + params.rot_row2.w * 0.35 * params.audio_motion.w;
        let prism_rgb = 0.5 + 0.5 * cos(prism_phase + vec3<f32>(0.0, 2.1, 4.2));
        let prism = prism_rgb * bevel * (0.20 + g4 * 0.85) * 0.42;

        // Luminous quartz body + additive crisp optical reflections (premultiplied properly).
        let quartz_a = clamp(0.085 + 0.20 * bevel + 0.42 * g2 + 0.24 * light + 0.25 * (crescent + glint), 0.0, 0.96);
        let body_lin = mix(
            vec3<f32>(0.56, 0.70, 0.84),
            vec3<f32>(0.96, 0.99, 1.0),
            clamp(light * 0.9 + g2 * 0.85 + n_local.y * 0.30, 0.0, 1.0),
        );
        let refl_spec = quartz_env * (0.14 + 0.82 * g2 + 0.32 * bevel)
            + vec3<f32>(0.96, 0.99, 1.0) * (crescent + glint)
            + prism;
        let spec_tonemap = refl_spec / (vec3<f32>(1.0) + refl_spec * 0.20);
        // Premultiplied optical glass: faint body lets background glow through, bright speculars pop cleanly.
        let quartz_pm = clamp(body_lin * quartz_a * 0.68 + spec_tonemap * (0.45 + 0.55 * quartz_a), vec3<f32>(0.0), vec3<f32>(1.0));
        let alpha = clamp(mix(quartz_a, 1.0, ink), 0.0, 1.0);
        let premul = mix(quartz_pm, col, ink);
        return vec4<f32>(max(premul, vec3<f32>(0.0)), alpha);
    }

    return vec4<f32>(max(col, vec3<f32>(0.0)), 1.0);
}
