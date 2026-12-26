//! The desktop's lyrics stage without its painting: the shared engine moves the
//! lines, and every frame the app gets where and how to draw each of them
//! (`apps/mono-desktop/src/ui/lyrics/stage_panel.rs` has the same formulas).

use std::sync::{Arc, Mutex};

use mono_runtime::lyrics_engine::{
    LYRIC_BOT_FADE_DIP, LYRIC_HIT_MIN_EDGE_FADE, LYRIC_TOP_FADE_DIP, LYRICS_REVEAL_DURATION_SEC,
    LineStack, LyricsAnimator, PreparedLyrics, SWEEP_HEADSTART_SEC, apply_reveal_extra_blur,
    eval_edge_fade, eval_lyric_line_render_blur, eval_lyrics_reveal_params,
};

/// Lyrics of the current track, bound by the stage when it draws.
pub(crate) static CURRENT: Mutex<Option<Arc<PreparedLyrics>>> = Mutex::new(None);

/// Floats per line in a frame, in the order of [`LineFrame`].
const LINE_FLOATS: usize = 10;
/// Floats before the first line: the interlude dots' center and three opacities.
#[cfg(test)]
const HEAD_FLOATS: usize = 4;

struct LineFrame {
    /// 0 = off screen, 1 = one flat color, 2 = word by word.
    mode: f32,
    y: f32,
    scale: f32,
    blur_sigma: f32,
    sung: f32,
    upcoming: f32,
    detail: f32,
    background_sung: f32,
    background_upcoming: f32,
    clickable: f32,
}

pub(crate) struct Stage {
    lyrics: Option<Arc<PreparedLyrics>>,
    animator: LyricsAnimator,
    reveal: f32,
    viewport: f32,
    /// Lines change places at once.
    pub reduce_motion: bool,
}

impl Default for Stage {
    fn default() -> Self {
        let mut animator = LyricsAnimator::default();
        animator.stack = LineStack::Compact;
        Self {
            lyrics: None,
            animator,
            reveal: 0.0,
            viewport: 0.0,
            reduce_motion: false,
        }
    }
}

impl Stage {
    /// The finger moved the lines down by `dy` dp. Neither the first nor the
    /// last line can leave the place of the sung one.
    pub fn scroll(&mut self, dy: f32) {
        let animator = &mut self.animator;
        animator.on_user_wheel(dy, false);
        let rest = animator.stack.anchor_y(self.viewport);
        if let [first, .., last] = animator.line_states.as_slice() {
            let top = (first.y_spring.target - rest).min(0.0);
            let bottom = (last.y_spring.target - rest).max(0.0);
            animator.user_scroll_offset = animator.user_scroll_offset.clamp(top, bottom);
            animator.user_scroll_target = animator.user_scroll_offset;
        }
    }

    pub fn press(&mut self, line: Option<usize>) {
        self.animator.set_pressed_line(line);
    }

    /// The song was sought to `line`: go there at once.
    pub fn seek(&mut self, line: usize) {
        self.animator.commit_line_seek(line);
    }

    /// Advance by `dt` seconds. `out` receives the head, the lines and then the
    /// progress of every word, main vocals before background vocals. Returns
    /// whether something still moves, or `None` while `heights` belong to
    /// other lyrics.
    pub fn frame(
        &mut self,
        position_sec: f64,
        dt: f32,
        viewport: f32,
        heights: &[f32],
        out: &mut Vec<f32>,
    ) -> Option<bool> {
        let lyrics = CURRENT.lock().unwrap().clone()?;
        if lyrics.lines.len() != heights.len() || lyrics.lines.is_empty() {
            return None;
        }
        if !self
            .lyrics
            .as_ref()
            .is_some_and(|bound| Arc::ptr_eq(bound, &lyrics))
        {
            self.reveal = 0.0;
        }
        self.viewport = viewport;
        let reduce_motion = self.reduce_motion;
        let animator = &mut self.animator;
        animator.bind("track", &lyrics);
        for (state, height) in animator.line_states.iter_mut().zip(heights) {
            state.measured_height = *height;
        }
        if animator.needs_initial_height_snap() {
            animator.step(&lyrics, position_sec, viewport, 0.0, reduce_motion);
            animator.snap_y_layout_to_measured_heights(viewport);
        }
        animator.step(&lyrics, position_sec, viewport, dt, reduce_motion);
        self.reveal = (self.reveal + dt / LYRICS_REVEAL_DURATION_SEC).min(1.0);

        let (_, reveal_blur, reveal_alpha, reveal_dy) =
            eval_lyrics_reveal_params(self.reveal, reduce_motion);
        let scrolling = animator.is_user_scrolling();
        let scroll = animator.user_scroll_offset;
        let sweep_at = position_sec + SWEEP_HEADSTART_SEC;

        out.clear();
        let interlude = &animator.interlude;
        let states = &animator.line_states;
        let dots_y = reveal_dy - scroll
            + match interlude.after_line_idx {
                None => states[0].y_spring.value - 44.0,
                Some(i) => states[i].y_spring.value + states[i].measured_height + 16.0,
            };
        out.push(dots_y + 18.0);
        let dots_fade = eval_edge_fade(
            dots_y + 14.0,
            0.0,
            viewport,
            LYRIC_TOP_FADE_DIP,
            LYRIC_BOT_FADE_DIP,
        );
        for dot in 0..3 {
            let t = (interlude.progress * 3.0 - dot as f32).clamp(0.0, 1.0);
            let fill = t * t * (3.0 - 2.0 * t);
            out.push(if interlude.visible {
                (0.30 + 0.62 * fill) * interlude.scale_alpha * reveal_alpha * dots_fade
            } else {
                0.0
            });
        }

        // The next line shows softly while the dots count down.
        let preview = interlude.after_line_idx.map_or(0, |i| i + 1);
        let preview_alpha = if interlude.visible && !scrolling {
            interlude.scale_alpha * (0.64 + 0.10 * interlude.progress)
        } else {
            0.0
        };
        let anchor = animator.anchor_idx();
        for (i, (line, state)) in lyrics.lines.iter().zip(states).enumerate() {
            let y = state.y_spring.value - scroll + reveal_dy;
            let height = state.measured_height;
            let fade = eval_edge_fade(
                y + height * 0.5,
                0.0,
                viewport,
                LYRIC_TOP_FADE_DIP + 12.0,
                LYRIC_BOT_FADE_DIP + 12.0,
            );
            if y + height < -96.0 || y > viewport + 96.0 || fade <= 0.01 {
                out.extend([0.0; LINE_FLOATS]);
                continue;
            }
            let active = state.active_blend.value.clamp(0.0, 1.0);
            let previewed = i == preview && preview_alpha > 0.0;
            let background_live =
                !interlude.visible && line.is_bg_active_at(state.clamped_word_time(sweep_at));
            let (sharp, sigma) = eval_lyric_line_render_blur(
                line.has_word_sync,
                !line.bg_units.is_empty(),
                state.active_blend.target > 0.5,
                background_live,
                active,
                if previewed {
                    0.0
                } else {
                    state.blur_spring.value
                },
                reduce_motion,
                false,
                scrolling,
            );
            let (sharp, sigma) = apply_reveal_extra_blur(sharp, sigma, reveal_blur, reduce_motion);
            let mut rest = if scrolling {
                0.68
            } else {
                match i.abs_diff(anchor) {
                    // Flatter than the desktop: a phone shows fewer lines.
                    0 => 0.54,
                    1 => 0.46,
                    2 => 0.38,
                    3 => 0.31,
                    _ => 0.25,
                }
            };
            if previewed {
                rest = f32::max(rest, preview_alpha);
            }
            let blend = |from: f32, to: f32| (from + (to - from) * active) * reveal_alpha * fade;
            let words = sharp && (line.has_word_sync || !line.bg_units.is_empty());
            let frame = LineFrame {
                mode: if words { 2.0 } else { 1.0 },
                y,
                scale: state.scale_spring.value * state.press_spring.value,
                blur_sigma: if sigma >= 0.70 { sigma } else { 0.0 },
                sung: blend(rest, 0.99),
                upcoming: blend(rest, 0.40),
                detail: blend(rest * 0.88, 0.98),
                background_sung: blend(rest * 0.74, 0.78),
                background_upcoming: blend(rest * 0.74, 0.26),
                clickable: f32::from(fade >= LYRIC_HIT_MIN_EDGE_FADE),
            };
            out.extend([
                frame.mode,
                frame.y,
                frame.scale,
                frame.blur_sigma,
                frame.sung,
                frame.upcoming,
                frame.detail,
                frame.background_sung,
                frame.background_upcoming,
                frame.clickable,
            ]);
        }
        for (line, state) in lyrics.lines.iter().zip(states) {
            let at = state.clamped_word_time(sweep_at);
            let words = line.units.iter().chain(&line.bg_units);
            out.extend(words.map(|unit| unit.sweep_progress(at)));
        }
        let moving = self.reveal < 1.0 || animator.has_animating_springs() || scrolling;
        self.lyrics = Some(lyrics);
        Some(moving)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mono_core::Lyrics;

    /// The tests share [`CURRENT`].
    static TURN: Mutex<()> = Mutex::new(());

    #[test]
    fn a_frame_describes_every_line_and_word() {
        let _turn = TURN.lock().unwrap();
        let lyrics = Lyrics::from_yrc("[1000,2000](1000,1000,0)Hello (2000,1000,0)world", None);
        let prepared = Arc::new(PreparedLyrics::from_core(&lyrics));
        let words = prepared.lines[0].units.len();
        assert!(words >= 2);
        *CURRENT.lock().unwrap() = Some(prepared);
        let mut stage = Stage::default();
        let mut out = Vec::new();
        assert!(stage.frame(1.5, 0.0, 600.0, &[], &mut out).is_none());
        for _ in 0..120 {
            stage.frame(1.5, 1.0 / 60.0, 600.0, &[40.0], &mut out);
        }
        assert_eq!(out.len(), HEAD_FLOATS + LINE_FLOATS + words);
        let line = &out[HEAD_FLOATS..];
        assert_eq!(line[0], 2.0, "the sung line is drawn word by word");
        assert!((line[2] - 1.0).abs() < 0.01, "at full size");
        assert!(line[4] > 0.95 && line[5] < 0.45);
        let progress = &line[LINE_FLOATS..];
        assert!(progress[0] > 0.3 && progress[words - 1] < 0.5);
    }

    #[test]
    fn a_finger_cannot_lose_the_lyrics() {
        let _turn = TURN.lock().unwrap();
        let text: String = (1..30)
            .map(|s| format!("[00:{s:02}.00]line {s}\n"))
            .collect();
        let prepared = Arc::new(PreparedLyrics::from_core(&Lyrics::from_lrc(&text, None)));
        let heights = vec![40.0; prepared.lines.len()];
        *CURRENT.lock().unwrap() = Some(prepared);
        let mut stage = Stage::default();
        let mut out = Vec::new();
        stage.frame(10.0, 0.0, 600.0, &heights, &mut out).unwrap();
        let shown = |out: &[f32]| {
            out[HEAD_FLOATS..]
                .chunks(LINE_FLOATS)
                .filter(|line| line[0] > 0.0)
                .count()
        };
        for dy in [9_000.0, -9_000.0] {
            stage.scroll(dy);
            stage.frame(10.0, 1.0 / 60.0, 600.0, &heights, &mut out);
            assert!(shown(&out) > 0, "lines are still on screen after {dy}");
        }
    }
}
