//! Exact high-tessellation 3D mesh generator matching `sd_crystal` in
//! `shaders/crystal.wgsl` (both bowed squircle block and domed medallion).
//!
//! Built once per engine init (~3.2k vertices / ~6.4k triangles per shape) so
//! hardware rasterization + 4x MSAA replaces full-screen SDF raymarching.

use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct CrystalVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
}

pub struct CrystalMeshData {
    pub vertices: Vec<CrystalVertex>,
    pub indices: Vec<u32>,
}

const BEVEL: f32 = 0.036;
const SQUIRCLE_R: f32 = 0.649;
const MEDALLION_R: f32 = 0.629;
const Z_BASE: f32 = 0.072;
const Z_ARCH: f32 = 0.085;

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn mul3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm3(a: [f32; 3]) -> [f32; 3] {
    let len = dot3(a, a).sqrt().max(1e-8);
    mul3(a, 1.0 / len)
}

#[inline]
fn sd_squircle(x: f32, y: f32, radius: f32) -> f32 {
    let bowed_y = y * (1.0 - 0.035 * x * x);
    let corner = radius * 0.12;
    let qx = x.abs() - (radius - corner);
    let qy = bowed_y.abs() - (radius - corner);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - corner
}

/// Exact rest-pose `sd_crystal` (`breathe = 1.0`, `beat = 0.0`), matching `crystal.wgsl`.
pub fn sd_crystal_rest(p: [f32; 3], round_shape: bool) -> f32 {
    let (d_xy, z_half) = if round_shape {
        let r2 = p[0] * p[0] + p[1] * p[1];
        let d_xy = r2.sqrt() - MEDALLION_R;
        let r_n = (r2 / (MEDALLION_R * MEDALLION_R)).clamp(0.0, 1.0);
        (d_xy, Z_BASE + Z_ARCH * (1.0 - r_n))
    } else {
        let d_xy = sd_squircle(p[0], p[1], SQUIRCLE_R);
        let x_n = (p[0].abs() / SQUIRCLE_R).clamp(0.0, 1.0);
        (d_xy, Z_BASE + Z_ARCH * (1.0 - x_n * x_n))
    };

    let d_z = p[2].abs() - z_half;
    let ox = d_xy.max(0.0);
    let oy = d_z.max(0.0);
    d_xy.max(d_z).min(0.0) + (ox * ox + oy * oy).sqrt() - BEVEL
}

/// Exact tetrahedral SDF normal matching `calc_normal` in `crystal.wgsl`.
pub fn sdf_normal_rest(p: [f32; 3], round_shape: bool) -> [f32; 3] {
    let e = 0.0014;
    let k1 = [1.0f32, -1.0, -1.0];
    let k2 = [-1.0f32, -1.0, 1.0];
    let k3 = [-1.0f32, 1.0, -1.0];
    let k4 = [1.0f32, 1.0, 1.0];
    let d1 = sd_crystal_rest(add3(p, mul3(k1, e)), round_shape);
    let d2 = sd_crystal_rest(add3(p, mul3(k2, e)), round_shape);
    let d3 = sd_crystal_rest(add3(p, mul3(k3, e)), round_shape);
    let d4 = sd_crystal_rest(add3(p, mul3(k4, e)), round_shape);
    norm3([
        k1[0] * d1 + k2[0] * d2 + k3[0] * d3 + k4[0] * d4,
        k1[1] * d1 + k2[1] * d2 + k3[1] * d3 + k4[1] * d4,
        k1[2] * d1 + k2[2] * d2 + k3[2] * d3 + k4[2] * d4,
    ])
}

#[inline]
fn z_half_at(x: f32, y: f32, round_shape: bool) -> f32 {
    if round_shape {
        let r_n = ((x * x + y * y) / (MEDALLION_R * MEDALLION_R)).clamp(0.0, 1.0);
        Z_BASE + Z_ARCH * (1.0 - r_n)
    } else {
        let x_n = (x.abs() / SQUIRCLE_R).clamp(0.0, 1.0);
        Z_BASE + Z_ARCH * (1.0 - x_n * x_n)
    }
}

/// Project an approximate surface point onto `sd_crystal_rest == 0` via Newton steps.
fn project_to_surface(mut p: [f32; 3], round_shape: bool) -> CrystalVertex {
    for _ in 0..4 {
        let d = sd_crystal_rest(p, round_shape);
        if d.abs() < 1e-6 {
            break;
        }
        let n = sdf_normal_rest(p, round_shape);
        p = sub3(p, mul3(n, d));
    }
    let normal = sdf_normal_rest(p, round_shape);
    CrystalVertex { pos: p, normal }
}

/// Sample CCW boundary points `(x, y)` lying strictly on `d_xy == 0`.
fn sample_contour(round_shape: bool) -> Vec<[f32; 2]> {
    if round_shape {
        let n = 128usize;
        let mut pts = Vec::with_capacity(n);
        for i in 0..n {
            let a = (i as f32 / n as f32) * std::f32::consts::TAU;
            pts.push([MEDALLION_R * a.cos(), MEDALLION_R * a.sin()]);
        }
        return pts;
    }

    let r = SQUIRCLE_R;
    let c = r * 0.12;
    let l = r - c;
    let edge_segs = 12usize;
    let arc_segs = 16usize;
    let mut bowed = Vec::with_capacity((edge_segs + arc_segs) * 4);

    let push_edge = |out: &mut Vec<[f32; 2]>, a: [f32; 2], b: [f32; 2]| {
        for i in 0..edge_segs {
            let t = i as f32 / edge_segs as f32;
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    };
    let push_arc = |out: &mut Vec<[f32; 2]>, cx: f32, cy: f32, start: f32| {
        for i in 0..arc_segs {
            let t = i as f32 / arc_segs as f32;
            let a = start + t * std::f32::consts::FRAC_PI_2;
            out.push([cx + c * a.cos(), cy + c * a.sin()]);
        }
    };

    push_edge(&mut bowed, [r, -l], [r, l]);
    push_arc(&mut bowed, l, l, 0.0);
    push_edge(&mut bowed, [l, r], [-l, r]);
    push_arc(&mut bowed, -l, l, std::f32::consts::FRAC_PI_2);
    push_edge(&mut bowed, [-r, l], [-r, -l]);
    push_arc(&mut bowed, -l, -l, std::f32::consts::PI);
    push_edge(&mut bowed, [-l, -r], [l, -r]);
    push_arc(&mut bowed, l, -l, 3.0 * std::f32::consts::FRAC_PI_2);

    // Un-bow Y coordinate to sit directly on `sd_squircle(x, y, SQUIRCLE_R) == 0`.
    bowed
        .into_iter()
        .map(|[bx, by]| [bx, by / (1.0 - 0.035 * bx * bx)])
        .collect()
}

/// Compute outward 2D unit normals along the CCW contour loop.
fn contour_normals(pts: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let n = pts.len();
    (0..n)
        .map(|i| {
            let prev = pts[(i + n - 1) % n];
            let next = pts[(i + 1) % n];
            let tx = next[0] - prev[0];
            let ty = next[1] - prev[1];
            // Right-hand outward normal for CCW loop in XY: (ty, -tx).
            let len = (tx * tx + ty * ty).sqrt().max(1e-8);
            [ty / len, -tx / len]
        })
        .collect()
}

fn push_outward_tri(vertices: &[CrystalVertex], indices: &mut Vec<u32>, a: u32, b: u32, c: u32) {
    let va = vertices[a as usize];
    let vb = vertices[b as usize];
    let vc = vertices[c as usize];
    let tri_n = cross3(sub3(vb.pos, va.pos), sub3(vc.pos, va.pos));
    let avg_n = add3(add3(va.normal, vb.normal), vc.normal);
    if dot3(tri_n, avg_n) >= 0.0 {
        indices.extend_from_slice(&[a, b, c]);
    } else {
        indices.extend_from_slice(&[a, c, b]);
    }
}

/// Generate a closed, outward-CCW 3D mesh matching `sd_crystal_rest` for the given shape.
pub fn build_crystal_mesh(round_shape: bool) -> CrystalMeshData {
    let contour = sample_contour(round_shape);
    let c_norms = contour_normals(&contour);
    let segs = contour.len();

    // Cross-section profile rings from front center -> front bevel -> side wall -> back bevel -> back center.
    let dome_rings = 12usize;
    let bevel_rings = 12usize;
    let mut rings: Vec<Vec<CrystalVertex>> =
        Vec::with_capacity(dome_rings * 2 + bevel_rings * 2 + 2);

    // Front dome (from inner ring s ~ 0.14 out to contour edge s = 1.0).
    for ri in 1..=dome_rings {
        let u = ri as f32 / dome_rings as f32;
        let s = u.powf(0.82);
        let mut ring = Vec::with_capacity(segs);
        for &[cx, cy] in &contour {
            let x = cx * s;
            let y = cy * s;
            let z = z_half_at(x, y, round_shape) + BEVEL;
            ring.push(project_to_surface([x, y, z], round_shape));
        }
        rings.push(ring);
    }

    // Front bevel (phi from 0+ -> pi/2).
    for bi in 1..=bevel_rings {
        let phi = (bi as f32 / bevel_rings as f32) * std::f32::consts::FRAC_PI_2;
        let r_off = BEVEL * phi.sin();
        let z_off = BEVEL * phi.cos();
        let mut ring = Vec::with_capacity(segs);
        for (i, &[cx, cy]) in contour.iter().enumerate() {
            let [nx, ny] = c_norms[i];
            let x = cx + nx * r_off;
            let y = cy + ny * r_off;
            let z = z_half_at(cx, cy, round_shape) + z_off;
            ring.push(project_to_surface([x, y, z], round_shape));
        }
        rings.push(ring);
    }

    // Mid-wall equator ring (z = 0) for crisp side silhouettes under breathing/rotation.
    {
        let mut ring = Vec::with_capacity(segs);
        for (i, &[cx, cy]) in contour.iter().enumerate() {
            let [nx, ny] = c_norms[i];
            ring.push(project_to_surface(
                [cx + nx * BEVEL, cy + ny * BEVEL, 0.0],
                round_shape,
            ));
        }
        rings.push(ring);
    }

    // Back bevel (phi from pi/2 -> pi).
    for bi in 0..=bevel_rings {
        let phi = std::f32::consts::FRAC_PI_2
            + (bi as f32 / bevel_rings as f32) * std::f32::consts::FRAC_PI_2;
        let r_off = BEVEL * phi.sin();
        let z_off = BEVEL * phi.cos();
        let mut back_ring = Vec::with_capacity(segs);
        for (i, &[cx, cy]) in contour.iter().enumerate() {
            let [nx, ny] = c_norms[i];
            let x = cx + nx * r_off;
            let y = cy + ny * r_off;
            let z = -(z_half_at(cx, cy, round_shape) + (-z_off));
            back_ring.push(project_to_surface([x, y, z], round_shape));
        }
        rings.push(back_ring);
    }

    // Back dome (from outer contour s < 1.0 down to center).
    for ri in (1..dome_rings).rev() {
        let u = ri as f32 / dome_rings as f32;
        let s = u.powf(0.82);
        let mut ring = Vec::with_capacity(segs);
        for &[cx, cy] in &contour {
            let x = cx * s;
            let y = cy * s;
            let z = -(z_half_at(x, y, round_shape) + BEVEL);
            ring.push(project_to_surface([x, y, z], round_shape));
        }
        rings.push(ring);
    }

    let front_pole = project_to_surface([0.0, 0.0, Z_BASE + Z_ARCH + BEVEL], round_shape);
    let back_pole = project_to_surface([0.0, 0.0, -(Z_BASE + Z_ARCH + BEVEL)], round_shape);

    let ring_count = rings.len();
    let mut vertices = Vec::with_capacity(ring_count * segs + 2);
    for ring in rings {
        vertices.extend(ring);
    }
    let front_pole_idx = vertices.len() as u32;
    vertices.push(front_pole);
    let back_pole_idx = vertices.len() as u32;
    vertices.push(back_pole);

    let mut indices = Vec::with_capacity((ring_count - 1) * segs * 6 + segs * 6);

    // Front cap fan.
    for i in 0..segs {
        let next = (i + 1) % segs;
        push_outward_tri(
            &vertices,
            &mut indices,
            front_pole_idx,
            i as u32,
            next as u32,
        );
    }

    // Intermediate quad strips.
    for r in 0..(ring_count - 1) {
        let row0 = r * segs;
        let row1 = (r + 1) * segs;
        for i in 0..segs {
            let next = (i + 1) % segs;
            let a = (row0 + i) as u32;
            let b = (row0 + next) as u32;
            let c = (row1 + next) as u32;
            let d = (row1 + i) as u32;
            push_outward_tri(&vertices, &mut indices, a, d, c);
            push_outward_tri(&vertices, &mut indices, a, c, b);
        }
    }

    // Back cap fan.
    let last_row = (ring_count - 1) * segs;
    for i in 0..segs {
        let next = (i + 1) % segs;
        push_outward_tri(
            &vertices,
            &mut indices,
            back_pole_idx,
            (last_row + next) as u32,
            (last_row + i) as u32,
        );
    }

    CrystalMeshData { vertices, indices }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crystal_meshes_match_sdf_surface_and_winding() {
        for round in [false, true] {
            let mesh = build_crystal_mesh(round);
            assert!(mesh.vertices.len() > 3000 && mesh.vertices.len() < 8000);
            assert_eq!(mesh.indices.len() % 3, 0);

            let mut max_err = 0.0f32;
            for v in &mesh.vertices {
                let err = sd_crystal_rest(v.pos, round).abs();
                max_err = max_err.max(err);
                let nlen = dot3(v.normal, v.normal).sqrt();
                assert!((nlen - 1.0).abs() < 1e-3, "non-unit normal len={nlen}");
            }
            assert!(
                max_err < 2e-4,
                "round={round} mesh drifted from sd_crystal: max_err={max_err}"
            );

            for tri in mesh.indices.chunks_exact(3) {
                let va = mesh.vertices[tri[0] as usize];
                let vb = mesh.vertices[tri[1] as usize];
                let vc = mesh.vertices[tri[2] as usize];
                let tn = cross3(sub3(vb.pos, va.pos), sub3(vc.pos, va.pos));
                let avg = add3(add3(va.normal, vb.normal), vc.normal);
                assert!(dot3(tn, avg) >= 0.0, "inward-wound triangle found");
            }
        }
    }
}
