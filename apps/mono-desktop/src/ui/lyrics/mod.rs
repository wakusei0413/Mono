//! Full-window "now playing" page with spring-scrolled lyrics.

mod cover;
mod layout;
mod stage_panel;
mod sweep;
mod tools;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use self::cover::{LeftColumnProps, crystal_stage, crystal_track_key, render_left_column};
use self::layout::LyricsLayout;
use self::stage_panel::{StageRenderCtx, render_lyrics_content};
use self::tools::{LyricToolsProps, lyric_tools, render_chapters_column};
use super::MonoApp;
use super::crystal_cover::{CrystalContent, CrystalCoverView, CrystalSpec};
use super::lyrics_engine::{
    LYRICS_REVEAL_DURATION_SEC, LyricsAnimator, PreparedLyrics, has_lyric_content,
};
use super::lyrics_stage::LyricsStage;
use super::motion::{FrameClock, PixelGrid, PlaybackClock, lerp};
use super::player_bar::player_bar_height;
use super::title_bar::title_bar_height;
use super::widgets::sz;
use crate::state::{Load, NowTab};
use crate::theme::{MonoTheme, ThemeExt as _};

pub(super) const BIG_COVER: f32 = 512.;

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
    pub(super) prepared: Option<Arc<PreparedLyrics>>,
    lyric_source: Option<Arc<mono_core::Lyrics>>,
    lyric_content: (bool, bool, bool),
    /// Exact AM-Light spring physics coordinator (cascade stagger, duets,
    /// interlude dots, optical blur targets, per-unit lifts).
    pub(super) animator: LyricsAnimator,
    /// Unified cross-platform `cosmic-text` + `wgpu` (`shaders/lyrics.wgsl`) optical stage
    /// (cached low-res DoF bokeh + throttled low-res dual-sigma bloom).
    pub(super) stage: Option<LyricsStage>,
    stage_loading: bool,
    pub(super) retired_imgs: Vec<Arc<RenderImage>>,
    pub(super) hovered_line: Option<usize>,
    pub(super) reveal_progress: f32,
    phase: f32,
    last_seek_ms: Option<u64>,
    /// Smooth 60/120 fps playback clock.
    playback_clock: PlaybackClock,
    clock: FrameClock,
    cover_slide: super::motion::SpringValue,
    center_target: bool,
    pub(super) crystal_cover: Option<Entity<CrystalCoverView>>,
}

impl Default for LyricsScroll {
    fn default() -> Self {
        Self {
            track_id: None,
            prepared: None,
            lyric_source: None,
            lyric_content: (false, false, false),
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
                app.lyrics_overlay.scroll.stage_loading = false;
                if app.lyrics_overlay.scroll.stage.is_none() {
                    app.lyrics_overlay.scroll.stage = Some(stage);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn flush_retired(&mut self, cx: &mut Context<MonoApp>) {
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

    fn sync_lyrics_source(&mut self, lyrics: &Load<Arc<mono_core::Lyrics>>) {
        if let Some(source) = lyrics.ready() {
            let source_changed = self
                .lyric_source
                .as_ref()
                .is_none_or(|previous| !Arc::ptr_eq(previous, source));
            if source_changed {
                self.lyric_source = Some(source.clone());
                self.lyric_content = (
                    has_lyric_content(source.lines.iter().map(|line| line.text.as_ref())),
                    source.has_translation(),
                    source.has_romaji(),
                );
                self.prepared = None;
            }
        } else {
            self.lyric_source = None;
            self.lyric_content = (false, false, false);
            self.prepared = None;
        }
    }

    fn sync_track_and_seek(&mut self, track_id: &str, status_pos_ms: u64) {
        if self.track_id.as_deref() != Some(track_id) {
            self.track_id = Some(track_id.to_string());
            self.prepared = None;
            self.hovered_line = None;
            self.reveal_progress = 0.0;
            self.last_seek_ms = None;
            if let Some(stage) = self.stage.as_mut() {
                stage.clear_cache(&mut self.retired_imgs);
            }
            self.playback_clock.reset(status_pos_ms);
            self.clock.reset();
        }

        // Detect external seek (progress bar drag / jump) so word clamps reset immediately.
        if let Some(prev) = self.last_seek_ms
            && status_pos_ms.abs_diff(prev) > 900
        {
            self.animator.reset_word_clamps();
        }
        self.last_seek_ms = Some(status_pos_ms);
    }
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
        cover::render_cover_flight(self, progress, window, cx)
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
        let chapters = s.chapters.clone();
        let has_chapters = !chapters.is_empty();
        let tab = s.now_tab;
        let supports_comments = s
            .provider_caps(track.key.provider)
            .has(mono_core::Capability::Comments);
        let comment_total = s.comments.ready().map(|c| c.total);
        let advanced_fx = s.settings.theme.advanced_visual_effects;

        self.lyrics_overlay.scroll.sync_lyrics_source(&lyrics);
        let (has_lyrics, has_translation, has_romaji) = self.lyrics_overlay.scroll.lyric_content;
        let state = self.state.clone();
        let active_tab = match tab {
            NowTab::Comments if supports_comments => NowTab::Comments,
            NowTab::Chapters if has_chapters => NowTab::Chapters,
            _ => NowTab::Lyrics,
        };
        // Keep the previous destination while the next track's lyrics resolve.
        if active_tab != NowTab::Lyrics {
            self.lyrics_overlay.scroll.center_target = false;
        } else if lyrics.ready().is_some() {
            self.lyrics_overlay.scroll.center_target = !has_lyrics;
        } else if !matches!(&lyrics, Load::Loading) {
            self.lyrics_overlay.scroll.center_target = false;
        }
        let centered = self.lyrics_overlay.scroll.center_target;
        let slide = self
            .lyrics_overlay
            .scroll
            .cover_slide
            .sample(f32::from(centered), window)
            .clamp(0., 1.);
        let accent = cx.theme().primary;

        self.lyrics_overlay
            .scroll
            .sync_track_and_seek(track.id(), status_pos_ms);

        // Only park the animation clock when the window is actually hidden or
        // minimized. A non-active window behind another window can still be
        // visible and must keep scrolling lyrics smoothly; `FrameClock::tick`
        // clamps dt so compositor stalls never teleport springs.
        let window_visible = !super::is_window_hidden(window, self.system.window_hidden.get());
        let dt = if window_visible {
            self.lyrics_overlay.scroll.clock.tick().clamp(0.0, 0.05)
        } else {
            self.lyrics_overlay.scroll.clock.reset();
            0.0
        };
        let reduce_motion = super::motion::reduced_motion();
        if playing && !reduce_motion {
            self.lyrics_overlay.scroll.phase =
                (self.lyrics_overlay.scroll.phase + dt) % (std::f32::consts::TAU * 100.0);
        }
        if self.lyrics_overlay.scroll.reveal_progress < 1.0 {
            if reduce_motion {
                self.lyrics_overlay.scroll.reveal_progress = 1.0;
            } else {
                self.lyrics_overlay.scroll.reveal_progress =
                    (self.lyrics_overlay.scroll.reveal_progress + dt / LYRICS_REVEAL_DURATION_SEC)
                        .min(1.0);
            }
        }

        let smooth_sec = self
            .lyrics_overlay
            .scroll
            .playback_clock
            .smooth_position_sec(status_pos_ms, playing, speed);
        let playhead_sec = (smooth_sec + lyric_offset_ms as f64 / 1000.0).max(0.0);
        let dpi_scale = window.scale_factor().clamp(1.0, 4.0);
        let grid = PixelGrid::new(dpi_scale);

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
            (
                stage_px as f32,
                self.lyrics_overlay.scroll.ensure_crystal_cover(spec, cx),
            )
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
        let theme_font = cx.theme().font_family.clone();

        let lines = render_lyrics_content(
            self,
            StageRenderCtx {
                state: &state,
                track_id: track.id(),
                lyrics: &lyrics,
                has_lyrics,
                active_tab,
                playing,
                window_visible,
                reduce_motion,
                show_translation,
                show_romaji,
                playhead_sec,
                lyric_offset_ms,
                dt,
                dpi_scale,
                grid,
                stage_h,
                stage_top: (page_h * (1.0 - progress) + title_bar_height()).as_f32(),
                right_col_w_f,
                vocal_max_w,
                base_font_sz,
                theme_font,
                ink,
            },
            window,
            cx,
        );

        // Slides up from the bottom edge.
        // Full window: the player bar overlays the frosted bottom of the mesh.
        let offset = page_h * (1.0 - progress);
        let backdrop_layer = self.backdrop.render(window);
        let glass_layer = self.backdrop.render_glass(window);

        let left_column = render_left_column(
            LeftColumnProps {
                state: &state,
                track: &track,
                ink,
                accent,
                vw,
                left_col_w,
                horizontal_inset,
                top_gap,
                bottom_gap,
                compact_left: layout.compact_left,
                cover_size,
                slide,
                progress,
                offset,
                in_flight: self.lyrics_overlay.flight_active,
                crystal_ready,
                lyrics_crystal,
                cover_cell: self.lyrics_overlay.cover_bounds.clone(),
                grid,
                liked,
                like_count,
                supports_comments,
                comment_total,
                active_tab,
                active_chapter_title,
            },
            cx,
        );

        let right_column = (!centered && slide < 0.15).then(|| {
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
                                    Animation::new(super::motion::spec::PAGE.duration())
                                        .with_easing(super::motion::spec::PAGE.easing),
                                    |content, t| content.opacity(lerp(0.78, 1., t)),
                                ),
                        )
                        .when(active_tab == NowTab::Lyrics && has_lyrics, |d| {
                            d.child(lyric_tools(LyricToolsProps {
                                state: &state,
                                lyric_offset_ms,
                                has_translation,
                                show_translation,
                                has_romaji,
                                show_romaji,
                            }))
                        }),
                )
        });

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
                    .child(left_column)
                    .children(right_column),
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

#[cfg(test)]
mod tests {
    use gpui_kit::RenderImage;

    use super::has_lyric_content;
    use super::layout::LyricsLayout;
    use super::sweep::{SweepMaskParams, sweep_mask};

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
