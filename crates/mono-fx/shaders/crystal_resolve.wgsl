// Composite 1/4-res linear ambient halo/shadow/caustic behind the hardware 4x-MSAA linear
// crystal resolve and unpremultiply to straight-alpha sRGB Bgra8Unorm (required by GPUI DX11).
// Zero post-process edge blur — hardware 4x MSAA eliminates all staircase & zipper aliasing.

@group(0) @binding(0) var t_resolved: texture_2d<f32>;
@group(0) @binding(1) var t_halo: texture_2d<f32>;
@group(0) @binding(2) var s_halo: sampler;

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

fn linear_to_srgb(c_in: vec3<f32>) -> vec3<f32> {
    // Fast 3-sqrt sRGB minimax approximation (max error < 0.001, zero exp2/log2 calls).
    let c = clamp(c_in, vec3<f32>(0.0), vec3<f32>(1.0));
    let s1 = sqrt(c);
    let s2 = sqrt(s1);
    let s3 = sqrt(s2);
    let high = clamp(
        0.662002687 * s1 + 0.684122060 * s2 - 0.323583601 * s3 - 0.0225411470 * c,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    return select(high, c * 12.92, c <= vec3<f32>(0.0031308));
}

fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn ps_unpremul_resolve(input: VsOut) -> @location(0) vec4<f32> {
    let fg = textureLoad(t_resolved, vec2<i32>(input.position.xy), 0);
    // Fast path for fully opaque crystal interior pixels (zero halo fetch, zero divide).
    if (fg.a >= 0.999) {
        return vec4<f32>(linear_to_srgb(fg.rgb), 1.0);
    }

    let bg = textureSampleLevel(t_halo, s_halo, input.uv, 0.0);
    let out_a = fg.a + bg.a * (1.0 - fg.a);
    if (out_a <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let out_pm = fg.rgb + bg.rgb * (1.0 - fg.a);
    let dither = (ign(input.position.xy) - 0.5) / 255.0;
    let straight_srgb = clamp(linear_to_srgb(out_pm / out_a) + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(straight_srgb, clamp(out_a, 0.0, 1.0));
}
