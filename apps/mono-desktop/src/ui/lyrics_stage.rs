//! Cached text masks and GPU depth-of-field blur for the lyrics stage.
//! The foreground sweep and glow share the same sharp mask in lyrics.rs.

use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};
use std::sync::Arc;

use cosmic_text::{
    Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent, Weight, Wrap,
};
use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};

use super::lyrics_engine::{
    BG_VOCALS_TOP_SPACING, LyricCharUnit, PreparedLine, PreparedLyrics, is_cjk_char,
};

pub const LINE_PAD_DIP: f32 = 48.0;
const BLUR_CACHE_CAP: usize = 96;
const SHARP_LINE_CACHE_CAP: usize = 48;
const SHARP_WORDS_CACHE_CAP: usize = 24;
/// Downsampled scale for inactive Gaussian bokeh (indistinguishable at sigma >= 2.0, 9× cheaper).
const BLUR_SCALE: f32 = 0.50;
/// Small DIP margin around each cached HiDPI word/line texture so GPU bilinear scaling never clips edges.
const SHARP_PAD_DIP: f32 = 4.0;

#[derive(Clone, Copy)]
pub struct SharpLineOptions {
    pub vocal_max_w: f32,
    pub base_font_sz: f32,
    pub dpi_scale: f32,
    pub show_tr: bool,
    pub show_rm: bool,
}

#[derive(Clone)]
pub struct SharpLineTex {
    pub img: Arc<RenderImage>,
    pub pad_dip: f32,
    pub dip_w: f32,
    pub dip_h: f32,
}

#[derive(Clone)]
pub struct SharpWordTex {
    pub unit_idx: usize,
    pub x_dip: f32,
    pub y_dip: f32,
    pub w_dip: f32,
    pub h_dip: f32,
    pub img: Arc<RenderImage>,
}

#[derive(Clone)]
pub struct SharpWordsLine {
    pub main_words: Vec<SharpWordTex>,
    pub bg_words: Vec<SharpWordTex>,
    pub sub_tex: Option<SharpLineTex>,
}

#[inline]
fn snap_dim(v: f32, step: u32, min_v: u32, max_v: u32) -> u32 {
    let raw = (v.ceil() as u32).clamp(min_v, max_v);
    raw.div_ceil(step) * step
}

/// Quantize continuous blur sigma into 4 gentle optical bokeh tiers so distant lines
/// stay softly legible instead of turning into muddy blobs, with zero rebake churn.
#[inline]
pub fn quantize_blur_sigma(sigma_dip: f32) -> u8 {
    if sigma_dip < 0.70 {
        0
    } else if sigma_dip < 1.9 {
        1 // 1.3 DIP subtle near defocus
    } else if sigma_dip < 2.9 {
        2 // 2.3 DIP gentle mid bokeh
    } else if sigma_dip < 3.9 {
        3 // 3.4 DIP soft far bokeh
    } else {
        4 // 4.4 DIP airy distant bokeh
    }
}

#[inline]
fn tier_to_sigma_dip(tier: u8) -> f32 {
    match tier {
        1 => 1.3,
        2 => 2.3,
        3 => 3.4,
        4 => 4.4,
        _ => 0.0,
    }
}

#[derive(Clone)]
struct GlyphMask {
    w: usize,
    h: usize,
    left: i32,
    top: i32,
    alpha: Vec<u8>,
}

/// Pre-shaped & pre-rasterized low-res glyph (at `BLUR_SCALE` = 0.5×) for fast bokeh & bloom.
#[derive(Clone)]
struct PlacedGlyph {
    x: f32,
    y: f32,
    w: f32,
    unit_idx: Option<usize>,
    is_whitespace: bool,
    unit_x0: f32,
    unit_x1: f32,
    mask: GlyphMask,
}

#[derive(Clone)]
struct SectionLayout {
    glyphs: Vec<PlacedGlyph>,
    dy: f32,
}

struct CachedLineLayout {
    main: SectionLayout,
    bg: Option<SectionLayout>,
    romaji: Option<SectionLayout>,
    trans: Option<SectionLayout>,
    total_h_dip: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct LayoutKey {
    content_hash: u64,
    max_w_q: u16,
    base_fs_q: u16,
    show_tr: bool,
    show_rm: bool,
    font_hash: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BlurCacheKey {
    content_hash: u64,
    line_idx: usize,
    max_w_q: u16,
    base_fs_q: u16,
    show_tr: bool,
    show_rm: bool,
    sigma_tier: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SharpCacheKey {
    content_hash: u64,
    line_idx: usize,
    max_w_q: u16,
    base_fs_q: u16,
    dpi_q: u16,
    show_tr: bool,
    show_rm: bool,
}

pub struct LyricsStage {
    font_system: FontSystem,
    swash: SwashCache,
    cjk_family: Option<String>,
    latin_family: Option<String>,
    layout_key: Option<LayoutKey>,
    layouts: Vec<CachedLineLayout>,
    blur_cache: HashMap<BlurCacheKey, (Arc<RenderImage>, f32, f32)>,
    blur_order: Vec<BlurCacheKey>,
    sharp_line_cache: HashMap<SharpCacheKey, SharpLineTex>,
    sharp_line_order: Vec<SharpCacheKey>,
    sharp_words_cache: HashMap<SharpCacheKey, Arc<SharpWordsLine>>,
    sharp_words_order: Vec<SharpCacheKey>,
    scratch_src: Vec<u8>,
    scratch_tmp: Vec<f32>,
}

impl Default for LyricsStage {
    fn default() -> Self {
        Self::new()
    }
}

fn find_first_installed_family(font_system: &FontSystem, candidates: &[&str]) -> Option<String> {
    let db = font_system.db();
    for &cand in candidates {
        let found = db.faces().any(|face| {
            face.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(cand))
        });
        if found {
            return Some(cand.to_string());
        }
    }
    None
}

impl LyricsStage {
    pub fn new() -> Self {
        let font_system = FontSystem::new();
        let cjk_family = find_first_installed_family(
            &font_system,
            &[
                "PingFang SC",
                "苹方-简",
                "PingFang TC",
                "PingFang HK",
                "Hiragino Sans GB",
                "Noto Sans SC",
                "Source Han Sans SC",
                "MiSans",
                "HarmonyOS Sans SC",
                "Microsoft YaHei UI",
                // Windows 7 only ships the non-UI family.
                "Microsoft YaHei",
            ],
        );
        let latin_family = find_first_installed_family(
            &font_system,
            &[
                "SF Pro Display",
                "SF Pro Text",
                "SF Pro",
                "PingFang SC",
                "苹方-简",
                "Inter",
                "Noto Sans SC",
                "Segoe UI",
            ],
        );
        log::info!(
            "lyrics font chain resolved: latin={:?}, cjk={:?}",
            latin_family,
            cjk_family
        );
        Self {
            font_system,
            swash: SwashCache::new(),
            cjk_family,
            latin_family,
            layout_key: None,
            layouts: Vec::new(),
            blur_cache: HashMap::new(),
            blur_order: Vec::new(),
            sharp_line_cache: HashMap::new(),
            sharp_line_order: Vec::new(),
            sharp_words_cache: HashMap::new(),
            sharp_words_order: Vec::new(),
            scratch_src: Vec::new(),
            scratch_tmp: Vec::new(),
        }
    }

    /// Best Apple Music-style font family installed on this system.
    #[allow(dead_code)]
    pub fn primary_font_family(&self) -> Option<&str> {
        self.cjk_family.as_deref().or(self.latin_family.as_deref())
    }

    pub fn clear_cache(&mut self, retired: &mut Vec<Arc<RenderImage>>) {
        for (_, (img, _, _)) in self.blur_cache.drain() {
            retired.push(img);
        }
        self.blur_order.clear();
        for (_, tex) in self.sharp_line_cache.drain() {
            retired.push(tex.img);
        }
        self.sharp_line_order.clear();
        for (_, wl) in self.sharp_words_cache.drain() {
            for w in &wl.main_words {
                retired.push(w.img.clone());
            }
            for w in &wl.bg_words {
                retired.push(w.img.clone());
            }
            if let Some(ref st) = wl.sub_tex {
                retired.push(st.img.clone());
            }
        }
        self.sharp_words_order.clear();
    }

    pub fn line_heights(&self) -> impl Iterator<Item = f32> + '_ {
        self.layouts.iter().map(|l| l.total_h_dip)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ensure_layouts(
        &mut self,
        lyrics: &PreparedLyrics,
        font_family: &str,
        vocal_max_w: f32,
        base_font_sz: f32,
        show_tr: bool,
        show_rm: bool,
        retired: &mut Vec<Arc<RenderImage>>,
    ) {
        let mut fh = std::collections::hash_map::DefaultHasher::new();
        font_family.hash(&mut fh);
        let key = LayoutKey {
            content_hash: lyrics.content_hash,
            max_w_q: vocal_max_w.round().clamp(120.0, 2400.0) as u16,
            base_fs_q: (base_font_sz * 2.0).round().clamp(24.0, 200.0) as u16,
            show_tr,
            show_rm,
            font_hash: fh.finish(),
        };
        if self.layout_key == Some(key) && self.layouts.len() == lyrics.lines.len() {
            return;
        }
        self.clear_cache(retired);
        self.layouts.clear();
        self.layouts.reserve(lyrics.lines.len());

        // Shape at `BLUR_SCALE` (0.5×) — exact metrics in DIPs (`h / BLUR_SCALE`) and tiny masks!
        let s = BLUR_SCALE;
        let font_scale = (base_font_sz / 38.0).clamp(0.75, 1.55);
        let bg_font_sz = (base_font_sz * 0.67).clamp(18.0, 38.0);
        let rom_font_sz = (base_font_sz * 0.46).clamp(12.5, 24.0);
        let trans_font_sz = (base_font_sz * 0.50).clamp(14.0, 28.0);
        let bg_gap = (BG_VOCALS_TOP_SPACING * font_scale).clamp(4.0, 14.0) * s;
        let rom_gap = (5.0 * font_scale).clamp(3.0, 10.0) * s;
        let tr_gap = (8.0 * font_scale).clamp(5.0, 14.0) * s;
        let max_w_px = (vocal_max_w * s).max(40.0);

        for line in &lyrics.lines {
            let align_right = line.is_duet_secondary || line.is_rtl;
            let main_txt = if line.text.is_empty() {
                " "
            } else {
                &line.text
            };
            let (main_sec, main_h) = self.shape_section(
                main_txt,
                base_font_sz * s,
                base_font_sz * 1.16 * s,
                Weight::BOLD,
                max_w_px,
                align_right,
                0.0,
                if line.has_word_sync {
                    Some(&line.units)
                } else {
                    None
                },
            );

            let mut cur_y = main_h;
            let bg = line.bg_text.as_deref().map(|bg_t| {
                let dy = cur_y + bg_gap;
                let (sec, bh) = self.shape_section(
                    bg_t,
                    bg_font_sz * s,
                    bg_font_sz * 1.24 * s,
                    Weight::BOLD,
                    max_w_px,
                    align_right,
                    dy,
                    None,
                );
                cur_y = dy + bh;
                sec
            });

            let romaji = if show_rm {
                line.romaji
                    .as_deref()
                    .map(str::trim)
                    .filter(|st| !st.is_empty())
                    .map(|rm| {
                        let dy = cur_y + rom_gap;
                        let (sec, rh) = self.shape_section(
                            rm,
                            rom_font_sz * s,
                            rom_font_sz * 1.28 * s,
                            Weight::MEDIUM,
                            max_w_px,
                            align_right,
                            dy,
                            None,
                        );
                        cur_y = dy + rh;
                        sec
                    })
            } else {
                None
            };

            let trans = if show_tr {
                line.translation
                    .as_deref()
                    .map(str::trim)
                    .filter(|st| !st.is_empty())
                    .map(|tr| {
                        let dy = cur_y + tr_gap;
                        let (sec, th) = self.shape_section(
                            tr,
                            trans_font_sz * s,
                            trans_font_sz * 1.28 * s,
                            Weight::SEMIBOLD,
                            max_w_px,
                            align_right,
                            dy,
                            None,
                        );
                        cur_y = dy + th;
                        sec
                    })
            } else {
                None
            };

            self.layouts.push(CachedLineLayout {
                main: main_sec,
                bg,
                romaji,
                trans,
                total_h_dip: cur_y.max(main_h) / s,
            });
        }
        self.layout_key = Some(key);
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_section(
        &mut self,
        text: &str,
        font_size_px: f32,
        line_height_px: f32,
        weight: Weight,
        max_w_px: f32,
        align_right: bool,
        dy_px: f32,
        units: Option<&[LyricCharUnit]>,
    ) -> (SectionLayout, f32) {
        let mut buf = Buffer::new(
            &mut self.font_system,
            Metrics::new(font_size_px, line_height_px),
        );
        buf.set_wrap(Wrap::WordOrGlyph);
        buf.set_size(Some(max_w_px.max(40.0)), None);

        let latin_fam = self
            .latin_family
            .as_deref()
            .map(Family::Name)
            .unwrap_or(Family::SansSerif);
        let cjk_fam = self
            .cjk_family
            .as_deref()
            .map(Family::Name)
            .unwrap_or(Family::SansSerif);
        let default_attrs = Attrs::new().family(cjk_fam).weight(weight);
        let latin_attrs = Attrs::new().family(latin_fam).weight(weight);
        let cjk_attrs = Attrs::new().family(cjk_fam).weight(weight);
        let align = if align_right {
            Some(cosmic_text::Align::Right)
        } else {
            Some(cosmic_text::Align::Left)
        };

        let mut spans: Vec<(&str, Attrs<'_>)> = Vec::new();
        let mut span_start = 0usize;
        let mut cur_is_cjk: Option<bool> = None;
        for (idx, ch) in text.char_indices() {
            let ch_cjk = is_cjk_char(ch);
            match cur_is_cjk {
                None => cur_is_cjk = Some(ch_cjk),
                Some(prev) if prev != ch_cjk && !ch.is_whitespace() => {
                    spans.push((
                        &text[span_start..idx],
                        if prev {
                            cjk_attrs.clone()
                        } else {
                            latin_attrs.clone()
                        },
                    ));
                    span_start = idx;
                    cur_is_cjk = Some(ch_cjk);
                }
                _ => {}
            }
        }
        if span_start < text.len() {
            let is_c = cur_is_cjk.unwrap_or(false);
            spans.push((
                &text[span_start..],
                if is_c { cjk_attrs } else { latin_attrs },
            ));
        }
        if spans.is_empty() {
            buf.set_text(text, &default_attrs, Shaping::Advanced, align);
        } else {
            buf.set_rich_text(spans, &default_attrs, Shaping::Advanced, align);
        }
        buf.shape_until_scroll(&mut self.font_system, false);

        let unit_byte_ranges: Vec<(usize, usize)> = units
            .map(|us| {
                let utf16_to_byte = build_utf16_to_byte(text);
                us.iter()
                    .map(|u| {
                        let s = lookup_byte(&utf16_to_byte, u.utf16_start as usize);
                        let e = lookup_byte(
                            &utf16_to_byte,
                            u.utf16_start.saturating_add(u.utf16_len) as usize,
                        );
                        (s, e)
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut glyphs = Vec::new();
        let mut max_bottom = line_height_px;
        let mut prev_unit: Option<usize> = None;

        for run in buf.layout_runs() {
            let line_top = run.line_top;
            let line_y = run.line_y;
            max_bottom = max_bottom.max(line_top + run.line_height);

            for g in run.glyphs.iter() {
                let physical = g.physical((0.0, line_y), 1.0);
                let Some(img) = self
                    .swash
                    .get_image(&mut self.font_system, physical.cache_key)
                else {
                    continue;
                };
                if img.placement.width == 0 || img.placement.height == 0 {
                    let byte_idx = g.start;
                    if let Some(u_idx) = unit_byte_ranges
                        .iter()
                        .position(|&(s, e)| byte_idx >= s && byte_idx < e)
                    {
                        prev_unit = Some(u_idx);
                    }
                    continue;
                }
                let alpha = match img.content {
                    SwashContent::Mask => img.data.clone(),
                    SwashContent::SubpixelMask => img
                        .data
                        .chunks_exact(4)
                        .map(|p| ((p[0] as u16 + p[1] as u16 + p[2] as u16) / 3) as u8)
                        .collect(),
                    SwashContent::Color => img.data.chunks_exact(4).map(|p| p[3]).collect(),
                };
                let mask = GlyphMask {
                    w: img.placement.width as usize,
                    h: img.placement.height as usize,
                    left: img.placement.left,
                    top: img.placement.top,
                    alpha,
                };
                let (unit_idx, is_ws) = if units.is_some() {
                    let byte_idx = g.start;
                    if let Some(u_idx) = unit_byte_ranges
                        .iter()
                        .position(|&(s, e)| byte_idx >= s && byte_idx < e)
                    {
                        prev_unit = Some(u_idx);
                        (Some(u_idx), false)
                    } else {
                        (prev_unit, true)
                    }
                } else {
                    (None, false)
                };
                glyphs.push(PlacedGlyph {
                    x: physical.x as f32,
                    y: physical.y as f32,
                    w: g.w.max(1.0),
                    unit_idx,
                    is_whitespace: is_ws,
                    unit_x0: physical.x as f32,
                    unit_x1: physical.x as f32 + g.w.max(1.0),
                    mask,
                });
            }
        }

        if units.is_some() {
            let mut bounds: HashMap<(usize, i32), (f32, f32)> = HashMap::new();
            for g in &glyphs {
                if let Some(ui) = g.unit_idx
                    && !g.is_whitespace
                {
                    let row_key = (g.y * 0.25).round() as i32;
                    let entry = bounds.entry((ui, row_key)).or_insert((g.x, g.x + g.w));
                    entry.0 = entry.0.min(g.x);
                    entry.1 = entry.1.max(g.x + g.w);
                }
            }
            for g in &mut glyphs {
                if let Some(ui) = g.unit_idx
                    && !g.is_whitespace
                {
                    let row_key = (g.y * 0.25).round() as i32;
                    if let Some(&(x0, x1)) = bounds.get(&(ui, row_key)) {
                        g.unit_x0 = x0;
                        g.unit_x1 = x1;
                    }
                }
            }
        }

        (SectionLayout { glyphs, dy: dy_px }, max_bottom)
    }

    /// Fetch or bake a cached blurred bokeh bitmap (`0.5×` scale) for an inactive line.
    ///
    /// Returns `(image, dip_w, dip_h, did_bake)`. When `allow_bake == false` and the
    /// exact tier isn't cached yet, returns any previously cached tier for the same line
    /// (zero GPU work!) or `None` (caller renders crisp GPUI text for 1 frame).
    #[allow(clippy::too_many_arguments)]
    pub fn get_or_bake_blurred_line(
        &mut self,
        idx: usize,
        vocal_max_w: f32,
        sigma_dip: f32,
        allow_bake: bool,
        retired: &mut Vec<Arc<RenderImage>>,
    ) -> Option<(Arc<RenderImage>, f32, f32, bool)> {
        let tier = quantize_blur_sigma(sigma_dip);
        if tier == 0 {
            return None;
        }
        let lk = self.layout_key?;
        let cl = self.layouts.get(idx)?;
        let cache_key = BlurCacheKey {
            content_hash: lk.content_hash,
            line_idx: idx,
            max_w_q: lk.max_w_q,
            base_fs_q: lk.base_fs_q,
            show_tr: lk.show_tr,
            show_rm: lk.show_rm,
            sigma_tier: tier,
        };
        if let Some((img, dw, dh)) = self.blur_cache.get(&cache_key) {
            return Some((img.clone(), *dw, *dh, false));
        }
        if !allow_bake {
            // Reuse any adjacent cached blur tier for this line to avoid GPU burst.
            for alt_tier in [tier.saturating_sub(1), tier + 1, 1, 2, 3, 4] {
                if alt_tier == 0 || alt_tier > 4 {
                    continue;
                }
                let alt_key = BlurCacheKey {
                    sigma_tier: alt_tier,
                    ..cache_key
                };
                if let Some((img, dw, dh)) = self.blur_cache.get(&alt_key) {
                    return Some((img.clone(), *dw, *dh, false));
                }
            }
            return None;
        }

        let s = BLUR_SCALE;
        let pad_px = LINE_PAD_DIP * s;
        let w = snap_dim((vocal_max_w + LINE_PAD_DIP * 2.0) * s, 32, 64, 1024);
        let h = snap_dim((cl.total_h_dip + LINE_PAD_DIP * 2.0) * s, 16, 48, 512);
        let sigma_px = tier_to_sigma_dip(tier) * s;

        let px_count = (w as usize) * (h as usize);
        self.scratch_src.clear();
        self.scratch_src.resize(px_count, 0);

        // Bake at full white alpha (1.0) so GPUI controls opacity dynamically via `.opacity(...)`
        // without EVER needing to rebake when distance/hover/edge-fade opacity changes!
        // Run exact separable Gaussian blur on the tiny 0.5× alpha mask's dirty rect so we
        // never lock `gpu_fx::ENGINE` or block the UI thread on GPU readback while crystal_cover
        // or backdrop flow frames are rendering on background threads.
        let mut bounds: Option<(usize, usize, usize, usize)> = None;
        let buf = &mut self.scratch_src;
        blit_section_alpha(buf, w, h, &cl.main, pad_px, pad_px, 1.0, &mut bounds);
        if let Some(ref bg) = cl.bg {
            blit_section_alpha(buf, w, h, bg, pad_px, pad_px, 0.78, &mut bounds);
        }
        if let Some(ref rm) = cl.romaji {
            blit_section_alpha(buf, w, h, rm, pad_px, pad_px, 0.62, &mut bounds);
        }
        if let Some(ref tr) = cl.trans {
            blit_section_alpha(buf, w, h, tr, pad_px, pad_px, 0.76, &mut bounds);
        }

        let bgra = separable_gaussian_white_bgra(
            &self.scratch_src,
            &mut self.scratch_tmp,
            w,
            h,
            sigma_px,
            bounds,
        );
        let image = RgbaImage::from_raw(w, h, bgra)?;
        let arc = Arc::new(RenderImage::new(vec![Frame::new(image)]));
        let dip_w = w as f32 / s;
        let dip_h = h as f32 / s;

        if self.blur_cache.len() >= BLUR_CACHE_CAP
            && let Some(evict) = self.blur_order.first().copied()
        {
            self.blur_order.remove(0);
            if let Some((old, _, _)) = self.blur_cache.remove(&evict) {
                retired.push(old);
            }
        }
        self.blur_cache
            .insert(cache_key, (arc.clone(), dip_w, dip_h));
        self.blur_order.push(cache_key);
        Some((arc, dip_w, dip_h, true))
    }

    pub fn get_or_bake_sharp_line(
        &mut self,
        idx: usize,
        line: &PreparedLine,
        opts: SharpLineOptions,
        retired: &mut Vec<Arc<RenderImage>>,
    ) -> Option<SharpLineTex> {
        let SharpLineOptions {
            vocal_max_w,
            base_font_sz,
            dpi_scale,
            show_tr,
            show_rm,
        } = opts;
        let lk = self.layout_key?;
        let crisp_scale = (dpi_scale.clamp(1.0, 3.0) * 1.15).clamp(1.5, 3.0);
        let dpi_q = (crisp_scale * 100.0).round() as u16;
        let cache_key = SharpCacheKey {
            content_hash: lk.content_hash,
            line_idx: idx,
            max_w_q: lk.max_w_q,
            base_fs_q: lk.base_fs_q,
            dpi_q,
            show_tr,
            show_rm,
        };
        if let Some(hit) = self.sharp_line_cache.get(&cache_key) {
            return Some(hit.clone());
        }

        let (main_sec, bg_sec, rm_sec, tr_sec, total_h_px) = self.shape_line_sections(
            line,
            vocal_max_w,
            base_font_sz,
            crisp_scale,
            show_tr,
            show_rm,
            false,
        );
        let pad_px = SHARP_PAD_DIP * crisp_scale;
        let w = ((vocal_max_w * crisp_scale + pad_px * 2.0).ceil() as u32).clamp(16, 4096);
        let h = ((total_h_px + pad_px * 2.0).ceil() as u32).clamp(16, 2048);
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        blit_section_bgra_white(&mut bgra, w, h, &main_sec, pad_px, pad_px, 1.0);
        if let Some(ref bg) = bg_sec {
            blit_section_bgra_white(&mut bgra, w, h, bg, pad_px, pad_px, 0.78);
        }
        if let Some(ref rm) = rm_sec {
            blit_section_bgra_white(&mut bgra, w, h, rm, pad_px, pad_px, 0.62);
        }
        if let Some(ref tr) = tr_sec {
            blit_section_bgra_white(&mut bgra, w, h, tr, pad_px, pad_px, 0.76);
        }
        let image = RgbaImage::from_raw(w, h, bgra)?;
        let tex = SharpLineTex {
            img: Arc::new(RenderImage::new(vec![Frame::new(image)])),
            pad_dip: SHARP_PAD_DIP,
            dip_w: w as f32 / crisp_scale,
            dip_h: h as f32 / crisp_scale,
        };
        if self.sharp_line_cache.len() >= SHARP_LINE_CACHE_CAP
            && let Some(evict) = self.sharp_line_order.first().copied()
        {
            self.sharp_line_order.remove(0);
            if let Some(old) = self.sharp_line_cache.remove(&evict) {
                retired.push(old.img);
            }
        }
        self.sharp_line_cache.insert(cache_key, tex.clone());
        self.sharp_line_order.push(cache_key);
        Some(tex)
    }

    /// Fetch or bake HiDPI per-word textures (`dpi * 1.15` supersampling) for an active
    /// word-synced lyric line so every word scales in-place (`1.0 -> 1.06` normal,
    /// `1.0 -> 1.14` sustained) via GPU bilinear filtering with ZERO hinting jitter!
    #[allow(clippy::too_many_arguments)]
    pub fn get_or_bake_sharp_words(
        &mut self,
        idx: usize,
        line: &PreparedLine,
        vocal_max_w: f32,
        base_font_sz: f32,
        dpi_scale: f32,
        show_tr: bool,
        show_rm: bool,
        retired: &mut Vec<Arc<RenderImage>>,
    ) -> Option<Arc<SharpWordsLine>> {
        let lk = self.layout_key?;
        let crisp_scale = (dpi_scale.clamp(1.0, 3.0) * 1.15).clamp(1.5, 3.0);
        let dpi_q = (crisp_scale * 100.0).round() as u16;
        let cache_key = SharpCacheKey {
            content_hash: lk.content_hash,
            line_idx: idx,
            max_w_q: lk.max_w_q,
            base_fs_q: lk.base_fs_q,
            dpi_q,
            show_tr,
            show_rm,
        };
        if let Some(hit) = self.sharp_words_cache.get(&cache_key) {
            return Some(hit.clone());
        }

        let (main_sec, bg_sec, rm_sec, tr_sec, total_h_px) = self.shape_line_sections(
            line,
            vocal_max_w,
            base_font_sz,
            crisp_scale,
            show_tr,
            show_rm,
            true,
        );
        let main_words = pack_section_words(&main_sec, crisp_scale);
        let bg_words = if let Some(ref bg) = bg_sec
            && !line.bg_units.is_empty()
        {
            pack_section_words(bg, crisp_scale)
        } else {
            Vec::new()
        };

        // Pack remaining secondary text (un-synced bg + romaji + translation) into 1 crisp texture.
        let has_sub =
            (bg_sec.is_some() && line.bg_units.is_empty()) || rm_sec.is_some() || tr_sec.is_some();
        let sub_tex = if has_sub {
            let pad_px = SHARP_PAD_DIP * crisp_scale;
            let w = ((vocal_max_w * crisp_scale + pad_px * 2.0).ceil() as u32).clamp(16, 4096);
            let h = ((total_h_px + pad_px * 2.0).ceil() as u32).clamp(16, 2048);
            let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
            if line.bg_units.is_empty()
                && let Some(ref bg) = bg_sec
            {
                blit_section_bgra_white(&mut bgra, w, h, bg, pad_px, pad_px, 0.78);
            }
            if let Some(ref rm) = rm_sec {
                blit_section_bgra_white(&mut bgra, w, h, rm, pad_px, pad_px, 0.62);
            }
            if let Some(ref tr) = tr_sec {
                blit_section_bgra_white(&mut bgra, w, h, tr, pad_px, pad_px, 0.76);
            }
            RgbaImage::from_raw(w, h, bgra).map(|image| SharpLineTex {
                img: Arc::new(RenderImage::new(vec![Frame::new(image)])),
                pad_dip: SHARP_PAD_DIP,
                dip_w: w as f32 / crisp_scale,
                dip_h: h as f32 / crisp_scale,
            })
        } else {
            None
        };

        let wl = Arc::new(SharpWordsLine {
            main_words,
            bg_words,
            sub_tex,
        });
        if self.sharp_words_cache.len() >= SHARP_WORDS_CACHE_CAP
            && let Some(evict) = self.sharp_words_order.first().copied()
        {
            self.sharp_words_order.remove(0);
            if let Some(old) = self.sharp_words_cache.remove(&evict) {
                for w in &old.main_words {
                    retired.push(w.img.clone());
                }
                for w in &old.bg_words {
                    retired.push(w.img.clone());
                }
                if let Some(ref st) = old.sub_tex {
                    retired.push(st.img.clone());
                }
            }
        }
        self.sharp_words_cache.insert(cache_key, wl.clone());
        self.sharp_words_order.push(cache_key);
        Some(wl)
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_line_sections(
        &mut self,
        line: &PreparedLine,
        vocal_max_w: f32,
        base_font_sz: f32,
        s: f32,
        show_tr: bool,
        show_rm: bool,
        include_units: bool,
    ) -> (
        SectionLayout,
        Option<SectionLayout>,
        Option<SectionLayout>,
        Option<SectionLayout>,
        f32,
    ) {
        let font_scale = (base_font_sz / 38.0).clamp(0.75, 1.55);
        let bg_font_sz = (base_font_sz * 0.67).clamp(18.0, 38.0);
        let rom_font_sz = (base_font_sz * 0.46).clamp(12.5, 24.0);
        let trans_font_sz = (base_font_sz * 0.50).clamp(14.0, 28.0);
        let bg_gap = (BG_VOCALS_TOP_SPACING * font_scale).clamp(4.0, 14.0) * s;
        let rom_gap = (5.0 * font_scale).clamp(3.0, 10.0) * s;
        let tr_gap = (8.0 * font_scale).clamp(5.0, 14.0) * s;
        let max_w_px = (vocal_max_w * s).max(40.0);
        let align_right = line.is_duet_secondary || line.is_rtl;
        let main_txt = if line.text.is_empty() {
            " "
        } else {
            &line.text
        };
        let (main_sec, main_h) = self.shape_section(
            main_txt,
            base_font_sz * s,
            base_font_sz * 1.16 * s,
            Weight::BOLD,
            max_w_px,
            align_right,
            0.0,
            if include_units && line.has_word_sync {
                Some(&line.units)
            } else {
                None
            },
        );
        let mut cur_y = main_h;
        let bg_sec = line.bg_text.as_deref().map(|bg_t| {
            let dy = cur_y + bg_gap;
            let (sec, bh) = self.shape_section(
                bg_t,
                bg_font_sz * s,
                bg_font_sz * 1.24 * s,
                Weight::BOLD,
                max_w_px,
                align_right,
                dy,
                if include_units && !line.bg_units.is_empty() {
                    Some(&line.bg_units)
                } else {
                    None
                },
            );
            cur_y = dy + bh;
            sec
        });
        let rm_sec = if show_rm {
            line.romaji
                .as_deref()
                .map(str::trim)
                .filter(|st| !st.is_empty())
                .map(|rm| {
                    let dy = cur_y + rom_gap;
                    let (sec, rh) = self.shape_section(
                        rm,
                        rom_font_sz * s,
                        rom_font_sz * 1.28 * s,
                        Weight::MEDIUM,
                        max_w_px,
                        align_right,
                        dy,
                        None,
                    );
                    cur_y = dy + rh;
                    sec
                })
        } else {
            None
        };
        let tr_sec = if show_tr {
            line.translation
                .as_deref()
                .map(str::trim)
                .filter(|st| !st.is_empty())
                .map(|tr| {
                    let dy = cur_y + tr_gap;
                    let (sec, th) = self.shape_section(
                        tr,
                        trans_font_sz * s,
                        trans_font_sz * 1.28 * s,
                        Weight::SEMIBOLD,
                        max_w_px,
                        align_right,
                        dy,
                        None,
                    );
                    cur_y = dy + th;
                    sec
                })
        } else {
            None
        };
        (main_sec, bg_sec, rm_sec, tr_sec, cur_y.max(main_h))
    }
}

/// Blit a shaped section into a straight-alpha white BGRA8 buffer (`[255, 255, 255, a]`).
#[allow(clippy::too_many_arguments)]
fn blit_section_bgra_white(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    sec: &SectionLayout,
    pad_x: f32,
    pad_y: f32,
    alpha: f32,
) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.004 {
        return;
    }
    let dw = dst_w as i32;
    let dh = dst_h as i32;
    let row_bytes = (dw as usize) * 4;
    for g in &sec.glyphs {
        let ox = (pad_x + g.x + g.mask.left as f32).round() as i32;
        let oy = (pad_y + sec.dy + g.y - g.mask.top as f32).round() as i32;
        for my in 0..g.mask.h as i32 {
            let dy = oy + my;
            if dy < 0 || dy >= dh {
                continue;
            }
            let srow = (my as usize) * g.mask.w;
            let drow = (dy as usize) * row_bytes;
            for mx in 0..g.mask.w as i32 {
                let dx = ox + mx;
                if dx < 0 || dx >= dw {
                    continue;
                }
                let cov = g.mask.alpha[srow + mx as usize];
                if cov == 0 {
                    continue;
                }
                let src = (cov as f32 / 255.0) * a;
                let base = drow + (dx as usize) * 4;
                let prev = dst[base + 3] as f32 / 255.0;
                let out_a = ((src + prev * (1.0 - src)).clamp(0.0, 1.0) * 255.0).round() as u8;
                dst[base] = 255;
                dst[base + 1] = 255;
                dst[base + 2] = 255;
                dst[base + 3] = out_a;
            }
        }
    }
}

/// Group glyphs by `(unit_idx, wrapped_row)` and pack each word into its own tight
/// HiDPI straight-alpha white BGRA8 `RenderImage` with exact DIP coordinates.
fn pack_section_words(sec: &SectionLayout, s: f32) -> Vec<SharpWordTex> {
    let mut groups: HashMap<(usize, i32), Vec<usize>> = HashMap::new();
    let mut order: Vec<(usize, i32)> = Vec::new();
    for (gi, g) in sec.glyphs.iter().enumerate() {
        let Some(u_idx) = g.unit_idx else { continue };
        let row_key = (g.y * 0.25).round() as i32;
        let key = (u_idx, row_key);
        if let Some(list) = groups.get_mut(&key) {
            list.push(gi);
        } else {
            order.push(key);
            groups.insert(key, vec![gi]);
        }
    }
    let pad_px = (2.0 * s).ceil() as i32;
    let mut out = Vec::with_capacity(order.len());
    for key in order {
        let Some(indices) = groups.get(&key) else {
            continue;
        };
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for &gi in indices {
            let g = &sec.glyphs[gi];
            let gx0 = (g.x + g.mask.left as f32).floor() as i32;
            let gy0 = (sec.dy + g.y - g.mask.top as f32).floor() as i32;
            let gx1 = gx0 + g.mask.w as i32;
            let gy1 = gy0 + g.mask.h as i32;
            min_x = min_x.min(gx0);
            min_y = min_y.min(gy0);
            max_x = max_x.max(gx1);
            max_y = max_y.max(gy1);
        }
        if min_x >= max_x || min_y >= max_y {
            continue;
        }
        let bx0 = min_x - pad_px;
        let by0 = min_y - pad_px;
        let w = ((max_x - min_x + pad_px * 2) as u32).clamp(2, 2048);
        let h = ((max_y - min_y + pad_px * 2) as u32).clamp(2, 1024);
        let row_bytes = (w as usize) * 4;
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        for &gi in indices {
            let g = &sec.glyphs[gi];
            let ox = (g.x + g.mask.left as f32).round() as i32 - bx0;
            let oy = (sec.dy + g.y - g.mask.top as f32).round() as i32 - by0;
            for my in 0..g.mask.h as i32 {
                let dy = oy + my;
                if dy < 0 || dy >= h as i32 {
                    continue;
                }
                let srow = (my as usize) * g.mask.w;
                let drow = (dy as usize) * row_bytes;
                for mx in 0..g.mask.w as i32 {
                    let dx = ox + mx;
                    if dx < 0 || dx >= w as i32 {
                        continue;
                    }
                    let cov = g.mask.alpha[srow + mx as usize];
                    if cov == 0 {
                        continue;
                    }
                    let src = cov as f32 / 255.0;
                    let base = drow + (dx as usize) * 4;
                    let prev = bgra[base + 3] as f32 / 255.0;
                    let out_a = ((src + prev * (1.0 - src)).clamp(0.0, 1.0) * 255.0).round() as u8;
                    bgra[base] = 255;
                    bgra[base + 1] = 255;
                    bgra[base + 2] = 255;
                    bgra[base + 3] = out_a;
                }
            }
        }
        if let Some(image) = RgbaImage::from_raw(w, h, bgra) {
            out.push(SharpWordTex {
                unit_idx: key.0,
                x_dip: bx0 as f32 / s,
                y_dip: by0 as f32 / s,
                w_dip: w as f32 / s,
                h_dip: h as f32 / s,
                img: Arc::new(RenderImage::new(vec![Frame::new(image)])),
            });
        }
    }
    out
}

fn build_utf16_to_byte(text: &str) -> Vec<usize> {
    let mut map = Vec::with_capacity(text.len() + 1);
    for (byte_idx, ch) in text.char_indices() {
        for _ in 0..ch.len_utf16() {
            map.push(byte_idx);
        }
    }
    map.push(text.len());
    map
}

#[inline]
fn lookup_byte(map: &[usize], u16_idx: usize) -> usize {
    map.get(u16_idx)
        .copied()
        .unwrap_or_else(|| map.last().copied().unwrap_or(0))
}

#[allow(clippy::too_many_arguments)]
fn blit_section_alpha(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    sec: &SectionLayout,
    pad_x: f32,
    pad_y: f32,
    alpha: f32,
    bounds: &mut Option<(usize, usize, usize, usize)>,
) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.004 {
        return;
    }
    let dw = dst_w as i32;
    let dh = dst_h as i32;
    let uw = dst_w as usize;
    for g in &sec.glyphs {
        let ox = (pad_x + g.x + g.mask.left as f32).round() as i32;
        let oy = (pad_y + sec.dy + g.y - g.mask.top as f32).round() as i32;
        for my in 0..g.mask.h as i32 {
            let dy = oy + my;
            if dy < 0 || dy >= dh {
                continue;
            }
            let srow = (my as usize) * g.mask.w;
            let drow = (dy as usize) * uw;
            for mx in 0..g.mask.w as i32 {
                let dx = ox + mx;
                if dx < 0 || dx >= dw {
                    continue;
                }
                let cov = g.mask.alpha[srow + mx as usize];
                if cov == 0 {
                    continue;
                }
                let src = (cov as f32 / 255.0) * a;
                let idx = drow + dx as usize;
                let prev = dst[idx] as f32 / 255.0;
                dst[idx] = ((src + prev * (1.0 - src)).clamp(0.0, 1.0) * 255.0).round() as u8;
                let ux = dx as usize;
                let uy = dy as usize;
                *bounds = Some(match *bounds {
                    Some((x0, y0, x1, y1)) => {
                        (x0.min(ux), y0.min(uy), x1.max(ux + 1), y1.max(uy + 1))
                    }
                    None => (ux, uy, ux + 1, uy + 1),
                });
            }
        }
    }
}

/// Exact separable 1D Gaussian blur over a single-channel `0.5×` alpha mask's
/// tight active bounding box, producing straight-alpha white BGRA8 matching
/// `shaders/lyrics.wgsl` without locking `gpu_fx::ENGINE` or reading back from GPU.
fn separable_gaussian_white_bgra(
    src: &[u8],
    tmp: &mut Vec<f32>,
    width: u32,
    height: u32,
    sigma_px: f32,
    bounds: Option<(usize, usize, usize, usize)>,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w * h * 4];
    let Some((bx0, by0, bx1, by1)) = bounds else {
        return out;
    };
    let sigma = sigma_px.max(0.05);
    let radius = (sigma * 2.5).ceil().clamp(1.0, 8.0) as usize;
    let mut kernel = [0.0f32; 17];
    let klen = radius * 2 + 1;
    let inv_2s2 = 0.5 / (sigma * sigma);
    let mut norm = 0.0f32;
    for (ki, slot) in kernel[..klen].iter_mut().enumerate() {
        let d = ki as isize - radius as isize;
        let wt = (-((d * d) as f32) * inv_2s2).exp();
        *slot = wt;
        norm += wt;
    }
    let inv_norm = if norm > 0.0 { 1.0 / norm } else { 1.0 };
    for slot in &mut kernel[..klen] {
        *slot *= inv_norm;
    }

    let x0 = bx0.saturating_sub(radius + 1);
    let y0 = by0.saturating_sub(radius + 1);
    let x1 = (bx1 + radius + 1).min(w);
    let y1 = (by1 + radius + 1).min(h);
    let rw = x1 - x0;
    let rh = y1 - y0;
    tmp.clear();
    tmp.resize(rw * rh, 0.0);

    // Horizontal pass: scatter non-zero glyph pixels across source rows only so
    // empty space costs a single byte check instead of 17 float multiplies.
    let hy0 = by0.max(y0);
    let hy1 = by1.min(y1);
    for y in hy0..hy1 {
        let srow = &src[y * w + bx0..y * w + bx1];
        let trow = &mut tmp[(y - y0) * rw..(y - y0 + 1) * rw];
        for (rel_x, &cov) in srow.iter().enumerate() {
            if cov == 0 {
                continue;
            }
            let cx = bx0 + rel_x;
            let v = cov as f32;
            let dx_start = cx.saturating_sub(radius).max(x0);
            let dx_end = (cx + radius + 1).min(x1);
            for dx in dx_start..dx_end {
                let ki = (dx as isize - cx as isize + radius as isize) as usize;
                trow[dx - x0] += v * kernel[ki];
            }
        }
    }

    // Vertical pass: scatter non-zero horizontal samples into straight-alpha white BGRA8.
    let mut acc = vec![0.0f32; rw * rh];
    for sy in hy0..hy1 {
        let lsy = sy - y0;
        let trow = &tmp[lsy * rw..(lsy + 1) * rw];
        let dy_start = lsy.saturating_sub(radius);
        let dy_end = (lsy + radius + 1).min(rh);
        for (lx, &v) in trow.iter().enumerate() {
            if v == 0.0 {
                continue;
            }
            for dy in dy_start..dy_end {
                let ki = (dy as isize - lsy as isize + radius as isize) as usize;
                acc[dy * rw + lx] += v * kernel[ki];
            }
        }
    }
    for ly in 0..rh {
        let y = y0 + ly;
        let arow = &acc[ly * rw..(ly + 1) * rw];
        let drow = &mut out[y * w * 4..(y + 1) * w * 4];
        for (lx, &sum) in arow.iter().enumerate() {
            let a = sum.round().clamp(0.0, 255.0) as u8;
            if a > 0 {
                let base = (x0 + lx) * 4;
                drow[base] = 255;
                drow[base + 1] = 255;
                drow[base + 2] = 255;
                drow[base + 3] = a;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::separable_gaussian_white_bgra;

    #[test]
    fn separable_gaussian_blurs_outward_as_straight_alpha_white() {
        let w = 48u32;
        let h = 32u32;
        let mut src = vec![0u8; (w * h) as usize];
        for y in 12..20 {
            for x in 18..30 {
                src[(y * w + x) as usize] = 255;
            }
        }
        let mut tmp = Vec::new();
        let out = separable_gaussian_white_bgra(&src, &mut tmp, w, h, 1.7, Some((18, 12, 30, 20)));
        assert_eq!(out.len(), (w * h * 4) as usize);
        // Center stays bright white opaque.
        let center = ((16 * w + 24) * 4) as usize;
        assert_eq!(&out[center..center + 3], &[255, 255, 255]);
        assert!(out[center + 3] > 240);
        // Blurred halo spills smoothly outside the original glyph box.
        let halo = ((10 * w + 24) * 4) as usize;
        assert!(out[halo + 3] > 10 && out[halo + 3] < 240);
        assert_eq!(&out[halo..halo + 3], &[255, 255, 255]);
        // Far corner stays untouched transparent.
        assert_eq!(out[3], 0);
        // Empty bounds produces fully transparent output.
        let empty = separable_gaussian_white_bgra(&src, &mut tmp, w, h, 1.7, None);
        assert!(empty.chunks_exact(4).all(|px| px[3] == 0));
    }
}
