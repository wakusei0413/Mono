use gpui_kit::*;

use super::BIG_COVER;

/// Responsive two-column geometry for the immersive now-playing page across
/// compact, standard, tall, ultrawide, and DPI/UI-scaled viewports.
#[derive(Debug, Clone, Copy)]
pub(super) struct LyricsLayout {
    pub(super) left_col_w: Pixels,
    pub(super) cover_design_px: f32,
    pub(super) right_col_w: Pixels,
    pub(super) column_gap: Pixels,
    pub(super) horizontal_inset: Pixels,
    pub(super) top_gap: Pixels,
    pub(super) bottom_gap: Pixels,
    pub(super) viewport_h: Pixels,
    pub(super) compact_left: bool,
}

impl LyricsLayout {
    pub(super) fn compute(vw: f32, avail_h: f32, ui_scale: f32, has_chapter_pill: bool) -> Self {
        let s = ui_scale.max(0.5);
        let scaled = |v: f32| v * s;

        let min_side_pad = (vw * 0.065).clamp(scaled(32.).min(vw * 0.07), scaled(96.).max(88.));
        let usable_w = (vw - min_side_pad * 2.0).max(320.);

        // Let the stage expand on large monitors (even at low UI scale) while
        // capping reading width so lyrics stay comfortable to scan.
        let max_stage_w = 1520.0_f32.max(scaled(1380.));
        let stage_w = usable_w.min(max_stage_w);

        let column_gap = (stage_w * 0.052).clamp(scaled(24.).min(44.), scaled(80.).max(84.));
        let avail_cols_w = (stage_w - column_gap).max(280.);

        // Reserve space for right-column tabs and lyrics before sizing the cover
        // so high UI scales on compact windows don't crush the header controls.
        let min_right_w = scaled(340.).min(avail_cols_w * 0.62);
        let max_cover_from_w = (avail_cols_w - min_right_w).min(avail_cols_w * 0.43);

        let meta_base = if has_chapter_pill { 148. } else { 116. };
        let meta_h = scaled(meta_base);
        let min_vert_pad = scaled(20.).min(avail_h * 0.08);
        let max_cover_from_h =
            (avail_h - meta_h - min_vert_pad).max(scaled(140.).min(avail_h * 0.55));

        let max_cover_px = 580.0_f32.max(scaled(BIG_COVER));
        let min_cover_px = scaled(140.).min(avail_cols_w * 0.36);
        let left_col_w = max_cover_from_w
            .min(max_cover_from_h)
            .min(max_cover_px)
            .max(min_cover_px);

        let max_right_w = 780.0_f32.max(scaled(700.));
        let right_col_w = (avail_cols_w - left_col_w).min(max_right_w).max(200.);

        let used_w = left_col_w + column_gap + right_col_w;
        let horizontal_inset = ((vw - used_w) * 0.5).max(min_side_pad);

        // Keep cover top edge aligned with the right header bar while optically
        // centering both columns vertically on tall displays.
        let compact_left = left_col_w < scaled(340.);
        let actual_meta_h = scaled(if compact_left {
            if has_chapter_pill { 122. } else { 92. }
        } else {
            meta_base
        });
        let left_content_h = left_col_w + actual_meta_h;
        let spare_h = (avail_h - left_content_h).max(0.);
        let top_gap = (spare_h * 0.46).clamp(scaled(8.).min(avail_h * 0.04), avail_h * 0.24);
        let bottom_gap = (spare_h * 0.36).clamp(scaled(12.).min(avail_h * 0.05), avail_h * 0.20);
        let viewport_h = (avail_h - top_gap - bottom_gap).max(scaled(180.));

        Self {
            left_col_w: px(left_col_w),
            cover_design_px: (left_col_w / s).max(120.),
            right_col_w: px(right_col_w),
            column_gap: px(column_gap),
            horizontal_inset: px(horizontal_inset),
            top_gap: px(top_gap),
            bottom_gap: px(bottom_gap),
            viewport_h: px(viewport_h),
            compact_left,
        }
    }
}

pub(super) fn has_lyric_content<'a>(mut lines: impl Iterator<Item = &'a str>) -> bool {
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
