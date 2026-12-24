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
    cover_at: Instant,
    yaw: f32,
    yaw_velocity: f32,
    spring_to: Option<f32>,
    dragging: bool,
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
        let mut crystal = Self {
            front,
            round,
            heart,
            accent,
            cover: None,
            cover_at: now,
            yaw: 0.0,
            yaw_velocity: 0.0,
            spring_to: None,
            dragging: false,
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
        };
        // The now-playing cover flies in from the mini player instead.
        if !front {
            crystal.twist();
        }
        crystal
    }

    fn rest_yaw(&self) -> f32 {
        if self.front { 0.0 } else { HERO_YAW }
    }

    /// The bouncy entrance, also played when the cover changes.
    fn twist(&mut self) {
        let rest = self.rest_yaw();
        self.yaw = rest - 0.54;
        self.yaw_velocity = 4.6;
        self.spring_to = Some(rest);
        self.offset = [-0.055, 0.015];
        self.offset_velocity = [0.22, -0.06];
    }

    pub fn set_cover(&mut self, cover: Cover) {
        let replaced = self.cover.is_some();
        self.cover = Some(Arc::new(cover));
        self.cover_at = Instant::now();
        if replaced {
            self.twist();
        }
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

    /// Advance to now; whether another frame is needed after this one.
    pub fn step(&mut self, playing: bool) -> bool {
        let now = Instant::now();
        let dt = (now - self.last_step).as_secs_f32().min(0.033);
        self.last_step = now;
        let mut moving = self.dragging;

        if let Some(rest) = self.spring_to {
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
            && self.spring_to.is_none()
            && self.yaw_velocity == 0.0
        {
            // Paused part-way round: face the viewer again.
            if angle_between(0.0, self.yaw).abs() > 0.002 {
                self.spring_to = Some(0.0);
                moving = true;
            }
        }
        moving || self.cover_fade() < 1.0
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
        if !self.dragging && self.spring_to.is_none() {
            let spin = (0.14 + self.bass * 0.090 + self.mid * 0.045) * self.music * calm;
            self.yaw = (self.yaw + spin * dt).rem_euclid(TAU);
        }
    }

    fn cover_fade(&self) -> f32 {
        if self.cover.is_some() {
            (self.cover_at.elapsed().as_secs_f32() / 0.25).min(1.0)
        } else {
            1.0
        }
    }

    /// What to draw now; the cover pixels go along with it.
    pub fn frame(&self) -> (CrystalRenderParams, Option<Arc<Cover>>) {
        let calm = 1.0 - self.focus * 0.85;
        let pitch = if self.front { FRONT_PITCH } else { HERO_PITCH }
            + (self.music_clock * 0.52).sin() * 0.024 * self.music * calm;
        let roll = (self.music_clock * 0.36 + 1.1).sin() * 0.018 * self.music * calm;
        let rot = mul(mul(rotate_x(pitch), rotate_z(roll)), rotate_y(self.yaw));
        let levitate = (self.music_clock * 0.95).sin() * 0.015 * self.music;
        let float_y = ((self.float_y + levitate) * (1.0 - self.focus * 0.65)).clamp(-0.024, 0.058);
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
            drag_offset: self.offset,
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
            if !crystal.step(true) {
                break;
            }
            frames += 1;
            assert!(frames < 600, "still moving after ten seconds");
        }
        assert_eq!(crystal.yaw, HERO_YAW);
        assert_eq!(crystal.frame().0.drag_offset, [0.0; 2]);
    }
}
