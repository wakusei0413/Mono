//! Physics, timing subdivision, optical glow, and depth-of-field blur math
//! for the now-playing lyrics stage.
//!
//! Ported from N20xDuli/AM-Light (MIT License, Copyright (c) 2026 N20xDuli):
//! `src/lyrics.rs` (`Spring1D`, `LyricCharUnit`, `LyricsAnimator`, frontier
//! lift/scale/glow curves) and `src/lyrics_view.rs` (Latin long-word crest
//! float, restrained CJK wave shear, reveal & blur handoff logic).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use mono_core::{LyricLine, LyricWord, Lyrics};

// ─────────────────────────────────────────────────────────────────────────────
// Constants matching AM-Light / SyncedLyricsViewController.Specs
// ─────────────────────────────────────────────────────────────────────────────

pub const TTML_MELISMA_MIN_DUR_SEC: f64 = 0.75;

pub const AUTO_EMPH_CJK_MIN_DUR_SEC: f64 = 1.05;
pub const AUTO_EMPH_CJK_MAX_DUR_SEC: f64 = 12.0;
pub const AUTO_EMPH_LATIN_MIN_DUR_SEC: f64 = 1.15;
pub const AUTO_EMPH_LATIN_MIN_ALPHA_LEN: usize = 2;
pub const AUTO_EMPH_LATIN_MAX_ALPHA_LEN: usize = 10;
pub const AUTO_EMPH_LATIN_MIN_AVG_CHAR_SEC: f64 = 0.24;
pub const AUTO_EMPH_LINE_END_SILENCE_GUARD_SEC: f64 = 4.5;

pub const LYRIC_TOP_FADE_DIP: f32 = 68.0;
pub const LYRIC_BOT_FADE_DIP: f32 = 92.0;
pub const LYRIC_HIT_MIN_EDGE_FADE: f32 = 0.25;

pub const LYRICS_REVEAL_DURATION_SEC: f32 = 0.46;
pub const LYRICS_REVEAL_MAX_EXTRA_BLUR_DIP: f32 = 8.0;
pub const LYRICS_REVEAL_MAX_SLIDE_DY_DIP: f32 = 16.0;

pub const DESELECTED_SCALE: f32 = 0.92;
pub const LINE_DELAY_SEC: f32 = 0.05;
pub const MAX_END_TIME_OFFSET_SEC: f64 = 0.50;
pub const ANIMATION_HEADSTART_SEC: f64 = 0.10;
pub const SWEEP_HEADSTART_SEC: f64 = 0.10;
pub const BG_VOCALS_TOP_SPACING: f32 = 15.0;
pub const INTERLUDE_MIN_SEC: f64 = 7.0;
pub const INTERLUDE_HEIGHT: f32 = 40.0;
pub const LINE_SPACING_IPAD: f32 = 42.0;
/// The playhead may step back this far without anybody having sought.
const PLAYHEAD_JITTER_SEC: f64 = 0.30;
/// A line without a known end is sung until the next one, unless that is later than this.
const LINE_MAX_SPAN_SEC: f64 = 10.0;

/// Whether there is anything to show besides "instrumental, please enjoy".
pub fn has_lyric_content<'a>(mut lines: impl Iterator<Item = &'a str>) -> bool {
    lines.any(|line| {
        let text = line.trim_matches(|c: char| c.is_whitespace() || "。.!！~～".contains(c));
        if text.starts_with("纯音乐") || text.starts_with("純音樂") {
            let label: String = text
                .chars()
                .filter(|c| !c.is_whitespace() && !matches!(c, ',' | '，'))
                .collect();
            return !matches!(
                label.as_str(),
                "纯音乐请欣赏" | "純音樂請欣賞" | "纯音乐" | "純音樂"
            );
        }
        !text.is_empty()
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// Script detection & optical density helpers
// ─────────────────────────────────────────────────────────────────────────────

#[inline]
pub fn is_cjk_char(ch: char) -> bool {
    let u = ch as u32;
    (0x3040..=0x30FF).contains(&u)
        || (0x31F0..=0x31FF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x4E00..=0x9FFF).contains(&u)
        || (0xAC00..=0xD7AF).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFF65..=0xFF9F).contains(&u)
        || (0x20000..=0x2FA1F).contains(&u)
}

/// Scripts written without spaces between words, other than [`is_cjk_char`]:
/// Thai, Lao, Tibetan, Burmese and Khmer.
#[inline]
fn is_unspaced_char(ch: char) -> bool {
    matches!(ch as u32, 0x0E00..=0x109F | 0x1780..=0x17FF)
}

/// How long singing `text` takes at an easy pace.
fn estimated_line_sec(text: &str) -> f64 {
    let dense = |c: &char| is_cjk_char(*c) || is_unspaced_char(*c);
    let chars = text.chars().filter(dense).count();
    let words = text
        .split(|c: char| c.is_whitespace() || dense(&c))
        .filter(|w| !w.is_empty())
        .count();
    (chars as f64 * 0.45 + words as f64 * 0.5).clamp(4.0, 8.0)
}

#[inline]
pub fn contains_rtl_chars(s: &str) -> bool {
    s.chars().any(|c| {
        let u = c as u32;
        (0x0590..=0x08FF).contains(&u)
            || (0xFB1D..=0xFDFF).contains(&u)
            || (0xFE70..=0xFEFF).contains(&u)
    })
}

/// Stroke-density glow attenuation factor: dense CJK ideographs pack ~3× more
/// bright ink area inside a cell than thin Latin glyphs, so scaling emission
/// keeps halos airy without washing out inner strokes.
#[cfg(test)]
#[inline]
pub fn cjk_glow_density_scale(s: &str) -> f32 {
    let mut sum = 0.0f32;
    let mut cnt = 0usize;
    for ch in s.chars() {
        if ch.is_whitespace() {
            continue;
        }
        let u = ch as u32;
        let w = if (0x3400..=0x4DBF).contains(&u)
            || (0x4E00..=0x9FFF).contains(&u)
            || (0xF900..=0xFAFF).contains(&u)
            || (0x20000..=0x2FA1F).contains(&u)
        {
            0.46
        } else if (0x3040..=0x30FF).contains(&u)
            || (0x31F0..=0x31FF).contains(&u)
            || (0xAC00..=0xD7AF).contains(&u)
            || (0xFF65..=0xFF9F).contains(&u)
        {
            0.58
        } else {
            1.0
        };
        sum += w;
        cnt += 1;
    }
    if cnt == 0 {
        1.0
    } else {
        (sum / cnt as f32).clamp(0.42, 1.0)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Exact 2nd-order mass-spring-damper ODE
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub mass: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring1D {
    pub const MAX_SUBSTEP_SEC: f32 = 0.004;
    pub const HITCH_DT_THRESHOLD_SEC: f32 = 0.25;

    pub const fn new(initial: f32, mass: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            mass,
            stiffness,
            damping,
        }
    }

    /// Fluid line-scroll spring (`zeta ≈ 1.00`, strictly monotonic cushion settle).
    pub const fn line_change(initial: f32) -> Self {
        Self::new(initial, 1.0, 92.0, 19.2)
    }

    pub fn set_highlight_pressed(&mut self, pressed: bool) {
        if pressed {
            self.mass = 1.0;
            self.stiffness = 322.0;
            self.damping = 24.0;
            self.target = 0.95;
        } else {
            self.mass = 2.0;
            self.stiffness = 300.0;
            self.damping = 50.0;
            self.target = 1.0;
        }
    }

    pub fn snap(&mut self, val: f32) {
        self.value = val;
        self.target = val;
        self.velocity = 0.0;
    }

    pub fn step(&mut self, dt_sec: f32) {
        if !self.target.is_finite() {
            self.target = 0.0;
        }
        if !self.value.is_finite() || !self.velocity.is_finite() {
            self.snap(self.target);
            return;
        }
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        if (self.value - self.target).abs() < 1e-4 && self.velocity.abs() < 1e-3 {
            self.value = self.target;
            self.velocity = 0.0;
            return;
        }

        let inv_m = 1.0 / self.mass.max(0.05);
        let omega = (self.stiffness.max(1.0) * inv_m).sqrt();

        if dt_sec > Self::HITCH_DT_THRESHOLD_SEC {
            let t = dt_sec.min(2.0);
            let e = self.value - self.target;
            let exp_term = (-omega * t).exp();
            let decay = (1.0 + omega * t) * exp_term;
            self.value = self.target + e * decay;
            self.velocity = (-omega * omega * e * t * exp_term).clamp(-20_000.0, 20_000.0);
            if (self.value - self.target).abs() < 1e-4 && self.velocity.abs() < 1e-3 {
                self.value = self.target;
                self.velocity = 0.0;
            }
            return;
        }

        let max_h = (0.25 / omega.max(1.0)).min(Self::MAX_SUBSTEP_SEC);
        let steps = ((dt_sec / max_h).ceil() as usize).clamp(1, 128);
        let h = dt_sec / (steps as f32);
        for _ in 0..steps {
            let force = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity = (self.velocity + force * inv_m * h).clamp(-20_000.0, 20_000.0);
            self.value += self.velocity * h;
        }
        if (self.value - self.target).abs() < 1e-4 && self.velocity.abs() < 1e-3 {
            self.value = self.target;
            self.velocity = 0.0;
        }
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 0.05 && self.velocity.abs() < 0.15
    }

    #[inline]
    pub fn is_settled_norm(&self) -> bool {
        (self.value - self.target).abs() < 0.002 && self.velocity.abs() < 0.012
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Depth-of-field scale, blur handoff & reveal math
// ─────────────────────────────────────────────────────────────────────────────

/// Refined depth-of-field scale hierarchy by line distance from the active anchor.
/// Keeps distant lines legible and well-proportioned while giving the active line clear authority.
#[inline]
pub fn eval_distance_scale(dist: usize, is_sel: bool, is_hov: bool, user_scrolling: bool) -> f32 {
    if is_sel {
        1.00
    } else if is_hov {
        0.93
    } else if user_scrolling {
        0.92
    } else {
        match dist {
            0 => 0.88,
            1 => 0.84,
            2 => 0.78,
            3 => 0.73,
            _ => 0.70,
        }
    }
}

/// How closely the lines are stacked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LineStack {
    /// Desktop: a wide stage where the lines around the sung one step back.
    #[default]
    Wide,
    /// Phone: a tight column of lines of nearly the same size.
    Compact,
}

impl LineStack {
    fn spacing(self, viewport_h: f32) -> f32 {
        match self {
            Self::Wide => LINE_SPACING_IPAD * (viewport_h / 720.0).clamp(0.92, 1.55),
            Self::Compact => 26.0,
        }
    }

    fn scale(self, dist: usize, is_sel: bool, is_hov: bool, user_scrolling: bool) -> f32 {
        match self {
            Self::Wide => eval_distance_scale(dist, is_sel, is_hov, user_scrolling),
            Self::Compact if is_sel => 1.0,
            Self::Compact => 0.95,
        }
    }

    /// Where the sung line rests.
    pub fn anchor_y(self, viewport_h: f32) -> f32 {
        match self {
            Self::Wide => (viewport_h * 0.31).clamp(68.0, 380.0),
            Self::Compact => (viewport_h * 0.24).clamp(68.0, 380.0),
        }
    }
}

/// Returns `(use_vector_layer, effective_blur_sigma)`.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn eval_lyric_line_render_blur(
    has_word_sync: bool,
    has_bg_word_sync: bool,
    is_line_selected: bool,
    is_bg_active: bool,
    active_w: f32,
    blur_spring_val: f32,
    reduce_motion: bool,
    is_hovered: bool,
    user_scrolling: bool,
) -> (bool, f32) {
    let keep_sharp = is_line_selected || is_bg_active;
    let aw = active_w.clamp(0.0, 1.0);
    let instant_sharp_ctx = reduce_motion || is_hovered || user_scrolling;
    let use_vector_layer = if has_word_sync || has_bg_word_sync {
        keep_sharp || aw > 0.72
    } else {
        (keep_sharp && (instant_sharp_ctx || blur_spring_val <= 0.14))
            || (aw > 0.72 && (instant_sharp_ctx || blur_spring_val <= 0.12))
    };
    if use_vector_layer {
        return (true, 0.0);
    }
    let sigma = if instant_sharp_ctx {
        0.0
    } else if keep_sharp {
        blur_spring_val.clamp(0.0, 6.2)
    } else {
        let handoff_raw = ((0.72 - aw) / 0.72).clamp(0.0, 1.0);
        let handoff_blur = handoff_raw * handoff_raw * (3.0 - 2.0 * handoff_raw);
        (blur_spring_val * handoff_blur).clamp(0.0, 6.2)
    };
    (false, sigma)
}

/// Returns `(eased_progress, extra_blur_dip, opacity_mul, slide_dy_dip)`.
#[inline]
pub fn eval_lyrics_reveal_params(progress: f32, reduce_motion: bool) -> (f32, f32, f32, f32) {
    if reduce_motion || progress >= 1.0 {
        return (1.0, 0.0, 1.0, 0.0);
    }
    let t = progress.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    let eased = 1.0 - inv * inv * inv;
    let rem = (1.0 - eased).clamp(0.0, 1.0);
    (
        eased,
        LYRICS_REVEAL_MAX_EXTRA_BLUR_DIP * rem,
        eased.clamp(0.0, 1.0),
        LYRICS_REVEAL_MAX_SLIDE_DY_DIP * rem,
    )
}

#[inline]
pub fn apply_reveal_extra_blur(
    base_vector: bool,
    base_sigma: f32,
    extra_blur: f32,
    reduce_motion: bool,
) -> (bool, f32) {
    if reduce_motion || extra_blur <= 0.08 {
        return (base_vector, base_sigma);
    }
    (false, (base_sigma + extra_blur).clamp(0.0, 14.0))
}

#[inline]
pub fn eval_edge_fade(
    line_mid_y: f32,
    clip_top: f32,
    clip_bottom: f32,
    top_fade: f32,
    bot_fade: f32,
) -> f32 {
    let top_t = ((line_mid_y - clip_top) / top_fade.max(1.0)).clamp(0.0, 1.0);
    let bot_t = ((clip_bottom - line_mid_y) / bot_fade.max(1.0)).clamp(0.0, 1.0);
    let st_top = top_t * top_t * (3.0 - 2.0 * top_t);
    let st_bot = bot_t * bot_t * (3.0 - 2.0 * bot_t);
    (st_top * st_bot).clamp(0.0, 1.0)
}

// ─────────────────────────────────────────────────────────────────────────────
// Per-word / per-character unit subdivision
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
pub struct LyricSubSpan {
    pub frac_start: f32,
    pub frac_end: f32,
    pub start_sec: f64,
    pub end_sec: f64,
}

#[derive(Clone, Debug)]
pub struct LyricCharUnit {
    /// Verified by unit tests to confirm Latin syllable merging and CJK splitting.
    #[allow(dead_code)]
    pub ch_str: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub word_dur_sec: f64,
    pub utf16_start: u32,
    pub utf16_len: u32,
    pub is_sustained: bool,
    pub is_explicit_emphasis: bool,
    pub sub_spans: Vec<LyricSubSpan>,
}

impl LyricCharUnit {
    #[inline]
    pub fn effective_word_dur_sec(&self) -> f64 {
        self.word_dur_sec
            .max((self.end_sec - self.start_sec).max(0.0))
    }

    #[inline]
    pub fn sweep_progress(&self, t_sec: f64) -> f32 {
        if t_sec <= self.start_sec {
            return 0.0;
        }
        if t_sec >= self.end_sec {
            return 1.0;
        }
        if self.sub_spans.len() > 1 {
            for seg in &self.sub_spans {
                if t_sec < seg.start_sec {
                    return seg.frac_start.clamp(0.0, 1.0);
                }
                if t_sec <= seg.end_sec {
                    let dur = (seg.end_sec - seg.start_sec).max(0.012);
                    let local = ((t_sec - seg.start_sec) / dur).clamp(0.0, 1.0) as f32;
                    return (seg.frac_start + (seg.frac_end - seg.frac_start) * local)
                        .clamp(0.0, 1.0);
                }
            }
            return 1.0;
        }
        let dur = (self.end_sec - self.start_sec).max(0.025);
        ((t_sec - self.start_sec) / dur).clamp(0.0, 1.0) as f32
    }
}

/// Build Apple Music-style `word_cjk_units` (CJK per `字`, Latin merged by whole
/// word with piecewise `sub_spans` for multi-syllable TTML/QRC/YRC words).
pub fn build_word_cjk_units(words: &[LyricWord], full_text: &str) -> Vec<LyricCharUnit> {
    if words.is_empty() {
        return Vec::new();
    }
    let text_u16: Vec<u16> = full_text.encode_utf16().collect();
    let mut units: Vec<LyricCharUnit> = Vec::with_capacity(words.len() * 2);
    let mut u16_cursor: u32 = 0;

    // Locate each word sequentially inside `full_text` so UTF-16 ranges match DWrite 1:1.
    let mut search_byte = 0usize;
    struct RawSpan {
        text: String,
        start_sec: f64,
        end_sec: f64,
        u16_start: u32,
        u16_len: u32,
        is_explicit_emphasis: bool,
        has_trailing_ws: bool,
    }
    let mut raw_spans: Vec<RawSpan> = Vec::with_capacity(words.len());
    for w in words {
        if w.text.is_empty() {
            continue;
        }
        let (u16_start, u16_len) = if let Some(rel) = full_text[search_byte..].find(&w.text) {
            let abs = search_byte + rel;
            let s = full_text[..abs].encode_utf16().count() as u32;
            let l = w.text.encode_utf16().count() as u32;
            search_byte = abs + w.text.len();
            u16_cursor = s + l;
            (s, l)
        } else {
            let l = w.text.encode_utf16().count() as u32;
            let s = u16_cursor.min(text_u16.len() as u32);
            u16_cursor = (s + l).min(text_u16.len() as u32);
            (s, l.min(text_u16.len() as u32 - s))
        };
        let start_sec = w.time_ms as f64 / 1000.0;
        let end_sec = w.time_ms.saturating_add(w.duration_ms.max(25)) as f64 / 1000.0;
        let has_trailing_ws = w.text.ends_with(char::is_whitespace);
        raw_spans.push(RawSpan {
            text: w.text.clone(),
            start_sec,
            end_sec,
            u16_start,
            u16_len,
            is_explicit_emphasis: w.is_explicit_emphasis,
            has_trailing_ws,
        });
    }

    let mut i = 0usize;
    while i < raw_spans.len() {
        let sp = &raw_spans[i];
        let trimmed = sp.text.trim();
        let contains_cjk = trimmed.chars().any(is_cjk_char);

        if contains_cjk {
            // Subdivide CJK span into individual characters / grapheme runs proportionally.
            let chars: Vec<char> = sp.text.chars().collect();
            let non_ws_total = chars.iter().filter(|c| !c.is_whitespace()).count().max(1);
            let dur = (sp.end_sec - sp.start_sec).max(0.025);
            let mut local_u16 = sp.u16_start;
            let mut seen_non_ws = 0usize;
            for ch in chars {
                let ch_u16 = ch.len_utf16() as u32;
                let s_t = sp.start_sec + dur * (seen_non_ws as f64 / non_ws_total as f64);
                let step = usize::from(!ch.is_whitespace());
                seen_non_ws += step;
                let e_t = if step == 0 {
                    s_t
                } else {
                    sp.start_sec + dur * (seen_non_ws as f64 / non_ws_total as f64)
                };
                if !ch.is_whitespace() {
                    let u_dur = (e_t - s_t).max(0.025);
                    let is_sustained = sp.is_explicit_emphasis
                        || (AUTO_EMPH_CJK_MIN_DUR_SEC..=AUTO_EMPH_CJK_MAX_DUR_SEC).contains(&u_dur);
                    units.push(LyricCharUnit {
                        ch_str: ch.to_string(),
                        start_sec: s_t,
                        end_sec: e_t.max(s_t + 0.025),
                        word_dur_sec: u_dur,
                        utf16_start: local_u16,
                        utf16_len: ch_u16,
                        is_sustained,
                        is_explicit_emphasis: sp.is_explicit_emphasis,
                        sub_spans: Vec::new(),
                    });
                }
                local_u16 += ch_u16;
            }
            i += 1;
            continue;
        }

        // Merge consecutive non-whitespace Latin syllable spans into one whole word
        // so English words like `Hel` + `lo` sweep seamlessly with piecewise timing!
        let mut group_end = i;
        while group_end + 1 < raw_spans.len() {
            let cur = &raw_spans[group_end];
            let next = &raw_spans[group_end + 1];
            if cur.has_trailing_ws
                || next.text.starts_with(char::is_whitespace)
                || next
                    .text
                    .chars()
                    .any(|c| is_cjk_char(c) || is_unspaced_char(c))
                || cur.u16_start + cur.u16_len != next.u16_start
            {
                break;
            }
            let gap = next.start_sec - cur.end_sec;
            if gap > 0.35 {
                break;
            }
            group_end += 1;
        }

        let first = &raw_spans[i];
        let last = &raw_spans[group_end];
        let word_start = first.start_sec;
        let word_end = last.end_sec.max(word_start + 0.025);
        let word_dur = word_end - word_start;
        let mut combined = String::new();
        let mut explicit_emph = false;
        let mut sub_spans = Vec::new();
        for span in &raw_spans[i..=group_end] {
            let t = span.text.trim_end();
            combined.push_str(t);
            explicit_emph |= span.is_explicit_emphasis;
        }
        let u16_start = first.u16_start;
        let total_u16 = combined.encode_utf16().count() as u32;
        if group_end > i && total_u16 > 0 {
            let mut acc_u16 = 0u32;
            for span in &raw_spans[i..=group_end] {
                let len = span.text.trim_end().encode_utf16().count() as u32;
                let frac_start = acc_u16 as f32 / total_u16 as f32;
                acc_u16 += len;
                let frac_end = acc_u16 as f32 / total_u16 as f32;
                sub_spans.push(LyricSubSpan {
                    frac_start,
                    frac_end,
                    start_sec: span.start_sec,
                    end_sec: span.end_sec,
                });
            }
        }
        let alnum_count = combined.chars().filter(|c| c.is_alphanumeric()).count();
        let is_melisma = group_end > i && word_dur >= TTML_MELISMA_MIN_DUR_SEC;
        let is_auto_emph = (AUTO_EMPH_LATIN_MIN_ALPHA_LEN..=AUTO_EMPH_LATIN_MAX_ALPHA_LEN)
            .contains(&alnum_count)
            && word_dur >= AUTO_EMPH_LATIN_MIN_DUR_SEC
            && (word_dur / alnum_count.max(1) as f64) >= AUTO_EMPH_LATIN_MIN_AVG_CHAR_SEC;
        if !combined.is_empty() && total_u16 > 0 {
            units.push(LyricCharUnit {
                ch_str: combined,
                start_sec: word_start,
                end_sec: word_end,
                word_dur_sec: word_dur,
                utf16_start: u16_start,
                utf16_len: total_u16,
                is_sustained: explicit_emph || is_melisma || is_auto_emph,
                is_explicit_emphasis: explicit_emph,
                sub_spans,
            });
        }

        i = group_end + 1;
    }

    // Apply line-end silence guard: ignore overly long trailing sustains.
    if let Some(last) = units.last_mut()
        && !last.is_explicit_emphasis
        && last.effective_word_dur_sec() > AUTO_EMPH_LINE_END_SILENCE_GUARD_SEC
    {
        last.is_sustained = false;
    }

    units
}

// ─────────────────────────────────────────────────────────────────────────────
// Prepared lyrics model
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct PreparedLine {
    pub start_sec: f64,
    pub main_end_sec: f64,
    pub vocal_start_sec: f64,
    pub vocal_end_sec: f64,
    pub text: String,
    pub translation: Option<String>,
    pub romaji: Option<String>,
    pub bg_text: Option<String>,
    pub bg_range: Option<(f64, f64)>,
    pub is_duet_secondary: bool,
    pub is_rtl: bool,
    pub has_word_sync: bool,
    pub units: Vec<LyricCharUnit>,
    pub bg_units: Vec<LyricCharUnit>,
}

impl PreparedLine {
    #[inline]
    pub fn is_bg_active_at(&self, t_sec: f64) -> bool {
        self.bg_range
            .is_some_and(|(s, e)| t_sec >= s && t_sec <= e + 0.12)
    }

    pub fn from_core(line: &LyricLine) -> Self {
        let units = build_word_cjk_units(&line.words, &line.text);
        let bg_units = line
            .bg_text
            .as_deref()
            .map(|t| build_word_cjk_units(&line.bg_words, t))
            .unwrap_or_default();
        let has_word_sync = !units.is_empty();
        Self {
            start_sec: line.time_ms as f64 / 1000.0,
            main_end_sec: line.main_end_sec(),
            vocal_start_sec: line.vocal_start_sec(),
            vocal_end_sec: line.vocal_end_sec(),
            text: line.text.clone(),
            translation: line.translation.clone(),
            romaji: line.romaji.clone(),
            bg_text: line.bg_text.clone(),
            bg_range: line.bg_time_range(),
            is_duet_secondary: line.is_duet_secondary,
            is_rtl: contains_rtl_chars(&line.text),
            has_word_sync,
            units,
            bg_units,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PreparedLyrics {
    pub content_hash: u64,
    pub lines: Vec<PreparedLine>,
    /// Without timing the lyrics are only text to scroll through.
    pub synced: bool,
}

impl PreparedLyrics {
    pub fn core_content_hash(lyrics: &Lyrics) -> u64 {
        let mut h = DefaultHasher::new();
        lyrics.lines.len().hash(&mut h);
        for l in &lyrics.lines {
            l.time_ms.hash(&mut h);
            l.duration_ms.hash(&mut h);
            l.text.hash(&mut h);
            l.translation.hash(&mut h);
            l.romaji.hash(&mut h);
            l.bg_text.hash(&mut h);
            l.is_duet_secondary.hash(&mut h);
            l.words.hash(&mut h);
            l.bg_words.hash(&mut h);
        }
        h.finish()
    }

    pub fn from_core(lyrics: &Lyrics) -> Self {
        let content_hash = Self::core_content_hash(lyrics);
        let mut lines: Vec<PreparedLine> =
            lyrics.lines.iter().map(PreparedLine::from_core).collect();
        resolve_open_ends(&mut lines, lyrics);
        Self {
            content_hash,
            lines,
            synced: lyrics.is_synced(),
        }
    }
}

/// LRC only says when a line starts. It lasts until the next one starts, or for
/// about as long as its text takes when that is after an instrumental break.
fn resolve_open_ends(lines: &mut [PreparedLine], lyrics: &Lyrics) {
    let mut next_start: Option<f64> = None;
    for i in (0..lines.len()).rev() {
        let start = lines[i].start_sec;
        if let Some(later) = lines.get(i + 1)
            && later.start_sec > start
        {
            next_start = Some(later.start_sec);
        }
        let core = &lyrics.lines[i];
        if core.duration_ms > 0 || !core.words.is_empty() {
            continue;
        }
        let end = match next_start {
            Some(next) if next - start <= LINE_MAX_SPAN_SEC => next,
            Some(_) => start + estimated_line_sec(&core.text),
            // The last line stays until the song is over.
            None => start + 3600.0,
        };
        let line = &mut lines[i];
        line.main_end_sec = end;
        line.vocal_end_sec = line.bg_range.map_or(end, |(_, bg_end)| end.max(bg_end));
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Per-line physics state & full stage animator
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct LineAnimState {
    pub y_spring: Spring1D,
    pub pending_target_y: f32,
    pub stagger_delay_rem: f32,
    pub scale_spring: Spring1D,
    pub press_spring: Spring1D,
    pub active_blend: Spring1D,
    pub blur_spring: Spring1D,
    pub has_active_sweep: bool,
    pub measured_height: f32,
    pub max_word_t: f64,
}

impl LineAnimState {
    pub fn new(initial_y: f32, _char_count: usize, _bg_char_count: usize) -> Self {
        Self {
            y_spring: Spring1D::line_change(initial_y),
            pending_target_y: initial_y,
            stagger_delay_rem: 0.0,
            scale_spring: Spring1D::new(DESELECTED_SCALE, 1.0, 108.0, 17.5),
            press_spring: Spring1D::new(1.0, 2.0, 300.0, 50.0),
            active_blend: Spring1D::new(0.0, 1.0, 115.0, 18.8),
            blur_spring: Spring1D::new(0.0, 1.0, 122.0, 20.4),
            has_active_sweep: false,
            measured_height: 64.0,
            max_word_t: -1.0,
        }
    }

    #[inline]
    pub fn clamped_word_time(&self, candidate_t: f64) -> f64 {
        if self.max_word_t >= 0.0
            && candidate_t < self.max_word_t
            && (self.max_word_t - candidate_t) < PLAYHEAD_JITTER_SEC
        {
            self.max_word_t
        } else {
            candidate_t
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct InterludeDotsState {
    pub visible: bool,
    pub after_line_idx: Option<usize>,
    pub progress: f32,
    pub scale_alpha: f32,
}

pub struct LyricsAnimator {
    pub track_key: String,
    pub bound_content_hash: u64,
    pub line_states: Vec<LineAnimState>,
    pub primary_active_idx: Option<usize>,
    pub secondary_active_idx: Option<usize>,
    pub interlude: InterludeDotsState,
    pub interlude_height_spring: Spring1D,
    pub user_scroll_offset: f32,
    pub user_scroll_target: f32,
    pub user_scroll_vel: f32,
    pub user_scroll_until: Option<Instant>,
    pub pressed_line: Option<usize>,
    pub hovered_line: Option<usize>,
    pub stack: LineStack,
    interlude_latched: Option<Option<usize>>,
    layout_initialized: bool,
    heights_backfilled: bool,
    last_anchor_idx: usize,
    last_viewport_h: f32,
    last_playhead_sec: f64,
    last_line_playhead_sec: f64,
    rel_y_scratch: Vec<f32>,
}

impl Default for LyricsAnimator {
    fn default() -> Self {
        Self {
            track_key: String::new(),
            bound_content_hash: 0,
            line_states: Vec::new(),
            primary_active_idx: None,
            secondary_active_idx: None,
            interlude: InterludeDotsState::default(),
            interlude_height_spring: Spring1D::line_change(0.0),
            user_scroll_offset: 0.0,
            user_scroll_target: 0.0,
            user_scroll_vel: 0.0,
            user_scroll_until: None,
            pressed_line: None,
            hovered_line: None,
            stack: LineStack::default(),
            interlude_latched: None,
            layout_initialized: false,
            heights_backfilled: false,
            last_anchor_idx: 0,
            last_viewport_h: 720.0,
            last_playhead_sec: -1.0,
            last_line_playhead_sec: -1.0,
            rel_y_scratch: Vec::new(),
        }
    }
}

impl LyricsAnimator {
    pub fn bind(&mut self, key: &str, lyrics: &PreparedLyrics) {
        if self.track_key == key
            && self.bound_content_hash == lyrics.content_hash
            && self.line_states.len() == lyrics.lines.len()
        {
            return;
        }
        let same_track = self.track_key == key && !key.is_empty();
        self.track_key = key.to_string();
        self.bound_content_hash = lyrics.content_hash;
        self.primary_active_idx = None;
        self.secondary_active_idx = None;
        if !same_track {
            self.user_scroll_offset = 0.0;
            self.user_scroll_target = 0.0;
            self.user_scroll_vel = 0.0;
            self.user_scroll_until = None;
        }
        self.pressed_line = None;
        self.hovered_line = None;
        self.interlude_latched = None;
        self.layout_initialized = false;
        self.heights_backfilled = false;
        self.last_anchor_idx = 0;
        self.last_playhead_sec = -1.0;
        self.last_line_playhead_sec = -1.0;
        self.interlude = InterludeDotsState::default();
        self.interlude_height_spring.snap(0.0);

        let mut y_cursor = 60.0f32;
        self.line_states = lyrics
            .lines
            .iter()
            .map(|l| {
                let st = LineAnimState::new(y_cursor, l.units.len(), l.bg_units.len());
                y_cursor += 72.0;
                st
            })
            .collect();
    }

    #[inline]
    pub fn anchor_idx(&self) -> usize {
        self.last_anchor_idx
    }

    #[inline]
    pub fn is_user_scrolling(&self) -> bool {
        self.user_scroll_until.is_some_and(|t| Instant::now() < t)
    }

    #[inline]
    pub fn needs_initial_height_snap(&self) -> bool {
        !self.heights_backfilled
    }

    pub fn on_user_wheel(&mut self, delta_px: f32, animate: bool) {
        self.user_scroll_target -= delta_px;
        self.clamp_user_scroll();
        if !animate {
            self.user_scroll_offset = self.user_scroll_target;
            self.user_scroll_vel = 0.0;
        }
        self.user_scroll_until = Some(Instant::now() + Duration::from_millis(3200));
    }

    /// Neither the first nor the last line can leave the place of the sung one.
    fn clamp_user_scroll(&mut self) {
        if !self.layout_initialized {
            return;
        }
        let rest = self.stack.anchor_y(self.last_viewport_h);
        if let (Some(first), Some(last)) = (self.line_states.first(), self.line_states.last()) {
            let top = (first.pending_target_y - rest).min(0.0);
            let bottom = (last.pending_target_y - rest).max(0.0);
            self.user_scroll_target = self.user_scroll_target.clamp(top, bottom);
        }
    }

    pub fn set_pressed_line(&mut self, idx: Option<usize>) {
        if self.pressed_line == idx {
            return;
        }
        if let Some(prev) = self.pressed_line
            && let Some(st) = self.line_states.get_mut(prev)
        {
            st.press_spring.set_highlight_pressed(false);
        }
        self.pressed_line = idx;
        if let Some(cur) = idx
            && let Some(st) = self.line_states.get_mut(cur)
        {
            st.press_spring.set_highlight_pressed(true);
        }
    }

    pub fn commit_line_seek(&mut self, target_line_idx: usize) {
        let offset = self.user_scroll_offset;
        for st in &mut self.line_states {
            if offset.abs() > 1e-4 {
                st.y_spring.value -= offset;
                st.y_spring.target -= offset;
                st.pending_target_y -= offset;
            }
            st.y_spring.velocity = 0.0;
            st.stagger_delay_rem = 0.0;
            st.max_word_t = -1.0;
        }
        self.user_scroll_offset = 0.0;
        self.user_scroll_target = 0.0;
        self.user_scroll_vel = 0.0;
        self.user_scroll_until = None;
        self.interlude_latched = None;
        self.last_playhead_sec = -1.0;
        self.last_line_playhead_sec = -1.0;
        if target_line_idx < self.line_states.len() {
            self.primary_active_idx = Some(target_line_idx);
            self.secondary_active_idx = None;
            self.last_anchor_idx = target_line_idx;
        }
    }

    pub fn reset_word_clamps(&mut self) {
        for st in &mut self.line_states {
            st.max_word_t = -1.0;
        }
        self.last_playhead_sec = -1.0;
        self.last_line_playhead_sec = -1.0;
    }

    pub fn snap_y_layout_to_measured_heights(&mut self, viewport_h: f32) {
        let n = self.line_states.len();
        if n == 0 {
            self.heights_backfilled = true;
            return;
        }
        let eff_vp_h = if viewport_h > 1.0 {
            self.last_viewport_h = viewport_h;
            viewport_h
        } else {
            self.last_viewport_h.max(400.0)
        };
        let anchor_idx = self.last_anchor_idx.min(n - 1);
        let dyn_line_spacing = self.stack.spacing(eff_vp_h);

        self.rel_y_scratch.clear();
        self.rel_y_scratch.reserve(n);
        let mut cursor = 0.0f32;
        if self.interlude.after_line_idx.is_none() && self.interlude_height_spring.value > 0.5 {
            cursor += self.interlude_height_spring.value;
        }
        for i in 0..n {
            self.rel_y_scratch.push(cursor);
            let dist = i.abs_diff(anchor_idx);
            let is_sel = self.primary_active_idx == Some(i) || self.secondary_active_idx == Some(i);
            let row_s = self
                .stack
                .scale(dist, is_sel, self.hovered_line == Some(i), false);
            cursor += self.line_states[i].measured_height * row_s
                + dyn_line_spacing * (0.62 + 0.38 * row_s);
            if self.interlude.after_line_idx == Some(i) && self.interlude_height_spring.value > 0.5
            {
                cursor += self.interlude_height_spring.value;
            }
        }
        let selected_screen_y = self.stack.anchor_y(eff_vp_h);
        let anchor_rel = self.rel_y_scratch.get(anchor_idx).copied().unwrap_or(0.0);
        for i in 0..n {
            let desired_y = selected_screen_y + (self.rel_y_scratch[i] - anchor_rel);
            let st = &mut self.line_states[i];
            st.y_spring.snap(desired_y);
            st.pending_target_y = desired_y;
            st.stagger_delay_rem = 0.0;
        }
        self.heights_backfilled = true;
    }

    pub fn has_animating_springs(&self) -> bool {
        if !self.interlude_height_spring.is_settled()
            || (self.user_scroll_offset - self.user_scroll_target).abs() > 0.2
            || self.user_scroll_vel.abs() > 0.5
        {
            return true;
        }
        self.line_states.iter().any(|st| {
            st.stagger_delay_rem > 0.0
                || !st.y_spring.is_settled()
                || !st.scale_spring.is_settled_norm()
                || !st.press_spring.is_settled_norm()
                || !st.active_blend.is_settled_norm()
                || !st.blur_spring.is_settled()
                || st.has_active_sweep
        })
    }

    /// Update active line selection, cascade stagger delays, interlude dots,
    /// and integrate every spring by `dt_sec`.
    pub fn step(
        &mut self,
        lyrics: &PreparedLyrics,
        playhead_sec: f64,
        viewport_h: f32,
        dt_sec: f32,
        reduce_motion: bool,
    ) {
        if lyrics.lines.is_empty() || self.line_states.len() != lyrics.lines.len() {
            return;
        }

        if self.last_playhead_sec >= 0.0
            && playhead_sec + PLAYHEAD_JITTER_SEC < self.last_playhead_sec
        {
            for st in &mut self.line_states {
                st.max_word_t = -1.0;
            }
            self.last_playhead_sec = playhead_sec;
        } else if self.last_playhead_sec < 0.0 || playhead_sec > self.last_playhead_sec {
            self.last_playhead_sec = playhead_sec;
        }

        let dt_clean = if dt_sec.is_finite() {
            dt_sec.clamp(0.0, 2.0)
        } else {
            1.0 / 60.0
        };
        let is_hitch = dt_clean > Spring1D::HITCH_DT_THRESHOLD_SEC || reduce_motion;

        // Smooth 2nd-order manual scroll + critically damped return spring.
        // Without timing there is no sung line to return to.
        if self.user_scroll_until.is_some_and(|t| Instant::now() >= t) {
            self.user_scroll_until = None;
        }
        if self.user_scroll_until.is_none() && lyrics.synced {
            self.user_scroll_target = 0.0;
        }
        {
            let k = if self.user_scroll_until.is_some() {
                320.0
            } else {
                90.0
            };
            let c = if self.user_scroll_until.is_some() {
                35.8
            } else {
                19.2
            };
            let mut sp = Spring1D {
                value: self.user_scroll_offset,
                velocity: self.user_scroll_vel,
                target: self.user_scroll_target,
                mass: 1.0,
                stiffness: k,
                damping: c,
            };
            if reduce_motion {
                sp.snap(self.user_scroll_target);
            } else {
                sp.step(dt_clean);
            }
            self.user_scroll_offset = sp.value;
            self.user_scroll_vel = sp.velocity;
            if (self.user_scroll_offset - self.user_scroll_target).abs() < 0.08
                && self.user_scroll_vel.abs() < 0.25
            {
                self.user_scroll_offset = self.user_scroll_target;
                self.user_scroll_vel = 0.0;
            }
        }

        let line_playhead_sec = if self.last_line_playhead_sec >= 0.0
            && playhead_sec < self.last_line_playhead_sec
            && (self.last_line_playhead_sec - playhead_sec) < 0.25
        {
            self.last_line_playhead_sec
        } else {
            self.last_line_playhead_sec = playhead_sec;
            playhead_sec
        };
        let t_line = line_playhead_sec + ANIMATION_HEADSTART_SEC;

        // 1. Detect >= 7.0s instrumental break.
        let mut interlude_vis = false;
        let mut interlude_after: Option<usize> = None;
        let mut interlude_prog = 0.0f32;
        let mut interlude_env = 0.0f32;

        let first_start = lyrics.lines[0].vocal_start_sec;
        let intro_latched = self.interlude_latched == Some(None);
        let intro_exit = if intro_latched {
            first_start - 0.45
        } else {
            first_start - 0.55
        };
        if !lyrics.synced {
            // Nothing is sung at a known time.
        } else if first_start >= INTERLUDE_MIN_SEC && line_playhead_sec < intro_exit {
            interlude_vis = true;
            interlude_after = None;
            let span = intro_exit.max(0.1);
            interlude_prog = (line_playhead_sec / span).clamp(0.0, 1.0) as f32;
            let rem = (intro_exit - line_playhead_sec).max(0.0) as f32;
            interlude_env = if rem < 0.35 {
                (rem / 0.35).clamp(0.0, 1.0)
            } else {
                1.0
            };
        } else {
            let mut max_prev_end = 0.0f64;
            for k in 0..lyrics.lines.len().saturating_sub(1) {
                max_prev_end = max_prev_end.max(lyrics.lines[k].vocal_end_sec);
                let prev_end = max_prev_end;
                let next_start = lyrics.lines[k + 1].vocal_start_sec;
                let gap = next_start - prev_end;
                if gap < INTERLUDE_MIN_SEC {
                    continue;
                }
                let was_this = self.interlude_latched == Some(Some(k));
                let enter_t = if was_this {
                    prev_end + 0.10
                } else {
                    prev_end + 0.22
                };
                let exit_t = if was_this {
                    next_start - 0.45
                } else {
                    next_start - 0.55
                };
                if line_playhead_sec >= enter_t && line_playhead_sec < exit_t {
                    interlude_vis = true;
                    interlude_after = Some(k);
                    let eff_span = (exit_t - prev_end).max(0.1);
                    interlude_prog =
                        ((line_playhead_sec - prev_end) / eff_span).clamp(0.0, 1.0) as f32;
                    let into = (line_playhead_sec - prev_end) as f32;
                    let rem = (exit_t - line_playhead_sec).max(0.0) as f32;
                    interlude_env = (into / 0.42).min(rem / 0.35).clamp(0.0, 1.0);
                    break;
                }
            }
        }
        self.interlude_latched = if interlude_vis {
            Some(interlude_after)
        } else {
            None
        };
        self.interlude = InterludeDotsState {
            visible: interlude_vis,
            after_line_idx: interlude_after,
            progress: interlude_prog,
            scale_alpha: interlude_env,
        };
        let ih_target = if interlude_vis {
            INTERLUDE_HEIGHT + 16.0
        } else {
            0.0
        };
        if reduce_motion {
            self.interlude_height_spring.snap(ih_target);
        } else {
            self.interlude_height_spring.target = ih_target;
            self.interlude_height_spring.step(dt_clean);
        }

        // 2. Select up to 2 simultaneous active lines (duets / trailing x-bg).
        let mut active_1: Option<usize> = None;
        let mut active_2: Option<usize> = None;
        let timed = if lyrics.synced {
            lyrics.lines.as_slice()
        } else {
            &[]
        };
        for (i, line) in timed.iter().enumerate() {
            let line_start = line.vocal_start_sec;
            if t_line < line_start {
                if line.start_sec > t_line + 10.0 {
                    break;
                }
                continue;
            }
            let line_end = line.vocal_end_sec;
            let next_start_opt = lyrics.lines.get(i + 1).map(|n| n.vocal_start_sec);
            let effective_end = match next_start_opt {
                Some(ns) if line_end <= ns + 0.05 => (line_end + 0.32).min(ns),
                Some(ns) => {
                    let third_entered = lyrics
                        .lines
                        .get(i + 2)
                        .is_some_and(|l3| t_line >= l3.vocal_start_sec);
                    if third_entered {
                        let bg_hold_end =
                            line.bg_range.map(|(_, be)| be).unwrap_or(f64::NEG_INFINITY);
                        (line_end - MAX_END_TIME_OFFSET_SEC)
                            .max(ns)
                            .max(bg_hold_end)
                    } else {
                        line_end
                    }
                }
                None => line_end + 0.85,
            };
            if t_line < effective_end {
                if active_1.is_none() {
                    active_1 = Some(i);
                } else if active_2.is_none() {
                    active_2 = Some(i);
                } else {
                    active_1 = active_2;
                    active_2 = Some(i);
                }
            }
        }

        if active_1.is_none() && !interlude_vis && lyrics.synced {
            if t_line < first_start {
                active_1 = Some(0);
            } else {
                let mut max_prev_end = 0.0f64;
                for k in 0..lyrics.lines.len().saturating_sub(1) {
                    max_prev_end = max_prev_end.max(lyrics.lines[k].vocal_end_sec);
                    let prev_end = max_prev_end;
                    let next_start = lyrics.lines[k + 1].vocal_start_sec;
                    if t_line >= prev_end && t_line < next_start {
                        let gap = next_start - prev_end;
                        if gap >= INTERLUDE_MIN_SEC {
                            if line_playhead_sec >= next_start - 0.45 {
                                active_1 = Some(k + 1);
                            }
                        } else if lyrics.lines[k + 1].has_word_sync {
                            active_1 = Some(k + 1);
                        } else {
                            // Without words to wait for, the next line would light
                            // up before it is sung.
                            active_1 = Some(k);
                        }
                        break;
                    }
                }
            }
        }

        // 3. Anchor line index at ~24% of viewport height.
        let anchor_idx = if !lyrics.synced {
            0
        } else if interlude_vis {
            match interlude_after {
                None => 0,
                Some(i) => (i + 1).min(lyrics.lines.len() - 1),
            }
        } else if let (Some(i1), Some(i2)) = (active_1, active_2) {
            if t_line >= (lyrics.lines[i1].main_end_sec - MAX_END_TIME_OFFSET_SEC) {
                i2
            } else {
                i1
            }
        } else if let Some(i1) = active_1 {
            i1
        } else {
            let mut last_past: Option<usize> = None;
            for (i, line) in lyrics.lines.iter().enumerate() {
                if t_line >= line.start_sec {
                    last_past = Some(i);
                } else {
                    break;
                }
            }
            last_past.unwrap_or(0)
        };

        let prev_anchor_idx = self.last_anchor_idx;
        let line_changed = self.layout_initialized && prev_anchor_idx != anchor_idx;
        let anchor_jump = if self.layout_initialized {
            anchor_idx.abs_diff(prev_anchor_idx)
        } else {
            0
        };
        let flush_stagger = is_hitch || anchor_jump >= 2;
        self.primary_active_idx = active_1;
        self.secondary_active_idx = active_2;
        self.last_anchor_idx = anchor_idx;
        self.last_viewport_h = viewport_h;

        let dyn_line_spacing = self.stack.spacing(viewport_h);

        let user_scrolling = self.user_scroll_until.is_some() || !lyrics.synced;

        self.rel_y_scratch.clear();
        self.rel_y_scratch.reserve(lyrics.lines.len());
        let mut cursor = 0.0f32;
        if interlude_after.is_none() && self.interlude_height_spring.value > 0.5 {
            cursor += self.interlude_height_spring.value;
        }
        for i in 0..lyrics.lines.len() {
            self.rel_y_scratch.push(cursor);
            let line = &lyrics.lines[i];
            let bg_active = !interlude_vis && line.is_bg_active_at(t_line);
            let is_sel =
                !interlude_vis && (active_1 == Some(i) || active_2 == Some(i) || bg_active);
            let dist = i.abs_diff(anchor_idx);
            let row_s =
                self.stack
                    .scale(dist, is_sel, self.hovered_line == Some(i), user_scrolling);
            cursor += self.line_states[i].measured_height * row_s
                + dyn_line_spacing * (0.62 + 0.38 * row_s);
            if interlude_after == Some(i) && self.interlude_height_spring.value > 0.5 {
                cursor += self.interlude_height_spring.value;
            }
        }

        let selected_screen_y = self.stack.anchor_y(viewport_h);
        let anchor_rel = self.rel_y_scratch.get(anchor_idx).copied().unwrap_or(0.0);

        for i in 0..lyrics.lines.len() {
            let desired_y = selected_screen_y + (self.rel_y_scratch[i] - anchor_rel);
            let st = &mut self.line_states[i];

            if !self.layout_initialized || reduce_motion {
                st.y_spring.snap(desired_y);
                st.pending_target_y = desired_y;
                st.stagger_delay_rem = 0.0;
            } else if flush_stagger {
                st.pending_target_y = desired_y;
                st.stagger_delay_rem = 0.0;
                st.y_spring.target = desired_y;
            } else if (st.pending_target_y - desired_y).abs() > 0.5 {
                let prev_pending = st.pending_target_y;
                st.pending_target_y = desired_y;
                if line_changed && !user_scrolling && active_1.is_some() {
                    if st.stagger_delay_rem > 0.0 {
                        st.y_spring.target = prev_pending;
                    }
                    // Bidirectional cascade wave stagger: 50ms downward, 24ms upward ripple.
                    st.stagger_delay_rem = if i >= anchor_idx {
                        ((i - anchor_idx).min(9) as f32) * LINE_DELAY_SEC
                    } else {
                        ((anchor_idx - i).min(4) as f32) * 0.024
                    };
                } else if st.stagger_delay_rem <= 0.0 {
                    st.y_spring.target = desired_y;
                }
            }

            if st.stagger_delay_rem > 0.0 {
                st.stagger_delay_rem = (st.stagger_delay_rem - dt_clean).max(0.0);
                if st.stagger_delay_rem <= 0.0 {
                    st.y_spring.target = st.pending_target_y;
                }
            } else {
                st.y_spring.target = st.pending_target_y;
            }

            let line = &lyrics.lines[i];
            let bg_active = !interlude_vis && line.is_bg_active_at(t_line);
            let is_sel =
                !interlude_vis && (active_1 == Some(i) || active_2 == Some(i) || bg_active);
            let blend_target = if is_sel { 1.0 } else { 0.0 };
            let dist = i.abs_diff(anchor_idx);
            let is_hov = self.hovered_line == Some(i);
            let scale_target = self.stack.scale(dist, is_sel, is_hov, user_scrolling);
            let target_sigma = if is_sel || is_hov || user_scrolling || reduce_motion {
                0.0
            } else {
                match dist {
                    0 => 1.0,
                    1 => 1.4,
                    2 => 2.4,
                    3 => 3.4,
                    _ => 4.4,
                }
            };

            if !self.layout_initialized || reduce_motion {
                st.active_blend.snap(blend_target);
                st.scale_spring.snap(scale_target);
                st.press_spring.snap(if self.pressed_line == Some(i) {
                    0.95
                } else {
                    1.0
                });
                st.blur_spring.snap(target_sigma);
            } else {
                st.active_blend.target = blend_target;
                st.scale_spring.target = scale_target;
                st.blur_spring.target = target_sigma;
                st.y_spring.step(dt_clean);
                st.scale_spring.step(dt_clean);
                st.press_spring.step(dt_clean);
                st.active_blend.step(dt_clean);
                st.blur_spring.step(dt_clean);
            }

            let _t_word = if is_sel {
                let raw_tw = playhead_sec + SWEEP_HEADSTART_SEC;
                let clamped = st.clamped_word_time(raw_tw);
                st.max_word_t = clamped;
                clamped
            } else {
                if playhead_sec + 0.80 < line.vocal_start_sec {
                    st.max_word_t = -1.0;
                }
                playhead_sec + SWEEP_HEADSTART_SEC
            };

            st.has_active_sweep = is_sel && (line.has_word_sync || !line.bg_units.is_empty());
        }

        self.layout_initialized = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mono_core::{LyricLine, LyricWord, Lyrics};

    #[test]
    fn spring_converges_and_survives_frame_hitch() {
        let mut s = Spring1D::line_change(0.0);
        s.target = 100.0;
        for _ in 0..90 {
            s.step(1.0 / 60.0);
        }
        assert!((s.value - 100.0).abs() < 0.2, "got {}", s.value);

        // Large stall (>250ms) should relax monotonically without overshoot.
        let mut h = Spring1D::line_change(0.0);
        h.target = 200.0;
        h.velocity = 1500.0;
        h.step(0.5);
        assert!(h.value >= 0.0 && h.value <= 200.1, "overshot: {}", h.value);
    }

    #[test]
    fn inactive_window_wheel_scroll_applies_without_animation_frames() {
        let mut animator = LyricsAnimator::default();

        animator.on_user_wheel(-84.0, false);

        assert_eq!(animator.user_scroll_offset, 84.0);
        assert_eq!(animator.user_scroll_target, 84.0);
        assert_eq!(animator.user_scroll_vel, 0.0);
        assert!(animator.is_user_scrolling());
    }

    #[test]
    fn cjk_glow_density_attenuates_dense_ideographs() {
        let latin = cjk_glow_density_scale("shimmering");
        let kana = cjk_glow_density_scale("ひかる");
        let hanzi = cjk_glow_density_scale("星海闪烁");
        assert!((latin - 1.0).abs() < 1e-4);
        assert!(kana < latin && hanzi < kana);
    }

    #[test]
    fn animator_triggers_cascade_stagger_and_interlude_dots() {
        let lyrics = Lyrics {
            lines: vec![
                LyricLine {
                    time_ms: 10_000,
                    duration_ms: 2000,
                    text: "First line".into(),
                    words: vec![LyricWord {
                        time_ms: 10_000,
                        duration_ms: 2000,
                        text: "First line".into(),
                        is_explicit_emphasis: false,
                    }],
                    translation: None,
                    romaji: None,
                    is_duet_secondary: false,
                    bg_text: None,
                    bg_words: Vec::new(),
                },
                LyricLine {
                    time_ms: 12_200,
                    duration_ms: 2000,
                    text: "Second line".into(),
                    words: Vec::new(),
                    translation: None,
                    romaji: None,
                    is_duet_secondary: false,
                    bg_text: None,
                    bg_words: Vec::new(),
                },
                LyricLine {
                    time_ms: 14_400,
                    duration_ms: 2000,
                    text: "Third line".into(),
                    words: Vec::new(),
                    translation: None,
                    romaji: None,
                    is_duet_secondary: false,
                    bg_text: None,
                    bg_words: Vec::new(),
                },
            ],
        };
        let prep = PreparedLyrics::from_core(&lyrics);
        let mut anim = LyricsAnimator::default();
        anim.bind("t1", &prep);

        // Intro >= 7s shows interlude dots.
        anim.step(&prep, 2.0, 720.0, 1.0 / 60.0, false);
        assert!(anim.interlude.visible);
        assert!(anim.interlude.after_line_idx.is_none());

        // Advancing to line 1 staggers line 2 by LINE_DELAY_SEC.
        anim.step(&prep, 10.1, 720.0, 1.0 / 60.0, false);
        anim.step(&prep, 12.2, 720.0, 1.0 / 60.0, false);
        assert!(!anim.interlude.visible);
        assert_eq!(anim.anchor_idx(), 1);
        assert!(anim.line_states[2].stagger_delay_rem > 0.0);
    }

    /// The lit lines at `t` seconds.
    fn lit(prep: &PreparedLyrics, t: f64) -> (Option<usize>, Option<usize>) {
        let mut anim = LyricsAnimator::default();
        anim.bind("t", prep);
        anim.step(prep, t, 720.0, 1.0 / 60.0, false);
        (anim.primary_active_idx, anim.secondary_active_idx)
    }

    #[test]
    fn a_line_without_an_end_is_lit_until_the_next_starts() {
        let lyrics = Lyrics::from_lrc(
            "[00:01.00]one\n[00:06.00]two\n[00:08.00]\n[00:12.00]three\n[00:40.00]four",
            None,
        );
        let prep = PreparedLyrics::from_core(&lyrics);
        assert_eq!(lit(&prep, 5.5), (Some(0), None));
        assert_eq!(lit(&prep, 7.0), (Some(1), None));
        // A short pause keeps the line, as nothing else is sung.
        assert_eq!(lit(&prep, 10.0), (Some(1), None));
        assert_eq!(lit(&prep, 12.0), (Some(2), None));
        // A long one is a break.
        assert_eq!(lit(&prep, 25.0), (None, None));
        assert_eq!(lit(&prep, 200.0), (Some(3), None));
    }

    #[test]
    fn text_without_timing_stays_where_the_reader_put_it() {
        let prep = PreparedLyrics::from_core(&Lyrics::from_plain(&"line\n".repeat(30)));
        let mut anim = LyricsAnimator::default();
        anim.bind("t", &prep);
        anim.step(&prep, 50.0, 720.0, 1.0 / 60.0, false);
        assert_eq!(anim.primary_active_idx, None);
        assert_eq!(anim.anchor_idx(), 0);
        assert!(!anim.interlude.visible);
        anim.on_user_wheel(-300.0, false);
        anim.user_scroll_until = Some(Instant::now());
        for _ in 0..200 {
            anim.step(&prep, 60.0, 720.0, 1.0 / 60.0, false);
        }
        assert_eq!(anim.user_scroll_offset, 300.0);
        // Neither end can be lost.
        anim.on_user_wheel(1e6, false);
        assert_eq!(anim.user_scroll_offset, 0.0);
        anim.on_user_wheel(-1e6, false);
        let last = anim.line_states.last().unwrap().pending_target_y;
        assert!((last - anim.user_scroll_offset - anim.stack.anchor_y(720.0)).abs() < 0.01);
    }

    #[test]
    fn a_small_step_back_resets_the_sweep() {
        let lyrics = Lyrics::from_yrc("[1000,4000](1000,2000,0)Hello (3000,2000,0)world", None);
        let prep = PreparedLyrics::from_core(&lyrics);
        let mut anim = LyricsAnimator::default();
        anim.bind("t", &prep);
        anim.step(&prep, 3.0, 720.0, 1.0 / 60.0, false);
        assert_eq!(anim.line_states[0].clamped_word_time(2.9), 3.1);
        anim.step(&prep, 2.5, 720.0, 1.0 / 60.0, false);
        assert!((anim.line_states[0].max_word_t - 2.6).abs() < 1e-9);
    }

    #[test]
    fn thai_syllables_are_not_one_long_word() {
        let lyrics = Lyrics::from_yrc("[0,900](0,300,0)ความ(300,300,0)รัก(600,300,0)นี้", None);
        assert_eq!(PreparedLyrics::from_core(&lyrics).lines[0].units.len(), 3);
    }

    #[test]
    fn word_cjk_units_merge_latin_syllables_and_split_cjk() {
        let words = vec![
            LyricWord {
                time_ms: 1000,
                duration_ms: 300,
                text: "shim".into(),
                is_explicit_emphasis: false,
            },
            LyricWord {
                time_ms: 1300,
                duration_ms: 600,
                text: "mering ".into(),
                is_explicit_emphasis: false,
            },
            LyricWord {
                time_ms: 2000,
                duration_ms: 1600,
                text: "星海".into(),
                is_explicit_emphasis: false,
            },
        ];
        let text = "shimmering 星海";
        let units = build_word_cjk_units(&words, text);
        assert_eq!(units.len(), 3);
        assert_eq!(units[0].ch_str, "shimmering");
        assert_eq!(units[0].sub_spans.len(), 2);
        assert_eq!(units[1].ch_str, "星");
        assert_eq!(units[2].ch_str, "海");
        assert!(units[0].sweep_progress(1.3) > 0.3 && units[0].sweep_progress(1.3) < 0.5);
    }
}
