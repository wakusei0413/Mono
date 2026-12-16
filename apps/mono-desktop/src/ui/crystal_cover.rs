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
use crate::ui::widgets::{device_scale, img_resource, scale, sz};

/// Logical stage size (gives bold ~210px hero crystal presence plus breathing room for reflection & drag).
pub const CRYSTAL_STAGE_PX: f32 = 264.0;
const MIN_RENDER_PX: u32 = 280;
const MAX_RENDER_PX: u32 = 448;

/// Iconic Longhorn / Frutiger Aero resting showcase angle (horizontal yaw + gentle fixed pitch).
const HERO_YAW: f32 = 0.28;
const FIXED_PITCH: f32 = 0.08;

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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragMode {
    Rotate,
    Translate,
}

/// Build crystal-to-world 3x3 rotation matrix from horizontal `yaw` and fixed `pitch`.
fn rot_yaw_pitch(yaw: f32, pitch: f32) -> [[f32; 3]; 3] {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    [
        [cy, sy * sp, sy * cp],
        [0.0, cp, -sp],
        [-sy, cy * sp, cy * cp],
    ]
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
    /// Smooth hover cursor (`-1..1`) and hover blend (`0..1`).
    hovered: bool,
    hover_target: [f32; 2],
    hover_pos: [f32; 2],
    hover_amount: f32,
    /// Last rendered frame & cache signature.
    rendered: Option<Arc<RenderImage>>,
    retired: Vec<Arc<RenderImage>>,
    last_cover_key: u64,
    cached_cover_tint: Option<[f32; 3]>,
    last_render_px: u32,
    last_theme_sig: u64,
    dirty: bool,
    last_tick: Instant,
    started_at: Instant,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl CrystalCoverView {
    pub fn new(spec: CrystalSpec) -> Self {
        let now = Instant::now();
        let mut view = Self {
            spec,
            yaw: HERO_YAW,
            vel_yaw: 0.0,
            spring_target_yaw: None,
            drag_mode: None,
            last_pointer: None,
            last_click_at: None,
            drag_offset: [0.0, 0.0],
            drag_vel: [0.0, 0.0],
            hovered: false,
            hover_target: [0.0, 0.0],
            hover_pos: [0.0, 0.0],
            hover_amount: 0.0,
            rendered: None,
            retired: Vec::new(),
            last_cover_key: 0,
            cached_cover_tint: None,
            last_render_px: 0,
            last_theme_sig: 0,
            dirty: true,
            last_tick: now,
            started_at: now,
            bounds: Rc::new(Cell::new(None)),
        };
        view.trigger_entrance_spring();
        view
    }

    /// Trigger the nonlinear twist-and-bounce entrance animation when entering or switching pages.
    fn trigger_entrance_spring(&mut self) {
        self.drag_mode = None;
        self.last_pointer = None;
        // Start slightly twisted away with an impulse so it swings past HERO_YAW and springs back.
        self.yaw = HERO_YAW - 0.54;
        self.vel_yaw = 4.6;
        self.spring_target_yaw = Some(HERO_YAW);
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
        self.spec = spec;
        if route_changed {
            self.trigger_entrance_spring();
        } else {
            self.dirty = true;
        }
        cx.notify();
    }

    fn drain_retired(&mut self, cx: &mut App) {
        for img in self.retired.drain(..) {
            cx.drop_image(img, None);
        }
    }

    fn start_drag(&mut self, mode: DragMode, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let now = Instant::now();
        if mode == DragMode::Rotate
            && self
                .last_click_at
                .is_some_and(|prev| now.duration_since(prev) < Duration::from_millis(320))
        {
            // Double-click: nonlinear spring bounce back to the iconic hero showcase angle.
            self.last_click_at = None;
            self.drag_mode = None;
            self.last_pointer = None;
            self.vel_yaw = 0.0;
            self.spring_target_yaw = Some(HERO_YAW);
            self.dirty = true;
            self.last_tick = now;
            cx.notify();
            return;
        }
        if mode == DragMode::Rotate {
            self.last_click_at = Some(now);
        }
        self.drag_mode = Some(mode);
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
            .duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.004, 0.05);
        self.last_tick = now;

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
        self.dirty = true;
        cx.notify();
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag_mode.take().is_some() {
            self.last_pointer = None;
            self.last_tick = Instant::now();
            if !self.hovered {
                // Pointer already left the crystal while dragging: stop spin and spring back to rest.
                self.vel_yaw = 0.0;
                self.spring_target_yaw = Some(HERO_YAW);
            }
            self.dirty = true;
            cx.notify();
        }
    }

    fn update_hover_pointer(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(b) = self.bounds.get() else {
            return;
        };
        let w: f32 = b.size.width.into();
        let h: f32 = b.size.height.into();
        if w <= 1.0 || h <= 1.0 {
            return;
        }
        let lx: f32 = (pos.x - b.origin.x).into();
        let ly: f32 = (pos.y - b.origin.y).into();
        let nx = ((lx / w) * 2.0 - 1.0).clamp(-1.0, 1.0);
        let ny = ((ly / h) * 2.0 - 1.0).clamp(-1.0, 1.0);
        if (nx - self.hover_target[0]).abs() > 0.008 || (ny - self.hover_target[1]).abs() > 0.008 {
            self.hover_target = [nx, ny];
            self.dirty = true;
            cx.notify();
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

        // 4. Smooth hover specular & subtle horizontal parallax blend.
        let target_amt = if self.hovered || self.drag_mode.is_some() {
            1.0
        } else {
            0.0
        };
        let target_pos = if self.hovered {
            self.hover_target
        } else {
            [0.0, 0.0]
        };
        let h_t = 1.0 - (-dt * 12.0).exp();
        if (self.hover_amount - target_amt).abs() > 0.004
            || (self.hover_pos[0] - target_pos[0]).abs() > 0.004
            || (self.hover_pos[1] - target_pos[1]).abs() > 0.004
        {
            self.hover_amount += (target_amt - self.hover_amount) * h_t;
            self.hover_pos[0] += (target_pos[0] - self.hover_pos[0]) * h_t;
            self.hover_pos[1] += (target_pos[1] - self.hover_pos[1]) * h_t;
            self.dirty = true;
            animating = true;
        } else {
            self.hover_amount = target_amt;
            self.hover_pos = target_pos;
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
        self.drain_retired(cx);
        let mut needs_frame = self.step_physics();

        let theme = cx.theme();
        let primary_rgba = theme.primary.to_rgb();
        let is_dark = theme.is_dark();
        let accent_rgb = [primary_rgba.r, primary_rgba.g, primary_rgba.b];
        let theme_sig = ((accent_rgb[0] * 255.0) as u64)
            | (((accent_rgb[1] * 255.0) as u64) << 8)
            | (((accent_rgb[2] * 255.0) as u64) << 16)
            | ((is_dark as u64) << 24);
        if theme_sig != self.last_theme_sig {
            self.last_theme_sig = theme_sig;
            self.dirty = true;
        }

        let render_px = ((CRYSTAL_STAGE_PX * scale() * device_scale()).round() as u32)
            .clamp(MIN_RENDER_PX, MAX_RENDER_PX);
        if render_px != self.last_render_px {
            self.last_render_px = render_px;
            self.dirty = true;
        }

        // Resolve cover pixels from LruImageCache (zero extra network requests).
        let mut cover_img: Option<Arc<RenderImage>> = None;
        let mut cover_key: u64 = 0;
        let mut cover_fade: f32 = 1.0;

        if self.spec.content == CrystalContent::Cover
            && let Some(url) = self.spec.cover_url.as_deref()
        {
            let resource = img_resource(url, 240.0 * scale());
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
        }

        if self.dirty || self.rendered.is_none() {
            // Tilt & lean smoothly toward the mouse pointer direction while hovering;
            // dragging remains strictly horizontal Y-axis rotation.
            let hover_k = if self.drag_mode.is_none() {
                self.hover_amount
            } else {
                0.0
            };
            let effective_yaw = self.yaw + self.hover_pos[0] * 0.24 * hover_k;
            let effective_pitch = FIXED_PITCH + self.hover_pos[1] * 0.16 * hover_k;
            let final_rot = rot_yaw_pitch(effective_yaw, effective_pitch);
            let effective_offset = [
                self.drag_offset[0] + self.hover_pos[0] * 0.045 * hover_k,
                self.drag_offset[1] - self.hover_pos[1] * 0.045 * hover_k,
            ];

            let content_mode = match self.spec.content {
                CrystalContent::Cover => {
                    if cover_img.is_some() {
                        0
                    } else {
                        2
                    }
                }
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
            };

            let cover_slice = cover_img.as_ref().and_then(|img| {
                let bytes = img.as_bytes(0)?;
                let dims = img.size(0);
                Some((cover_key, dims.width.0 as u32, dims.height.0 as u32, bytes))
            });

            if let Some(bgra) =
                gpu_fx::render_crystal_cover(render_px, render_px, &render_params, cover_slice)
                && let Some(rgba_buf) = RgbaImage::from_raw(render_px, render_px, bgra)
            {
                let next_frame = Arc::new(RenderImage::new(vec![Frame::new(rgba_buf)]));
                if let Some(prev) = self.rendered.replace(next_frame) {
                    self.retired.push(prev);
                }
            }
            self.dirty = false;
        }

        if needs_frame {
            window.request_animation_frame();
        }

        let bounds_measure = self.bounds.clone();
        let is_dragging = self.drag_mode.is_some();
        let entity_for_global = cx.entity().clone();

        div()
            .id("crystal-cover-stage")
            .relative()
            .size(sz(CRYSTAL_STAGE_PX))
            .flex_none()
            .cursor(if is_dragging {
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
                    this.spring_target_yaw = Some(HERO_YAW);
                }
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
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.drag_mode.is_none() {
                    this.update_hover_pointer(ev.position, cx);
                }
            }))
            .child(
                canvas(
                    move |b, _, _| {
                        bounds_measure.set(Some(b));
                    },
                    move |_, _, window, _| {
                        if !is_dragging {
                            return;
                        }
                        let ent_move = entity_for_global.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                ent_move.update(cx, |this, cx| {
                                    this.handle_drag_move(ev.position, cx);
                                });
                            }
                        });
                        let ent_up = entity_for_global.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                ent_up.update(cx, |this, cx| {
                                    this.end_drag(cx);
                                });
                            }
                        });
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .when_some(self.rendered.clone(), |d, frame| {
                d.child(
                    img(frame)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
            })
    }
}
