//! Full-window "now playing" page with spring-scrolled lyrics.

use crate::theme::ThemeExt as _;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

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
use super::player_bar::player_bar_height;
use super::title_bar::title_bar_height;
use super::widgets::{
    BAR_COVER, album_link, artist_links, cover_image, cover_radius,
    lucide, own_icon, sz,
};
use crate::assets::own;
use crate::state::{AppState, Load, NowTab};
use crate::theme::MonoTheme;

use super::motion::{FrameClock, PlaybackClock, Smoother, lerp};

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

/// How long auto-follow pauses after the user scrolls the lyrics manually.
const MANUAL_SCROLL_HOLD: Duration = Duration::from_secs(3);

pub struct LyricsScroll {
    handle: ScrollHandle,
    /// Offset we set last frame; any other value means the user scrolled.
    last_set: Option<Pixels>,
    user_scrolled_at: Option<Instant>,
    track_id: Option<String>,
    /// Smooth 60/120 fps playback clock shared with the floating desktop
    /// lyrics, so both windows land on the same syllable.
    playback_clock: PlaybackClock,
    /// Real delta-time clock for follow motion. The old per-frame
    /// `current += delta * stiffness` made following 2.4x faster on 144 Hz;
    /// this makes the same setting feel identical at every refresh rate.
    clock: FrameClock,
    /// Owns the follow value so retargeting (track change, stiffness edit)
    /// cannot introduce a positional jump.
    smoother: Smoother,
    cover_slide: super::motion::SpringValue,
    center_target: bool,
    crystal_cover: Option<Entity<CrystalCoverView>>,
}

impl Default for LyricsScroll {
    fn default() -> Self {
        Self {
            handle: ScrollHandle::new(),
            last_set: None,
            user_scrolled_at: None,
            track_id: None,
            playback_clock: PlaybackClock::default(),
            clock: FrameClock::new(),
            smoother: Smoother::new(0., 8.),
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
}

impl LyricsScroll {
    /// Follow the active lyric line with frame-rate-independent exponential
    /// smoothing. `stiffness` is the user-facing 0.04..=0.40 feel knob; it is
    /// converted once into a rate (1/s) that reproduces the old 60 Hz response
    /// exactly, then integrated against the real delta time.
    fn follow(
        &mut self,
        active: Option<usize>,
        stiffness: f32,
        playing: bool,
        window: &mut Window,
    ) {
        let dt = self.clock.tick();
        let current = self.handle.offset().y;
        // Keep the smoother anchored to the real scroll offset: a user drag or
        // a viewport resize can change it without going through the smoother.
        if (self.smoother.value() - current.as_f32()).abs() > sz(1.).as_f32() {
            self.smoother = Smoother::new(current.as_f32(), 8.);
        }
        if let Some(last) = self.last_set
            && (last - current).abs() > sz(1.)
        {
            self.user_scrolled_at = Some(Instant::now());
        }
        if self
            .user_scrolled_at
            .is_some_and(|t| t.elapsed() < MANUAL_SCROLL_HOLD)
        {
            self.last_set = Some(current);
            if playing {
                window.request_animation_frame();
            }
            return;
        }
        let viewport = self.handle.bounds();
        // Children: [top spacer, lines..., bottom spacer].
        let Some(line) = self.handle.bounds_for_item(active.map_or(0, |i| i + 1)) else {
            self.last_set = None;
            if playing {
                window.request_animation_frame();
            }
            return;
        };
        let anchor = viewport.top() + viewport.size.height * 0.38;
        let max = self.handle.max_offset().y.max(sz(0.));
        let target = (anchor - (line.top() + line.size.height / 2.)).clamp(-max, sz(0.));
        let delta = target - current;
        let next = if delta.abs() < sz(0.5) || super::motion::reduced_motion() {
            target
        } else {
            // Solve k so a 60 Hz step is identical to the legacy
            // `current + delta * stiffness`, then integrate with real dt.
            let s = stiffness.clamp(0.02, 0.98);
            self.smoother.set_rate(-60.0 * (1.0 - s).ln());
            px(self.smoother.advance(target.as_f32(), dt))
        };
        if next != current {
            self.handle.set_offset(point(sz(0.), next));
            window.request_animation_frame();
        }
        self.last_set = Some(next);
    }
}

/// Stage-to-cover scale ratio for the large 3D crystal on the now-playing page.
const LYRICS_CRYSTAL_SCALE: f32 = 1.44;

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
    div().relative().rounded(radius).overflow_hidden().when_some(url, |d, url| {
        d.child(cover_image(url, BAR_COVER, radius))
            .child(div().absolute().inset_0().opacity(large_opacity)
                .child(cover_image(url, BIG_COVER, radius)))
    })
}

fn has_lyric_content<'a>(mut lines: impl Iterator<Item = &'a str>) -> bool {
    lines.any(|line| {
        let text = line.trim_matches(|c: char| c.is_whitespace() || "。.!！~～".contains(c));
        if text.starts_with("纯音乐") || text.starts_with("純音樂") {
            let label: String = text.chars()
                .filter(|c| !c.is_whitespace() && !matches!(c, ',' | '，'))
                .collect();
            return !matches!(label.as_str(), "纯音乐请欣赏" | "純音樂請欣賞" | "纯音乐" | "純音樂");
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
        let has_lyrics = lyrics.ready().is_some_and(|l| {
            has_lyric_content(l.lines.iter().map(|line| line.text.as_ref()))
        });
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
        let slide = self.lyrics.cover_slide.sample(f32::from(centered), window).clamp(0., 1.);
        let comment_total = s.comments.ready().map(|c| c.total);
        let accent = cx.theme().primary;

        if self.lyrics.track_id.as_deref() != Some(track.id()) {
            self.lyrics.track_id = Some(track.id().to_string());
            self.lyrics.user_scrolled_at = None;
            self.lyrics.last_set = None;
            self.lyrics.playback_clock.reset(status_pos_ms);
            self.lyrics.clock.reset();
            self.lyrics.smoother = Smoother::new(0., 8.);
            self.lyrics.handle.set_offset(point(sz(0.), sz(0.)));
        }

        let smooth_ms =
            self.lyrics
                .playback_clock
                .smooth_position_ms(status_pos_ms, playing, speed);
        let has_words = lyrics.ready().is_some_and(|l| l.has_word_timing());
        // Line-level LRC feels snappier ~150ms ahead; word-by-word YRC/QRC is
        // already syllable-accurate so keep a tiny 40ms audio-buffer compensation.
        let lead_ms = if has_words { 40 } else { 150 };
        let position_ms =
            (smooth_ms.saturating_add(lead_ms) as i64 + lyric_offset_ms).max(0) as u64;

        let active = lyrics.ready().and_then(|l| l.line_at(position_ms));
        if active_tab == NowTab::Lyrics && has_lyrics {
            self.lyrics
                .follow(active, mono.lyric_scroll_stiffness, playing, window);
            if has_words && playing {
                window.request_animation_frame();
            }
        }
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
        let left_col_w = layout.left_col_w;
        let column_gap = layout.column_gap;
        let advanced_fx = self.state.read(cx).settings.theme.advanced_visual_effects;
        let lyrics_crystal = (advanced_fx && crate::gpu_fx::is_available()).then(|| {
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
                music_reactive: playing && progress >= 1. && !super::motion::reduced_motion(),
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
        let horizontal_inset = layout.horizontal_inset;
        let top_gap = layout.top_gap;
        let bottom_gap = layout.bottom_gap;
        let viewport_h = layout.viewport_h;
        let fs = sz(mono.lyric_font_size * layout.lyric_font_scale);
        let active_fs = fs * 1.18;
        let active_lh = active_fs * 1.36;
        let inactive_fs = fs * 0.90;
        let inactive_lh = inactive_fs * 1.35;
        let mut active_font = window.text_style().font();
        let theme_font = &cx.theme().font_family;
        if !theme_font.is_empty() {
            active_font.family = theme_font.clone();
        }
        active_font.weight = FontWeight::BOLD;

        let lines: AnyElement = match &lyrics {
            Load::Ready(l) if has_lyrics => {
                let mut rows: Vec<AnyElement> = Vec::with_capacity(l.lines.len());
                for (i, line) in l.lines.iter().enumerate() {
                    let is_active = Some(i) == active;
                    let state = state.clone();
                    let at = line.time_ms;
                    let dim_opacity = match active {
                        Some(act) => match i.abs_diff(act) {
                            0 => 1.0,
                            1 => 0.46,
                            2 => 0.30,
                            3 => 0.20,
                            _ => 0.13,
                        },
                        None => {
                            if i <= 1 {
                                0.38
                            } else {
                                0.22
                            }
                        }
                    };
                    let text_el: AnyElement = if is_active && !line.words.is_empty() {
                        let mut word_els: Vec<AnyElement> = Vec::with_capacity(line.words.len());
                        for w in &line.words {
                            let p = if position_ms <= w.time_ms {
                                0.0
                            } else if w.duration_ms == 0
                                || position_ms >= w.time_ms.saturating_add(w.duration_ms)
                            {
                                1.0
                            } else {
                                (position_ms - w.time_ms) as f32 / w.duration_ms as f32
                            };
                            word_els.push(render_word_sweep(
                                ink,
                                &w.text,
                                p,
                                &active_font,
                                active_fs,
                                active_lh,
                                window,
                            ));
                        }
                        div()
                            .flex()
                            .flex_wrap()
                            .items_end()
                            .children(word_els)
                            .into_any_element()
                    } else {
                        div()
                            .text_size(if is_active { active_fs } else { inactive_fs })
                            .line_height(if is_active { active_lh } else { inactive_lh })
                            .font_bold()
                            .text_color(ink.opacity(dim_opacity))
                            .child(line.text.clone())
                            .into_any_element()
                    };
                    rows.push(
                        v_flex()
                            .id(("lyric", i))
                            .py_3()
                            .px_3()
                            .gap_1()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(|s| s.bg(ink.opacity(0.06)))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.seek(Duration::from_millis(at), cx))
                            })
                            .child(text_el)
                            .when_some(
                                show_romaji.then(|| line.romaji.clone()).flatten(),
                                |d, rm| {
                                    d.child(
                                        div()
                                            .text_size(fs * 0.56)
                                            .text_color(ink.opacity(if is_active {
                                                0.66
                                            } else {
                                                (dim_opacity * 0.62).max(0.12)
                                            }))
                                            .child(rm),
                                    )
                                },
                            )
                            .when_some(
                                show_translation.then(|| line.translation.clone()).flatten(),
                                |d, tr| {
                                    d.child(
                                        div()
                                            .text_size(fs * 0.62)
                                            .text_color(ink.opacity(if is_active {
                                                0.78
                                            } else {
                                                (dim_opacity * 0.72).max(0.14)
                                            }))
                                            .child(tr),
                                    )
                                },
                            )
                            .into_any_element(),
                    );
                }
                div()
                    .id("lyrics-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.lyrics.handle)
                    .child(div().h((viewport_h * 0.08).clamp(sz(24.), sz(56.))))
                    .children(rows)
                    .child(div().h(viewport_h * 0.55))
                    .into_any_element()
            }
            Load::Loading | Load::Idle => div()
                .text_color(ink.opacity(0.5))
                .child(t!("lyrics.loading"))
                .into_any_element(),
            _ => div()
                .text_color(ink.opacity(0.5))
                .text_size(fs)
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
                    .pb(player_bar_height() + bottom_gap)
                    .pt(title_bar_height() + top_gap)
                    .px(horizontal_inset)
                    .gap(column_gap)
                    // Left: centered artwork + aligned track title / artist·album / like button
                    .child(
                        v_flex()
                            .w(left_col_w)
                            .flex_none()
                            .h_full()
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
                                                let inset = (stage_px - cover_size) * 0.5;
                                                d.child(div().absolute().left(sz(-inset)).top(sz(-inset)).child(crystal))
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
                        el.bg(ink.opacity(0.18))
                            .text_color(ink)
                            .font_semibold()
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
                        el.bg(ink.opacity(0.18))
                            .text_color(ink)
                            .font_semibold()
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
                            el.bg(ink.opacity(0.18))
                                .text_color(ink)
                                .font_semibold()
                        })
                        .when(lyric_offset_ms == 0, |el| {
                            el.text_color(ink.opacity(0.5))
                        })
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

/// Render a single word/syllable of the active lyric line using GPUI's native
/// text shaping (`ShapedLine`) and `with_content_mask` pixel clipping.
///
/// Produces a smooth, jitter-free left-to-right feathered glow sweep and a
/// subtle upward float as each syllable is sung (Apple Music style).
fn render_word_sweep(
    ink: Hsla,
    raw_text: &str,
    progress: f32,
    font: &Font,
    font_size: Pixels,
    line_height: Pixels,
    window: &mut Window,
) -> AnyElement {
    let clean: SharedString = if raw_text.contains(['\r', '\n']) {
        raw_text.replace(['\r', '\n'], " ").into()
    } else {
        raw_text.to_string().into()
    };
    let len = clean.len();
    let make_run = |color: Hsla| TextRun {
        len,
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    let p = progress.clamp(0.0, 1.0);
    let base_line = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(ink.opacity(0.28))],
        None,
    );
    let width = base_line.width();
    let top_pad = sz(4.);
    let total_h = line_height + top_pad;
    // Ease-out gentle upward float as the syllable is sung.
    let lift_y = sz(2.5) * (1.0 - (1.0 - p).powi(3));

    if p <= 0.0 {
        return canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let origin = point(bounds.origin.x, bounds.origin.y + top_pad);
                let _ = base_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
            },
        )
        .w(width)
        .h(total_h)
        .flex_none()
        .into_any_element();
    }

    let lit_line =
        window
            .text_system()
            .shape_line(clean.clone(), font_size, &[make_run(ink)], None);

    if p >= 1.0 {
        return canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let origin = point(bounds.origin.x, bounds.origin.y + top_pad - lift_y);
                let _ = lit_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
            },
        )
        .w(width)
        .h(total_h)
        .flex_none()
        .into_any_element();
    }

    let mid1_line = window.text_system().shape_line(
        clean.clone(),
        font_size,
        &[make_run(ink.opacity(0.76))],
        None,
    );
    let mid2_line =
        window
            .text_system()
            .shape_line(clean, font_size, &[make_run(ink.opacity(0.48))], None);

    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let origin = point(bounds.origin.x, bounds.origin.y + top_pad - lift_y);
            // 1. Unsung dim base across the full word width.
            let _ = base_line.paint(origin, line_height, TextAlign::Left, None, window, cx);

            let w = bounds.size.width;
            let h = bounds.size.height;
            let sweep_x = w * p;
            let feather = (font_size * 0.45).min(w * 0.45);
            let step = feather * 0.5;

            // 2. Pure white sung portion: [0 .. sweep_x]
            if sweep_x > px(0.) {
                let mask = ContentMask {
                    bounds: Bounds {
                        origin: bounds.origin,
                        size: size(sweep_x, h),
                    },
                };
                window.with_content_mask(Some(mask), |window| {
                    let _ = lit_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                });
            }

            // 3. Soft feathered front edge band 1: [sweep_x .. sweep_x + step]
            let b1_end = (sweep_x + step).min(w);
            if b1_end > sweep_x {
                let mask = ContentMask {
                    bounds: Bounds {
                        origin: point(bounds.origin.x + sweep_x, bounds.origin.y),
                        size: size(b1_end - sweep_x, h),
                    },
                };
                window.with_content_mask(Some(mask), |window| {
                    let _ = mid1_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                });
            }

            // 4. Soft feathered front edge band 2: [sweep_x + step .. sweep_x + feather]
            let b2_end = (sweep_x + feather).min(w);
            if b2_end > b1_end {
                let mask = ContentMask {
                    bounds: Bounds {
                        origin: point(bounds.origin.x + b1_end, bounds.origin.y),
                        size: size(b2_end - b1_end, h),
                    },
                };
                window.with_content_mask(Some(mask), |window| {
                    let _ = mid2_line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                });
            }
        },
    )
    .w(width)
    .h(total_h)
    .flex_none()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{LyricsLayout, has_lyric_content};

    #[test]
    fn instrumental_notice_does_not_reserve_a_lyrics_column() {
        assert!(!has_lyric_content(["", "纯音乐，请欣赏", " "].into_iter()));
        assert!(!has_lyric_content(["纯音乐, 请欣赏。"].into_iter()));
        assert!(has_lyric_content(["纯音乐，请欣赏", "Someone in the crowd"].into_iter()));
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
            let used_w =
                l.left_col_w.as_f32() + l.column_gap.as_f32() + l.right_col_w.as_f32();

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
