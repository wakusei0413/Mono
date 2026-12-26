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
use mono_fx::{BackdropPalette, extract_palette_from_bgra, render_mesh_bgra_cpu};
#[cfg(test)]
use mono_fx::{oklab_to_srgb_f32, palette::hue_diff, srgb_u8_to_oklab};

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
    flow_wakeup: Option<Task<()>>,
}

impl Default for BackdropController {
    fn default() -> Self {
        Self::new()
    }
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
            flow_wakeup: None,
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
        apply: impl Fn(&mut V) -> &mut BackdropController + 'static,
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
        if self.flow_in_flight {
            return;
        }
        let now = Instant::now();
        if let Some(wait) = self
            .last_flow_at
            .and_then(|last| (last + FLOW_FRAME_INTERVAL).checked_duration_since(now))
        {
            if self.flow_wakeup.is_none() {
                let timer = cx.background_executor().timer(wait);
                self.flow_wakeup = Some(cx.spawn_in(window, async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |view, cx| {
                        apply(view).flow_wakeup = None;
                        cx.notify();
                    });
                }));
            }
            return;
        }
        self.flow_wakeup = None;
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
                if ctrl.current.mesh.id != expected_id || ctrl.last_flow_at != Some(now) {
                    next_live.drop_atlas_images(Some(window), cx);
                    cx.notify();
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
        self.flow_wakeup = None;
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
