//! Interactive 3D skeuomorphic optical crystal cover widget.
//!
//! Renders the track-page header cover as a sculpted, pillow-domed 3D crystal
//! powered by `gpu_fx::render_crystal_cover` (wgpu + WGSL raymarched SDF):
//! - Horizontal-only Y-axis rotation (no vertical pitch tumbling)
//! - Left-drag: smooth 360° horizontal spin with angular inertia + subtle elastic pull
//! - Right-drag / Shift+Left-drag: elastic drag displacement with spring return
//! - Page switch: nonlinear underdamped spring twist-and-bounce entrance animation
//! - Hover: subtle horizontal parallax + live specular light sweep
//! - Double-click: nonlinear spring reset back to the Longhorn hero showcase angle

use std::cell::Cell;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use image::{Frame, RgbaImage};

use crate::gpu_fx::{self, CrystalRenderParams};
use crate::image_cache::LruImageCache;
use crate::ui::widgets::{img_resource, scale};

/// Default logical stage size for track-list headers.
pub const CRYSTAL_STAGE_PX: f32 = 264.0;
const MIN_RENDER_PX: u32 = 128;
/// 1280 px (20 × 64, matching WebGPU 256-byte row alignment) renders at exact 1:1 native
/// physical resolution across #7 (1860×1230 @ 1.5× -> 1188 px), all 1080p physical displays
/// @ 1.0–2.0× (1044–1248 px), and 1440p @ 1.0× (1044 px), while bounding iGPU readback to
/// 6.25 MiB per frame. GPUI's DX11 atlas allocates a dedicated page above 1024 px up to 16384.
const MAX_RENDER_PX: u32 = 1280;

/// Compute the pixel-snapped logical stage extent and backing render size (in physical px).
pub(crate) fn crystal_render_size(stage_design_px: f32, ui_scale: f32, dpi: f32) -> (f32, u32) {
    let dpi = dpi.clamp(1.0, 4.0);
    let grid = super::motion::PixelGrid::new(dpi);
    let stage_px = stage_design_px.max(48.0);
    let snapped_logical = grid.snap(stage_px * ui_scale);
    let phys_px = (snapped_logical * dpi).round().max(1.0) as u32;
    let render_px = phys_px.clamp(MIN_RENDER_PX, MAX_RENDER_PX);
    (snapped_logical, render_px)
}

/// Iconic Longhorn / Frutiger Aero resting showcase angle (horizontal yaw + gentle fixed pitch).
const HERO_YAW: f32 = 0.28;
const FIXED_PITCH: f32 = 0.08;
const FRONT_PITCH: f32 = 0.02;

/// Nonlinear underdamped spring parameters for page-switch & reset bounce (~18% overshoot, ~0.75s settle).
const SPRING_STIFFNESS: f32 = 185.0;
const SPRING_DAMPING: f32 = 12.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrystalContent {
    Cover,
    LikedHeart,
    Placeholder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrystalSpec {
    pub route_key: u64,
    pub cover_url: Option<String>,
    pub round_shape: bool,
    pub content: CrystalContent,
    /// Logical stage size in design pixels (scales with UI zoom).
    pub stage_px: u32,
    /// Target cover CDN request size in logical pixels.
    pub cover_fetch_px: u32,
    /// Force dark-surface lighting (used on the immersive now-playing page even in Light theme).
    pub force_dark: bool,
    /// Face straight forward (`yaw = 0`) at rest instead of the angled Longhorn showcase pose.
    pub face_front: bool,
    /// Enable drag/rotate/gaze interactions.
    pub interactive: bool,
    /// Play the nonlinear twist-and-bounce spring on initial creation.
    pub animate_on_init: bool,
    /// Continuously orbit, breathe, and bounce to live audio telemetry.
    pub music_reactive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragMode {
    Rotate,
    Translate,
}

/// Unit quaternion `[x, y, z, w]` for gimbal-lock-free camera-space rotation composition.
#[derive(Clone, Copy, Debug)]
struct Quat {
    x: f32,
    y: f32,
    z: f32,
    w: f32,
}

impl Quat {
    #[inline]
    fn from_x(angle: f32) -> Self {
        let (s, c) = (angle * 0.5).sin_cos();
        Self { x: s, y: 0.0, z: 0.0, w: c }
    }

    #[inline]
    fn from_y(angle: f32) -> Self {
        let (s, c) = (angle * 0.5).sin_cos();
        Self { x: 0.0, y: s, z: 0.0, w: c }
    }

    #[inline]
    fn from_z(angle: f32) -> Self {
        let (s, c) = (angle * 0.5).sin_cos();
        Self { x: 0.0, y: 0.0, z: s, w: c }
    }

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self {
            x: self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            y: self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            z: self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
            w: self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
        }
    }

    /// Convert to a row-major 3x3 crystal-to-world rotation matrix.
    #[inline]
    fn to_mat3(self) -> [[f32; 3]; 3] {
        let (x, y, z, w) = (self.x, self.y, self.z, self.w);
        let xx = x * x;
        let yy = y * y;
        let zz = z * z;
        let xy = x * y;
        let xz = x * z;
        let yz = y * z;
        let wx = w * x;
        let wy = w * y;
        let wz = w * z;
        [
            [1.0 - 2.0 * (yy + zz), 2.0 * (xy - wz), 2.0 * (xz + wy)],
            [2.0 * (xy + wz), 1.0 - 2.0 * (xx + zz), 2.0 * (yz - wx)],
            [2.0 * (xz - wy), 2.0 * (yz + wx), 1.0 - 2.0 * (xx + yy)],
        ]
    }
}

/// Shortest signed angular difference `target - current` wrapped into `[-PI, PI]`.
fn shortest_angle_diff(target: f32, current: f32) -> f32 {
    let mut d = (target - current) % TAU;
    if d > std::f32::consts::PI {
        d -= TAU;
    } else if d < -std::f32::consts::PI {
        d += TAU;
    }
    d
}

fn hash_str(s: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Extract a luminous, cover-harmonized optical crystal tint (sRGB 0..1) from a decoded
/// GPUI `RenderImage` (BGRA8). Samples a coarse 16×16 grid (~5 µs) weighted by chroma² × luminance
/// so the crystal's glass body and rim reflections naturally match the cover's dominant color.
fn extract_cover_crystal_tint(img: &RenderImage) -> [f32; 3] {
    const NEUTRAL: [f32; 3] = [0.88, 0.93, 0.98];
    let Some(bytes) = img.as_bytes(0) else {
        return NEUTRAL;
    };
    let dims = img.size(0);
    let w = dims.width.0.max(0) as usize;
    let h = dims.height.0.max(0) as usize;
    if w == 0 || h == 0 || bytes.len() < w * h * 4 {
        return NEUTRAL;
    }

    let grid = 16usize;
    let mut sum_r = 0.0f32;
    let mut sum_g = 0.0f32;
    let mut sum_b = 0.0f32;
    let mut w_chroma_total = 0.0f32;
    let mut fallback_r = 0.0f32;
    let mut fallback_g = 0.0f32;
    let mut fallback_b = 0.0f32;
    let mut fallback_w = 0.0f32;

    for gy in 0..grid {
        let y = (gy * h + h / 2) / grid;
        let y = y.min(h - 1);
        for gx in 0..grid {
            let x = (gx * w + w / 2) / grid;
            let x = x.min(w - 1);
            let i = (y * w + x) * 4;
            let b = bytes[i] as f32 / 255.0;
            let g = bytes[i + 1] as f32 / 255.0;
            let r = bytes[i + 2] as f32 / 255.0;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let chroma = max_c - min_c;
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;

            // Favor vivid, mid-to-bright accent colors that define the cover's mood.
            let w_col = chroma * chroma * (0.20 + luma * 0.80);
            sum_r += r * w_col;
            sum_g += g * w_col;
            sum_b += b * w_col;
            w_chroma_total += w_col;

            let w_fb = 0.15 + luma;
            fallback_r += r * w_fb;
            fallback_g += g * w_fb;
            fallback_b += b * w_fb;
            fallback_w += w_fb;
        }
    }

    if w_chroma_total < 0.08 {
        // Monochrome / near-achromatic cover: stay clean diamond-clear crystal.
        if fallback_w > 0.0 {
            let r = fallback_r / fallback_w;
            let g = fallback_g / fallback_w;
            let b = fallback_b / fallback_w;
            let max_c = r.max(g).max(b).max(0.01);
            return [
                (0.85 + 0.15 * (r / max_c)).clamp(0.0, 1.0),
                (0.88 + 0.12 * (g / max_c)).clamp(0.0, 1.0),
                (0.92 + 0.08 * (b / max_c)).clamp(0.0, 1.0),
            ];
        }
        return NEUTRAL;
    }

    let r = sum_r / w_chroma_total;
    let g = sum_g / w_chroma_total;
    let b = sum_b / w_chroma_total;
    let max_c = r.max(g).max(b).max(0.01);
    // Normalize to full optical luminance and lift floors slightly so it behaves like
    // translucent tinted crystal glass rather than dark opaque pigment.
    let lift = |c: f32| (0.22 + 0.78 * (c / max_c)).clamp(0.0, 1.0);
    [lift(r), lift(g), lift(b)]
}

pub struct CrystalCoverView {
    spec: CrystalSpec,
    /// Current horizontal rotation angle around the vertical Y-axis (radians).
    yaw: f32,
    /// Angular velocity around Y-axis (rad/s) for inertia & spring bounce.
    vel_yaw: f32,
    /// Active nonlinear underdamped spring target (set on page switch & double-click reset).
    spring_target_yaw: Option<f32>,
    drag_mode: Option<DragMode>,
    last_pointer: Option<Point<Pixels>>,
    last_click_at: Option<Instant>,
    /// Elastic 2D drag offset in view space (`-0.34..0.34`).
    drag_offset: [f32; 2],
    drag_vel: [f32; 2],
    /// Smooth window-wide pointer tracking (`-1..1`) and active gaze blend (`0..1`).
    hovered: bool,
    pointer_seen: bool,
    hover_target: [f32; 2],
    hover_pos: [f32; 2],
    hover_amount: f32,
    /// Smooth focus hierarchy weight (`0.0` = ambient music orbit, `1.0` = direct hover/drag).
    focus_blend: f32,
    /// Real-time music-reactive orbital motion, beat spring bounce, and floor caustic ripple.
    music_blend: f32,
    music_clock: f32,
    audio_bass: f32,
    audio_mid: f32,
    audio_high: f32,
    beat_pulse: f32,
    last_beat_seq: u32,
    bounce_y: f32,
    bounce_vel: f32,
    beat_tilt_x: f32,
    beat_tilt_z: f32,
    ripple_phase: f32,
    ripple_amp: f32,
    /// Last rendered frame & cache signature.
    rendered: Option<Arc<RenderImage>>,
    retired: Vec<Arc<RenderImage>>,
    last_cover_key: u64,
    cached_cover_tint: Option<[f32; 3]>,
    last_render_px: u32,
    last_theme_sig: u64,
    dirty: bool,
    last_tick: Instant,
    last_submit: Option<Instant>,
    last_complete: Option<Instant>,
    pace_wakeup: Option<Task<()>>,
    render_pending: bool,
    last_drag_sample: Instant,
    started_at: Instant,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl CrystalCoverView {
    fn rest_yaw(&self) -> f32 {
        if self.spec.face_front { 0.0 } else { HERO_YAW }
    }

    fn rest_pitch(&self) -> f32 {
        if self.spec.face_front {
            FRONT_PITCH
        } else {
            FIXED_PITCH
        }
    }

    pub fn new(spec: CrystalSpec, cx: &mut Context<Self>) -> Self {
        let now = Instant::now();
        let initial_yaw = if spec.face_front { 0.0 } else { HERO_YAW };
        let mut view = Self {
            spec,
            yaw: initial_yaw,
            vel_yaw: 0.0,
            spring_target_yaw: None,
            drag_mode: None,
            last_pointer: None,
            last_click_at: None,
            drag_offset: [0.0, 0.0],
            drag_vel: [0.0, 0.0],
            hovered: false,
            pointer_seen: false,
            hover_target: [0.0, 0.0],
            hover_pos: [0.0, 0.0],
            hover_amount: 0.0,
            focus_blend: 0.0,
            music_blend: 0.0,
            music_clock: 0.0,
            audio_bass: 0.0,
            audio_mid: 0.0,
            audio_high: 0.0,
            beat_pulse: 0.0,
            last_beat_seq: mono_audio::live_audio_energy().beat_seq,
            bounce_y: 0.0,
            bounce_vel: 0.0,
            beat_tilt_x: 0.0,
            beat_tilt_z: 0.0,
            ripple_phase: 1.0,
            ripple_amp: 0.0,
            rendered: None,
            retired: Vec::new(),
            last_cover_key: 0,
            cached_cover_tint: None,
            last_render_px: 0,
            last_theme_sig: 0,
            dirty: true,
            last_tick: now,
            last_submit: None,
            last_complete: None,
            pace_wakeup: None,
            render_pending: false,
            last_drag_sample: now,
            started_at: now,
            bounds: Rc::new(Cell::new(None)),
        };
        let should_animate = view.spec.animate_on_init;
        if should_animate {
            view.trigger_entrance_spring();
        }
        cx.on_release(|view, cx| {
            let mut to_drop = std::mem::take(&mut view.retired);
            if let Some(img) = view.rendered.take() {
                to_drop.push(img);
            }
            if !to_drop.is_empty() {
                cx.defer(move |cx| {
                    for img in to_drop {
                        cx.drop_image(img, None);
                    }
                });
            }
        })
        .detach();
        view
    }

    /// Return the latest GPU-rendered 3D crystal frame (used for seamless shared-element flight).
    pub fn rendered_frame(
        &self,
        route_key: u64,
        cover_url: Option<&str>,
    ) -> Option<Arc<RenderImage>> {
        if self.spec.route_key != route_key || self.spec.cover_url.as_deref() != cover_url {
            return None;
        }
        self.rendered.clone()
    }

    /// Trigger the nonlinear twist-and-bounce entrance animation when entering or switching pages.
    fn trigger_entrance_spring(&mut self) {
        let target = self.rest_yaw();
        self.drag_mode = None;
        self.last_pointer = None;
        // Start slightly twisted away with an impulse so it swings past rest_yaw and springs back.
        self.yaw = target - 0.54;
        self.vel_yaw = 4.6;
        self.spring_target_yaw = Some(target);
        self.drag_offset = [-0.055, 0.015];
        self.drag_vel = [0.22, -0.06];
        self.last_tick = Instant::now();
        self.dirty = true;
    }

    /// Update displayed cover/shape/content when the route or page changes.
    pub fn sync_spec(&mut self, spec: CrystalSpec, cx: &mut Context<Self>) {
        if self.spec == spec {
            return;
        }
        let route_changed = self.spec.route_key != spec.route_key;
        // Keep the last frame until the replacement glass is ready.
        if route_changed || self.spec.cover_url != spec.cover_url {
            self.last_cover_key = 0;
            self.dirty = true;
        }
        self.spec = spec;
        if route_changed && self.spec.interactive {
            self.trigger_entrance_spring();
        } else {
            self.dirty = true;
        }
        cx.notify();
    }

    fn drain_retired(&mut self, window: &mut Window, cx: &mut App) {
        for img in self.retired.drain(..) {
            cx.drop_image(img, Some(window));
        }
    }

    fn start_drag(&mut self, mode: DragMode, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let now = Instant::now();
        if mode == DragMode::Rotate
            && self
                .last_click_at
                .is_some_and(|prev| now.duration_since(prev) < Duration::from_millis(320))
        {
            // Double-click: nonlinear spring bounce back to the resting angle.
            self.last_click_at = None;
            self.drag_mode = None;
            self.last_pointer = None;
            self.vel_yaw = 0.0;
            self.spring_target_yaw = Some(self.rest_yaw());
            self.dirty = true;
            self.last_tick = now;
            cx.notify();
            return;
        }
        if mode == DragMode::Rotate {
            self.last_click_at = Some(now);
        }
        self.drag_mode = Some(mode);
        self.last_drag_sample = now;
        self.last_pointer = Some(pos);
        self.vel_yaw = 0.0;
        self.spring_target_yaw = None;
        self.dirty = true;
        self.last_tick = now;
        cx.notify();
    }

    fn handle_drag_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(mode) = self.drag_mode else {
            return;
        };
        let prev = self.last_pointer.replace(pos).unwrap_or(pos);
        let dx: f32 = (pos.x - prev.x).into();
        let dy: f32 = (pos.y - prev.y).into();
        if dx.abs() < 0.01 && dy.abs() < 0.01 {
            return;
        }
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_drag_sample)
            .as_secs_f32()
            .clamp(0.004, 0.05);
        self.last_drag_sample = now;
        self.last_click_at = None;

        let old_yaw = self.yaw;
        let old_offset = self.drag_offset;
        match mode {
            DragMode::Rotate => {
                // Horizontal-only Y-axis rotation (no vertical pitch tumbling).
                let d_yaw = dx * 0.013;
                self.yaw += d_yaw;

                let inst_yaw = (d_yaw / dt).clamp(-15.0, 15.0);
                self.vel_yaw = self.vel_yaw * 0.55 + inst_yaw * 0.45;

                // Subtle tactile elastic drag pull while spinning.
                self.drag_offset[0] = (self.drag_offset[0] + dx * 0.0014).clamp(-0.14, 0.14);
                self.drag_offset[1] = (self.drag_offset[1] - dy * 0.0010).clamp(-0.10, 0.10);
            }
            DragMode::Translate => {
                // Elastic 2D drag displacement + gentle horizontal banking turn.
                self.drag_offset[0] = (self.drag_offset[0] + dx * 0.0038).clamp(-0.34, 0.34);
                self.drag_offset[1] = (self.drag_offset[1] - dy * 0.0038).clamp(-0.34, 0.34);
                self.yaw += dx * 0.0035;
            }
        }
        if (self.yaw - old_yaw).abs() < 1e-6
            && (self.drag_offset[0] - old_offset[0]).abs() < 1e-6
            && (self.drag_offset[1] - old_offset[1]).abs() < 1e-6
        {
            return;
        }
        self.dirty = true;
        // If a GPU frame is already in flight, `cx.spawn_in` notifies immediately
        // upon completion when `self.dirty` is true — avoiding redundant UI tree
        // rebuilds when high-Hz mouse polling outpaces display refresh.
        if !self.render_pending {
            cx.notify();
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag_mode.take().is_some() {
            self.last_pointer = None;
            self.last_tick = Instant::now();
            if !self.hovered {
                // Pointer already left the crystal while dragging: stop spin and spring back to rest.
                self.vel_yaw = 0.0;
                self.spring_target_yaw = Some(self.rest_yaw());
            }
            self.dirty = true;
            cx.notify();
        }
    }

    fn update_window_pointer(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(b) = self.bounds.get() else {
            return;
        };
        let w: f32 = b.size.width.into();
        let h: f32 = b.size.height.into();
        if w <= 1.0 || h <= 1.0 {
            return;
        }
        let cx_pos: f32 = f32::from(b.origin.x) + w * 0.5;
        let cy_pos: f32 = f32::from(b.origin.y) + h * 0.5;
        let px: f32 = pos.x.into();
        let py: f32 = pos.y.into();
        // Smooth hyperbolic saturation across the whole window for subtle, gentle tracking.
        let nx = ((px - cx_pos) / (w * 1.8)).tanh();
        let ny = ((py - cy_pos) / (h * 1.8)).tanh();
        let newly_seen = !self.pointer_seen;
        self.pointer_seen = true;
        // Keep tight response when directly hovered; use a slightly wider deadzone for
        // subtle ambient window-wide gaze so moving across track rows avoids GPU churn.
        let threshold = if self.hovered { 0.004 } else { 0.018 };
        if newly_seen
            || (nx - self.hover_target[0]).abs() > threshold
            || (ny - self.hover_target[1]).abs() > threshold
        {
            self.hover_target = [nx, ny];
            self.dirty = true;
            // While music-reactive orbit is already ticking every frame, let the next
            // animation frame pick up ambient gaze instead of forcing an extra redraw.
            if self.hovered || newly_seen || self.music_blend == 0.0 {
                cx.notify();
            }
        }
    }

    /// Advance nonlinear spring & inertia physics; returns `true` if another frame is needed.
    fn step_physics(&mut self) -> bool {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.0, 0.033);
        self.last_tick = now;

        let mut animating = false;

        // 1. Nonlinear underdamped spring (page-switch entrance & double-click reset).
        if let Some(target) = self.spring_target_yaw {
            // Sub-step integration (2 substeps) for rock-solid spring accuracy at any refresh rate.
            let sub_dt = dt * 0.5;
            for _ in 0..2 {
                let err = shortest_angle_diff(target, self.yaw);
                let acc = SPRING_STIFFNESS * err - SPRING_DAMPING * self.vel_yaw;
                self.vel_yaw += acc * sub_dt;
                self.yaw += self.vel_yaw * sub_dt;
            }
            let remaining = shortest_angle_diff(target, self.yaw).abs();
            if remaining < 0.0015 && self.vel_yaw.abs() < 0.008 {
                self.yaw = target;
                self.vel_yaw = 0.0;
                self.spring_target_yaw = None;
            } else {
                animating = true;
            }
            self.dirty = true;
        } else if self.drag_mode.is_none() && self.vel_yaw.abs() > 0.015 {
            // 2. Smooth horizontal spin inertia after flick-dragging.
            self.yaw += self.vel_yaw * dt;
            self.vel_yaw *= (-dt * 4.0).exp();
            if self.vel_yaw.abs() <= 0.015 {
                self.vel_yaw = 0.0;
            } else {
                animating = true;
            }
            self.dirty = true;
        }

        // 3. Elastic spring return for `drag_offset` when not actively dragging.
        if self.drag_mode.is_none()
            && (self.drag_offset[0].abs() > 0.001
                || self.drag_offset[1].abs() > 0.001
                || self.drag_vel[0].abs() > 0.001
                || self.drag_vel[1].abs() > 0.001)
        {
            let stiffness = 155.0;
            let damping = 16.5;
            for i in 0..2 {
                let acc = -stiffness * self.drag_offset[i] - damping * self.drag_vel[i];
                self.drag_vel[i] += acc * dt;
                self.drag_offset[i] += self.drag_vel[i] * dt;
            }
            if self.drag_offset[0].hypot(self.drag_offset[1]) < 0.001
                && self.drag_vel[0].hypot(self.drag_vel[1]) < 0.005
            {
                self.drag_offset = [0.0, 0.0];
                self.drag_vel = [0.0, 0.0];
            } else {
                animating = true;
            }
            self.dirty = true;
        }

        // 4. Smooth window-wide pointer-following gaze & direct-hover focus hierarchy.
        let target_amt = if self.pointer_seen || self.hovered || self.drag_mode.is_some() {
            1.0
        } else {
            0.0
        };
        let target_focus = if self.hovered || self.drag_mode.is_some() {
            1.0
        } else {
            0.0
        };
        let target_pos = if self.pointer_seen || self.hovered {
            self.hover_target
        } else {
            [0.0, 0.0]
        };
        let h_t = 1.0 - (-dt * 11.0).exp();
        let f_t = 1.0 - (-dt * 8.0).exp();
        if (self.hover_amount - target_amt).abs() > 0.004
            || (self.focus_blend - target_focus).abs() > 0.004
            || (self.hover_pos[0] - target_pos[0]).abs() > 0.004
            || (self.hover_pos[1] - target_pos[1]).abs() > 0.004
        {
            self.hover_amount += (target_amt - self.hover_amount) * h_t;
            self.focus_blend += (target_focus - self.focus_blend) * f_t;
            self.hover_pos[0] += (target_pos[0] - self.hover_pos[0]) * h_t;
            self.hover_pos[1] += (target_pos[1] - self.hover_pos[1]) * h_t;
            self.dirty = true;
            animating = true;
        } else {
            self.hover_amount = target_amt;
            self.focus_blend = target_focus;
            self.hover_pos = target_pos;
        }

        // 5. Music-reactive orbital spin, harmonic breathing, beat spring bounce & floor caustic ripple.
        let target_music = if self.spec.music_reactive && !super::motion::reduced_motion() {
            1.0
        } else {
            0.0
        };
        let blend_rate = if target_music > self.music_blend {
            3.2
        } else {
            2.4
        };
        let blend_t = 1.0 - (-dt * blend_rate).exp();
        self.music_blend += (target_music - self.music_blend) * blend_t;
        if self.music_blend < 0.003 && target_music == 0.0 {
            self.music_blend = 0.0;
        }

        if self.music_blend > 0.0 || self.bounce_y.abs() > 0.0008 || self.ripple_amp > 0.004 {
            let energy = if target_music > 0.5 {
                mono_audio::live_audio_energy()
            } else {
                mono_audio::AudioEnergy {
                    beat_seq: self.last_beat_seq,
                    ..Default::default()
                }
            };

            let e_smooth = 1.0 - (-dt * 8.0).exp();
            self.audio_bass += (energy.bass * self.music_blend - self.audio_bass) * e_smooth;
            self.audio_mid += (energy.mid * self.music_blend - self.audio_mid) * e_smooth;
            self.audio_high += (energy.high * self.music_blend - self.audio_high) * e_smooth;

            // Softly absorb beat transients into a viscous optical pulse (never a jarring hop).
            if energy.beat_seq != self.last_beat_seq {
                self.last_beat_seq = energy.beat_seq;
                let strength = energy.beat.clamp(0.20, 1.0) * self.music_blend;
                if strength > 0.08 {
                    self.beat_pulse = (self.beat_pulse + strength * 0.45).min(0.85);
                }
            }

            // Silky exponential decay for optical beat pulse.
            self.beat_pulse *= (-dt * 3.6).exp();
            if self.beat_pulse < 0.004 {
                self.beat_pulse = 0.0;
            }
            self.beat_tilt_x = 0.0;
            self.beat_tilt_z = 0.0;
            self.ripple_amp = 0.0;
            self.ripple_phase = 1.0;

            // Critically-damped viscous buoyancy: smooth, clearly legible zero-gravity float
            // that swells organically with bass without any cartoonish hop.
            let target_buoyancy =
                (self.audio_bass * 0.032 + self.beat_pulse * 0.018) * self.music_blend;
            let sub_dt = dt * 0.5;
            for _ in 0..2 {
                let err = target_buoyancy - self.bounce_y;
                let acc = 34.0 * err - 11.8 * self.bounce_vel;
                self.bounce_vel += acc * sub_dt;
                self.bounce_y += self.bounce_vel * sub_dt;
            }
            if self.bounce_y.abs() < 0.0003 && self.bounce_vel.abs() < 0.001 && target_buoyancy == 0.0
            {
                self.bounce_y = 0.0;
                self.bounce_vel = 0.0;
            }

            // Calm gallery-turntable orbital spin (~32-40s per full revolution) that
            // smoothly yields when the user hovers directly over the crystal.
            let orbit_yield = 1.0 - self.focus_blend * 0.85;
            self.music_clock += dt * self.music_blend * orbit_yield;
            if self.drag_mode.is_none() && self.spring_target_yaw.is_none() {
                let spin_rate = (0.14 + self.audio_bass * 0.090 + self.audio_mid * 0.045)
                    * self.music_blend
                    * orbit_yield;
                self.yaw = (self.yaw + spin_rate * dt).rem_euclid(TAU);
            }

            self.dirty = true;
            animating = true;
        }

        animating
    }
}

impl Drop for CrystalCoverView {
    fn drop(&mut self) {
        self.rendered = None;
        self.retired.clear();
    }
}

impl Render for CrystalCoverView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_retired(window, cx);
        if !window.is_window_active() && self.pointer_seen && self.drag_mode.is_none() {
            self.pointer_seen = false;
            self.hover_target = [0.0, 0.0];
        }
        let mut needs_frame = self.step_physics();

        let theme = cx.theme();
        let primary_rgba = theme.primary.to_rgb();
        let is_dark = self.spec.force_dark || theme.is_dark();
        let accent_rgb = [primary_rgba.r, primary_rgba.g, primary_rgba.b];
        let theme_sig = ((accent_rgb[0] * 255.0) as u64)
            | (((accent_rgb[1] * 255.0) as u64) << 8)
            | (((accent_rgb[2] * 255.0) as u64) << 16)
            | ((is_dark as u64) << 24);
        let mut urgent_submit = false;
        if theme_sig != self.last_theme_sig {
            self.last_theme_sig = theme_sig;
            self.dirty = true;
            urgent_submit = true;
        }

        // Read the window's live DPI directly (never a stale cross-monitor global atomic)
        // and snap stage size onto the physical pixel grid for exact 1:1 texel mapping.
        let dpi = window.scale_factor().clamp(1.0, 4.0);
        let stage_px = (self.spec.stage_px as f32).max(48.0);
        let (snapped_stage_logical, render_px) = crystal_render_size(stage_px, scale(), dpi);
        if render_px != self.last_render_px {
            self.last_render_px = render_px;
            self.dirty = true;
            urgent_submit = true;
        }

        // Resolve cover pixels from LruImageCache (zero extra network requests).
        let mut cover_img: Option<Arc<RenderImage>> = None;
        let mut cover_key: u64 = 0;
        let mut cover_fade: f32 = 1.0;

        if self.spec.content == CrystalContent::Cover
            && let Some(url) = self.spec.cover_url.as_deref()
        {
            let fetch_px = (self.spec.cover_fetch_px as f32).max(48.0);
            let resource = img_resource(url, fetch_px * scale());
            let canonical = hash_str(url);
            if let Some(Ok((img, opacity))) =
                LruImageCache::artwork(&resource, Some(canonical), window, cx)
            {
                let sz_img = img.size(0);
                cover_key =
                    canonical ^ ((sz_img.width.0 as u64) << 32) ^ ((sz_img.height.0 as u64) << 16);
                cover_fade = opacity;
                if opacity < 1.0 {
                    self.dirty = true;
                    needs_frame = true;
                }
                cover_img = Some(img);
            }
        }

        if cover_key != self.last_cover_key {
            self.last_cover_key = cover_key;
            self.cached_cover_tint = cover_img.as_deref().map(extract_cover_crystal_tint);
            self.dirty = true;
            urgent_submit = true;
        }

        // Keep one readback in flight. Input arriving meanwhile updates the next pose.
        // Run at full display refresh rate (80+ FPS via request_animation_frame) whenever
        // the window is focused; only pace ambient renders in unfocused background windows.
        let (min_interval, min_cooldown) = if urgent_submit
            || self.drag_mode.is_some()
            || self.spring_target_yaw.is_some()
            || self.rendered.is_none()
            || window.is_window_active()
        {
            (None, None)
        } else {
            (
                Some(Duration::from_millis(60)),
                Some(Duration::from_millis(30)),
            )
        };
        let throttled = min_interval
            .is_some_and(|interval| self.last_submit.is_some_and(|t| t.elapsed() < interval))
            || min_cooldown.is_some_and(|cooldown| {
                self.last_complete.is_some_and(|t| t.elapsed() < cooldown)
            });
        // Use a single wakeup timer instead of RAF only while pacing an unfocused window.
        let active_motion = window.is_window_active()
            || urgent_submit
            || self.hovered
            || self.drag_mode.is_some()
            || self.spring_target_yaw.is_some()
            || cover_fade < 1.0;
        let mut paced_wait: Option<Duration> = None;
        if self.dirty && throttled && !active_motion {
            let now = Instant::now();
            let wait_interval = min_interval
                .and_then(|iv| {
                    self.last_submit
                        .and_then(|t| (t + iv).checked_duration_since(now))
                })
                .unwrap_or(Duration::ZERO);
            let wait_cooldown = min_cooldown
                .and_then(|cd| {
                    self.last_complete
                        .and_then(|t| (t + cd).checked_duration_since(now))
                })
                .unwrap_or(Duration::ZERO);
            let wait = wait_interval.max(wait_cooldown);
            if !wait.is_zero() {
                paced_wait = Some(wait);
                needs_frame = false;
            }
        } else if !throttled || active_motion {
            self.pace_wakeup = None;
        }
        if let Some(wait) = paced_wait {
            if self.pace_wakeup.is_none() {
                let timer = cx.background_executor().timer(wait);
                self.pace_wakeup = Some(cx.spawn_in(window, async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |view, cx| {
                        view.pace_wakeup = None;
                        cx.notify();
                    });
                }));
            }
        }
        // When a background GPU readback is already in flight during ambient playback,
        // `cx.spawn_in` notifies immediately upon completion, so avoid spinning RAF meanwhile.
        if self.render_pending && !active_motion {
            needs_frame = false;
        }
        if self.dirty && !self.render_pending && !throttled {
            // Compose rotations in camera/world space via unit quaternions:
            //   Q_final = Q_screen_tilt * Q_nutation * Q_orbit
            // Screen-space mouse tilt is left-multiplied so moving the cursor up/down/left/right
            // ALWAYS tilts the crystal toward the user's eye regardless of 360° orbital yaw.
            let hover_k = if self.drag_mode.is_none() {
                self.hover_amount
            } else {
                0.0
            };
            // Focus hierarchy: when cursor hovers the crystal directly (`focus_blend -> 1`),
            // ambient nutation smoothly yields to interactive camera-space tilt.
            let ambient_yield = 1.0 - self.focus_blend * 0.85;
            let bounce_yield = 1.0 - self.focus_blend * 0.65;

            let nutation_pitch =
                (self.music_clock * 0.52).sin() * 0.024 * self.music_blend * ambient_yield;
            let nutation_roll =
                (self.music_clock * 0.36 + 1.1).sin() * 0.018 * self.music_blend * ambient_yield;

            // Subtle ambient window gaze (0.028 rad) ramps smoothly to full interactive tilt
            // (0.15 / 0.11 rad) when hovering the crystal directly.
            let tilt_yaw_gain = 0.028 + 0.122 * self.focus_blend;
            let tilt_pitch_gain = 0.020 + 0.090 * self.focus_blend;
            let mouse_yaw = self.hover_pos[0] * tilt_yaw_gain * hover_k;
            let mouse_pitch = self.hover_pos[1] * tilt_pitch_gain * hover_k;

            let q_orbit = Quat::from_y(self.yaw);
            let q_nutation =
                Quat::from_x(self.rest_pitch() + nutation_pitch).mul(Quat::from_z(nutation_roll));
            let q_screen_tilt = Quat::from_x(mouse_pitch).mul(Quat::from_y(mouse_yaw));
            let final_rot = q_screen_tilt.mul(q_nutation).mul(q_orbit).to_mat3();

            // Suppress pointer-driven positional shift during music-reactive mode so cursor
            // movement never fights the vertical buoyancy drift.
            let pos_gaze_scale = (1.0 - self.music_blend) * 0.018 * hover_k;
            let effective_offset = [
                self.drag_offset[0] + self.hover_pos[0] * pos_gaze_scale,
                self.drag_offset[1] - self.hover_pos[1] * pos_gaze_scale,
            ];
            let levitate_y = (self.music_clock * 0.95).sin() * 0.015 * self.music_blend;
            let total_bounce_y =
                ((self.bounce_y + levitate_y) * bounce_yield).clamp(-0.024, 0.058);

            let content_mode = match self.spec.content {
                CrystalContent::Cover if cover_img.is_some() => 0,
                CrystalContent::Cover => 2,
                CrystalContent::LikedHeart => 1,
                CrystalContent::Placeholder => 2,
            };

            // Harmonize the crystal's glass tint with the cover's dominant color when displaying cover art.
            let crystal_tint_rgb = if content_mode == 0 {
                self.cached_cover_tint.unwrap_or(accent_rgb)
            } else {
                accent_rgb
            };

            let render_params = CrystalRenderParams {
                overscan: if self.spec.face_front { crate::gpu_fx::CRYSTAL_OVERSCAN } else { 1.0 },
                rot: final_rot,
                round_shape: self.spec.round_shape,
                content_mode,
                time_secs: self.started_at.elapsed().as_secs_f32(),
                drag_offset: effective_offset,
                hover_pos: self.hover_pos,
                hover_amount: self.hover_amount,
                cover_fade,
                accent_rgb: crystal_tint_rgb,
                is_dark,
                audio_fx: [
                    self.audio_bass,
                    self.audio_mid,
                    self.audio_high,
                    self.beat_pulse,
                ],
                audio_motion: [
                    total_bounce_y,
                    self.ripple_phase,
                    self.ripple_amp,
                    self.music_blend,
                ],
            };

            self.dirty = cover_img.is_some() && cover_fade < 1.0;
            self.last_submit = Some(Instant::now());
            self.render_pending = true;
            if !active_motion {
                // `cx.spawn_in` notifies immediately when this ambient readback completes.
                needs_frame = false;
            }
            let spec = self.spec.clone();
            let task = cx.background_executor().spawn(async move {
                let cover_slice = cover_img.as_ref().and_then(|img| {
                    let dims = img.size(0);
                    let w = u32::try_from(dims.width.0).ok()?;
                    let h = u32::try_from(dims.height.0).ok()?;
                    Some((cover_key, w, h, img.as_bytes(0)?))
                });
                let bgra = gpu_fx::render_crystal_cover(
                    render_px, render_px, &render_params, cover_slice,
                )?;
                let image = RgbaImage::from_raw(render_px, render_px, bgra)?;
                Some(Arc::new(RenderImage::new(vec![Frame::new(image)])))
            });
            cx.spawn_in(window, async move |this, cx| {
                let frame = task.await;
                let _ = this.update_in(cx, |view, window, cx| {
                    view.render_pending = false;
                    view.last_complete = Some(Instant::now());
                    let mut should_notify = false;
                    if view.spec != spec
                        || view.last_cover_key != cover_key
                        || view.last_render_px != render_px
                        || view.last_theme_sig != theme_sig
                    {
                        view.dirty = true;
                        should_notify = true;
                    } else if let Some(frame) = frame {
                        if let Some(prev) = view.rendered.replace(frame) {
                            view.retired.push(prev);
                        } else {
                            window.refresh();
                        }
                        should_notify = true;
                    } else if view.dirty {
                        should_notify = true;
                    }
                    if should_notify {
                        cx.notify();
                    }
                });
            }).detach();
        }

        if needs_frame {
            window.request_animation_frame();
        }

        let interactive = self.spec.interactive;
        let bounds_measure = self.bounds.clone();
        let is_dragging = self.drag_mode.is_some();
        let entity_for_global = cx.entity().clone();

        let base = div()
            .id(("crystal-cover-stage", cx.entity_id()))
            .relative()
            .size(px(snapped_stage_logical))
            .flex_none();

        if !interactive {
            return base
                .when_some(self.rendered.clone(), |d, frame| {
                    d.child(img(frame).absolute().inset_0().size_full())
                })
                .into_any_element();
        }

        base.cursor(if is_dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .on_hover(cx.listener(|this, &hovered, _, cx| {
            this.hovered = hovered;
            this.last_tick = Instant::now();
            if !hovered && this.drag_mode.is_none() {
                // Mouse left the crystal: stop any ongoing rotation and spring back to the default angle.
                this.vel_yaw = 0.0;
                this.spring_target_yaw = Some(this.rest_yaw());
            }
            this.dirty = true;
            cx.notify();
        }))
        .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
            if this.drag_mode.is_some() || ev.modifiers.control {
                return;
            }
            let delta = ev.delta.pixel_delta(px(20.));
            let dx = delta.x.as_f32();
            let dy = delta.y.as_f32();
            if dx == 0. && dy == 0. {
                return;
            }
            cx.stop_propagation();
            this.spring_target_yaw = None;
            this.vel_yaw = 0.;
            this.yaw += dx * 0.013;
            this.drag_offset[0] = (this.drag_offset[0] + dx * 0.0014).clamp(-0.14, 0.14);
            this.drag_offset[1] = (this.drag_offset[1] - dy * 0.0038).clamp(-0.34, 0.34);
            this.drag_vel = [0.; 2];
            this.dirty = true;
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let mode = if ev.modifiers.shift {
                    DragMode::Translate
                } else {
                    DragMode::Rotate
                };
                this.start_drag(mode, ev.position, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.start_drag(DragMode::Translate, ev.position, cx);
            }),
        )
        .child(
            canvas(
                move |b, _, _| {
                    bounds_measure.set(Some(b));
                },
                move |_, _, window, _| {
                    // Track pointer movement across the entire window so the crystal
                    // continuously leans toward wherever the mouse moves on screen.
                    let ent_move = entity_for_global.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            ent_move.update(cx, |this, cx| {
                                if this.drag_mode.is_some() {
                                    this.handle_drag_move(ev.position, cx);
                                } else {
                                    this.update_window_pointer(ev.position, cx);
                                }
                            });
                        }
                    });
                    if is_dragging {
                        let ent_up = entity_for_global.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                ent_up.update(cx, |this, cx| {
                                    this.end_drag(cx);
                                });
                            }
                        });
                    }
                },
            )
            .absolute()
            .inset_0()
            .size_full(),
        )
        .when_some(self.rendered.clone(), |d, frame| {
            d.child(img(frame).absolute().inset_0().size_full())
        })
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_RENDER_PX, Quat, crystal_render_size};

    #[test]
    fn camera_space_tilt_does_not_invert_at_half_turn() {
        let pitch = 0.25_f32;
        let q_tilt = Quat::from_x(pitch);

        // Apply camera-space pitch around world X to the crystal's top vector `(0, 1, 0)`
        // at both `yaw = 0` and `yaw = PI`. The world-space Z tilt must have the same sign!
        let m0 = q_tilt.mul(Quat::from_y(0.0)).to_mat3();
        let m180 = q_tilt.mul(Quat::from_y(std::f32::consts::PI)).to_mat3();

        // Column 1 is the transformed local +Y axis in world space.
        let top_z_0 = m0[2][1];
        let top_z_180 = m180[2][1];
        assert!((top_z_0 - top_z_180).abs() < 1e-5);
        assert!(top_z_0 > 0.2);
    }

    #[test]
    fn crystal_render_size_matches_physical_pixels_at_1x_to_1_5x_1080p() {
        // #7 window (1240x820 logical @ 1.5x DPI, scale 0.9): stage_design_px = 880 -> 1188 physical px.
        let (logical, render_px) = crystal_render_size(880.0, 0.9, 1.5);
        assert_eq!(render_px, 1188);
        assert!(((logical * 1.5) - render_px as f32).abs() < 1e-3);

        // 1080p physical @ 1.25x DPI (scale 0.9): stage_design_px = 1109 -> 1248 physical px.
        let (logical, render_px) = crystal_render_size(1109.0, 0.9, 1.25);
        assert_eq!(render_px, 1248);
        assert!(((logical * 1.25) - render_px as f32).abs() < 1e-3);

        // 1080p physical @ 1.0x DPI (scale 0.9): stage_design_px = 1160 -> 1044 physical px.
        let (logical, render_px) = crystal_render_size(1160.0, 0.9, 1.0);
        assert_eq!(render_px, 1044);
        assert!(((logical * 1.0) - render_px as f32).abs() < 1e-3);

        // 1440p @ 1.5x DPI clamps cleanly to MAX_RENDER_PX.
        let (_, render_px) = crystal_render_size(1160.0, 0.9, 1.5);
        assert_eq!(render_px, MAX_RENDER_PX);

        // Tracks header (264 design px, scale 0.9, 1.5x DPI): 356 physical px exact.
        let (logical, render_px) = crystal_render_size(264.0, 0.9, 1.5);
        assert_eq!(render_px, 356);
        assert!(((logical * 1.5) - render_px as f32).abs() < 1e-3);
    }
}
