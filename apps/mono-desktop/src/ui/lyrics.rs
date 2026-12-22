//! Full-window "now playing" page with spring-scrolled lyrics.

use crate::theme::ThemeExt as _;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, StyledExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{Chapter, format_duration};
use rust_i18n::t;

use super::MonoApp;
use super::crystal_cover::{CrystalContent, CrystalCoverView, CrystalSpec};
use super::lyrics_engine::{
    LYRIC_BOT_FADE_DIP, LYRIC_HIT_MIN_EDGE_FADE, LYRIC_TOP_FADE_DIP, LYRICS_REVEAL_DURATION_SEC,
    LyricsAnimator, PreparedLyrics, SWEEP_HEADSTART_SEC, apply_reveal_extra_blur, eval_edge_fade,
    eval_lyric_line_render_blur, eval_lyrics_reveal_params,
};
use super::lyrics_stage::{LINE_PAD_DIP, LyricsStage, SharpLineOptions, SharpWordTex};
use super::player_bar::player_bar_height;
use super::title_bar::title_bar_height;
use super::widgets::{
    BAR_COVER, album_link, artist_links, cover_image, cover_radius, lucide, own_icon, sz,
};
use crate::assets::own;
use crate::state::{AppState, Load, NowTab};
use crate::theme::MonoTheme;

use super::motion::{FrameClock, PlaybackClock, lerp};

pub(super) const BIG_COVER: f32 = 512.;

/// Responsive two-column geometry for the immersive now-playing page across
/// compact, standard, tall, ultrawide, and DPI/UI-scaled viewports.
#[derive(Debug, Clone, Copy)]
struct LyricsLayout {
    left_col_w: Pixels,
    cover_design_px: f32,
    #[allow(dead_code)]
    right_col_w: Pixels,
    column_gap: Pixels,
    horizontal_inset: Pixels,
    top_gap: Pixels,
    bottom_gap: Pixels,
    viewport_h: Pixels,
    compact_left: bool,
    #[allow(dead_code)]
    lyric_font_scale: f32,
}

impl LyricsLayout {
    fn compute(vw: f32, avail_h: f32, ui_scale: f32, has_chapter_pill: bool) -> Self {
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

        let lyric_font_scale = (right_col_w / scaled(560.)).clamp(0.82, 1.10);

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
            lyric_font_scale,
        }
    }
}

/// Shared slot an element writes its window-space bounds into while painting.
pub type BoundsCell = Rc<Cell<Option<Bounds<Pixels>>>>;

/// Bounds of the player-bar cover plus the window height at measure time
/// (the bar is bottom-anchored, so a later resize shifts it vertically).
pub type BarCoverCell = Rc<Cell<Option<(Bounds<Pixels>, Pixels)>>>;

pub fn measure_bar(cell: BarCoverCell) -> impl IntoElement {
    canvas(
        move |bounds, window, _| cell.set(Some((bounds, window.viewport_size().height))),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

pub struct LyricsScroll {
    track_id: Option<String>,
    /// Pre-subdivided lyrics model rebuilt once when the track/lyrics change.
    prepared: Option<PreparedLyrics>,
    /// Exact AM-Light spring physics coordinator (cascade stagger, duets,
    /// interlude dots, optical blur targets, per-unit lifts).
    animator: LyricsAnimator,
    /// Unified cross-platform `cosmic-text` + `wgpu` (`shaders/lyrics.wgsl`) optical stage
    /// (cached low-res DoF bokeh + throttled low-res dual-sigma bloom).
    stage: Option<LyricsStage>,
    stage_loading: bool,
    retired_imgs: Vec<Arc<RenderImage>>,
    hovered_line: Option<usize>,
    reveal_progress: f32,
    phase: f32,
    last_seek_ms: Option<u64>,
    /// Smooth 60/120 fps playback clock.
    playback_clock: PlaybackClock,
    clock: FrameClock,
    cover_slide: super::motion::SpringValue,
    center_target: bool,
    crystal_cover: Option<Entity<CrystalCoverView>>,
}

impl Default for LyricsScroll {
    fn default() -> Self {
        Self {
            track_id: None,
            prepared: None,
            animator: LyricsAnimator::default(),
            stage: None,
            stage_loading: false,
            retired_imgs: Vec::new(),
            hovered_line: None,
            reveal_progress: 1.0,
            phase: 0.0,
            last_seek_ms: None,
            playback_clock: PlaybackClock::default(),
            clock: FrameClock::new(),
            crystal_cover: None,
            cover_slide: super::motion::SpringValue::critically_damped(18.),
            center_target: false,
        }
    }
}

impl LyricsScroll {
    fn ensure_crystal_cover(
        &mut self,
        spec: CrystalSpec,
        cx: &mut Context<MonoApp>,
    ) -> Entity<CrystalCoverView> {
        match &self.crystal_cover {
            Some(existing) => {
                existing.update(cx, |view, cx| view.sync_spec(spec, cx));
                existing.clone()
            }
            None => {
                let entity = cx.new(|cx| CrystalCoverView::new(spec, cx));
                self.crystal_cover = Some(entity.clone());
                entity
            }
        }
    }

    /// Warm up `cosmic-text`'s `FontSystem` on a background thread so opening
    /// the now-playing page on a fresh launch never stalls the UI thread.
    pub(super) fn prewarm_stage(&mut self, window: &mut Window, cx: &mut Context<MonoApp>) {
        if self.stage.is_some() || self.stage_loading {
            return;
        }
        self.stage_loading = true;
        let task = cx.background_executor().spawn(async { LyricsStage::new() });
        cx.spawn_in(window, async move |this, cx| {
            let stage = task.await;
            let _ = this.update(cx, |app, cx| {
                app.lyrics.stage_loading = false;
                if app.lyrics.stage.is_none() {
                    app.lyrics.stage = Some(stage);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn flush_retired(&mut self, cx: &mut Context<MonoApp>) {
        if self.retired_imgs.is_empty() {
            return;
        }
        let to_drop = std::mem::take(&mut self.retired_imgs);
        cx.defer(move |cx| {
            for img in to_drop {
                cx.drop_image(img, None);
            }
        });
    }
}

/// Stage-to-cover scale ratio for the large 3D crystal on the now-playing page.
const LYRICS_CRYSTAL_SCALE: f32 = 1.44 * crate::gpu_fx::CRYSTAL_OVERSCAN;

fn crystal_track_key(key: &mono_core::TrackKey) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

fn crystal_stage(cover_size: f32) -> u32 {
    (cover_size * LYRICS_CRYSTAL_SCALE).round() as u32
}

fn flat_artwork(url: Option<&str>, radius: Pixels, large_opacity: f32) -> Div {
    div()
        .relative()
        .rounded(radius)
        .overflow_hidden()
        .when_some(url, |d, url| {
            d.child(cover_image(url, BAR_COVER, radius)).child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(large_opacity)
                    .child(cover_image(url, BIG_COVER, radius)),
            )
        })
}

fn has_lyric_content<'a>(mut lines: impl Iterator<Item = &'a str>) -> bool {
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

impl MonoApp {
    /// The artwork travelling between the player bar and the lyrics page
    /// while the page slides (shared-element transition).
    pub(super) fn render_cover_flight(
        &self,
        progress: f32,
        window: &Window,
        cx: &App,
    ) -> Option<AnyElement> {
        let (mut from, height_then) = self.bar_cover_bounds.get()?;
        from.origin.y += window.viewport_size().height - height_then;
        let to = self.lyrics_cover_bounds.get()?;

        let state = self.state.read(cx);
        let track = state.current_track()?;
        let url = track.album.cover_url.as_deref();
        let to_cover = to.size.width.as_f32() / super::widgets::scale();
        let from_radius = cover_radius(BAR_COVER, cx);
        let to_radius = cover_radius(to_cover, cx);
        let radius = px(lerp(from_radius.as_f32(), to_radius.as_f32(), progress));
        let x = lerp(from.origin.x.as_f32(), to.origin.x.as_f32(), progress);
        let y = lerp(from.origin.y.as_f32(), to.origin.y.as_f32(), progress);
        let size = lerp(from.size.width.as_f32(), to.size.width.as_f32(), progress);

        // Carry the flat cover most of the way. Only introduce the crystal near
        // the large endpoint, so reversing the spring also reverses the handoff.
        let crystal = if progress > 0.65 && state.settings.theme.advanced_visual_effects {
            self.lyrics.crystal_cover.as_ref().and_then(|entity| {
                entity
                    .read(cx)
                    .rendered_frame(crystal_track_key(&track.key), url)
            })
        } else {
            None
        };
        let t = ((progress - 0.65) / 0.35).clamp(0., 1.);
        let mix = if crystal.is_some() {
            t * t * (3. - 2. * t)
        } else {
            0.
        };
        let to_w = to.size.width.as_f32();
        if to_w <= 0.0 {
            return None;
        }
        let stage = px(size * sz(crystal_stage(to_cover) as f32).as_f32() / to_w);
        let inset = (stage - px(size)) * 0.5;

        Some(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .size(px(size))
                .child(
                    flat_artwork(url, radius, progress)
                        .size_full()
                        .opacity(1. - mix),
                )
                .when_some(crystal, |d, frame| {
                    d.child(
                        img(frame)
                            .absolute()
                            .left(-inset)
                            .top(-inset)
                            .size(stage)
                            .object_fit(ObjectFit::Contain)
                            .opacity(mix),
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn render_lyrics(
        &mut self,
        progress: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ink = white();
        let mono = MonoTheme::get(cx).clone();
        let s = self.state.read(cx);
        let Some(track) = s.current_track().cloned() else {
            return div().into_any_element();
        };
        let status_pos_ms = s.status.position.as_millis() as u64;
        let playing = s.status.state == mono_audio::PlaybackState::Playing;
        let liked = s.is_liked(&track);
        let like_count = s.like_count.clone().filter(|s| !s.trim().is_empty());
        let speed = s.settings.speed;
        let show_translation = s.settings.show_lyric_translation;
        let show_romaji = s.settings.show_lyric_romaji;
        let lyric_offset_ms = s.lyric_offset_ms;
        let lyrics = s.lyrics.clone();
        let has_lyrics = lyrics
            .ready()
            .is_some_and(|l| has_lyric_content(l.lines.iter().map(|line| line.text.as_ref())));
        let has_translation = lyrics.ready().is_some_and(|l| l.has_translation());
        let has_romaji = lyrics.ready().is_some_and(|l| l.has_romaji());
        let chapters = s.chapters.clone();
        let has_chapters = !chapters.is_empty();
        let state = self.state.clone();
        let tab = s.now_tab;
        let supports_comments = s
            .provider_caps(track.key.provider)
            .has(mono_core::Capability::Comments);
        let active_tab = match tab {
            NowTab::Comments if supports_comments => NowTab::Comments,
            NowTab::Chapters if has_chapters => NowTab::Chapters,
            _ => NowTab::Lyrics,
        };
        // Keep the previous destination while the next track's lyrics resolve.
        if active_tab != NowTab::Lyrics {
            self.lyrics.center_target = false;
        } else if lyrics.ready().is_some() {
            self.lyrics.center_target = !has_lyrics;
        } else if !matches!(&lyrics, Load::Loading) {
            self.lyrics.center_target = false;
        }
        let centered = self.lyrics.center_target;
        let slide = self
            .lyrics
            .cover_slide
            .sample(f32::from(centered), window)
            .clamp(0., 1.);
        let comment_total = s.comments.ready().map(|c| c.total);
        let accent = cx.theme().primary;

        if self.lyrics.track_id.as_deref() != Some(track.id()) {
            self.lyrics.track_id = Some(track.id().to_string());
            self.lyrics.prepared = None;
            self.lyrics.hovered_line = None;
            self.lyrics.reveal_progress = 0.0;
            self.lyrics.last_seek_ms = None;
            if let Some(stage) = self.lyrics.stage.as_mut() {
                stage.clear_cache(&mut self.lyrics.retired_imgs);
            }
            self.lyrics.playback_clock.reset(status_pos_ms);
            self.lyrics.clock.reset();
        }

        // Detect external seek (progress bar drag / jump) so word clamps reset immediately.
        if let Some(prev) = self.lyrics.last_seek_ms
            && status_pos_ms.abs_diff(prev) > 900
        {
            self.lyrics.animator.reset_word_clamps();
        }
        self.lyrics.last_seek_ms = Some(status_pos_ms);

        // Only park the animation clock when the window is actually hidden or
        // minimized. A non-active window behind another window can still be
        // visible and must keep scrolling lyrics smoothly; `FrameClock::tick`
        // clamps dt so compositor stalls never teleport springs.
        let window_visible = !super::is_window_hidden(window, self.window_hidden.get());
        let dt = if window_visible {
            self.lyrics.clock.tick().clamp(0.0, 0.05)
        } else {
            self.lyrics.clock.reset();
            0.0
        };
        let reduce_motion = super::motion::reduced_motion();
        if playing && !reduce_motion {
            self.lyrics.phase = (self.lyrics.phase + dt) % (std::f32::consts::TAU * 100.0);
        }
        if self.lyrics.reveal_progress < 1.0 {
            if reduce_motion {
                self.lyrics.reveal_progress = 1.0;
            } else {
                self.lyrics.reveal_progress =
                    (self.lyrics.reveal_progress + dt / LYRICS_REVEAL_DURATION_SEC).min(1.0);
            }
        }

        let smooth_sec =
            self.lyrics
                .playback_clock
                .smooth_position_sec(status_pos_ms, playing, speed);
        let playhead_sec = (smooth_sec + lyric_offset_ms as f64 / 1000.0).max(0.0);
        let dpi_scale = window.scale_factor().clamp(1.0, 4.0);
        let grid = super::motion::PixelGrid::new(dpi_scale);

        let active_chapter_idx = chapters.iter().rposition(|c| c.start_ms <= status_pos_ms);
        let active_chapter_title =
            active_chapter_idx.and_then(|i| chapters.get(i).map(|c| c.title.clone()));

        let page_h = window.viewport_size().height;
        let avail_h = (page_h - player_bar_height() - title_bar_height()).max(sz(200.));
        let vw = window.viewport_size().width;
        let layout = LyricsLayout::compute(
            vw.as_f32(),
            avail_h.as_f32(),
            super::widgets::scale(),
            active_chapter_title.is_some(),
        );
        let cover_size = layout.cover_design_px;
        let left_col_w = px(grid.snap(layout.left_col_w.as_f32()));
        let column_gap = layout.column_gap;
        let right_col_w_f = layout.right_col_w.as_f32();
        let advanced_fx = self.state.read(cx).settings.theme.advanced_visual_effects;
        let lyrics_crystal = (advanced_fx && crate::gpu_fx::is_ready()).then(|| {
            let stage_px = crystal_stage(cover_size);
            let spec = CrystalSpec {
                route_key: crystal_track_key(&track.key),
                cover_url: track.album.cover_url.clone(),
                round_shape: false,
                content: if track.album.cover_url.is_some() {
                    CrystalContent::Cover
                } else {
                    CrystalContent::Placeholder
                },
                stage_px,
                cover_fetch_px: BIG_COVER as u32,
                force_dark: true,
                face_front: true,
                interactive: true,
                animate_on_init: false,
                music_reactive: window_visible && playing && progress >= 1. && !reduce_motion,
            };
            (stage_px as f32, self.lyrics.ensure_crystal_cover(spec, cx))
        });
        let cover_url = track.album.cover_url.as_deref();
        let crystal_ready = lyrics_crystal.as_ref().is_some_and(|(_, entity)| {
            entity
                .read(cx)
                .rendered_frame(crystal_track_key(&track.key), cover_url)
                .is_some()
        });
        let horizontal_inset = px(grid.snap(layout.horizontal_inset.as_f32()));
        let top_gap = px(grid.snap(layout.top_gap.as_f32()));
        let bottom_gap = px(grid.snap(layout.bottom_gap.as_f32()));
        let _viewport_h = layout.viewport_h;
        // Full-height lyrics stage (title bar -> player bar), matching AM-Light's open canvas.
        let stage_h = avail_h.max(sz(240.)).as_f32();
        // Generous Apple Music bold typography balanced against the large album cover.
        let user_font_mul = (mono.lyric_font_size / 26.0).clamp(0.82, 1.38);
        let base_font_sz = ((right_col_w_f * 0.063)
            .min((stage_h * 0.067).max(40.0))
            .clamp(38.0, 58.0)
            * user_font_mul)
            .clamp(32.0, 64.0);
        let vocal_max_w = (right_col_w_f * 0.92).max(180.0);
        let fs = px(base_font_sz);
        let theme_font = cx.theme().font_family.clone();

        let lines: AnyElement = match &lyrics {
            Load::Ready(l) if has_lyrics => {
                // Keep the opening slide animation smooth on a fresh launch by
                // waiting for the background `FontSystem` warmup instead of
                // blocking the UI thread synchronously on frame 1.
                if self.lyrics.stage.is_none() {
                    self.lyrics.prewarm_stage(window, cx);
                    div()
                        .text_color(ink.opacity(0.5))
                        .child(t!("lyrics.loading"))
                        .into_any_element()
                } else {
                // Rebuild pre-subdivided `PreparedLyrics` whenever track/content/upgrade changes
                // (including LRC -> YRC/QRC/TTML word-sync upgrades with the same line count).
                let content_hash = PreparedLyrics::core_content_hash(l);
                let needs_rebuild = self
                    .lyrics
                    .prepared
                    .as_ref()
                    .is_none_or(|p| p.content_hash != content_hash);
                if needs_rebuild {
                    let prep = PreparedLyrics::from_core(l);
                    self.lyrics.animator.bind(track.id(), &prep);
                    self.lyrics.prepared = Some(prep);
                    self.lyrics.reveal_progress = 0.0;
                } else if let Some(ref prep) = self.lyrics.prepared {
                    self.lyrics.animator.bind(track.id(), prep);
                }

                let prep = self.lyrics.prepared.clone().unwrap();
                let (_reveal_eased, reveal_extra_blur, reveal_opacity_mul, reveal_slide_dy) =
                    eval_lyrics_reveal_params(self.lyrics.reveal_progress, reduce_motion);
                let origin_x_left = 16.0_f32;
                let origin_x_right = (right_col_w_f - vocal_max_w - 16.0).max(0.0);

                // Ensure low-res `cosmic-text` layouts exist & backfill exact logical DIP heights.
                let mut retired = std::mem::take(&mut self.lyrics.retired_imgs);
                let heights: Vec<f32> = {
                    let stage = self.lyrics.stage.as_mut().expect("checked stage.is_some()");
                    stage.ensure_layouts(
                        &prep,
                        theme_font.as_ref(),
                        vocal_max_w,
                        base_font_sz,
                        show_translation,
                        show_romaji,
                        &mut retired,
                    );
                    stage.line_heights().collect()
                };
                self.lyrics.retired_imgs = retired;
                for (i, h) in heights.into_iter().enumerate() {
                    if let Some(st) = self.lyrics.animator.line_states.get_mut(i) {
                        st.measured_height = h;
                    }
                }

                if self.lyrics.animator.needs_initial_height_snap() {
                    self.lyrics
                        .animator
                        .step(&prep, playhead_sec, stage_h, 0.0, reduce_motion);
                    self.lyrics
                        .animator
                        .snap_y_layout_to_measured_heights(stage_h);
                }

                self.lyrics.animator.hovered_line = self.lyrics.hovered_line;
                self.lyrics
                    .animator
                    .step(&prep, playhead_sec, stage_h, dt, reduce_motion);

                let user_scrolling = self.lyrics.animator.is_user_scrolling();
                let anchor_idx = self.lyrics.animator.anchor_idx();
                let t_sweep = playhead_sec + SWEEP_HEADSTART_SEC;
                let scroll_off = self.lyrics.animator.user_scroll_offset;

                let mut visual_layers: Vec<AnyElement> = Vec::new();
                let mut hit_targets: Vec<AnyElement> = Vec::new();

                // Animated 3-dot instrumental break countdown indicator (>= 7.0s).
                if self.lyrics.animator.interlude.visible
                    && self.lyrics.animator.interlude.scale_alpha > 0.02
                {
                    let env = self.lyrics.animator.interlude.scale_alpha;
                    let prog = self.lyrics.animator.interlude.progress;
                    let dots_y = match self.lyrics.animator.interlude.after_line_idx {
                        None => self
                            .lyrics
                            .animator
                            .line_states
                            .first()
                            .map(|s| s.y_spring.value - 44.0)
                            .unwrap_or(80.0),
                        Some(pi) => self
                            .lyrics
                            .animator
                            .line_states
                            .get(pi)
                            .map(|s| s.y_spring.value + s.measured_height + 16.0)
                            .unwrap_or(120.0),
                    } - scroll_off
                        + reveal_slide_dy;
                    let edge_mul = eval_edge_fade(
                        dots_y + 14.0,
                        0.0,
                        stage_h,
                        LYRIC_TOP_FADE_DIP,
                        LYRIC_BOT_FADE_DIP,
                    );
                    if edge_mul > 0.02 {
                        // Only opacity changes. Keep every circle on the same device-pixel
                        // row and keep its advance independent of the countdown.
                        let diameter = grid.snap((base_font_sz * 0.27).clamp(9.0, 14.0));
                        let pitch = diameter * 1.85;
                        let top = grid.centered(dots_y + 18.0, diameter).origin;
                        for d in 0..3 {
                            let t = (prog * 3.0 - d as f32).clamp(0.0, 1.0);
                            let fill = t * t * (3.0 - 2.0 * t);
                            let alpha = (0.30 + 0.62 * fill) * env * reveal_opacity_mul * edge_mul;
                            visual_layers.push(
                                div()
                                    .absolute()
                                    .left(px(grid.slot(origin_x_left, pitch, d)))
                                    .top(px(top))
                                    .size(px(diameter))
                                    .rounded_full()
                                    .bg(ink.opacity(alpha))
                                    .into_any_element(),
                            );
                        }
                    }
                }

                let interlude = &self.lyrics.animator.interlude;
                let preview_idx = interlude.after_line_idx.map_or(0, |idx| idx + 1);
                let preview_alpha = if interlude.visible && !user_scrolling {
                    interlude.scale_alpha * (0.64 + 0.10 * interlude.progress)
                } else {
                    0.0
                };

                // Render visible lines (O(1) frustum culling, max 1 bokeh blur bake/frame!).
                let top_fade_dip = LYRIC_TOP_FADE_DIP + 12.0;
                let bot_fade_dip = LYRIC_BOT_FADE_DIP + 12.0;
                let mut blur_bakes_this_frame = 0usize;
                for i in 0..prep.lines.len() {
                    let st = self.lyrics.animator.line_states[i].clone();
                    let line = &prep.lines[i];
                    // Share one physical baseline across the row, including all word masks.
                    let screen_y = grid.snap(st.y_spring.value - scroll_off + reveal_slide_dy);
                    let total_h = st.measured_height;
                    if screen_y + total_h < -96.0 || screen_y > stage_h + 96.0 {
                        continue;
                    }
                    let edge_fade = eval_edge_fade(
                        screen_y + total_h * 0.5,
                        0.0,
                        stage_h,
                        top_fade_dip,
                        bot_fade_dip,
                    );
                    if edge_fade <= 0.01 {
                        continue;
                    }

                    let is_right = line.is_duet_secondary || line.is_rtl;
                    let origin_x = if is_right {
                        origin_x_right
                    } else {
                        origin_x_left
                    };
                    let active_w = st.active_blend.value.clamp(0.0, 1.0);
                    let line_t_sweep = st.clamped_word_time(t_sweep);
                    let is_hov = self.lyrics.hovered_line == Some(i);
                    let preview = i == preview_idx && preview_alpha > 0.0;
                    let is_selected = st.active_blend.target > 0.5;
                    let is_bg_live = !self.lyrics.animator.interlude.visible
                        && line.is_bg_active_at(line_t_sweep);
                    let (base_vec, base_sigma) = eval_lyric_line_render_blur(
                        line.has_word_sync,
                        !line.bg_units.is_empty(),
                        is_selected,
                        is_bg_live,
                        active_w,
                        if preview { 0.0 } else { st.blur_spring.value },
                        reduce_motion,
                        is_hov,
                        user_scrolling,
                    );
                    let (use_vector_layer, render_sigma) = apply_reveal_extra_blur(
                        base_vec,
                        base_sigma,
                        reveal_extra_blur,
                        reduce_motion,
                    );
                    let dist = i.abs_diff(anchor_idx);
                    let inactive_base_alpha: f32 = if is_hov {
                        0.94
                    } else if user_scrolling {
                        0.68
                    } else {
                        match dist {
                            0 => 0.56,
                            1 => 0.46,
                            2 => 0.34,
                            3 => 0.24,
                            _ => 0.15,
                        }
                    };
                    let inactive_base_alpha = if preview {
                        inactive_base_alpha.max(preview_alpha)
                    } else {
                        inactive_base_alpha
                    };
                    let line_vis_alpha = reveal_opacity_mul * edge_fade;
                    let clickable = edge_fade >= LYRIC_HIT_MIN_EDGE_FADE;
                    let combined_scale = st.scale_spring.value * st.press_spring.value;
                    let at_ms = (line.start_sec * 1000.0).round() as u64;
                    let state_click = state.clone();
                    let pivot_x = if is_right { vocal_max_w } else { 0.0 };
                    // Anchor vertical scale to the line top (0.0) so scaled height `total_h * scale`
                    // matches `rel_y_scratch` 1:1 with zero vertical drift or uneven gaps!
                    let pivot_y = 0.0_f32;
                    let hit_h = (total_h * combined_scale).max(24.0);
                    let sung_a = (inactive_base_alpha + (0.99 - inactive_base_alpha) * active_w)
                        * line_vis_alpha;
                    let up_a = (inactive_base_alpha + (0.40 - inactive_base_alpha) * active_w)
                        * line_vis_alpha;

                    // All visuals are painted in a single stationary stage-space layer (origin 0,0),
                    // completely bypassing per-line Taffy layout rounding during spring scroll!
                    let mut drew_blur = false;
                    if !use_vector_layer && render_sigma >= 0.70 {
                        let mut retired = std::mem::take(&mut self.lyrics.retired_imgs);
                        let allow_bake = blur_bakes_this_frame < 3;
                        let hit = self.lyrics.stage.as_mut().and_then(|stage| {
                            stage.get_or_bake_blurred_line(
                                i,
                                vocal_max_w,
                                render_sigma,
                                allow_bake,
                                &mut retired,
                            )
                        });
                        self.lyrics.retired_imgs = retired;
                        if let Some((frame, dw, dh, did_bake)) = hit {
                            if did_bake {
                                blur_bakes_this_frame += 1;
                            }
                            let left = origin_x - LINE_PAD_DIP * combined_scale
                                + (1.0 - combined_scale) * pivot_x;
                            let top = screen_y - LINE_PAD_DIP * combined_scale
                                + (1.0 - combined_scale) * pivot_y;
                            let (sx, sy, sw, sh) =
                                (left, top, dw * combined_scale, dh * combined_scale);
                            visual_layers.push(paint_subpixel_image(frame, sx, sy, sw, sh, sung_a));
                            drew_blur = true;
                        }
                    }

                    if !drew_blur {
                        if use_vector_layer && (line.has_word_sync || !line.bg_units.is_empty()) {
                            let mut retired = std::mem::take(&mut self.lyrics.retired_imgs);
                            let wl = self.lyrics.stage.as_mut().and_then(|stage| {
                                stage.get_or_bake_sharp_words(
                                    i,
                                    line,
                                    vocal_max_w,
                                    base_font_sz,
                                    dpi_scale,
                                    show_translation,
                                    show_romaji,
                                    &mut retired,
                                )
                            });
                            self.lyrics.retired_imgs = retired;
                            if let Some(wl) = wl {
                                if line.has_word_sync {
                                    push_gpu_karaoke_words(
                                        &mut visual_layers,
                                        &mut self.lyrics.retired_imgs,
                                        dpi_scale,
                                        &wl.main_words,
                                        &line.units,
                                        line_t_sweep,
                                        line.is_rtl,
                                        reduce_motion,
                                        true,
                                        sung_a,
                                        up_a,
                                        combined_scale,
                                        pivot_x,
                                        pivot_y,
                                        origin_x,
                                        screen_y,
                                    );
                                }
                                if !line.bg_units.is_empty() {
                                    let bg_a = (inactive_base_alpha * 0.74
                                        + (0.78 - inactive_base_alpha * 0.74) * active_w)
                                        * line_vis_alpha;
                                    let bg_up_a = (inactive_base_alpha * 0.74
                                        + (0.26 - inactive_base_alpha * 0.74) * active_w)
                                        * line_vis_alpha;
                                    push_gpu_karaoke_words(
                                        &mut visual_layers,
                                        &mut self.lyrics.retired_imgs,
                                        dpi_scale,
                                        &wl.bg_words,
                                        &line.bg_units,
                                        line_t_sweep,
                                        line.is_rtl,
                                        reduce_motion,
                                        false,
                                        bg_a,
                                        bg_up_a,
                                        combined_scale,
                                        pivot_x,
                                        pivot_y,
                                        origin_x,
                                        screen_y,
                                    );
                                }
                                if let Some(ref sub) = wl.sub_tex {
                                    let sub_a = (inactive_base_alpha * 0.88
                                        + (0.98 - inactive_base_alpha * 0.88) * active_w)
                                        * line_vis_alpha;
                                    let left = origin_x - sub.pad_dip * combined_scale
                                        + (1.0 - combined_scale) * pivot_x;
                                    let top = screen_y - sub.pad_dip * combined_scale
                                        + (1.0 - combined_scale) * pivot_y;
                                    let (sx, sy, sw, sh) = (
                                        left,
                                        top,
                                        sub.dip_w * combined_scale,
                                        sub.dip_h * combined_scale,
                                    );
                                    visual_layers.push(paint_subpixel_image(
                                        sub.img.clone(),
                                        sx,
                                        sy,
                                        sw,
                                        sh,
                                        sub_a,
                                    ));
                                }
                            }
                        } else {
                            let mut retired = std::mem::take(&mut self.lyrics.retired_imgs);
                            let tex = self.lyrics.stage.as_mut().and_then(|stage| {
                                stage.get_or_bake_sharp_line(
                                    i,
                                    line,
                                    SharpLineOptions {
                                        vocal_max_w,
                                        base_font_sz,
                                        dpi_scale,
                                        show_tr: show_translation,
                                        show_rm: show_romaji,
                                    },
                                    &mut retired,
                                )
                            });
                            self.lyrics.retired_imgs = retired;
                            if let Some(tex) = tex {
                                let left = origin_x - tex.pad_dip * combined_scale
                                    + (1.0 - combined_scale) * pivot_x;
                                let top = screen_y - tex.pad_dip * combined_scale
                                    + (1.0 - combined_scale) * pivot_y;
                                let (sx, sy, sw, sh) = (
                                    left,
                                    top,
                                    tex.dip_w * combined_scale,
                                    tex.dip_h * combined_scale,
                                );
                                visual_layers
                                    .push(paint_subpixel_image(tex.img, sx, sy, sw, sh, sung_a));
                            }
                        }
                    }

                    let view_hov = cx.entity().clone();
                    let view_down = cx.entity().clone();
                    let view_up = cx.entity().clone();

                    // Transparent boxless hit target for hover/click (zero visual jitter!).
                    hit_targets.push(
                        div()
                            .id(("lyric-line", i))
                            .absolute()
                            .left(px(origin_x))
                            .top(px(screen_y.round()))
                            .w(px(vocal_max_w))
                            .h(px(hit_h))
                            .when(clickable, |d| {
                                d.cursor_pointer()
                                    .on_hover(move |hovered, _, cx| {
                                        view_hov.update(cx, |this, cx| {
                                            if *hovered {
                                                if this.lyrics.hovered_line != Some(i) {
                                                    this.lyrics.hovered_line = Some(i);
                                                    cx.notify();
                                                }
                                            } else if this.lyrics.hovered_line == Some(i) {
                                                this.lyrics.hovered_line = None;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        view_down.update(cx, |this, cx| {
                                            this.lyrics.animator.set_pressed_line(Some(i));
                                            cx.notify();
                                        });
                                    })
                                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                                        view_up.update(cx, |this, cx| {
                                            this.lyrics.animator.set_pressed_line(None);
                                            this.lyrics.animator.commit_line_seek(i);
                                            cx.notify();
                                        });
                                    })
                                    .on_click(move |_, _, cx| {
                                        state_click.update(cx, |s, cx| {
                                            s.seek(Duration::from_millis(at_ms), cx)
                                        });
                                    })
                            })
                            .into_any_element(),
                    );
                }

                self.lyrics.flush_retired(cx);

                if window_visible
                    && active_tab == NowTab::Lyrics
                    && (playing
                        || self.lyrics.reveal_progress < 1.0
                        || self.lyrics.animator.has_animating_springs()
                        || self.lyrics.animator.is_user_scrolling())
                {
                    window.request_animation_frame();
                }

                let view_wheel = cx.entity().clone();
                div()
                    .id("lyrics-stage")
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .on_scroll(move |event, _window, cx| {
                        let dy = event.delta.pixel_delta(px(22.)).y.as_f32();
                        if dy.abs() > 0.01 {
                            cx.stop_propagation();
                            view_wheel.update(cx, |this, cx| {
                                this.lyrics.animator.on_user_wheel(dy, true);
                                cx.notify();
                            });
                        }
                    })
                    .child(div().absolute().inset_0().children(visual_layers))
                    .children(hit_targets)
                    .into_any_element()
                }
            }
            Load::Loading | Load::Idle => div()
                .text_color(ink.opacity(0.5))
                .child(t!("lyrics.loading"))
                .into_any_element(),
            _ => div()
                .text_color(ink.opacity(0.5))
                .text_size(fs * 0.72)
                .child(t!("lyrics.instrumental"))
                .into_any_element(),
        };

        // Slides up from the bottom edge.
        // Full window: the player bar overlays the frosted bottom of the mesh.
        let offset = page_h * (1.0 - progress);
        let in_flight = self.flight_active;
        let cover_cell = self.lyrics_cover_bounds.clone();
        let backdrop_layer = self.backdrop.render(window);
        let glass_layer = self.backdrop.render_glass(window);
        let state_like = state.clone();
        let track_like = track.clone();
        let page = div()
            .id("lyrics-page")
            .absolute()
            .top(offset)
            .left_0()
            .right_0()
            .h(page_h)
            .overflow_hidden()
            .bg(rgb(0x161a21))
            .occlude()
            // Cover-derived color-blended Oklab mesh backdrop (opaque, no OS blur).
            .child(backdrop_layer)
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(player_bar_height())
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .w_full()
                            .h(page_h)
                            .child(glass_layer),
                    ),
            )
            .child(
                h_flex()
                    .relative()
                    .size_full()
                    .pb(player_bar_height())
                    .pt(title_bar_height())
                    .px(horizontal_inset)
                    .gap(column_gap)
                    // Left: optically centered artwork + aligned track title / artist·album / like button
                    .child(
                        v_flex()
                            .w(left_col_w)
                            .flex_none()
                            .h_full()
                            .pt(top_gap)
                            .pb(bottom_gap)
                            .items_center()
                            .relative()
                            .left(((vw - left_col_w) * 0.5 - horizontal_inset) * slide)
                            .child(
                                v_flex()
                                    .w(left_col_w)
                                    .gap(if layout.compact_left { sz(20.) } else { sz(28.) })
                                    .child(
                                        div()
                                            .relative()
                                            .size(left_col_w)
                                            .when(in_flight, |d| d.opacity(0.))
                                            .when(!crystal_ready, |d| {
                                                d.child(
                                                    flat_artwork(cover_url, cover_radius(cover_size, cx), 1.)
                                                        .size_full()
                                                        ,
                                                )
                                            })
                                            .when_some(lyrics_crystal, |d, (stage_px, crystal)| {
                                                // Snap the crystal stage origin and extent onto the
                                                // physical pixel grid so it maps 1:1 with zero
                                                // fractional-DPI resampling at rest.
                                                let s = super::widgets::scale();
                                                let slot = grid.centered(
                                                    left_col_w.as_f32() * 0.5,
                                                    stage_px * s,
                                                );
                                                let (origin_dx, origin_dy) =
                                                    if progress >= 1.0 && slide == 0.0 {
                                                        cover_cell
                                                            .get()
                                                            .map(|b| {
                                                                let ox = b.origin.x.as_f32();
                                                                let oy = b.origin.y.as_f32();
                                                                (
                                                                    grid.snap(ox) - ox,
                                                                    grid.snap(oy) - oy,
                                                                )
                                                            })
                                                            .unwrap_or((0.0, 0.0))
                                                    } else {
                                                        (0.0, 0.0)
                                                    };
                                                let left = px(slot.origin + origin_dx);
                                                let top = px(slot.origin + origin_dy);
                                                d.child(
                                                    div()
                                                        .absolute()
                                                        .left(left)
                                                        .top(top)
                                                        .child(crystal),
                                                )
                                            })
                                            // Record the resting position (minus the slide offset).
                                            .child(
                                                canvas(
                                                    move |b, _, _| {
                                                        cover_cell.set(Some(Bounds {
                                                            origin: point(
                                                                b.origin.x,
                                                                b.origin.y - offset,
                                                            ),
                                                            size: b.size,
                                                        }))
                                                    },
                                                    |_, _, _, _| {},
                                                )
                                                .absolute()
                                                .top_0()
                                                .left_0()
                                                .size_full(),
                                            ),
                                    )
                                    // Track identity + like action with an invisible, borderless
                                    // feathered scrim so bright crystal corners never wash out text.
                                    .child(
                                        v_flex()
                                            .relative()
                                            .w_full()
                                            .gap(if layout.compact_left { sz(8.) } else { sz(10.) })
                                            // Seamless Gaussian-feathered ambient scrim (no box, no border, no hard edge).
                                            .child(
                                                div()
                                                    .absolute()
                                                    .left(sz(12.))
                                                    .right(sz(12.))
                                                    .top(sz(8.))
                                                    .bottom(sz(8.))
                                                    .rounded_full()
                                                    .shadow(vec![BoxShadow {
                                                        color: black().opacity(0.30),
                                                        offset: point(px(0.), sz(2.)),
                                                        blur_radius: sz(48.),
                                                        spread_radius: sz(14.),
                                                        inset: false,
                                                    }]),
                                            )
                                            .child(
                                                h_flex()
                                                    .relative()
                                                    .w_full()
                                                    .items_start()
                                                    .justify_between()
                                                    .gap_3()
                                                    .text_color(ink)
                                                    .child(
                                                        v_flex()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .gap(sz(4.))
                                                            .child(
                                                                album_link(
                                                                    &state,
                                                                    &track,
                                                                    "np-title",
                                                                    track.name.clone(),
                                                                    ink.opacity(0.92),
                                                                )
                                                                .when(
                                                                    layout.compact_left,
                                                                    |d| {
                                                                        d.text_xl()
                                                                            .line_height(sz(28.))
                                                                    },
                                                                )
                                                                .when(
                                                                    !layout.compact_left,
                                                                    |d| {
                                                                        d.text_2xl()
                                                                            .line_height(sz(34.))
                                                                    },
                                                                )
                                                                .font_bold(),
                                                            )
                                                            .child(
                                                                h_flex()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .gap_1()
                                                                    .when(
                                                                        layout.compact_left,
                                                                        |d| d.text_xs(),
                                                                    )
                                                                    .when(
                                                                        !layout.compact_left,
                                                                        |d| d.text_sm(),
                                                                    )
                                                                    .text_color(ink.opacity(0.72))
                                                                    .child(artist_links(
                                                                        &state,
                                                                        &track,
                                                                        ink.opacity(0.72),
                                                                        ink,
                                                                    ))
                                                                    .when(
                                                                        !track
                                                                            .album
                                                                            .name
                                                                            .is_empty(),
                                                                        |d| {
                                                                            d.child(
                                                                                div()
                                                                                    .flex_none()
                                                                                    .child("·"),
                                                                            )
                                                                            .child(album_link(
                                                                                &state,
                                                                                &track,
                                                                                "np-album",
                                                                                track
                                                                                    .album
                                                                                    .name
                                                                                    .clone(),
                                                                                ink,
                                                                            ))
                                                                        },
                                                                    ),
                                                            ),
                                                    )
                                                    .child(
                                                        v_flex()
                                                            .flex_none()
                                                            .items_end()
                                                            .gap(sz(4.))
                                                            .child(
                                                                div()
                                                                    .id("np-like")
                                                                    .h(if layout.compact_left {
                                                                        sz(28.)
                                                                    } else {
                                                                        sz(34.)
                                                                    })
                                                                    .min_w(if layout.compact_left {
                                                                        sz(32.)
                                                                    } else {
                                                                        sz(36.)
                                                                    })
                                                                    .px(if layout.compact_left {
                                                                        sz(6.)
                                                                    } else {
                                                                        sz(8.)
                                                                    })
                                                                    .mr(if layout.compact_left {
                                                                        sz(-6.)
                                                                    } else {
                                                                        sz(-8.)
                                                                    })
                                                                    .gap(if layout.compact_left {
                                                                        sz(4.)
                                                                    } else {
                                                                        sz(5.)
                                                                    })
                                                                    .when(layout.compact_left, |d| {
                                                                        d.text_xs()
                                                                    })
                                                                    .when(!layout.compact_left, |d| {
                                                                        d.text_sm()
                                                                    })
                                                                    .font_semibold()
                                                                    .flex_none()
                                                                    .rounded_full()
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .cursor_pointer()
                                                                    .text_color(if liked {
                                                                        accent
                                                                    } else {
                                                                        ink.opacity(0.82)
                                                                    })
                                                                    .hover(|s| {
                                                                        s.bg(ink.opacity(0.10))
                                                                            .text_color(if liked {
                                                                                accent
                                                                            } else {
                                                                                ink
                                                                            })
                                                                    })
                                                                    .tooltip(move |window, cx| {
                                                                        Tooltip::new(
                                                                            if liked {
                                                                                t!("player.unlike")
                                                                            } else {
                                                                                t!("player.like")
                                                                            }
                                                                            .to_string(),
                                                                        )
                                                                        .build(window, cx)
                                                                    })
                                                                    .on_click(move |_, _, cx| {
                                                                        state_like.update(
                                                                            cx,
                                                                            |s, cx| {
                                                                                s.toggle_like(
                                                                                    &track_like,
                                                                                    cx,
                                                                                )
                                                                            },
                                                                        )
                                                                    })
                                                                    .child(
                                                                        if liked {
                                                                            own_icon(own::HEART_FILL)
                                                                        } else {
                                                                            Icon::new(
                                                                                IconName::Heart,
                                                                            )
                                                                        }
                                                                        .size(
                                                                            if layout.compact_left {
                                                                                sz(16.)
                                                                            } else {
                                                                                sz(19.)
                                                                            },
                                                                        ),
                                                                    )
                                                                    .when_some(
                                                                        like_count,
                                                                        |d, count| d.child(count),
                                                                    ),
                                                            )
                                                            .when(supports_comments, |d| {
                                                                let state_cmt = state.clone();
                                                                let in_comments =
                                                                    active_tab == NowTab::Comments;
                                                                let cmt_label = comment_total
                                                                    .map(
                                                                        super::comments::group_digits,
                                                                    );
                                                                d.child(
                                                                    div()
                                                                        .id("np-comments")
                                                                        .h(if layout.compact_left {
                                                                            sz(20.)
                                                                        } else {
                                                                            sz(24.)
                                                                        })
                                                                        .px(if layout.compact_left {
                                                                            sz(6.)
                                                                        } else {
                                                                            sz(8.)
                                                                        })
                                                                        .mr(if layout.compact_left {
                                                                            sz(-6.)
                                                                        } else {
                                                                            sz(-8.)
                                                                        })
                                                                        .gap(if layout.compact_left {
                                                                            sz(4.)
                                                                        } else {
                                                                            sz(5.)
                                                                        })
                                                                        .when(layout.compact_left, |d| {
                                                                            d.text_xs()
                                                                        })
                                                                        .when(!layout.compact_left, |d| {
                                                                            d.text_sm()
                                                                        })
                                                                        .font_medium()
                                                                        .flex_none()
                                                                        .rounded_full()
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_center()
                                                                        .cursor_pointer()
                                                                        .when(in_comments, |d| {
                                                                            d.bg(ink.opacity(0.14))
                                                                                .text_color(accent)
                                                                        })
                                                                        .when(!in_comments, |d| {
                                                                            d.text_color(
                                                                                ink.opacity(0.76),
                                                                            )
                                                                            .hover(|s| {
                                                                                s.bg(ink.opacity(
                                                                                    0.10,
                                                                                ))
                                                                                .text_color(ink)
                                                                            })
                                                                        })
                                                                        .tooltip(move |window, cx| {
                                                                            Tooltip::new(
                                                                                if in_comments {
                                                                                    t!("lyrics.tab")
                                                                                } else {
                                                                                    t!(
                                                                                        "comments.tab"
                                                                                    )
                                                                                }
                                                                                .to_string(),
                                                                            )
                                                                            .build(window, cx)
                                                                        })
                                                                        .on_click(move |_, _, cx| {
                                                                            state_cmt.update(
                                                                                cx,
                                                                                |s, cx| {
                                                                                    let next = if in_comments {
                                                                                        NowTab::Lyrics
                                                                                    } else {
                                                                                        NowTab::Comments
                                                                                    };
                                                                                    s.set_now_tab(
                                                                                        next, cx,
                                                                                    )
                                                                                },
                                                                            )
                                                                        })
                                                                        .child(
                                                                            lucide("message-square")
                                                                                .size(
                                                                                    if layout.compact_left {
                                                                                        sz(14.)
                                                                                    } else {
                                                                                        sz(16.)
                                                                                    },
                                                                                ),
                                                                        )
                                                                        .when_some(
                                                                            cmt_label,
                                                                            |d, label| {
                                                                                d.child(label)
                                                                            },
                                                                        ),
                                                                )
                                                            }),
                                                    ),
                                            )
                                            .when_some(
                                                active_chapter_title.clone(),
                                                |d, ch_title| {
                                                    let state = state.clone();
                                                    let in_chapters =
                                                        active_tab == NowTab::Chapters;
                                                    d.child(
                                                        div()
                                                            .id("np-current-chapter")
                                                            .relative()
                                                            .max_w_full()
                                                            .self_start()
                                                            .px_3()
                                                            .py_1()
                                                            .rounded_full()
                                                            .bg(ink.opacity(if in_chapters {
                                                                0.18
                                                            } else {
                                                                0.10
                                                            }))
                                                            .hover(|s| s.bg(ink.opacity(0.16)))
                                                            .cursor_pointer()
                                                            .text_xs()
                                                            .text_color(if in_chapters {
                                                                accent
                                                            } else {
                                                                ink.opacity(0.85)
                                                            })
                                                            .truncate()
                                                            .on_click(move |_, _, cx| {
                                                                state.update(cx, |s, cx| {
                                                                    let next = if in_chapters {
                                                                        NowTab::Lyrics
                                                                    } else {
                                                                        NowTab::Chapters
                                                                    };
                                                                    s.set_now_tab(next, cx)
                                                                })
                                                            })
                                                            .child(ch_title),
                                                    )
                                                },
                                            ),
                                    ),
                            ),
                    )
                    // Right: open full-height lyrics / comments / chapters canvas (no top tab capsule).
                    .children((!centered && slide < 0.15).then(|| {
                        v_flex()
                            .opacity(1. - slide / 0.15)
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .text_color(ink)
                            .child(
                                div()
                                    .id("lyrics-viewport")
                                    .relative()
                                    .group("lyric-tools-region")
                                    .flex_1()
                                    .min_h_0()
                                    .child(
                                        div()
                                            .size_full()
                                            .child(match active_tab {
                                                NowTab::Lyrics => lines,
                                                NowTab::Chapters => render_chapters_column(
                                                    ink,
                                                    &state,
                                                    &chapters,
                                                    active_chapter_idx,
                                                    accent,
                                                ),
                                                NowTab::Comments => self.render_comments_column(cx),
                                            })
                                            .with_animation(
                                                ("now-tab-content", active_tab as usize),
                                                Animation::new(
                                                    super::motion::spec::PAGE.duration(),
                                                )
                                                .with_easing(super::motion::spec::PAGE.easing),
                                                |content, t| content.opacity(lerp(0.78, 1., t)),
                                            ),
                                    )
                                    .when(active_tab == NowTab::Lyrics && has_lyrics, |d| {
                                        d.child(lyric_tools(
                                            &state,
                                            lyric_offset_ms,
                                            has_translation,
                                            show_translation,
                                            has_romaji,
                                            show_romaji,
                                        ))
                                    }),
                            )
                    })),
            )
            // Own title bar so the window stays draggable / closable here.
            .child(
                div().absolute().top_0().left_0().right_0().child(
                    super::title_bar::immersive_title_bar(
                        window,
                        cx,
                        Button::new("close-lyrics")
                            .ghost()
                            .icon(IconName::ChevronDown)
                            .text_color(ink)
                            .tooltip(t!("lyrics.hide"))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| {
                                    s.show_lyrics = false;
                                    cx.notify();
                                })
                            }),
                    ),
                ),
            );
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(page_h)
            .overflow_hidden()
            .child(page)
            .into_any_element()
    }
}

fn lyric_tools(
    state: &Entity<AppState>,
    lyric_offset_ms: i64,
    has_translation: bool,
    show_translation: bool,
    has_romaji: bool,
    show_romaji: bool,
) -> impl IntoElement {
    let ink = white();
    let offset_label = if lyric_offset_ms == 0 {
        "0.0s".to_string()
    } else {
        format!("{:+.1}s", lyric_offset_ms as f64 / 1000.0)
    };
    let st_tr = state.clone();
    let st_rm = state.clone();
    let st_minus = state.clone();
    let st_reset = state.clone();
    let st_plus = state.clone();
    h_flex()
        .absolute()
        .right_3()
        .bottom_3()
        .invisible()
        .group_hover("lyric-tools-region", |d| d.visible())
        .items_center()
        .gap_1()
        .p_1()
        .rounded_full()
        .bg(black().opacity(0.52))
        .border_1()
        .border_color(ink.opacity(0.15))
        .when(has_translation, |d| {
            d.child(
                div()
                    .id("lyric-toggle-tr")
                    .px_2p5()
                    .py_1()
                    .rounded_full()
                    .text_xs()
                    .cursor_pointer()
                    .when(show_translation, |el| {
                        el.bg(ink.opacity(0.18)).text_color(ink).font_semibold()
                    })
                    .when(!show_translation, |el| {
                        el.text_color(ink.opacity(0.60))
                            .hover(|el| el.bg(ink.opacity(0.10)).text_color(ink))
                    })
                    .on_click(move |_, _, cx| {
                        st_tr.update(cx, |s, cx| s.toggle_lyric_translation(cx))
                    })
                    .child(t!("lyrics.toggle_translation").into_owned()),
            )
        })
        .when(has_romaji, |d| {
            d.child(
                div()
                    .id("lyric-toggle-roma")
                    .px_2p5()
                    .py_1()
                    .rounded_full()
                    .text_xs()
                    .cursor_pointer()
                    .when(show_romaji, |el| {
                        el.bg(ink.opacity(0.18)).text_color(ink).font_semibold()
                    })
                    .when(!show_romaji, |el| {
                        el.text_color(ink.opacity(0.60))
                            .hover(|el| el.bg(ink.opacity(0.10)).text_color(ink))
                    })
                    .on_click(move |_, _, cx| st_rm.update(cx, |s, cx| s.toggle_lyric_romaji(cx)))
                    .child(t!("lyrics.toggle_romaji").into_owned()),
            )
        })
        .child(
            h_flex()
                .p_1()
                .gap_0p5()
                .items_center()
                .rounded_full()
                .bg(ink.opacity(0.08))
                .child(
                    div()
                        .id("lyric-offset-minus")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(ink.opacity(0.65))
                        .hover(|el| el.bg(ink.opacity(0.12)).text_color(ink))
                        .on_click(move |_, _, cx| {
                            st_minus.update(cx, |s, cx| s.adjust_lyric_offset(-500, cx))
                        })
                        .child("−0.5s"),
                )
                .child(
                    div()
                        .id("lyric-offset-reset")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .when(lyric_offset_ms != 0, |el| {
                            el.bg(ink.opacity(0.18)).text_color(ink).font_semibold()
                        })
                        .when(lyric_offset_ms == 0, |el| el.text_color(ink.opacity(0.5)))
                        .on_click(move |_, _, cx| {
                            st_reset.update(cx, |s, cx| s.reset_lyric_offset(cx))
                        })
                        .child(offset_label),
                )
                .child(
                    div()
                        .id("lyric-offset-plus")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(ink.opacity(0.65))
                        .hover(|el| el.bg(ink.opacity(0.12)).text_color(ink))
                        .on_click(move |_, _, cx| {
                            st_plus.update(cx, |s, cx| s.adjust_lyric_offset(500, cx))
                        })
                        .child("+0.5s"),
                ),
        )
}

/// Scrollable chapter list for tracks that provide titled sections (e.g. Bilibili 分段章节).
fn render_chapters_column(
    ink: Hsla,
    state: &Entity<AppState>,
    chapters: &[Chapter],
    active: Option<usize>,
    accent: Hsla,
) -> AnyElement {
    let mut rows: Vec<AnyElement> = Vec::with_capacity(chapters.len());
    for (i, ch) in chapters.iter().enumerate() {
        let is_active = Some(i) == active;
        let state = state.clone();
        let at = ch.start_ms;
        rows.push(
            h_flex()
                .id(("chapter", i))
                .items_center()
                .gap_3()
                .py_2p5()
                .px_3()
                .rounded_lg()
                .border_l_2()
                .border_color(if is_active {
                    accent
                } else {
                    transparent_black()
                })
                .when(is_active, |d| d.bg(ink.opacity(0.12)))
                .cursor_pointer()
                .hover(|s| s.bg(ink.opacity(if is_active { 0.16 } else { 0.06 })))
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| s.seek(Duration::from_millis(at), cx))
                })
                .child(
                    div()
                        .w(sz(24.))
                        .flex_none()
                        .text_xs()
                        .text_color(if is_active { accent } else { ink.opacity(0.4) })
                        .child(format!("{:02}", i + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .when(is_active, |d| d.font_semibold())
                        .text_color(if is_active { ink } else { ink.opacity(0.82) })
                        .truncate()
                        .child(ch.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(ink.opacity(if is_active { 0.8 } else { 0.45 }))
                        .child(format_duration(at)),
                )
                .into_any_element(),
        );
    }
    div()
        .id("chapters-scroll")
        .size_full()
        .overflow_y_scroll()
        .child(v_flex().py_2().gap_1().children(rows))
        .into_any_element()
}

fn paint_subpixel_image(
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

struct SweepMaskParams {
    progress: f32,
    rtl: bool,
    motion: bool,
    sung: f32,
    upcoming: f32,
}

/// A single traveling lens in device pixels. Its extent depends on glyph
/// height, so a long Latin word does not swell across its entire width.
fn sweep_mask(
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
                let top = top_row[x0_i] as f32 + (top_row[x1_i] as f32 - top_row[x0_i] as f32) * fx;
                let bot = bot_row[x0_i] as f32 + (bot_row[x1_i] as f32 - bot_row[x0_i] as f32) * fx;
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

#[allow(clippy::too_many_arguments)]
fn push_gpu_karaoke_words(
    layers: &mut Vec<AnyElement>,
    retired: &mut Vec<Arc<RenderImage>>,
    dpi: f32,
    words: &[SharpWordTex],
    units: &[super::lyrics_engine::LyricCharUnit],
    t_sweep: f64,
    is_rtl: bool,
    reduce_motion: bool,
    allow_emphasis: bool,
    sung_a: f32,
    up_a: f32,
    combined_scale: f32,
    pivot_x: f32,
    pivot_y: f32,
    origin_x: f32,
    screen_y: f32,
) {
    for word in words {
        let Some(cu) = units.get(word.unit_idx) else {
            continue;
        };
        let prog = cu.sweep_progress(t_sweep);
        let cx_local = word.x_dip + word.w_dip * 0.5;
        let cy_local = word.y_dip + word.h_dip * 0.5;
        let cx_line = origin_x + pivot_x + (cx_local - pivot_x) * combined_scale;
        let cy_line = screen_y + pivot_y + (cy_local - pivot_y) * combined_scale;
        let grid = super::motion::PixelGrid::new(dpi);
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

#[cfg(test)]
mod tests {
    use super::{LyricsLayout, RenderImage, SweepMaskParams, has_lyric_content, sweep_mask};

    #[test]
    fn sweep_grows_only_local_strokes_and_returns_to_rest() {
        let mut mask = image::RgbaImage::new(192, 64);
        for y in 8..56 {
            for x in 4..188 {
                mask.put_pixel(x, y, image::Rgba([255; 4]));
            }
        }
        let src = RenderImage::new(vec![image::Frame::new(mask)]);
        for width in [47, 59, 71, 94] {
            let sample = |p, rtl, motion| {
                let (img, pad) = sweep_mask(
                    &src,
                    width * 3,
                    width,
                    SweepMaskParams {
                        progress: p,
                        rtl,
                        motion,
                        sung: 1.0,
                        upcoming: 1.0,
                    },
                );
                let col = |x: usize| {
                    let mut mass = 0.0;
                    let mut moment = 0.0;
                    for (y, row) in img
                        .as_bytes(0)
                        .unwrap()
                        .chunks_exact((width * 3 + 2 * pad) * 4)
                        .enumerate()
                    {
                        let a = row[(x + pad) * 4 + 3] as f32 / 255.0;
                        mass += a;
                        moment += (y as f32 + 0.5) * a;
                    }
                    assert!((moment / mass - (width as f32 * 0.5 + pad as f32)).abs() < 0.01);
                    mass
                };
                [
                    col(width / 2),
                    col(3 * width / 2),
                    col(3 * width - 1 - width / 2),
                ]
            };
            let rest = sample(0.0, false, true);
            assert_eq!(rest, sample(1.0, false, true));
            assert_eq!(rest, sample(0.5, false, false));
            let left = sample(0.265, false, true);
            let right = sample(0.265, true, true);
            let middle = sample(0.5, false, true);
            assert!(left[0] > rest[0] + 1.0 && right[2] > rest[2] + 1.0);
            assert_eq!(left[2], rest[2]);
            assert_eq!(middle[0], rest[0]);
            assert!(middle[1] > rest[1] + 1.0);
            assert!((left[0] - right[2]).abs() < 0.02);
        }
    }

    #[test]
    fn glow_is_local_and_clears_at_both_ends() {
        let mut mask = image::RgbaImage::new(120, 40);
        for y in 6..34 {
            for x in 3..117 {
                mask.put_pixel(x, y, image::Rgba([255; 4]));
            }
        }
        let src = RenderImage::new(vec![image::Frame::new(mask)]);
        for p in [0.0, 0.5, 1.0] {
            let (img, pad) = sweep_mask(
                &src,
                120,
                40,
                SweepMaskParams {
                    progress: p,
                    rtl: false,
                    motion: true,
                    sung: 1.0,
                    upcoming: 0.4,
                },
            );
            let alpha = |x: usize| {
                img.as_bytes(0).unwrap()[((pad + 2) * (120 + 2 * pad) + pad + x) * 4 + 3]
            };
            assert_eq!(alpha(10usize), 0);
            assert_eq!(alpha(60usize) > 0, p == 0.5);
        }
    }

    #[test]
    fn instrumental_notice_does_not_reserve_a_lyrics_column() {
        assert!(!has_lyric_content(["", "纯音乐，请欣赏", " "].into_iter()));
        assert!(!has_lyric_content(["纯音乐, 请欣赏。"].into_iter()));
        assert!(has_lyric_content(
            ["纯音乐，请欣赏", "Someone in the crowd"].into_iter()
        ));
        assert!(has_lyric_content(["纯音乐响起"].into_iter()));
    }

    #[test]
    fn lyrics_layout_scales_cleanly_across_viewports_and_ui_scales() {
        let cases: [(f32, f32, f32, bool); 13] = [
            // (vw, page_h, ui_scale, has_chapter_pill)
            (960., 640., 1.0, false),
            (960., 640., 1.4, false),
            (960., 640., 1.6, true),
            (1240., 820., 0.8, false),
            (1240., 820., 1.0, false),
            (1240., 820., 1.25, true),
            (1920., 1080., 0.8, false),
            (1920., 1080., 1.0, false),
            (1920., 1080., 1.25, false),
            (2560., 1440., 1.0, false),
            (2560., 1080., 1.0, false),
            (960., 1000., 1.0, false),
            (1920., 640., 1.0, false),
        ];

        for (vw, page_h, ui_scale, has_chapter) in cases {
            let avail_h = (page_h - 140. * ui_scale).max(200. * ui_scale);
            let l = LyricsLayout::compute(vw, avail_h, ui_scale, has_chapter);
            let used_w = l.left_col_w.as_f32() + l.column_gap.as_f32() + l.right_col_w.as_f32();

            // Outer padding is always preserved and columns never overflow viewport width.
            assert!(
                l.horizontal_inset.as_f32() >= 20.,
                "side pad too small for {vw}x{page_h}@{ui_scale}: {l:?}"
            );
            assert!(
                used_w + l.horizontal_inset.as_f32() * 2.0 <= vw + 1.0,
                "horizontal overflow for {vw}x{page_h}@{ui_scale}: {l:?}"
            );

            // Vertical gaps leave comfortable lyrics viewport height.
            assert!(
                l.top_gap.as_f32() > 0. && l.bottom_gap.as_f32() > 0.,
                "missing vertical breathing room for {vw}x{page_h}@{ui_scale}: {l:?}"
            );
            assert!(
                l.viewport_h.as_f32() >= 180. * ui_scale.min(1.0),
                "viewport_h too small for {vw}x{page_h}@{ui_scale}: {l:?}"
            );
        }

        // Large displays grow beyond the old 512px cover / 660px lyrics cap and keep vertical balance.
        let hd = LyricsLayout::compute(1920., 940., 1.0, false);
        assert!(hd.left_col_w.as_f32() > 520.);
        assert!(hd.right_col_w.as_f32() > 700.);
        assert!(hd.top_gap.as_f32() > 80.);

        // Low UI scale on a large screen shouldn't collapse the stage into a tiny box.
        let hd_small_ui = LyricsLayout::compute(1920., 968., 0.8, false);
        assert!(hd_small_ui.left_col_w.as_f32() >= 540.);
        assert!(hd_small_ui.right_col_w.as_f32() >= 720.);

        // Compact window at high UI scale activates compact left layout and preserves right-column room.
        let compact = LyricsLayout::compute(960., 444., 1.4, false);
        assert!(compact.compact_left);
        assert!(compact.right_col_w.as_f32() >= 450.);
    }
}
