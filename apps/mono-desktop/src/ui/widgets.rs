//! Small presentational helpers shared by several views.

use crate::theme::ThemeExt as _;
use gpui_kit::component::{ActiveTheme, Colorize, Icon};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use std::sync::atomic::{AtomicU32, Ordering};

use crate::theme::MonoTheme;

/// Display scale factor (physical px per logical px), updated every frame.
static DEVICE_SCALE: AtomicU32 = AtomicU32::new(0x4000_0000); // 2.0f32

pub fn set_device_scale(scale: f32) {
    DEVICE_SCALE.store(scale.clamp(1.0, 4.0).to_bits(), Ordering::Relaxed);
}

pub fn device_scale() -> f32 {
    f32::from_bits(DEVICE_SCALE.load(Ordering::Relaxed))
}

/// UI zoom owned by the theme module; the view layer only reads it.
pub fn scale() -> f32 {
    crate::theme::ui_scale()
}

/// A design-size length in px, multiplied by the UI scale.
pub fn sz(v: f32) -> Pixels {
    px(v * scale())
}

/// Blend two colors in RGB space. Shared by the player bar and the audio
/// popover: both animate hover/press states with the same color arithmetic.
pub fn blend(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0., 1.);
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let l = |x: f32, y: f32| x + (y - x) * t;
    Hsla::from(Rgba {
        r: l(a.r, b.r),
        g: l(a.g, b.g),
        b: l(a.b, b.b),
        a: l(a.a, b.a),
    })
}

/// Snap a physical pixel request to a coarse CDN bucket so continuous window
/// resizing does not generate a new URL and cache miss every few pixels.
fn thumb_bucket(physical_px: f32) -> u32 {
    const BUCKETS: &[u32] = &[128, 256, 512, 800, 1024];
    let target = physical_px.ceil().max(1.) as u32;
    BUCKETS
        .iter()
        .copied()
        .find(|&b| b >= target)
        .unwrap_or(*BUCKETS.last().unwrap())
}

/// Format a remote cover URL with provider-aware resizing.
/// Local file paths are returned unchanged (use [`img_resource`] for `img()`).
pub fn thumb(url: &str, display_px: f32) -> SharedString {
    let device = f32::from_bits(DEVICE_SCALE.load(Ordering::Relaxed));
    let n = thumb_bucket(display_px * device);
    if url.contains("music.126.net") || url.contains("music.163.com") {
        let sep = if url.contains('?') { '&' } else { '?' };
        return format!("{url}{sep}param={n}y{n}").into();
    }
    if url.contains("y.gtimg.cn/music/photo_new/") && url.contains("R300x300") {
        let bucket = if n <= 150 {
            "R150x150"
        } else if n <= 300 {
            "R300x300"
        } else if n <= 500 {
            "R500x500"
        } else {
            "R800x800"
        };
        return url.replace("R300x300", bucket).into();
    }
    // Spotify covers: the size is part of the image id.
    if url.starts_with("https://i.scdn.co/image/ab67616d0000") {
        let size = if n <= 64 {
            "4851"
        } else if n <= 300 {
            "1e02"
        } else {
            "b273"
        };
        let prefix = "https://i.scdn.co/image/ab67616d0000";
        if let Some(rest) = url[prefix.len()..].get(4..) {
            return format!("{prefix}{size}{rest}").into();
        }
    }
    // Apple Music covers: resize `600x600bb.` to the smallest bucket that covers `n`.
    if url.contains("mzstatic.com/image/thumb/") && url.contains("/600x600bb.") {
        let bucket = if n <= 200 {
            "/200x200bb."
        } else if n <= 400 {
            "/400x400bb."
        } else {
            "/600x600bb."
        };
        return url.replace("/600x600bb.", bucket).into();
    }
    if (url.contains("lh3.googleusercontent.com") || url.contains("yt3.ggpht.com"))
        && let Some(eq) = url.rfind('=')
    {
        let suffix = &url[eq + 1..];
        if suffix.starts_with('w') || suffix.starts_with('s') {
            return format!("{}=w{n}-h{n}-l90-rj", &url[..eq]).into();
        }
    }
    // Bilibili covers are 16:9; ask the CDN for a square center crop.
    if url.contains("hdslb.com") && !url.contains('?') {
        let base = url.split('@').next().unwrap_or(url);
        return format!("{base}@{n}w_{n}h_1c.webp").into();
    }
    url.to_string().into()
}

/// Build a GPUI `Resource` for either a remote URL or a local file path.
pub fn img_resource(url: &str, display_px: f32) -> Resource {
    if url.starts_with("http://") || url.starts_with("https://") {
        return Resource::Uri(thumb(url, display_px).into());
    }
    if let Some(rest) = url.strip_prefix("file:///") {
        #[cfg(target_os = "windows")]
        return std::path::PathBuf::from(rest.replace('/', "\\")).into();
        #[cfg(not(target_os = "windows"))]
        return std::path::PathBuf::from(format!("/{rest}")).into();
    }
    std::path::PathBuf::from(url).into()
}

fn cover_radius(size: f32, cx: &App) -> Pixels {
    sz(MonoTheme::get(cx).cover_radius * (size / 200.0).clamp(0.35, 1.0))
}

fn canonical_url_key(url: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    h.finish()
}

#[derive(IntoElement)]
pub(super) struct CoverImage {
    resource: Resource,
    canonical_key: u64,
    radius: Pixels,
    fallback: Option<Hsla>,
}

impl RenderOnce for CoverImage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        match crate::image_cache::LruImageCache::artwork(
            &self.resource,
            Some(self.canonical_key),
            window,
            cx,
        ) {
            Some(Ok((image, opacity))) => {
                if opacity < 1. {
                    window.request_animation_frame();
                }
                img(image)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .aspect_ratio(1.)
                    .rounded(self.radius)
                    .object_fit(ObjectFit::Cover)
                    .opacity(opacity)
                    .into_any_element()
            }
            Some(Err(_)) if let Some(fg) = self.fallback => cover_placeholder(fg),
            _ => div().absolute().into_any_element(),
        }
    }
}

pub(super) fn cover_image(url: &str, size: f32, radius: Pixels) -> CoverImage {
    CoverImage {
        resource: img_resource(url, size * scale()),
        canonical_key: canonical_url_key(url),
        radius,
        fallback: None,
    }
}

fn cover_placeholder(fg: Hsla) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(fg)
        .child(lucide("music"))
        .into_any_element()
}

pub(super) fn cover_frame(
    radius: Pixels,
    background: Hsla,
    images: impl IntoIterator<Item = CoverImage>,
) -> Div {
    div()
        .relative()
        .rounded(radius)
        .overflow_hidden()
        .bg(background)
        .children(images)
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .border_1()
                .border_color(black().opacity(0.06)),
        )
}

pub fn cover(url: Option<&str>, size: f32, cx: &App) -> AnyElement {
    let radius = cover_radius(size, cx);
    let muted = cx.theme().muted;
    let fg = cx.theme().muted_foreground;
    cover_frame(
        radius,
        muted,
        url.map(|url| CoverImage {
            fallback: Some(fg),
            ..cover_image(url, size, radius)
        }),
    )
    .size(sz(size))
    .flex_none()
    .when(url.is_none(), |d| d.child(cover_placeholder(fg)))
    .into_any_element()
}

/// Player-bar artwork size; this thumbnail is always decoded for the current
/// track, so larger views layer over it while their own size loads.
pub const BAR_COVER: f32 = 52.;
pub(super) const LONG_AUDIO_MS: u64 = 15 * 60 * 1000;

/// A large cover that never flashes empty: the (already cached) player-bar
/// thumbnail is drawn underneath, and the full-size image covers it as soon
/// as it is decoded.
pub fn layered_cover(url: Option<&str>, size: f32, request_size: f32, cx: &App) -> AnyElement {
    let Some(url) = url else {
        return cover(None, size, cx);
    };
    let radius = cover_radius(size, cx);
    cover_frame(
        radius,
        cx.theme().muted,
        [
            cover_image(url, BAR_COVER, radius),
            cover_image(url, request_size, radius),
        ],
    )
    .size(sz(size))
    .flex_none()
    .into_any_element()
}

/// Circular artwork (artists).
pub fn cover_round(url: Option<&str>, size: f32, cx: &App) -> AnyElement {
    let radius = sz(size / 2.);
    cover_frame(
        radius,
        cx.theme().muted,
        url.map(|url| cover_image(url, size, radius)),
    )
    .size(sz(size))
    .flex_none()
    .into_any_element()
}

/// A Lucide icon outside gpui-kit's default set (bundled in `assets.rs`).
pub fn lucide(name: &'static str) -> Icon {
    Icon::empty().path(SharedString::from(format!("icons/{name}.svg")))
}

pub fn mono_logo(size: f32) -> impl IntoElement {
    img("mono.png").size(sz(size)).flex_none()
}

/// Icon from Mono's own asset set (filled glyphs).
pub fn own_icon(path: &'static str) -> Icon {
    Icon::empty().path(path)
}

/// A glyph carved *into* the surface, not a glyph inside a recessed box.
///
/// GPUI rasterizes SVGs into a monochrome alpha mask (`render_alpha_mask` +
/// `MonochromeSprite`), so an SVG `<filter>` with two shadow colours would be
/// flattened. Instead the same single-colour glyph is painted three times with
/// sub-pixel offsets: a light edge down/right, a dark edge up/left, and the
/// surface colour on top to leave only the two bevel slivers visible.
///
/// `offset` should scale with the icon size (~size/12, min 1px).
#[allow(dead_code)]
pub fn engraved_icon(path: &'static str, size: Pixels, offset: Pixels, cx: &App) -> AnyElement {
    let surface = cx.theme().background;
    let d = offset.max(px(1.));
    div()
        .relative()
        .size(size)
        .flex_none()
        // Light edge first (bottom of the stack) — peeks out down/right.
        .child(
            Icon::empty()
                .path(path)
                .size(size)
                .text_color(surface.lighten(0.85))
                .absolute()
                .left(d)
                .top(d),
        )
        // Dark edge — peeks out up/left.
        .child(
            Icon::empty()
                .path(path)
                .size(size)
                .text_color(surface.darken(0.30))
                .absolute()
                .left(-d)
                .top(-d),
        )
        // Surface-coloured face covers the middle; only the bevel remains.
        .child(
            Icon::empty()
                .path(path)
                .size(size)
                .text_color(surface)
                .absolute(),
        )
        .into_any_element()
}

/// Artist names, each linking to its artist page, separated by " / ".
pub fn artist_links(
    state: &Entity<crate::state::AppState>,
    track: &mono_core::Track,
    color: Hsla,
    hover: Hsla,
) -> impl IntoElement {
    let pid = track.key.provider;
    let mut row = h_flex_nowrap();
    for (i, a) in track.artists.iter().enumerate() {
        if i > 0 {
            row = row.child(div().flex_none().child(" / "));
        }
        let state = state.clone();
        let id = a.id.clone();
        let linkable = !id.is_empty();
        row = row.child(
            div()
                .id(SharedString::from(format!("artist-link-{i}-{}", a.id)))
                .flex_none()
                .text_color(color)
                .when(linkable, |d| {
                    d.cursor_pointer().hover(|d| d.text_color(hover))
                })
                .on_click(move |_, _, cx| {
                    if linkable {
                        cx.stop_propagation();
                        let id = id.clone();
                        state.update(cx, |s, cx| {
                            s.navigate(crate::state::Route::Artist(pid, id), cx)
                        });
                    }
                })
                .child(a.name.clone()),
        );
    }
    row
}

/// `label` that opens the track's album page when clicked.
pub fn album_link(
    state: &Entity<crate::state::AppState>,
    track: &mono_core::Track,
    id: &'static str,
    label: impl Into<SharedString>,
    hover: Hsla,
) -> Stateful<Div> {
    let state = state.clone();
    let pid = track.key.provider;
    let album = track.album.id.clone();
    let linkable = !album.is_empty();
    div()
        .id(id)
        .truncate()
        .when(linkable, |d| {
            d.cursor_pointer().hover(|d| d.text_color(hover))
        })
        .on_click(move |_, _, cx| {
            if linkable {
                cx.stop_propagation();
                let id = album.clone();
                state.update(cx, |s, cx| {
                    s.navigate(crate::state::Route::Album(pid, id), cx)
                });
            }
        })
        .child(label.into())
}

fn h_flex_nowrap() -> Div {
    div()
        .flex()
        .flex_row()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
}

/// Small round icon button whose hover tint follows the surrounding text
/// colour, so it works on light pages and on the dark now-playing page.
#[allow(dead_code)]
pub fn icon_button(
    id: &'static str,
    icon: impl Into<Icon>,
    color: Hsla,
    hover_fg: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(sz(30.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(color)
        .hover(|d| d.bg(hover_fg.opacity(0.10)))
        .active(|d| d.bg(hover_fg.opacity(0.16)))
        .on_click(on_click)
        .child(icon.into().size(sz(17.)))
}

/// The platform's logo (brand SVG; a drive icon for local files).
pub fn provider_icon(id: mono_core::ProviderId) -> Icon {
    use mono_core::ProviderId;
    match id {
        ProviderId::NetEase => Icon::empty().path("brands/neteasecloudmusic.svg"),
        ProviderId::QqMusic => Icon::empty().path("brands/qqmusic.svg"),
        ProviderId::YouTubeMusic => Icon::empty().path("brands/youtubemusic.svg"),
        ProviderId::Spotify => Icon::empty().path("brands/spotify.svg"),
        ProviderId::AppleMusic => Icon::empty().path("brands/applemusic.svg"),
        ProviderId::Bilibili => Icon::empty().path("brands/bilibili.svg"),
        ProviderId::Local => lucide("hard-drive"),
    }
}

/// A platform's display name on source filters ("本地音乐" for local files).
pub fn source_label(pid: mono_core::ProviderId) -> String {
    if pid == mono_core::ProviderId::Local {
        rust_i18n::t!("library.local").into_owned()
    } else {
        pid.name().to_string()
    }
}

/// A rounded source pill (logo + label), filled with the accent when active.
/// Used for the library source filter and the per-platform page switcher.
pub fn source_pill(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    icon: Option<mono_core::ProviderId>,
    active: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = cx.theme();
    let id = id.into();
    let accent = theme.primary;
    let border = theme.border;
    let muted = theme.muted_foreground;
    let foreground = theme.primary_foreground;
    div()
        .id(id.clone())
        .role(Role::Button)
        .aria_selected(active)
        .flex()
        .flex_none()
        .flex_row()
        .gap_1()
        .items_center()
        .px_3()
        .py_1()
        .rounded_full()
        .text_sm()
        .cursor_pointer()
        .border_1()
        .font_weight(FontWeight::MEDIUM)
        .when(!active, |d| {
            d.hover(|d| d.bg(theme.secondary).text_color(theme.foreground))
        })
        .on_click(on_click)
        .when_some(icon, |d, pid| d.child(provider_icon(pid).size(sz(14.))))
        .child(label.into())
        .with_spring(
            id,
            SpringAnimation::new(super::motion::SPRING_SILK).to(f32::from(active)),
            move |pill, t| {
                let t = t.clamp(0., 1.);
                pill.bg(accent.opacity(t))
                    .border_color(blend(border, accent, t))
                    .text_color(blend(muted, foreground, t))
            },
        )
        .into_any_element()
}

/// Wraps an element and discards any `window.request_autoscroll(...)` call
/// emitted during its `prepaint` pass.
///
/// Workaround for a bug in `gpui-pre 0.3.14`: when a child inside a `gpui::list`
/// item (such as `Input`'s focus-reveal handler) requests autoscroll,
/// `List::prepaint` retries `prepaint_items` inside `Window::transact`. That
/// rollback truncates hitboxes and dispatch nodes, but does not roll back
/// `window.a11y`, so re-prepainting the same list item hits
/// `Duplicate a11y node id` and panics in debug builds whenever Accessibility is
/// active.
pub struct SuppressAutoscroll {
    child: AnyElement,
}

pub fn suppress_autoscroll(child: impl IntoElement) -> SuppressAutoscroll {
    SuppressAutoscroll {
        child: child.into_any_element(),
    }
}

impl Element for SuppressAutoscroll {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let prev = window.take_autoscroll();
        self.child.prepaint(window, cx);
        let _ = window.take_autoscroll();
        if let Some(bounds) = prev {
            window.request_autoscroll(bounds);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
