//! Small presentational helpers shared by several views.

use gpui_kit::component::{ActiveTheme, Icon};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use std::sync::atomic::{AtomicU32, Ordering};

use crate::theme::MonoTheme;

/// Global UI zoom factor (`Settings::ui_scale`). Rendering is single
/// threaded; the atomic just makes the global safe to share.
static SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0f32

pub fn set_scale(scale: f32) {
    SCALE.store(scale.to_bits(), Ordering::Relaxed);
}

pub fn scale() -> f32 {
    f32::from_bits(SCALE.load(Ordering::Relaxed))
}

/// A design-size length in px, multiplied by the UI scale.
pub fn sz(v: f32) -> Pixels {
    px(v * scale())
}

/// NetEase image CDN supports server-side resizing; always ask for
/// exactly what we draw (x2 for HiDPI) so no large bitmaps are decoded.
pub fn thumb(url: &str, display_px: f32) -> SharedString {
    let n = (display_px * 2.0).round() as u32;
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}param={n}y{n}").into()
}

pub fn cover(url: Option<&str>, size: f32, cx: &App) -> AnyElement {
    let radius = sz(MonoTheme::get(cx).cover_radius * (size / 200.0).clamp(0.35, 1.0));
    let muted = cx.theme().muted;
    let fg = cx.theme().muted_foreground;
    let placeholder = move || {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(muted)
            .text_color(fg)
            .child(lucide("music"))
            .into_any_element()
    };
    match url {
        Some(url) => div()
            .size(sz(size))
            .flex_none()
            .rounded(radius)
            .overflow_hidden()
            .bg(muted)
            .child(
                img(thumb(url, size * scale()))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(placeholder),
            )
            .into_any_element(),
        None => div()
            .size(sz(size))
            .flex_none()
            .rounded(radius)
            .overflow_hidden()
            .child(placeholder())
            .into_any_element(),
    }
}

/// Circular artwork (artists).
pub fn cover_round(url: Option<&str>, size: f32, cx: &App) -> AnyElement {
    let muted = cx.theme().muted;
    div()
        .size(sz(size))
        .flex_none()
        .rounded_full()
        .overflow_hidden()
        .bg(muted)
        .when_some(url.map(str::to_string), |d, url| {
            d.child(
                img(thumb(&url, size * scale()))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
        })
        .into_any_element()
}

/// A Lucide icon outside gpui-kit's default set (bundled in `assets.rs`).
pub fn lucide(name: &'static str) -> Icon {
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

/// Icon from Mono's own asset set (filled glyphs).
pub fn own_icon(path: &'static str) -> Icon {
    Icon::empty().path(path)
}
