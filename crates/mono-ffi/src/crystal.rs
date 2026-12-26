//! Pose and physics of the 3D crystal cover, as on the desktop
//! (`apps/mono-desktop/src/ui/crystal_cover.rs`): the app only reports touches
//! and shows the frames.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;
use std::time::Instant;

use mono_fx::CrystalRenderParams;

/// Less than the desktop's: on a phone the frame ends beyond the screen anyway,
/// and a phone GPU needs the pixels for the block itself. `CrystalCover.kt` has the same.
const FRONT_OVERSCAN: f32 = 1.15;
const HERO_YAW: f32 = 0.28;
const HERO_PITCH: f32 = 0.08;
const FRONT_PITCH: f32 = 0.02;
const SPRING_STIFFNESS: f32 = 185.0;
const SPRING_DAMPING: f32 = 12.2;
/// How fast it faces the viewer for a transition (rad/s), without a bounce.
const UPRIGHT_RESPONSE: f32 = 28.0;

type Mat3 = [[f32; 3]; 3];

pub(crate) struct Cover {
    pub key: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub tint: [f32; 3],
}

pub(crate) struct Crystal {
    /// Now-playing: faces the viewer, turns and floats with the music.
    front: bool,
    round: bool,
    heart: bool,
    accent: [f32; 3],
    cover: Option<Arc<Cover>>,
    /// When it replaced another one.
    cover_at: Option<Instant>,
    yaw: f32,
    yaw_velocity: f32,
    spring_to: Option<f32>,
    dragging: bool,
    /// 0 = exactly facing the viewer, as the flat cover it changes places with; 1 = its own pose.
    free: f32,
    upright: bool,
    /// How much of its angle it shows while it changes places with the flat cover:
    /// the finger unwinds it, while it goes on turning.
    turn: f32,
    /// The angle that is shown of: `yaw` without the jump where half a turn becomes its opposite.
    lean: f32,
    offset: [f32; 2],
    offset_velocity: [f32; 2],
    /// Direct touch pauses most of the ambient motion.
    focus: f32,
    music: f32,
    music_clock: f32,
    bass: f32,
    mid: f32,
    high: f32,
    beat: f32,
    beat_seq: u32,
    float_y: f32,
    float_velocity: f32,
    started: Instant,
    last_step: Instant,
}

impl Crystal {
    pub fn new(front: bool, round: bool, heart: bool, accent: [f32; 3]) -> Self {
        let now = Instant::now();
        Self {
            front,
            round,
            heart,
            accent,
            cover: None,
            cover_at: None,
            yaw: 0.0,
            yaw_velocity: 0.0,
            spring_to: None,
            dragging: false,
            free: 0.0,
            upright: true,
            turn: 1.0,
            lean: 0.0,
            offset: [0.0; 2],
            offset_velocity: [0.0; 2],
            focus: 0.0,
            music: 0.0,
            music_clock: 0.0,
            bass: 0.0,
            mid: 0.0,
            high: 0.0,
            beat: 0.0,
            beat_seq: mono_audio::live_audio_energy().beat_seq,
            float_y: 0.0,
            float_velocity: 0.0,
            started: now,
            last_step: now,
        }
    }

    fn rest_yaw(&self) -> f32 {
        if self.front { 0.0 } else { HERO_YAW }
    }

    pub fn set_cover(&mut self, cover: Cover) {
        // The first one is there at once: it takes over from the flat cover.
        self.cover_at = self.cover.is_some().then(Instant::now);
        self.cover = Some(Arc::new(cover));
    }

    /// The finger moved by `dx`, `dy` dp within `dt` seconds.
    pub fn drag(&mut self, dx: f32, dy: f32, dt: f32) {
        self.dragging = true;
        self.spring_to = None;
        let turn = dx * 0.013;
        self.yaw += turn;
        let speed = (turn / dt.clamp(0.004, 0.05)).clamp(-15.0, 15.0);
        self.yaw_velocity = self.yaw_velocity * 0.55 + speed * 0.45;
        self.offset[0] = (self.offset[0] + dx * 0.0014).clamp(-0.14, 0.14);
        self.offset[1] = (self.offset[1] - dy * 0.0010).clamp(-0.10, 0.10);
    }

    pub fn release(&mut self) {
        self.dragging = false;
    }

    /// Advance to now; whether another frame is needed after this one. It stays
    /// `upright` while it loads or takes another cover; `turn` below 1 while it flies.
    pub fn step(&mut self, playing: bool, upright: bool, turn: f32) -> bool {
        let now = Instant::now();
        let dt = (now - self.last_step).as_secs_f32().min(0.033);
        self.last_step = now;
        let mut moving = self.dragging;
        let before = self.yaw;

        let turned = self.turn != turn;
        self.turn = turn.clamp(0.0, 1.0);
        let upright = (upright || self.cover_fade() < 1.0) && !self.dragging;
        if self.upright && !upright && !self.dragging {
            self.spring_to = Some(self.rest_yaw());
        }
        self.upright = upright;
        let free = f32::from(!upright);
        self.free += (free - self.free) * (1.0 - (-dt * if upright { 20.0 } else { 4.0 }).exp());
        if (self.free - free).abs() < 0.004 {
            self.free = free;
        } else {
            moving = true;
        }

        if upright {
            self.spring_to = None;
            for _ in 0..2 {
                let force = UPRIGHT_RESPONSE * UPRIGHT_RESPONSE * angle_between(0.0, self.yaw)
                    - 2.0 * UPRIGHT_RESPONSE * self.yaw_velocity;
                self.yaw_velocity += force * dt * 0.5;
                self.yaw += self.yaw_velocity * dt * 0.5;
            }
            if angle_between(0.0, self.yaw).abs() < 0.0015 && self.yaw_velocity.abs() < 0.02 {
                self.yaw = 0.0;
                self.yaw_velocity = 0.0;
            } else {
                moving = true;
            }
        } else if let Some(rest) = self.spring_to {
            for _ in 0..2 {
                let force = SPRING_STIFFNESS * angle_between(rest, self.yaw)
                    - SPRING_DAMPING * self.yaw_velocity;
                self.yaw_velocity += force * dt * 0.5;
                self.yaw += self.yaw_velocity * dt * 0.5;
            }
            if angle_between(rest, self.yaw).abs() < 0.0015 && self.yaw_velocity.abs() < 0.008 {
                self.yaw = rest;
                self.yaw_velocity = 0.0;
                self.spring_to = None;
            }
            moving = true;
        } else if !self.dragging && self.yaw_velocity != 0.0 {
            self.yaw += self.yaw_velocity * dt;
            self.yaw_velocity *= (-dt * 4.0).exp();
            if self.yaw_velocity.abs() <= 0.015 {
                self.yaw_velocity = 0.0;
                // A finger has no hover to hold the angle: come back when paused.
                if !(self.front && playing) {
                    self.spring_to = Some(self.rest_yaw());
                }
            }
            moving = true;
        }

        if !self.dragging && (self.offset != [0.0; 2] || self.offset_velocity != [0.0; 2]) {
            for i in 0..2 {
                let force = -155.0 * self.offset[i] - 16.5 * self.offset_velocity[i];
                self.offset_velocity[i] += force * dt;
                self.offset[i] += self.offset_velocity[i] * dt;
            }
            if self.offset[0].hypot(self.offset[1]) < 0.001
                && self.offset_velocity[0].hypot(self.offset_velocity[1]) < 0.005
            {
                self.offset = [0.0; 2];
                self.offset_velocity = [0.0; 2];
            }
            moving = true;
        }

        let ease = |rate: f32| 1.0 - (-dt * rate).exp();
        let focus = f32::from(self.dragging);
        self.focus += (focus - self.focus) * ease(8.0);
        if (self.focus - focus).abs() < 0.004 {
            self.focus = focus;
        } else {
            moving = true;
        }

        let music = f32::from(self.front && playing);
        self.music += (music - self.music) * ease(if music > self.music { 3.2 } else { 2.4 });
        if music == 0.0 && self.music < 0.003 {
            self.music = 0.0;
        }
        if self.music > 0.0 || self.float_y.abs() > 0.0008 {
            self.step_music(dt, ease(8.0), playing);
            moving = true;
        } else if self.front
            && !self.dragging
            && !self.upright
            && self.spring_to.is_none()
            && self.yaw_velocity == 0.0
        {
            // Paused part-way round: face the viewer again.
            if angle_between(0.0, self.yaw).abs() > 0.002 {
                self.spring_to = Some(0.0);
                moving = true;
            }
        }
        if self.turn >= 1.0 {
            self.lean = angle_between(self.yaw, 0.0);
        } else if self.turn > 0.0 {
            self.lean += angle_between(self.yaw, before);
        } else {
            // As flat as the cover: it starts from the front again, and only ever forwards.
            (self.yaw, self.yaw_velocity, self.lean) = (0.0, 0.0, 0.0);
            self.spring_to = None;
        }
        turned || moving || self.cover_fade() < 1.0
    }

    fn step_music(&mut self, dt: f32, ease: f32, playing: bool) {
        let energy = if playing {
            mono_audio::live_audio_energy()
        } else {
            mono_audio::AudioEnergy {
                beat_seq: self.beat_seq,
                ..Default::default()
            }
        };
        self.bass += (energy.bass * self.music - self.bass) * ease;
        self.mid += (energy.mid * self.music - self.mid) * ease;
        self.high += (energy.high * self.music - self.high) * ease;
        if energy.beat_seq != self.beat_seq {
            self.beat_seq = energy.beat_seq;
            let strength = energy.beat.clamp(0.20, 1.0) * self.music;
            if strength > 0.08 {
                self.beat = (self.beat + strength * 0.45).min(0.85);
            }
        }
        self.beat *= (-dt * 3.6).exp();

        let target = (self.bass * 0.032 + self.beat * 0.018) * self.music;
        for _ in 0..2 {
            let force = 34.0 * (target - self.float_y) - 11.8 * self.float_velocity;
            self.float_velocity += force * dt * 0.5;
            self.float_y += self.float_velocity * dt * 0.5;
        }

        let calm = 1.0 - self.focus * 0.85;
        self.music_clock += dt * self.music * calm;
        if !self.dragging && !self.upright && self.spring_to.is_none() {
            let spin = (0.14 + self.bass * 0.090 + self.mid * 0.045) * self.music * calm;
            self.yaw = (self.yaw + spin * dt).rem_euclid(TAU);
        }
    }

    fn cover_fade(&self) -> f32 {
        self.cover_at
            .map_or(1.0, |at| (at.elapsed().as_secs_f32() / 0.25).min(1.0))
    }

    /// What to draw now; the cover pixels go along with it.
    pub fn frame(&self) -> (CrystalRenderParams, Option<Arc<Cover>>) {
        let calm = 1.0 - self.focus * 0.85;
        let pitch = (if self.front { FRONT_PITCH } else { HERO_PITCH }
            + (self.music_clock * 0.52).sin() * 0.024 * self.music * calm)
            * self.free
            * self.turn;
        let roll = (self.music_clock * 0.36 + 1.1).sin()
            * 0.018
            * self.music
            * calm
            * self.free
            * self.turn;
        let yaw = self.lean * self.turn;
        let rot = mul(mul(rotate_x(pitch), rotate_z(roll)), rotate_y(yaw));
        let levitate = (self.music_clock * 0.95).sin() * 0.015 * self.music;
        let float_y = ((self.float_y + levitate) * (1.0 - self.focus * 0.65)).clamp(-0.024, 0.058)
            * self.free
            * self.turn;
        let cover = self.cover.clone().filter(|_| !self.heart);
        let params = CrystalRenderParams {
            overscan: if self.front { FRONT_OVERSCAN } else { 1.0 },
            rot,
            round_shape: self.round,
            content_mode: match (&cover, self.heart) {
                (_, true) => 1,
                (Some(_), _) => 0,
                (None, _) => 2,
            },
            time_secs: self.started.elapsed().as_secs_f32(),
            drag_offset: self.offset.map(|o| o * self.free * self.turn),
            hover_pos: [0.0; 2],
            hover_amount: 0.0,
            cover_fade: self.cover_fade(),
            accent_rgb: cover.as_ref().map_or(self.accent, |c| c.tint),
            is_dark: true,
            audio_fx: [self.bass, self.mid, self.high, self.beat],
            audio_motion: [float_y, 1.0, 0.0, self.music],
        };
        (params, cover)
    }
}

/// Signed shortest turn from `from` to `to`.
fn angle_between(to: f32, from: f32) -> f32 {
    (to - from + PI).rem_euclid(TAU) - PI
}

fn rotate_x(a: f32) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}

fn rotate_y(a: f32) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn rotate_z(a: f32) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

fn mul(a: Mat3, b: Mat3) -> Mat3 {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|i| a[r][i] * b[i][c]).sum()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_take_the_short_way() {
        assert!((angle_between(0.1, TAU - 0.1) - 0.2).abs() < 1e-5);
        assert!((angle_between(TAU - 0.1, 0.1) + 0.2).abs() < 1e-5);
    }

    #[test]
    fn a_header_crystal_comes_to_rest() {
        let mut crystal = Crystal::new(false, false, false, [1.0; 3]);
        let mut frames = 0;
        loop {
            crystal.last_step = Instant::now() - std::time::Duration::from_millis(16);
            if !crystal.step(true, false, 1.0) {
                break;
            }
            frames += 1;
            assert!(frames < 600, "still moving after ten seconds");
        }
        assert_eq!(crystal.yaw, HERO_YAW);
        assert_eq!(crystal.frame().0.drag_offset, [0.0; 2]);
    }

    #[test]
    fn a_transition_turns_it_to_face_the_viewer() {
        let mut crystal = Crystal::new(true, false, false, [1.0; 3]);
        let run = |crystal: &mut Crystal, frames: usize, upright: bool| {
            for _ in 0..frames {
                crystal.last_step = Instant::now() - std::time::Duration::from_millis(16);
                crystal.step(true, upright, 1.0);
            }
        };
        run(&mut crystal, 300, false);
        assert!(crystal.yaw > 0.1, "it turns with the music");
        crystal.yaw = 3.0;
        run(&mut crystal, 25, true);
        assert!(crystal.yaw.abs() < 0.01, "yaw {}", crystal.yaw);
        run(&mut crystal, 25, true);
        assert_eq!(crystal.frame().0.rot, mul(rotate_x(0.0), rotate_y(0.0)));
    }

    #[test]
    fn it_goes_on_turning_while_it_flies() {
        let mut crystal = Crystal::new(true, false, false, [1.0; 3]);
        let step = |crystal: &mut Crystal, turn: f32| {
            crystal.last_step = Instant::now() - std::time::Duration::from_millis(16);
            crystal.step(true, false, turn);
        };
        for _ in 0..300 {
            step(&mut crystal, 1.0);
        }
        // Half a turn passes in mid-air without a jump.
        crystal.yaw = PI - 0.001;
        step(&mut crystal, 1.0);
        let mut last = crystal.lean;
        for _ in 0..30 {
            step(&mut crystal, 0.5);
            assert!(crystal.lean > last && crystal.lean - last < 0.1);
            last = crystal.lean;
        }
        // Flat, it forgets its angle, and then only turns forwards.
        step(&mut crystal, 0.0);
        assert_eq!((crystal.yaw, crystal.lean), (0.0, 0.0));
        for at in 1..=30 {
            let before = crystal.lean;
            step(&mut crystal, at as f32 / 30.0);
            assert!(crystal.lean > before);
        }
    }
}
