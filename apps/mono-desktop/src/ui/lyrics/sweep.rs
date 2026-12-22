use std::sync::Arc;

use gpui_kit::*;

use super::super::lyrics_engine::LyricCharUnit;
use super::super::lyrics_stage::SharpWordTex;
use super::super::motion::PixelGrid;

pub(super) fn paint_subpixel_image(
    frame: Arc<RenderImage>,
    rel_x: f32,
    rel_y: f32,
    w: f32,
    h: f32,
    opacity: f32,
) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .opacity(opacity.clamp(0.0, 1.0))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let img_bounds = Bounds {
                        origin: point(bounds.origin.x + px(rel_x), bounds.origin.y + px(rel_y)),
                        size: size(px(w), px(h)),
                    };
                    let _ = window.paint_image(
                        img_bounds,
                        img_bounds,
                        Corners::default(),
                        frame.clone(),
                        0,
                        false,
                    );
                },
            )
            .size_full(),
        )
        .into_any_element()
}

pub(super) struct SweepMaskParams {
    pub(super) progress: f32,
    pub(super) rtl: bool,
    pub(super) motion: bool,
    pub(super) sung: f32,
    pub(super) upcoming: f32,
}

/// A single traveling lens in device pixels. Its extent depends on glyph
/// height, so a long Latin word does not swell across its entire width.
pub(super) fn sweep_mask(
    src: &RenderImage,
    w: usize,
    h: usize,
    params: SweepMaskParams,
) -> (Arc<RenderImage>, usize) {
    let SweepMaskParams {
        progress,
        rtl,
        motion,
        sung,
        upcoming,
    } = params;
    let size = src.size(0);
    let sw = size.width.0 as usize;
    let sh = size.height.0 as usize;
    let pixels = src.as_bytes(0).expect("cached lyric mask");
    let radius = (h as f32 * 0.62).min(w as f32 * 0.65).max(1.0);
    let dir = if rtl { -1.0 } else { 1.0 };
    let center = w as f32 * 0.5 + dir * (progress - 0.5) * (w as f32 + 2.0 * radius);
    let blur = (h as f32 * 0.10).round().max(1.0) as usize;
    let pad = if motion { 3 * blur + 2 } else { 0 };
    let dw = w + 2 * pad;
    let dh = h + 2 * pad;
    let mut out = vec![255; dw * dh * 4];
    let mut light = if motion {
        vec![0.0f32; dw * dh]
    } else {
        Vec::new()
    };
    let axis = |v: f32, n: usize| {
        let pos = (v * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        let lo = pos as usize;
        (lo, (lo + 1).min(n - 1), pos - lo as f32)
    };
    let inv_w = 1.0 / w as f32;
    let inv_h = 1.0 / h as f32;
    let inv_radius = 1.0 / radius;
    let glow_scale = (sung - upcoming).max(0.0) * 0.46;
    let mut cols = Vec::with_capacity(dw);
    for x in 0..dw {
        let dx = x as f32 + 0.5 - pad as f32 - center;
        let u = (dx * inv_radius).abs().min(1.0);
        let weight = if motion {
            let s = 1.0 - u * u;
            s * s
        } else {
            0.0
        };
        let inv = 1.0 / (1.0 + 0.08 * weight);
        let (x0, x1, fx) = axis((center + dx * inv) * inv_w, sw);
        let t = (0.5 - dir * dx * inv_radius).clamp(0.0, 1.0);
        let a = upcoming + (sung - upcoming) * t * t * (3.0 - 2.0 * t);
        cols.push((x0 * 4 + 3, x1 * 4 + 3, fx, inv, a, weight));
    }
    let half_dh = dh as f32 * 0.5;
    let sw_bytes = sw * 4;
    // Row-major traversal avoids column-stride cache misses across out/light/src.
    for y in 0..dh {
        let dy = y as f32 + 0.5 - half_dh;
        let (ry0, ry1, rfy) = axis(0.5 + dy * inv_h, sh);
        let r_top = &pixels[ry0 * sw_bytes..(ry0 + 1) * sw_bytes];
        let r_bot = &pixels[ry1 * sw_bytes..(ry1 + 1) * sw_bytes];
        let out_row = &mut out[y * dw * 4..(y + 1) * dw * 4];
        for (x, &(x0_i, x1_i, fx, inv, a, weight)) in cols.iter().enumerate() {
            let cov = if weight == 0.0 {
                let top = r_top[x0_i] as f32 + (r_top[x1_i] as f32 - r_top[x0_i] as f32) * fx;
                let bot = r_bot[x0_i] as f32 + (r_bot[x1_i] as f32 - r_bot[x0_i] as f32) * fx;
                top + (bot - top) * rfy
            } else {
                let (y0, y1, fy) = axis(0.5 + dy * inv * inv_h, sh);
                let top_row = &pixels[y0 * sw_bytes..(y0 + 1) * sw_bytes];
                let bot_row = &pixels[y1 * sw_bytes..(y1 + 1) * sw_bytes];
                let top =
                    top_row[x0_i] as f32 + (top_row[x1_i] as f32 - top_row[x0_i] as f32) * fx;
                let bot =
                    bot_row[x0_i] as f32 + (bot_row[x1_i] as f32 - bot_row[x0_i] as f32) * fx;
                top + (bot - top) * fy
            };
            out_row[x * 4 + 3] = (cov * a).round() as u8;
            if motion && weight > 0.0 && cov > 0.0 {
                light[y * dw + x] = cov * weight * glow_scale;
            }
        }
    }
    // Two separable box passes form a soft tent kernel. Use this frame's
    // deformed coverage so there is no delayed or offset duplicate glyph.
    if motion {
        let mut tmp = vec![0.0; light.len()];
        for _ in 0..2 {
            box_rows_transposed(&light, &mut tmp, dw, dh, blur);
            box_rows_transposed(&tmp, &mut light, dh, dw, blur);
        }
        for (pixel, glow) in out.chunks_exact_mut(4).zip(light) {
            let a = pixel[3] as f32;
            pixel[3] = (a + glow * (1.0 - a / 255.0)).round() as u8;
        }
    }
    let img = image::RgbaImage::from_raw(dw as u32, dh as u32, out).unwrap();
    (
        Arc::new(RenderImage::new(vec![image::Frame::new(img)])),
        pad,
    )
}

fn box_rows_transposed(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let norm = 1.0 / (2 * r + 1) as f32;
    for (y, row) in src.chunks_exact(w).enumerate() {
        let mut sum: f32 = row.iter().take(r).sum();
        for x in 0..w {
            if x + r < w {
                sum += row[x + r];
            }
            if x > r {
                sum -= row[x - r - 1];
            }
            dst[x * h + y] = sum * norm;
        }
    }
}

pub(super) struct KaraokeWordsCtx<'a> {
    pub(super) dpi: f32,
    pub(super) words: &'a [SharpWordTex],
    pub(super) units: &'a [LyricCharUnit],
    pub(super) t_sweep: f64,
    pub(super) is_rtl: bool,
    pub(super) reduce_motion: bool,
    pub(super) allow_emphasis: bool,
    pub(super) sung_a: f32,
    pub(super) up_a: f32,
    pub(super) combined_scale: f32,
    pub(super) pivot_x: f32,
    pub(super) pivot_y: f32,
    pub(super) origin_x: f32,
    pub(super) screen_y: f32,
}

pub(super) fn push_gpu_karaoke_words(
    layers: &mut Vec<AnyElement>,
    retired: &mut Vec<Arc<RenderImage>>,
    ctx: KaraokeWordsCtx<'_>,
) {
    let KaraokeWordsCtx {
        dpi,
        words,
        units,
        t_sweep,
        is_rtl,
        reduce_motion,
        allow_emphasis,
        sung_a,
        up_a,
        combined_scale,
        pivot_x,
        pivot_y,
        origin_x,
        screen_y,
    } = ctx;
    let grid = PixelGrid::new(dpi);

    for word in words {
        let Some(cu) = units.get(word.unit_idx) else {
            continue;
        };
        let prog = cu.sweep_progress(t_sweep);
        let cx_local = word.x_dip + word.w_dip * 0.5;
        let cy_local = word.y_dip + word.h_dip * 0.5;
        let cx_line = origin_x + pivot_x + (cx_local - pivot_x) * combined_scale;
        let cy_line = screen_y + pivot_y + (cy_local - pivot_y) * combined_scale;
        let horizontal = grid.centered(cx_line, word.w_dip * combined_scale);
        let vertical = grid.centered(cy_line, word.h_dip * combined_scale);
        let (x, y) = (horizontal.origin, vertical.origin);
        let (w, h) = (horizontal.extent, vertical.extent);
        if prog <= 0.0 || prog >= 1.0 {
            layers.push(paint_subpixel_image(
                word.img.clone(),
                x,
                y,
                w,
                h,
                if prog >= 1.0 { sung_a } else { up_a },
            ));
            continue;
        }
        let (img, pad) = sweep_mask(
            &word.img,
            (w * dpi).round() as usize,
            (h * dpi).round() as usize,
            SweepMaskParams {
                progress: prog,
                rtl: is_rtl,
                motion: allow_emphasis && !reduce_motion,
                sung: sung_a,
                upcoming: up_a,
            },
        );
        retired.push(img.clone());
        let pad = pad as f32 / dpi;
        layers.push(paint_subpixel_image(
            img,
            x - pad,
            y - pad,
            w + 2.0 * pad,
            h + 2.0 * pad,
            1.0,
        ));
    }
}
