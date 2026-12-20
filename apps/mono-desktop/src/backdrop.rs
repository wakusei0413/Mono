//! Cover-derived ambient backdrop for the now-playing page.
//!
//! Instead of stretching a tiny cover thumbnail (which produces boxy bilinear
//! artifacts and pixelated photos on providers without tiny CDN buckets), we
//! extract a perceptual Oklab palette from the already-decoded cover in
//! [`LruImageCache`] and synthesize a smooth, dithered multi-point mesh
//! gradient once per cover on a background thread.
//!
//! At rest the backdrop is a single tiny GPU texture (`192×120`, ~90 KB) with
//! zero per-frame CPU work and zero extra network requests.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use image::{Frame, RgbaImage};

use crate::image_cache::LruImageCache;
use crate::ui::widgets::{img_resource, scale};

/// Synthesized mesh texture size (16:10, ~90 KB BGRA). GPU bilinear filtering
/// scales this cleanly to any window size without visible pixels or banding.
const TEX_W: u32 = 192;
const TEX_H: u32 = 120;
const MAX_CACHED_BACKDROPS: usize = 6;
/// A 24 logical-pixel blur at the standard window size, in mesh texels.
const GLASS_BLUR_SIGMA: f32 = 3.6;
const CROSSFADE_DURATION: Duration = Duration::from_millis(550);
/// Cadence for slow organic GPU shader flow frames while playing (~20 fps).
const FLOW_FRAME_INTERVAL: Duration = Duration::from_millis(50);

/// Perceptual color in Bjorn Ottosson's Oklab space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oklab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
}

impl Oklab {
    pub const fn new(l: f32, a: f32, b: f32) -> Self {
        Self { l, a, b }
    }

    pub fn from_lch(l: f32, c: f32, h: f32) -> Self {
        Self {
            l,
            a: c * h.cos(),
            b: c * h.sin(),
        }
    }

    pub fn chroma(self) -> f32 {
        self.a.hypot(self.b)
    }

    pub fn hue(self) -> f32 {
        self.b.atan2(self.a)
    }

    fn dist_sq(self, other: Self) -> f32 {
        let dl = self.l - other.l;
        let da = self.a - other.a;
        let db = self.b - other.b;
        dl * dl + da * da + db * db
    }

    fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            l: self.l + (other.l - self.l) * t,
            a: self.a + (other.a - self.a) * t,
            b: self.b + (other.b - self.b) * t,
        }
    }
}

/// Curated 4-role dark-surface palette extracted from an album cover.
#[derive(Debug, Clone, Copy)]
pub struct BackdropPalette {
    /// Deep ambient canvas foundation.
    pub base: Oklab,
    /// Hero glow positioned behind the album artwork on the left.
    pub primary: Oklab,
    /// Atmospheric wash sweeping behind the lyrics on the right/bottom-right.
    pub secondary: Oklab,
    /// Subtle luminous accent near the upper-right for depth.
    pub accent: Oklab,
    /// Gentle deterministic layout variation derived from the cover hue.
    pub seed_angle: f32,
}

impl BackdropPalette {
    /// Refined dark twilight slate used when a track has no cover art yet.
    pub fn default_neutral() -> Self {
        Self {
            base: srgb_u8_to_oklab(22, 26, 33),
            primary: srgb_u8_to_oklab(48, 59, 76),
            secondary: srgb_u8_to_oklab(33, 41, 54),
            accent: srgb_u8_to_oklab(58, 66, 84),
            seed_angle: 0.4,
        }
    }
}

#[derive(Clone)]
struct BackdropFrame {
    palette: BackdropPalette,
    mesh: Arc<RenderImage>,
    glass: Option<Arc<RenderImage>>,
}

impl BackdropFrame {
    fn new(palette: &BackdropPalette, frost: bool) -> Self {
        Self::render_at(palette, frost, 0.0, 0.0)
    }

    /// Lightweight CPU-only frame so startup never blocks the UI thread on `wgpu` init.
    fn new_cpu(palette: &BackdropPalette, frost: bool) -> Self {
        let raw = render_mesh_bgra_cpu(palette, TEX_W, TEX_H);
        let image = RgbaImage::from_raw(TEX_W, TEX_H, raw).expect("exact BGRA buffer size");
        let glass = frost.then(|| {
            Arc::new(RenderImage::new(vec![Frame::new(image::imageops::blur(
                &image,
                GLASS_BLUR_SIGMA,
            ))]))
        });
        Self {
            palette: *palette,
            mesh: Arc::new(RenderImage::new(vec![Frame::new(image)])),
            glass,
        }
    }

    fn render_at(
        palette: &BackdropPalette,
        frost: bool,
        time_secs: f32,
        motion_amount: f32,
    ) -> Self {
        if crate::gpu_fx::is_ready()
            && let Some(gpu) = crate::gpu_fx::render_backdrop(
                palette,
                TEX_W,
                TEX_H,
                time_secs,
                motion_amount,
                frost,
                GLASS_BLUR_SIGMA,
            )
        {
            let mesh_img =
                RgbaImage::from_raw(TEX_W, TEX_H, gpu.mesh_bgra).expect("exact BGRA buffer size");
            let glass = gpu.glass_bgra.map(|raw| {
                let g = RgbaImage::from_raw(TEX_W, TEX_H, raw).expect("exact BGRA buffer size");
                Arc::new(RenderImage::new(vec![Frame::new(g)]))
            });
            return Self {
                palette: *palette,
                mesh: Arc::new(RenderImage::new(vec![Frame::new(mesh_img)])),
                glass,
            };
        }

        let raw = render_mesh_bgra_cpu(palette, TEX_W, TEX_H);
        let image = RgbaImage::from_raw(TEX_W, TEX_H, raw).expect("exact BGRA buffer size");
        let glass = frost.then(|| {
            Arc::new(RenderImage::new(vec![Frame::new(image::imageops::blur(
                &image,
                GLASS_BLUR_SIGMA,
            ))]))
        });
        Self {
            palette: *palette,
            mesh: Arc::new(RenderImage::new(vec![Frame::new(image)])),
            glass,
        }
    }

    fn image(&self, glass: bool) -> Arc<RenderImage> {
        if glass && let Some(image) = &self.glass {
            return image.clone();
        }
        self.mesh.clone()
    }

    fn drop_atlas_images(self, mut window: Option<&mut Window>, cx: &mut App) {
        cx.drop_image(self.mesh, window.as_deref_mut());
        if let Some(image) = self.glass {
            cx.drop_image(image, window);
        }
    }
}

/// Manages cover color extraction, texture caching, GPU shader flow, and track-change crossfades.
pub struct BackdropController {
    default_image: BackdropFrame,
    cache: HashMap<String, (BackdropFrame, Instant)>,
    active_key: Option<String>,
    current: BackdropFrame,
    previous: Option<(BackdropFrame, Instant)>,
    frost: bool,
    /// Cover URL currently being processed on the background thread.
    in_flight: Option<String>,
    /// Latest cover URL requested by the UI (guards stale background finishes).
    wanted_key: Option<String>,
    /// Live GPU-shaded flowing frame overriding `current` while playing.
    live_frame: Option<BackdropFrame>,
    /// Ephemeral frames retired during `render_layer` awaiting `App::drop_image`.
    retired_frames: Vec<BackdropFrame>,
    flow_started: Instant,
    last_flow_at: Option<Instant>,
    flow_in_flight: bool,
}

impl BackdropController {
    pub fn new() -> Self {
        Self::with_frost(false)
    }

    pub fn with_frost(frost: bool) -> Self {
        let default_image = BackdropFrame::new_cpu(&BackdropPalette::default_neutral(), frost);
        Self {
            current: default_image.clone(),
            default_image,
            cache: HashMap::new(),
            active_key: None,
            previous: None,
            frost,
            in_flight: None,
            wanted_key: None,
            live_frame: None,
            retired_frames: Vec::new(),
            flow_started: Instant::now(),
            last_flow_at: None,
            flow_in_flight: false,
        }
    }

    /// Keep the synthesized backdrop synchronized with the current track's cover.
    ///
    /// Reads already-decoded pixels from `image_cache` (trying the small player
    /// bar thumbnail first, then the large lyrics-page cover), so no extra
    /// network requests or image decoding ever happen.
    pub fn sync<V: 'static>(
        &mut self,
        cover_url: Option<&str>,
        big_cover_px: f32,
        image_cache: &Entity<LruImageCache>,
        window: &mut Window,
        cx: &mut Context<V>,
        apply: fn(&mut V) -> &mut BackdropController,
    ) {
        self.drain_retired(Some(window), cx);
        self.wanted_key = cover_url.map(str::to_string);

        let Some(url) = cover_url else {
            self.in_flight = None;
            if self.active_key.is_some() {
                let target = self.default_image.clone();
                self.active_key = None;
                self.transition_to(target, Some(window), cx);
            }
            return;
        };

        if self.active_key.as_deref() == Some(url) {
            return;
        }

        if let Some((cached, last_used)) = self.cache.get_mut(url) {
            *last_used = Instant::now();
            let target = cached.clone();
            self.active_key = Some(url.to_string());
            self.in_flight = None;
            self.transition_to(target, Some(window), cx);
            return;
        }

        if self.in_flight.as_deref() == Some(url) {
            return;
        }

        // Reuse the decoded cover already loaded by the player bar or lyrics view.
        let s = scale();
        let cover_img = {
            let cache = image_cache.read(cx);
            cache
                .get(&img_resource(url, 52. * s))
                .or_else(|| cache.get(&img_resource(url, big_cover_px * s)))
        };

        let Some(cover_img) = cover_img else {
            // Still downloading/decoding; GPUI will re-render once ready.
            return;
        };

        let url_owned = url.to_string();
        self.in_flight = Some(url_owned.clone());

        let frost = self.frost;
        let bg_task = cx
            .background_executor()
            .spawn(async move { backdrop_from_render_image(&cover_img, frost) });

        cx.spawn_in(window, async move |this, cx| {
            let rendered = bg_task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                let ctrl = apply(view);
                if ctrl.in_flight.as_deref() == Some(url_owned.as_str()) {
                    ctrl.in_flight = None;
                }
                let Some(image) = rendered else {
                    return;
                };
                ctrl.insert_cached(url_owned.clone(), image.clone(), window, cx);
                if ctrl.wanted_key.as_deref() == Some(url_owned.as_str())
                    && ctrl.active_key.as_deref() != Some(url_owned.as_str())
                {
                    ctrl.active_key = Some(url_owned);
                    ctrl.transition_to(image, Some(window), cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn transition_to(&mut self, next: BackdropFrame, window: Option<&mut Window>, cx: &mut App) {
        if self.current.mesh.id == next.mesh.id {
            return;
        }
        let prev = if let Some(live) = self.live_frame.take() {
            // Preserve smooth visual continuity from the last flowing frame.
            self.current = next;
            live
        } else {
            std::mem::replace(&mut self.current, next)
        };
        if let Some((old_prev, _)) = self.previous.replace((prev, Instant::now()))
            && !self.is_cached_id(old_prev.mesh.id)
        {
            old_prev.drop_atlas_images(window, cx);
        }
        self.last_flow_at = None;
    }

    fn is_cached_id(&self, id: ImageId) -> bool {
        id == self.default_image.mesh.id
            || id == self.current.mesh.id
            || self.cache.values().any(|(img, _)| img.mesh.id == id)
    }

    fn drain_retired(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        let retired = std::mem::take(&mut self.retired_frames);
        for frame in retired {
            if !self.is_cached_id(frame.mesh.id) {
                frame.drop_atlas_images(window.as_deref_mut(), cx);
            }
        }
    }

    /// Advance the GPU WGSL flowing mesh while the now-playing page is visible and playing.
    ///
    /// Renders at a gentle ~20 fps cadence on a background thread using the offscreen
    /// `wgpu` shader pipeline and immediately drops superseded atlas textures so memory stays flat.
    pub fn tick_flow<V: 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<V>,
        apply: fn(&mut V) -> &mut BackdropController,
    ) {
        self.drain_retired(Some(window), cx);
        if !crate::gpu_fx::is_ready() {
            return;
        }
        window.request_animation_frame();
        if self.flow_in_flight {
            return;
        }
        let now = Instant::now();
        if self
            .last_flow_at
            .is_some_and(|last| now.duration_since(last) < FLOW_FRAME_INTERVAL)
        {
            return;
        }
        self.last_flow_at = Some(now);
        self.flow_in_flight = true;

        let palette = self.current.palette;
        let frost = self.frost;
        let expected_id = self.current.mesh.id;
        let time_secs = self.flow_started.elapsed().as_secs_f32();

        let bg_task = cx
            .background_executor()
            .spawn(async move { BackdropFrame::render_at(&palette, frost, time_secs, 1.0) });

        cx.spawn_in(window, async move |this, cx| {
            let next_live = bg_task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                let ctrl = apply(view);
                ctrl.flow_in_flight = false;
                if ctrl.current.mesh.id != expected_id {
                    next_live.drop_atlas_images(Some(window), cx);
                    return;
                }
                if let Some(old_live) = ctrl.live_frame.replace(next_live) {
                    old_live.drop_atlas_images(Some(window), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Stop flowing frames and release any ephemeral animated GPU texture.
    pub fn pause_flow(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        self.drain_retired(window.as_deref_mut(), cx);
        self.last_flow_at = None;
        if let Some(live) = self.live_frame.take() {
            live.drop_atlas_images(window, cx);
        }
    }

    fn insert_cached(
        &mut self,
        key: String,
        image: BackdropFrame,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.cache.insert(key, (image, Instant::now()));
        while self.cache.len() > MAX_CACHED_BACKDROPS {
            let current_id = self.current.mesh.id;
            let prev_id = self.previous.as_ref().map(|(img, _)| img.mesh.id);
            let oldest = self
                .cache
                .iter()
                .filter(|(_, (img, _))| img.mesh.id != current_id && Some(img.mesh.id) != prev_id)
                .min_by_key(|(_, (_, t))| *t)
                .map(|(k, _)| k.clone());
            let Some(evict_key) = oldest else {
                break;
            };
            if let Some((evicted, _)) = self.cache.remove(&evict_key) {
                evicted.drop_atlas_images(Some(window), cx);
            }
        }
    }

    /// Drop cached backdrop textures other than the active one when hidden.
    pub fn trim_background(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        self.pause_flow(window.as_deref_mut(), cx);
        let current_id = self.current.mesh.id;
        let prev_id = self.previous.as_ref().map(|(img, _)| img.mesh.id);
        let drop_keys: Vec<String> = self
            .cache
            .iter()
            .filter(|(_, (img, _))| img.mesh.id != current_id && Some(img.mesh.id) != prev_id)
            .map(|(k, _)| k.clone())
            .collect();
        for key in drop_keys {
            if let Some((evicted, _)) = self.cache.remove(&key) {
                evicted.drop_atlas_images(window.as_deref_mut(), cx);
            }
        }
        self.cache.shrink_to_fit();
    }

    /// Render the ambient backdrop layer (with smooth crossfade on track change).
    pub fn render(&mut self, window: &mut Window) -> AnyElement {
        self.render_layer(window, px(0.), false, true)
    }

    /// [`Self::render`] for a rounded card: content masks are rectangular, so
    /// the images carry the corner radius themselves.
    pub fn render_rounded(&mut self, window: &mut Window, radius: Pixels) -> AnyElement {
        self.render_layer(window, radius, false, false)
    }

    /// The player bar sits over the same mesh as the lyrics. Paint its blurred
    /// copy at the same scale and clip it to the bar's strip in the page.
    pub fn render_glass(&mut self, window: &mut Window) -> AnyElement {
        self.render_layer(window, px(0.), true, true)
    }

    fn render_layer(
        &mut self,
        window: &mut Window,
        radius: Pixels,
        glass: bool,
        full_bleed: bool,
    ) -> AnyElement {
        let mut fade_alpha = 1.0_f32;
        let mut prev_img = None;

        if let Some((prev, started)) = &self.previous {
            let raw_t = (started.elapsed().as_secs_f32() / CROSSFADE_DURATION.as_secs_f32())
                .clamp(0.0, 1.0);
            if raw_t >= 1.0 {
                if let Some((old_prev, _)) = self.previous.take()
                    && !self.is_cached_id(old_prev.mesh.id)
                {
                    self.retired_frames.push(old_prev);
                }
            } else {
                // Smooth ease-out cubic crossfade; stops requesting frames once settled.
                fade_alpha = 1.0 - (1.0 - raw_t).powi(3);
                prev_img = Some(prev.image(glass));
                window.request_animation_frame();
            }
        }

        let active_frame = self.live_frame.as_ref().unwrap_or(&self.current);
        let current = active_frame.image(glass);
        // Keep the filtered edge of the low-resolution texture outside the
        // viewport. Both layers use the same overscan so the glass stays aligned.
        let fit = |image: Img| {
            if full_bleed {
                image
                    .left(relative(-1. / TEX_W as f32))
                    .w(relative(1. + 2. / TEX_W as f32))
            } else {
                image.left_0().w_full()
            }
        };
        div()
            .absolute()
            .inset_0()
            .size_full()
            .overflow_hidden()
            .when_some(prev_img, |d, prev| {
                d.child(
                    fit(img(prev).absolute().top_0().h_full())
                        .rounded(radius)
                        .object_fit(ObjectFit::Fill),
                )
            })
            .child(
                fit(img(current).absolute().top_0().h_full())
                    .rounded(radius)
                    .object_fit(ObjectFit::Fill)
                    .opacity(fade_alpha),
            )
            .into_any_element()
    }
}

/// Extract palette from a GPUI `RenderImage` (BGRA) and synthesize its backdrop.
fn backdrop_from_render_image(source: &RenderImage, frost: bool) -> Option<BackdropFrame> {
    let bytes = source.as_bytes(0)?;
    let sz = source.size(0);
    let w = sz.width.0.max(0) as u32;
    let h = sz.height.0.max(0) as u32;
    if w == 0 || h == 0 || bytes.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    let palette = extract_palette_from_bgra(bytes, w, h);
    Some(BackdropFrame::new(&palette, frost))
}

/// Extract a harmonized 4-color dark-surface palette from BGRA pixels.
pub fn extract_palette_from_bgra(bgra: &[u8], width: u32, height: u32) -> BackdropPalette {
    if width == 0 || height == 0 || bgra.len() < (width as usize) * (height as usize) * 4 {
        return BackdropPalette::default_neutral();
    }

    // Sample up to a 36×36 grid, inset slightly on larger covers to ignore
    // thin decorative white/black outer borders.
    let margin_x = if width >= 32 { width / 25 } else { 0 };
    let margin_y = if height >= 32 { height / 25 } else { 0 };
    let x0 = margin_x;
    let y0 = margin_y;
    let span_w = (width - margin_x * 2).max(1);
    let span_h = (height - margin_y * 2).max(1);
    let cols = span_w.min(36);
    let rows = span_h.min(36);

    let mut samples = Vec::with_capacity((cols * rows) as usize);
    let mut avg_l = 0.0_f32;
    let mut avg_a = 0.0_f32;
    let mut avg_b = 0.0_f32;

    for ry in 0..rows {
        let y = y0 + (ry * span_h + span_h / 2) / rows;
        let y = y.min(height - 1);
        for rx in 0..cols {
            let x = x0 + (rx * span_w + span_w / 2) / cols;
            let x = x.min(width - 1);
            let idx = ((y * width + x) as usize) * 4;
            let b = bgra[idx];
            let g = bgra[idx + 1];
            let r = bgra[idx + 2];
            let a = bgra[idx + 3];
            if a < 128 {
                continue;
            }
            let lab = srgb_u8_to_oklab(r, g, b);
            avg_l += lab.l;
            avg_a += lab.a;
            avg_b += lab.b;
            samples.push(lab);
        }
    }

    if samples.is_empty() {
        return BackdropPalette::default_neutral();
    }

    let inv_n = 1.0 / samples.len() as f32;
    let mean = Oklab::new(avg_l * inv_n, avg_a * inv_n, avg_b * inv_n);

    let clusters = kmeans_oklab(&samples, 6, 8);
    if clusters.is_empty() {
        return BackdropPalette::default_neutral();
    }

    // Detect monochrome / near-grayscale covers so we keep an editorial tonal
    // look instead of inventing artificial hues.
    let has_color = |c: &Cluster| {
        let chroma = c.color.chroma();
        c.weight >= 0.02
            && (chroma >= 0.032 || chroma >= 0.014 && chroma >= 0.13 * c.color.l.max(0.10))
    };

    if !clusters.iter().any(has_color) {
        let tint_c = mean.chroma().min(0.014);
        let tint_h = mean.hue();
        return BackdropPalette {
            base: Oklab::from_lch(0.165, tint_c * 0.7, tint_h),
            primary: Oklab::from_lch(0.355, tint_c, tint_h),
            secondary: Oklab::from_lch(0.245, tint_c * 0.85, tint_h + 0.12),
            accent: Oklab::from_lch(0.310, tint_c * 0.9, tint_h - 0.14),
            seed_angle: (mean.l * std::f32::consts::TAU) % std::f32::consts::TAU,
        };
    }

    // Score clusters for the hero `primary` role: prioritize the cover's true
    // dominant visual mood (strong weight preference) while still favoring
    // chromatic regions over neutral shadows/highlights.
    let mut primary_ranked: Vec<(usize, f32)> = clusters
        .iter()
        .enumerate()
        .filter(|(_, c)| has_color(c))
        .map(|(i, c)| {
            let chroma = c.color.chroma();
            let midtone = 1.0 - ((c.color.l - 0.52).abs() / 0.56).clamp(0.0, 0.72);
            let score = c.weight.powf(0.80) * (0.24 + chroma * 2.2) * midtone;
            (i, score)
        })
        .collect();
    primary_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    // Score clusters for vibrant `secondary` / `accent` roles: let smaller
    // vivid highlights (like a neon stripe or warm sunset flare) shine as
    // atmospheric accent washes without hijacking the whole canvas.
    let mut accent_ranked: Vec<(usize, f32)> = clusters
        .iter()
        .enumerate()
        .filter(|(_, c)| has_color(c))
        .map(|(i, c)| {
            let chroma = c.color.chroma();
            let midtone = 1.0 - ((c.color.l - 0.55).abs() / 0.55).clamp(0.0, 0.78);
            let score = c.weight.powf(0.38) * (0.10 + chroma * 4.8) * midtone;
            (i, score)
        })
        .collect();
    accent_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let primary_idx = primary_ranked[0].0;
    let primary_raw = clusters[primary_idx].color;

    // Pick a perceptually distinct secondary color with substantial area.
    let secondary_raw = primary_ranked
        .iter()
        .skip(1)
        .map(|&(idx, _)| clusters[idx])
        .find(|c| {
            c.weight >= 0.04
                && (c.color.dist_sq(primary_raw) > 0.015
                    || hue_diff(c.color.hue(), primary_raw.hue()) > 0.50)
        })
        .or_else(|| {
            accent_ranked
                .iter()
                .filter(|&&(idx, _)| idx != primary_idx)
                .map(|&(idx, _)| clusters[idx])
                .find(|c| {
                    c.weight >= 0.025
                        && (c.color.dist_sq(primary_raw) > 0.015
                            || hue_diff(c.color.hue(), primary_raw.hue()) > 0.50)
                })
        })
        .map(|c| c.color)
        .unwrap_or_else(|| {
            // Single-hue cover: derive a harmonious deeper analogous companion.
            Oklab::from_lch(
                (primary_raw.l * 0.80).clamp(0.24, 0.46),
                (primary_raw.chroma() * 0.90).clamp(0.045, 0.125),
                primary_raw.hue() - 0.52,
            )
        });

    // Pick a third vibrant accent distinct from primary (and ideally secondary),
    // or synthesize a warm/cool analogous highlight.
    let accent_raw = accent_ranked
        .iter()
        .filter(|&&(idx, _)| idx != primary_idx)
        .map(|&(idx, _)| clusters[idx])
        .find(|c| {
            c.weight >= 0.02
                && c.color.dist_sq(primary_raw) > 0.014
                && c.color.dist_sq(secondary_raw) > 0.012
        })
        .or_else(|| {
            accent_ranked
                .iter()
                .filter(|&&(idx, _)| idx != primary_idx)
                .map(|&(idx, _)| clusters[idx])
                .find(|c| c.weight >= 0.02 && c.color.dist_sq(primary_raw) > 0.014)
        })
        .map(|c| c.color)
        .unwrap_or_else(|| {
            Oklab::from_lch(
                (primary_raw.l * 1.08).clamp(0.36, 0.58),
                (primary_raw.chroma() * 0.95).clamp(0.055, 0.14),
                primary_raw.hue() + 0.48,
            )
        });

    // Grounding base follows the cover's overall temperature (blend of heaviest
    // cluster and overall mean).
    let heaviest = clusters
        .iter()
        .max_by(|a, b| a.weight.total_cmp(&b.weight))
        .map(|c| c.color)
        .unwrap_or(mean);
    let base_raw = heaviest.lerp(mean, 0.45);

    // Sculpt each role into the dark-luxury tonal window so the page glows with
    // the cover's true identity while keeping white lyrics & controls crisp.
    let base = sculpt_role(base_raw, (0.16, 0.235), (0.012, 0.047), 0.72);
    let primary = sculpt_role(primary_raw, (0.45, 0.56), (0.075, 0.160), 1.30);
    let secondary = sculpt_role(secondary_raw, (0.30, 0.41), (0.057, 0.127), 1.14);
    let accent = sculpt_role(accent_raw, (0.42, 0.54), (0.068, 0.150), 1.24);

    BackdropPalette {
        base,
        primary,
        secondary,
        accent,
        seed_angle: primary.hue(),
    }
}

/// Render the multi-point Oklab Gaussian mesh gradient into a BGRA byte buffer.
///
/// Uses the cross-platform `wgpu` WGSL shader pipeline (`gpu_fx`) when available,
/// falling back cleanly to the deterministic CPU reference implementation.
#[allow(dead_code)]
pub fn render_mesh_bgra(palette: &BackdropPalette, width: u32, height: u32) -> Vec<u8> {
    if let Some(gpu) =
        crate::gpu_fx::render_backdrop(palette, width, height, 0.0, 0.0, false, GLASS_BLUR_SIGMA)
    {
        return gpu.mesh_bgra;
    }
    render_mesh_bgra_cpu(palette, width, height)
}

/// Deterministic CPU reference implementation of the Oklab Gaussian mesh gradient.
pub(crate) fn render_mesh_bgra_cpu(palette: &BackdropPalette, width: u32, height: u32) -> Vec<u8> {
    struct Lobe {
        cx: f32,
        cy: f32,
        inv_rx2: f32,
        inv_ry2: f32,
        cos_t: f32,
        sin_t: f32,
        strength: f32,
        color: Oklab,
    }

    impl Lobe {
        #[allow(clippy::too_many_arguments)]
        fn new(
            cx: f32,
            cy: f32,
            rx: f32,
            ry: f32,
            angle: f32,
            strength: f32,
            color: Oklab,
        ) -> Self {
            Self {
                cx,
                cy,
                inv_rx2: 1.0 / (rx * rx),
                inv_ry2: 1.0 / (ry * ry),
                cos_t: angle.cos(),
                sin_t: angle.sin(),
                strength,
                color,
            }
        }

        #[inline]
        fn weight(&self, u: f32, v: f32) -> f32 {
            let dx = u - self.cx;
            let dy = v - self.cy;
            let rx = dx * self.cos_t + dy * self.sin_t;
            let ry = -dx * self.sin_t + dy * self.cos_t;
            let d2 = rx * rx * self.inv_rx2 + ry * ry * self.inv_ry2;
            self.strength * (-d2).exp()
        }
    }

    // Subtle organic position shift per album hue so covers feel bespoke while
    // preserving the visual hierarchy (halo behind left artwork, calm contrast
    // behind right lyrics, grounded shadow under bottom player bar).
    let jx = palette.seed_angle.cos() * 0.045;
    let jy = palette.seed_angle.sin() * 0.04;
    let deep_shadow = Oklab::from_lch(
        (palette.base.l * 0.72).clamp(0.10, 0.16),
        palette.base.chroma() * 0.75,
        palette.base.hue(),
    );

    let lobes = [
        // Hero primary halo cradling the album cover on the left.
        Lobe::new(
            0.24 + jx,
            0.40 + jy,
            0.56,
            0.64,
            -0.35,
            1.35,
            palette.primary,
        ),
        // Wide secondary atmospheric sweep behind the lyrics column.
        Lobe::new(
            0.78 - jx * 0.8,
            0.66 - jy,
            0.64,
            0.58,
            0.42,
            1.15,
            palette.secondary,
        ),
        // Soft luminous accent bloom in the upper-right for diagonal flow.
        Lobe::new(
            0.74 + jy,
            0.18 - jx * 0.5,
            0.52,
            0.46,
            -0.55,
            0.88,
            palette.accent,
        ),
        // Gentle mid-bridge connecting primary & accent smoothly across center.
        Lobe::new(
            0.44 - jy * 0.6,
            0.22 + jx * 0.6,
            0.46,
            0.42,
            0.25,
            0.45,
            palette.primary.lerp(palette.accent, 0.5),
        ),
        // Deep velvety shadow anchor at bottom-left to ground the player bar.
        Lobe::new(0.16, 0.94, 0.62, 0.40, 0.15, 0.95, deep_shadow),
    ];

    let base_weight = 0.52_f32;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let inv_w = 1.0 / width.max(1) as f32;
    let inv_h = 1.0 / height.max(1) as f32;

    for y in 0..height {
        let v = (y as f32 + 0.5) * inv_h;
        // Gentle deepening along the bottom strip where the transparent player
        // bar sits, so transport icons and time labels stay crisp.
        let bottom_veil = smoothstep(0.66, 1.0, v) * 0.19;
        let top_veil = (1.0 - smoothstep(0.0, 0.16, v)) * 0.05;

        for x in 0..width {
            let u = (x as f32 + 0.5) * inv_w;

            let mut w_sum = base_weight;
            let mut l_sum = palette.base.l * base_weight;
            let mut a_sum = palette.base.a * base_weight;
            let mut b_sum = palette.base.b * base_weight;

            for lobe in &lobes {
                let w = lobe.weight(u, v);
                w_sum += w;
                l_sum += lobe.color.l * w;
                a_sum += lobe.color.a * w;
                b_sum += lobe.color.b * w;
            }

            let inv_w_sum = 1.0 / w_sum;
            let mut mixed = Oklab::new(l_sum * inv_w_sum, a_sum * inv_w_sum, b_sum * inv_w_sum);

            // Subtle readability shaping: slightly calmer luminance on the
            // right lyrics side + soft cinematic corner vignette.
            let right_calm = smoothstep(0.42, 0.96, u) * 0.08;
            let vx = (u - 0.46) * 1.15;
            let vy = (v - 0.45) * 1.15;
            let vignette = ((vx * vx + vy * vy) * 0.16).min(0.18);
            let shade = (1.0 - bottom_veil - top_veil - right_calm - vignette).clamp(0.55, 1.0);
            mixed.l *= shade;
            // Slightly preserve perceived richness when shaded.
            mixed.a *= 0.85 + 0.15 * shade;
            mixed.b *= 0.85 + 0.15 * shade;

            let (r, g, b) = oklab_to_srgb_f32(mixed);

            // Fine deterministic grain also masks dark gradient banding.
            let dither = ign_triangular(x as f32, y as f32) * (1.25 / 255.0);
            let rb = ((r + dither).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let gb = ((g + dither).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let bb = ((b + dither).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;

            let idx = ((y * width + x) as usize) * 4;
            // GPUI RenderImage uses BGRA byte order.
            out[idx] = bb;
            out[idx + 1] = gb;
            out[idx + 2] = rb;
            out[idx + 3] = 255;
        }
    }

    out
}

#[derive(Debug, Clone, Copy)]
struct Cluster {
    color: Oklab,
    weight: f32,
}

/// Deterministic k-means++ clustering in Oklab space.
fn kmeans_oklab(samples: &[Oklab], k: usize, iters: usize) -> Vec<Cluster> {
    if samples.is_empty() || k == 0 {
        return Vec::new();
    }
    let k = k.min(samples.len());

    // Seed 0: the most vivid midtone pixel (deterministic anchor).
    let first = samples
        .iter()
        .copied()
        .max_by(|a, b| {
            let sa = a.chroma() * (1.0 - (a.l - 0.52).abs());
            let sb = b.chroma() * (1.0 - (b.l - 0.52).abs());
            sa.total_cmp(&sb)
        })
        .unwrap_or(samples[0]);

    let mut centroids = Vec::with_capacity(k);
    centroids.push(first);

    // Remaining seeds: farthest-point selection in Oklab space.
    while centroids.len() < k {
        let mut best_sample = samples[0];
        let mut best_dist = -1.0_f32;
        for &s in samples {
            let min_d = centroids
                .iter()
                .map(|&c| s.dist_sq(c))
                .fold(f32::INFINITY, f32::min);
            if min_d > best_dist {
                best_dist = min_d;
                best_sample = s;
            }
        }
        if best_dist <= 1e-6 {
            break;
        }
        centroids.push(best_sample);
    }

    let m = centroids.len();
    let mut sums = vec![(0.0_f32, 0.0_f32, 0.0_f32, 0usize); m];

    for _ in 0..iters {
        sums.fill((0.0, 0.0, 0.0, 0));
        for &s in samples {
            let mut best = 0;
            let mut best_d = f32::INFINITY;
            for (ci, &c) in centroids.iter().enumerate() {
                let d = s.dist_sq(c);
                if d < best_d {
                    best_d = d;
                    best = ci;
                }
            }
            let slot = &mut sums[best];
            slot.0 += s.l;
            slot.1 += s.a;
            slot.2 += s.b;
            slot.3 += 1;
        }
        for (ci, &(sl, sa, sb, count)) in sums.iter().enumerate() {
            if count > 0 {
                let inv = 1.0 / count as f32;
                centroids[ci] = Oklab::new(sl * inv, sa * inv, sb * inv);
            }
        }
    }

    let total = samples.len() as f32;
    sums.iter()
        .enumerate()
        .filter(|(_, (_, _, _, count))| *count > 0)
        .map(|(ci, (_, _, _, count))| Cluster {
            color: centroids[ci],
            weight: *count as f32 / total,
        })
        .collect()
}

/// Sculpt a raw extracted Oklab color into a dark-luxury lightness/chroma window.
fn sculpt_role(raw: Oklab, l_range: (f32, f32), c_range: (f32, f32), chroma_boost: f32) -> Oklab {
    // Map raw lightness [0.05..0.95] smoothly into the target window rather
    // than hard-clipping everything to the boundary.
    let norm_l = ((raw.l - 0.08) / 0.84).clamp(0.0, 1.0);
    let l = l_range.0 + (l_range.1 - l_range.0) * norm_l;
    let lift = (l / raw.l.max(0.12)).clamp(1.0, 1.45);
    let c = (raw.chroma() * chroma_boost * lift).clamp(c_range.0, c_range.1);
    let h = raw.hue();
    // Ensure the sculpted color sits comfortably inside the sRGB gamut so the
    // final blend keeps true hue without channel clipping.
    fit_srgb_gamut(Oklab::from_lch(l, c, h))
}

/// Shrink chroma along constant `(L, h)` until the color fits inside sRGB `[0, 1]`.
fn fit_srgb_gamut(color: Oklab) -> Oklab {
    let (r, g, b) = oklab_to_linear_rgb(color);
    if (0.0..=1.0).contains(&r) && (0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b) {
        return color;
    }
    let h = color.hue();
    let mut lo = 0.0_f32;
    let mut hi = color.chroma();
    for _ in 0..10 {
        let mid = 0.5 * (lo + hi);
        let cand = Oklab::from_lch(color.l, mid, h);
        let (cr, cg, cb) = oklab_to_linear_rgb(cand);
        if (0.0..=1.0).contains(&cr) && (0.0..=1.0).contains(&cg) && (0.0..=1.0).contains(&cb) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Oklab::from_lch(color.l, lo, h)
}

#[inline]
fn hue_diff(a: f32, b: f32) -> f32 {
    let mut d = (a - b).abs() % std::f32::consts::TAU;
    if d > std::f32::consts::PI {
        d = std::f32::consts::TAU - d;
    }
    d
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Triangular-distribution Interleaved Gradient Noise in `[-1.0, 1.0]`.
#[inline]
fn ign_triangular(x: f32, y: f32) -> f32 {
    let n1 = (52.982_918 * (0.067_110_56 * x + 0.005_837_15 * y).fract()).fract();
    let n2 = (52.982_918 * (0.067_110_56 * (x + 17.0) + 0.005_837_15 * (y + 31.0)).fract()).fract();
    n1 - n2
}

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

pub fn srgb_u8_to_oklab(r: u8, g: u8, b: u8) -> Oklab {
    let r = srgb_to_linear(r as f32 / 255.0);
    let g = srgb_to_linear(g as f32 / 255.0);
    let b = srgb_to_linear(b as f32 / 255.0);

    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    Oklab {
        l: 0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        a: 1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        b: 0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    }
}

#[inline]
fn oklab_to_linear_rgb(c: Oklab) -> (f32, f32, f32) {
    let l_ = c.l + 0.396_337_78 * c.a + 0.215_803_76 * c.b;
    let m_ = c.l - 0.105_561_346 * c.a - 0.063_854_17 * c.b;
    let s_ = c.l - 0.089_484_18 * c.a - 1.291_485_5 * c.b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    let r = 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s;
    let g = -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s;
    let b = -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s;
    (r, g, b)
}

#[inline]
fn oklab_to_srgb_f32(c: Oklab) -> (f32, f32, f32) {
    let (r, g, b) = oklab_to_linear_rgb(c);
    (linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b))
}

#[cfg(test)]
mod tests {
    use super::{
        TEX_H, TEX_W, extract_palette_from_bgra, hue_diff, oklab_to_srgb_f32, render_mesh_bgra,
        srgb_u8_to_oklab,
    };

    fn make_split_bgra(left: [u8; 3], right: [u8; 3], size: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (size * size * 4) as usize];
        for y in 0..size {
            for x in 0..size {
                let rgb = if x < size / 2 { left } else { right };
                let idx = ((y * size + x) * 4) as usize;
                buf[idx] = rgb[2];
                buf[idx + 1] = rgb[1];
                buf[idx + 2] = rgb[0];
                buf[idx + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn oklab_roundtrip_is_accurate() {
        for &(r, g, b) in &[
            (250, 45, 72),
            (32, 128, 220),
            (240, 196, 68),
            (40, 44, 52),
            (255, 255, 255),
            (0, 0, 0),
        ] {
            let lab = srgb_u8_to_oklab(r, g, b);
            let (rf, gf, bf) = oklab_to_srgb_f32(lab);
            assert!(((rf * 255.0).round() as i32 - r as i32).abs() <= 1);
            assert!(((gf * 255.0).round() as i32 - g as i32).abs() <= 1);
            assert!(((bf * 255.0).round() as i32 - b as i32).abs() <= 1);
        }
    }

    #[test]
    fn extracts_distinct_roles_for_vivid_cover() {
        let bgra = make_split_bgra([220, 48, 72], [28, 122, 210], 48);
        let p = extract_palette_from_bgra(&bgra, 48, 48);
        assert!(p.primary.chroma() > 0.05);
        assert!(p.secondary.chroma() > 0.04);
        assert!(
            hue_diff(p.primary.hue(), p.secondary.hue()) > 1.0,
            "red and blue halves should produce distinct primary/secondary hues"
        );
        assert!(p.base.l >= 0.15 && p.base.l <= 0.24);
        assert!(
            p.secondary.l <= 0.42,
            "lyrics side must stay dark enough for white text"
        );
    }

    #[test]
    fn keeps_monochrome_covers_neutral_and_legible() {
        let bgra = make_split_bgra([245, 245, 245], [220, 220, 220], 48);
        let p = extract_palette_from_bgra(&bgra, 48, 48);
        assert!(p.primary.chroma() < 0.02);
        assert!(p.secondary.chroma() < 0.02);
        assert!(
            p.primary.l <= 0.40,
            "bright white cover must tone down for white lyrics"
        );
    }

    #[test]
    fn dark_cover_lifts_color_instead_of_following_neutral_shadows() {
        let bgra = make_split_bgra([12, 12, 12], [21, 33, 49], 48);
        let p = extract_palette_from_bgra(&bgra, 48, 48);
        let original = srgb_u8_to_oklab(21, 33, 49);
        assert!(p.primary.l > original.l + 0.15);
        assert!(p.primary.chroma() > original.chroma());
        assert!(hue_diff(p.primary.hue(), original.hue()) < 0.1);
    }

    #[test]
    fn mesh_output_is_opaque_smooth_and_dark_at_bottom() {
        let bgra = make_split_bgra([235, 110, 40], [60, 40, 180], 48);
        let p = extract_palette_from_bgra(&bgra, 48, 48);
        let out = render_mesh_bgra(&p, TEX_W, TEX_H);
        assert_eq!(out.len(), (TEX_W * TEX_H * 4) as usize);
        assert!(out.chunks_exact(4).all(|px| px[3] == 255));

        // Average luminance at the bottom edge (player bar) should be calm and dark.
        let bottom_row_start = ((TEX_H - 1) * TEX_W * 4) as usize;
        let bottom_l: f32 = out[bottom_row_start..]
            .chunks_exact(4)
            .map(|px| srgb_u8_to_oklab(px[2], px[1], px[0]).l)
            .sum::<f32>()
            / TEX_W as f32;
        assert!(
            bottom_l < 0.32,
            "bottom edge should stay dark for transparent player bar, got L={bottom_l:.3}"
        );
    }
}
