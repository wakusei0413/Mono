use std::sync::Arc;
use std::time::Duration;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rust_i18n::t;

use super::super::MonoApp;
use super::super::lyrics_engine::{
    LYRIC_BOT_FADE_DIP, LYRIC_HIT_MIN_EDGE_FADE, LYRIC_TOP_FADE_DIP, PreparedLyrics,
    SWEEP_HEADSTART_SEC, apply_reveal_extra_blur, eval_edge_fade, eval_lyric_line_render_blur,
    eval_lyrics_reveal_params,
};
use super::super::lyrics_stage::{LINE_PAD_DIP, SharpLineOptions};
use super::super::motion::PixelGrid;
use super::sweep::{KaraokeWordsCtx, paint_subpixel_image, push_gpu_karaoke_words};
use crate::state::{AppState, Load, NowTab};

pub(super) struct StageRenderCtx<'a> {
    pub(super) state: &'a Entity<AppState>,
    pub(super) track_id: &'a str,
    pub(super) lyrics: &'a Load<Arc<mono_core::Lyrics>>,
    pub(super) has_lyrics: bool,
    pub(super) active_tab: NowTab,
    pub(super) playing: bool,
    pub(super) window_visible: bool,
    pub(super) reduce_motion: bool,
    pub(super) show_translation: bool,
    pub(super) show_romaji: bool,
    pub(super) playhead_sec: f64,
    pub(super) lyric_offset_ms: i64,
    pub(super) dt: f32,
    pub(super) dpi_scale: f32,
    pub(super) grid: PixelGrid,
    pub(super) stage_h: f32,
    /// Top edge of the stage in the window.
    pub(super) stage_top: f32,
    pub(super) right_col_w_f: f32,
    pub(super) vocal_max_w: f32,
    pub(super) base_font_sz: f32,
    pub(super) theme_font: SharedString,
    pub(super) ink: Hsla,
}

pub(super) fn render_lyrics_content(
    app: &mut MonoApp,
    ctx: StageRenderCtx<'_>,
    window: &mut Window,
    cx: &mut Context<MonoApp>,
) -> AnyElement {
    let fs = px(ctx.base_font_sz);
    match ctx.lyrics {
        Load::Ready(l) if ctx.has_lyrics => {
            // Keep the opening slide animation smooth on a fresh launch by
            // waiting for the background `FontSystem` warmup instead of
            // blocking the UI thread synchronously on frame 1.
            if app.lyrics_overlay.scroll.stage.is_none() {
                app.lyrics_overlay.scroll.prewarm_stage(window, cx);
                div()
                    .text_color(ctx.ink.opacity(0.5))
                    .child(t!("lyrics.loading"))
                    .into_any_element()
            } else {
                render_lyrics_stage(app, l, &ctx, window, cx)
            }
        }
        Load::Loading | Load::Idle => div()
            .text_color(ctx.ink.opacity(0.5))
            .child(t!("lyrics.loading"))
            .into_any_element(),
        Load::Failed(_) => {
            let state = ctx.state.clone();
            div()
                .id("lyrics-retry")
                .text_color(ctx.ink.opacity(0.5))
                .text_size(fs * 0.72)
                .cursor_pointer()
                .hover(|d| d.text_color(ctx.ink.opacity(0.8)))
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.reload_lyrics(cx)))
                .child(t!("lyrics.failed"))
                .into_any_element()
        }
        _ => div()
            .text_color(ctx.ink.opacity(0.5))
            .text_size(fs * 0.72)
            .child(t!("lyrics.instrumental"))
            .into_any_element(),
    }
}

fn push_interlude_dots(
    app: &MonoApp,
    ctx: &StageRenderCtx<'_>,
    scroll_off: f32,
    reveal_slide_dy: f32,
    reveal_opacity_mul: f32,
    origin_x_left: f32,
    visual_layers: &mut Vec<AnyElement>,
) {
    let interlude = &app.lyrics_overlay.scroll.animator.interlude;
    if !interlude.visible || interlude.scale_alpha <= 0.02 {
        return;
    }
    let env = interlude.scale_alpha;
    let prog = interlude.progress;
    let dots_y = match interlude.after_line_idx {
        None => app
            .lyrics_overlay
            .scroll
            .animator
            .line_states
            .first()
            .map(|s| s.y_spring.value - 44.0)
            .unwrap_or(80.0),
        Some(pi) => app
            .lyrics_overlay
            .scroll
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
        ctx.stage_h,
        LYRIC_TOP_FADE_DIP,
        LYRIC_BOT_FADE_DIP,
    );
    if edge_mul <= 0.02 {
        return;
    }
    // Only opacity changes. Keep every circle on the same device-pixel
    // row and keep its advance independent of the countdown.
    let diameter = ctx.grid.snap((ctx.base_font_sz * 0.27).clamp(9.0, 14.0));
    let pitch = diameter * 1.85;
    let top = ctx.grid.centered(dots_y + 18.0, diameter).origin;
    for d in 0..3 {
        let t = (prog * 3.0 - d as f32).clamp(0.0, 1.0);
        let fill = t * t * (3.0 - 2.0 * t);
        let alpha = (0.30 + 0.62 * fill) * env * reveal_opacity_mul * edge_mul;
        visual_layers.push(
            div()
                .absolute()
                .left(px(ctx.grid.slot(origin_x_left, pitch, d)))
                .top(px(top))
                .size(px(diameter))
                .rounded_full()
                .bg(ctx.ink.opacity(alpha))
                .into_any_element(),
        );
    }
}

struct LineHitSpec<'a> {
    index: usize,
    origin_x: f32,
    screen_y: f32,
    vocal_max_w: f32,
    hit_h: f32,
    clickable: bool,
    at_ms: u64,
    state: &'a Entity<AppState>,
}

fn build_line_hit_target(spec: LineHitSpec<'_>, cx: &Context<MonoApp>) -> AnyElement {
    let i = spec.index;
    let view_hov = cx.entity().clone();
    let view_down = cx.entity().clone();
    let view_click = cx.entity().clone();
    let state_click = spec.state.clone();
    let at_ms = spec.at_ms;

    // Transparent boxless hit target for hover/click (zero visual jitter!).
    div()
        .id(("lyric-line", i))
        .absolute()
        .left(px(spec.origin_x))
        .top(px(spec.screen_y.round()))
        .w(px(spec.vocal_max_w))
        .h(px(spec.hit_h))
        .when(spec.clickable, |d| {
            d.cursor_pointer()
                .on_hover(move |hovered, _, cx| {
                    view_hov.update(cx, |this, cx| {
                        if *hovered {
                            if this.lyrics_overlay.scroll.hovered_line != Some(i) {
                                this.lyrics_overlay.scroll.hovered_line = Some(i);
                                cx.notify();
                            }
                        } else if this.lyrics_overlay.scroll.hovered_line == Some(i) {
                            this.lyrics_overlay.scroll.hovered_line = None;
                            cx.notify();
                        }
                    });
                })
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    view_down.update(cx, |this, cx| {
                        this.lyrics_overlay
                            .scroll
                            .animator
                            .set_pressed_line(Some(i));
                        cx.notify();
                    });
                })
                .on_click(move |_, _, cx| {
                    view_click.update(cx, |this, cx| {
                        this.lyrics_overlay.scroll.animator.commit_line_seek(i);
                        cx.notify();
                    });
                    state_click.update(cx, |s, cx| s.seek(Duration::from_millis(at_ms), cx));
                })
        })
        .into_any_element()
}

fn render_lyrics_stage(
    app: &mut MonoApp,
    raw_lyrics: &mono_core::Lyrics,
    ctx: &StageRenderCtx<'_>,
    window: &mut Window,
    cx: &mut Context<MonoApp>,
) -> AnyElement {
    // Rebuild pre-subdivided `PreparedLyrics` whenever track/content/upgrade changes
    // (including LRC -> YRC/QRC/TTML word-sync upgrades with the same line count).
    if app.lyrics_overlay.scroll.prepared.is_none() {
        let prep = Arc::new(PreparedLyrics::from_core(raw_lyrics));
        app.lyrics_overlay.scroll.animator.bind(ctx.track_id, &prep);
        app.lyrics_overlay.scroll.prepared = Some(prep);
        app.lyrics_overlay.scroll.reveal_progress = 0.0;
    } else if let Some(ref prep) = app.lyrics_overlay.scroll.prepared {
        app.lyrics_overlay.scroll.animator.bind(ctx.track_id, prep);
    }

    let prep = app.lyrics_overlay.scroll.prepared.clone().unwrap();
    let (_reveal_eased, reveal_extra_blur, reveal_opacity_mul, reveal_slide_dy) =
        eval_lyrics_reveal_params(app.lyrics_overlay.scroll.reveal_progress, ctx.reduce_motion);
    let origin_x_left = 16.0_f32;
    let origin_x_right = (ctx.right_col_w_f - ctx.vocal_max_w - 16.0).max(0.0);

    // Ensure low-res `cosmic-text` layouts exist & backfill exact logical DIP heights.
    let mut retired = std::mem::take(&mut app.lyrics_overlay.scroll.retired_imgs);
    let heights: Vec<f32> = {
        let stage = app
            .lyrics_overlay
            .scroll
            .stage
            .as_mut()
            .expect("checked stage.is_some()");
        stage.ensure_layouts(
            &prep,
            ctx.theme_font.as_ref(),
            ctx.vocal_max_w,
            ctx.base_font_sz,
            ctx.show_translation,
            ctx.show_romaji,
            &mut retired,
        );
        stage.line_heights().collect()
    };
    app.lyrics_overlay.scroll.retired_imgs = retired;
    for (i, h) in heights.into_iter().enumerate() {
        if let Some(st) = app.lyrics_overlay.scroll.animator.line_states.get_mut(i) {
            st.measured_height = h;
        }
    }

    if app
        .lyrics_overlay
        .scroll
        .animator
        .needs_initial_height_snap()
    {
        app.lyrics_overlay.scroll.animator.step(
            &prep,
            ctx.playhead_sec,
            ctx.stage_h,
            0.0,
            ctx.reduce_motion,
        );
        app.lyrics_overlay
            .scroll
            .animator
            .snap_y_layout_to_measured_heights(ctx.stage_h);
    }

    // The pointer only reports moves of its own: forget a line that scrolled
    // away under it.
    if let Some(i) = app.lyrics_overlay.scroll.hovered_line {
        let animator = &app.lyrics_overlay.scroll.animator;
        let pointer = window.mouse_position().y.as_f32() - ctx.stage_top;
        let under = animator.line_states.get(i).is_some_and(|st| {
            let top = st.y_spring.value - animator.user_scroll_offset;
            let height = (st.measured_height * st.scale_spring.value).max(24.0);
            (top - 1.0..=top + height + 1.0).contains(&pointer)
        });
        if !under {
            app.lyrics_overlay.scroll.hovered_line = None;
        }
    }
    app.lyrics_overlay.scroll.animator.hovered_line = app.lyrics_overlay.scroll.hovered_line;
    app.lyrics_overlay.scroll.animator.step(
        &prep,
        ctx.playhead_sec,
        ctx.stage_h,
        ctx.dt,
        ctx.reduce_motion,
    );

    let user_scrolling = app.lyrics_overlay.scroll.animator.is_user_scrolling() || !prep.synced;
    let anchor_idx = app.lyrics_overlay.scroll.animator.anchor_idx();
    let t_sweep = ctx.playhead_sec + SWEEP_HEADSTART_SEC;
    let scroll_off = app.lyrics_overlay.scroll.animator.user_scroll_offset;

    let mut visual_layers: Vec<AnyElement> = Vec::new();
    let mut hit_targets: Vec<AnyElement> = Vec::new();

    // Animated 3-dot instrumental break countdown indicator (>= 7.0s).
    push_interlude_dots(
        app,
        ctx,
        scroll_off,
        reveal_slide_dy,
        reveal_opacity_mul,
        origin_x_left,
        &mut visual_layers,
    );

    let interlude = &app.lyrics_overlay.scroll.animator.interlude;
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
        let st = app.lyrics_overlay.scroll.animator.line_states[i].clone();
        let line = &prep.lines[i];
        // Share one physical baseline across the row, including all word masks.
        let screen_y = ctx
            .grid
            .snap(st.y_spring.value - scroll_off + reveal_slide_dy);
        let total_h = st.measured_height;
        if screen_y + total_h < -96.0 || screen_y > ctx.stage_h + 96.0 {
            continue;
        }
        let edge_fade = eval_edge_fade(
            screen_y + total_h * 0.5,
            0.0,
            ctx.stage_h,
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
        let is_hov = app.lyrics_overlay.scroll.hovered_line == Some(i);
        let preview = i == preview_idx && preview_alpha > 0.0;
        let is_selected = st.active_blend.target > 0.5;
        let is_bg_live = !app.lyrics_overlay.scroll.animator.interlude.visible
            && line.is_bg_active_at(line_t_sweep);
        let (base_vec, base_sigma) = eval_lyric_line_render_blur(
            line.has_word_sync,
            !line.bg_units.is_empty(),
            is_selected,
            is_bg_live,
            active_w,
            if preview { 0.0 } else { st.blur_spring.value },
            ctx.reduce_motion,
            is_hov,
            user_scrolling,
        );
        let (use_vector_layer, render_sigma) =
            apply_reveal_extra_blur(base_vec, base_sigma, reveal_extra_blur, ctx.reduce_motion);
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
        let clickable = prep.synced && edge_fade >= LYRIC_HIT_MIN_EDGE_FADE;
        let combined_scale = st.scale_spring.value * st.press_spring.value;
        // The song is at this place when the line is shown as sung.
        let at_ms =
            ((line.start_sec * 1000.0).round() as u64).saturating_add_signed(-ctx.lyric_offset_ms);
        let pivot_x = if is_right { ctx.vocal_max_w } else { 0.0 };
        // Anchor vertical scale to the line top (0.0) so scaled height `total_h * scale`
        // matches `rel_y_scratch` 1:1 with zero vertical drift or uneven gaps!
        let pivot_y = 0.0_f32;
        let hit_h = (total_h * combined_scale).max(24.0);
        let sung_a =
            (inactive_base_alpha + (0.99 - inactive_base_alpha) * active_w) * line_vis_alpha;
        let up_a = (inactive_base_alpha + (0.40 - inactive_base_alpha) * active_w) * line_vis_alpha;

        // All visuals are painted in a single stationary stage-space layer (origin 0,0),
        // completely bypassing per-line Taffy layout rounding during spring scroll!
        let mut drew_blur = false;
        if !use_vector_layer && render_sigma >= 0.70 {
            let mut retired = std::mem::take(&mut app.lyrics_overlay.scroll.retired_imgs);
            let allow_bake = blur_bakes_this_frame < 3;
            let hit = app.lyrics_overlay.scroll.stage.as_mut().and_then(|stage| {
                stage.get_or_bake_blurred_line(
                    i,
                    ctx.vocal_max_w,
                    render_sigma,
                    allow_bake,
                    &mut retired,
                )
            });
            app.lyrics_overlay.scroll.retired_imgs = retired;
            if let Some((frame, dw, dh, did_bake)) = hit {
                if did_bake {
                    blur_bakes_this_frame += 1;
                }
                let left =
                    origin_x - LINE_PAD_DIP * combined_scale + (1.0 - combined_scale) * pivot_x;
                let top =
                    screen_y - LINE_PAD_DIP * combined_scale + (1.0 - combined_scale) * pivot_y;
                visual_layers.push(paint_subpixel_image(
                    frame,
                    left,
                    top,
                    dw * combined_scale,
                    dh * combined_scale,
                    sung_a,
                ));
                drew_blur = true;
            }
        }

        if !drew_blur {
            if use_vector_layer && (line.has_word_sync || !line.bg_units.is_empty()) {
                let mut retired = std::mem::take(&mut app.lyrics_overlay.scroll.retired_imgs);
                let wl = app.lyrics_overlay.scroll.stage.as_mut().and_then(|stage| {
                    stage.get_or_bake_sharp_words(
                        i,
                        line,
                        ctx.vocal_max_w,
                        ctx.base_font_sz,
                        ctx.dpi_scale,
                        ctx.show_translation,
                        ctx.show_romaji,
                        &mut retired,
                    )
                });
                app.lyrics_overlay.scroll.retired_imgs = retired;
                if let Some(wl) = wl {
                    if line.has_word_sync {
                        push_gpu_karaoke_words(
                            &mut visual_layers,
                            &mut app.lyrics_overlay.scroll.retired_imgs,
                            KaraokeWordsCtx {
                                dpi: ctx.dpi_scale,
                                words: &wl.main_words,
                                units: &line.units,
                                t_sweep: line_t_sweep,
                                is_rtl: line.is_rtl,
                                reduce_motion: ctx.reduce_motion,
                                allow_emphasis: true,
                                sung_a,
                                up_a,
                                combined_scale,
                                pivot_x,
                                pivot_y,
                                origin_x,
                                screen_y,
                            },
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
                            &mut app.lyrics_overlay.scroll.retired_imgs,
                            KaraokeWordsCtx {
                                dpi: ctx.dpi_scale,
                                words: &wl.bg_words,
                                units: &line.bg_units,
                                t_sweep: line_t_sweep,
                                is_rtl: line.is_rtl,
                                reduce_motion: ctx.reduce_motion,
                                allow_emphasis: false,
                                sung_a: bg_a,
                                up_a: bg_up_a,
                                combined_scale,
                                pivot_x,
                                pivot_y,
                                origin_x,
                                screen_y,
                            },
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
                        visual_layers.push(paint_subpixel_image(
                            sub.img.clone(),
                            left,
                            top,
                            sub.dip_w * combined_scale,
                            sub.dip_h * combined_scale,
                            sub_a,
                        ));
                    }
                }
            } else {
                let mut retired = std::mem::take(&mut app.lyrics_overlay.scroll.retired_imgs);
                let tex = app.lyrics_overlay.scroll.stage.as_mut().and_then(|stage| {
                    stage.get_or_bake_sharp_line(
                        i,
                        line,
                        SharpLineOptions {
                            vocal_max_w: ctx.vocal_max_w,
                            base_font_sz: ctx.base_font_sz,
                            dpi_scale: ctx.dpi_scale,
                            show_tr: ctx.show_translation,
                            show_rm: ctx.show_romaji,
                        },
                        &mut retired,
                    )
                });
                app.lyrics_overlay.scroll.retired_imgs = retired;
                if let Some(tex) = tex {
                    let left =
                        origin_x - tex.pad_dip * combined_scale + (1.0 - combined_scale) * pivot_x;
                    let top =
                        screen_y - tex.pad_dip * combined_scale + (1.0 - combined_scale) * pivot_y;
                    visual_layers.push(paint_subpixel_image(
                        tex.img,
                        left,
                        top,
                        tex.dip_w * combined_scale,
                        tex.dip_h * combined_scale,
                        sung_a,
                    ));
                }
            }
        }

        hit_targets.push(build_line_hit_target(
            LineHitSpec {
                index: i,
                origin_x,
                screen_y,
                vocal_max_w: ctx.vocal_max_w,
                hit_h,
                clickable,
                at_ms,
                state: ctx.state,
            },
            cx,
        ));
    }

    app.lyrics_overlay.scroll.flush_retired(cx);

    if ctx.window_visible
        && ctx.active_tab == NowTab::Lyrics
        && (ctx.playing
            || app.lyrics_overlay.scroll.reveal_progress < 1.0
            || app.lyrics_overlay.scroll.animator.has_animating_springs()
            || app.lyrics_overlay.scroll.animator.is_user_scrolling())
    {
        window.request_animation_frame();
    }

    let view_wheel = cx.entity().clone();
    // A pressed line may have moved from under the pointer by the time it is let go.
    let let_go = cx.listener(|this: &mut MonoApp, _: &MouseUpEvent, _, cx| {
        if this.lyrics_overlay.scroll.animator.pressed_line.is_some() {
            this.lyrics_overlay.scroll.animator.set_pressed_line(None);
            cx.notify();
        }
    });
    let let_go = std::rc::Rc::new(let_go);
    let let_go_outside = let_go.clone();
    div()
        .id("lyrics-stage")
        .relative()
        .size_full()
        .overflow_hidden()
        .on_mouse_up(MouseButton::Left, move |e, window, cx| {
            let_go(e, window, cx)
        })
        .on_mouse_up_out(MouseButton::Left, move |e, window, cx| {
            let_go_outside(e, window, cx)
        })
        .on_scroll(move |event, _window, cx| {
            let dy = event.delta.pixel_delta(px(22.)).y.as_f32();
            if dy.abs() > 0.01 {
                cx.stop_propagation();
                view_wheel.update(cx, |this, cx| {
                    this.lyrics_overlay.scroll.animator.on_user_wheel(dy, true);
                    cx.notify();
                });
            }
        })
        .child(div().absolute().inset_0().children(visual_layers))
        .children(hit_targets)
        .into_any_element()
}
