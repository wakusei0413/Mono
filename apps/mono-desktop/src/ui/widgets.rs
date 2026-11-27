//! Small presentational helpers shared by several views.

use gpui_kit::component::{ActiveTheme, Icon};
use gpui_kit::*;

use crate::theme::MonoTheme;

/// NetEase image CDN supports server-side resizing; always ask for
/// exactly what we draw (x2 for HiDPI) so no large bitmaps are decoded.
pub fn thumb(url: &str, display_px: f32) -> SharedString {
    let n = (display_px * 2.0).round() as u32;
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}param={n}y{n}").into()
}

pub fn cover(url: Option<&str>, size: f32, cx: &App) -> AnyElement {
    let radius = px(MonoTheme::get(cx).cover_radius * (size / 200.0).clamp(0.35, 1.0));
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
            .size(px(size))
            .flex_none()
            .rounded(radius)
            .overflow_hidden()
            .bg(muted)
            .child(
                img(thumb(url, size))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(placeholder),
            )
            .into_any_element(),
        None => div()
            .size(px(size))
            .flex_none()
            .rounded(radius)
            .overflow_hidden()
            .child(placeholder())
            .into_any_element(),
    }
}

/// A Lucide icon outside gpui-kit's default set (bundled in `assets.rs`).
pub fn lucide(name: &'static str) -> Icon {
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

/// Icon from Mono's own asset set (filled glyphs).
pub fn own_icon(path: &'static str) -> Icon {
    Icon::empty().path(path)
}
