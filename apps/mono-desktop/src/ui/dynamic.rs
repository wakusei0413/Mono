//! Universal zero-reflow dynamic loading and motion primitives for GPUI.
//!
//! GPUI runs `render -> request_layout -> prepaint -> paint` on every frame.
//! Animating layout properties (`w`, `h`, `margin`, adding/removing flow nodes)
//! forces Taffy to re-layout sibling elements on every frame.
//!
//! This module provides two composable primitives that keep Taffy layout static
//! while elements load and transform dynamically:
//!
//! 1. [`DynamicElement`] (via [`DynamicExt`]):
//!    - **Zero-reflow reveal (`.dynamic_reveal(id)`)**: smoothly fades in and
//!      glides an element into place on first appearance using `opacity` +
//!      `Window::with_element_offset` during `prepaint`. No extra wrapper `div`
//!      is introduced and Taffy geometry is never mutated.
//!    - **Automatic FLIP glide (`.dynamic_glide(id)` / `.dynamic_motion(id)`)**:
//!      tracks the element's scroll-invariant layout origin (`bounds.origin -
//!      window.element_offset()`). When a resize, filter, or list mutation moves
//!      an element to a new slot, it springs smoothly from its previous position
//!      to the new one purely via `Window::with_element_offset` in `prepaint`.
//!    - **Horizontal-only glide (`.dynamic_grid_item(id)`)**: safe inside
//!      `gpui::list` (which positions rows via `prepaint_at` rather than
//!      `element_offset`), giving cards smooth entrance + horizontal column
//!      reflow glide without ever fighting vertical scrolling.
//!    - **Zero idle cost**: once settled, no animation frames are requested and
//!      `with_element_offset` is skipped. Honors `motion::reduced_motion()`.
//!
//! 2. [`LazySlot`] (via [`lazy_slot`]):
//!    - Viewport-aware dynamic mounting for scroll containers that are not
//!      backed by `gpui::list` (e.g. mixed-layout pages like Home).
//!    - Offscreen slots skip building, laying out, prepainting, and painting
//!      their children, reserving their last exact measured height (or an
//!      estimated height before first visibility) so scrolling never jumps.
//!    - Entering the viewport mounts children dynamically with a smooth reveal.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use gpui_kit::*;

use super::motion::{self, SpringValue};
use super::widgets::sz;

/// Row zero is the header. Keep the first visible card in the top row.
pub(super) fn reflow_grid(list: &ListState, old_cols: usize, cols: usize, rows: usize) {
    let mut top = list.logical_scroll_top();
    if top.item_ix > 0 {
        top.item_ix = (1 + (top.item_ix - 1) * old_cols / cols).min(rows - 1);
    }
    list.splice(1..list.item_count(), rows - 1);
    list.scroll_to(top);
}

/// Default vertical travel (design px) for a dynamic entrance reveal.
const DEFAULT_REVEAL_OFFSET: f32 = 10.;
/// Default entrance duration.
const REVEAL_DURATION: Duration = Duration::from_millis(210);
/// Critically damped spring angular frequency for FLIP position glide.
const GLIDE_RESPONSE: f32 = 28.;
/// Ignore position deltas smaller than half a logical pixel.
const GLIDE_EPSILON: f32 = 0.5;
/// Clamp single-frame FLIP deltas so route teleports don't fly across the screen.
const GLIDE_MAX_DELTA: f32 = 420.;
/// Only treat consecutive frames within this window as a continuous FLIP move.
const FLIP_CONTINUITY_WINDOW: Duration = Duration::from_millis(180);
/// Prune unused state entries after this idle duration to prevent unbounded growth.
const PRUNE_AFTER: Duration = Duration::from_secs(12);
/// Run periodic pruning at most once every N seconds.
const PRUNE_INTERVAL: Duration = Duration::from_secs(4);
/// Default vertical overscan (design px) for [`LazySlot`] viewport mounting.
const DEFAULT_OVERSCAN: f32 = 280.;

/// Which axes participate in automatic FLIP position gliding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlideAxis {
    None,
    /// Track horizontal moves only (safe inside `gpui::list`).
    Horizontal,
    /// Track both X and Y moves (scroll-invariant inside `overflow_y_scroll`).
    Both,
}

#[derive(Clone, Copy, Debug)]
struct DynamicConfig {
    reveal: bool,
    reveal_offset: f32,
    reveal_duration: Duration,
    glide: GlideAxis,
}

impl Default for DynamicConfig {
    fn default() -> Self {
        Self {
            reveal: true,
            reveal_offset: DEFAULT_REVEAL_OFFSET,
            reveal_duration: REVEAL_DURATION,
            glide: GlideAxis::None,
        }
    }
}

struct ElementMotionState {
    reveal_started: Option<Instant>,
    last_origin: Option<Point<Pixels>>,
    last_grid: Option<(Pixels, usize)>,
    last_seen: Instant,
    spring_x: SpringValue,
    spring_y: SpringValue,
    /// Remaining visual offset (in logical px) being driven back to 0.
    offset_x: f32,
    offset_y: f32,
}

impl ElementMotionState {
    fn new(now: Instant, reveal: bool) -> Self {
        Self {
            reveal_started: reveal.then_some(now),
            last_origin: None,
            last_grid: None,
            last_seen: now,
            spring_x: SpringValue::critically_damped(GLIDE_RESPONSE),
            spring_y: SpringValue::critically_damped(GLIDE_RESPONSE),
            offset_x: 0.,
            offset_y: 0.,
        }
    }

    fn reveal_progress(&self, now: Instant, duration: Duration, reduced: bool) -> f32 {
        if reduced {
            return 1.;
        }
        let Some(start) = self.reveal_started else {
            return 1.;
        };
        let dur = duration.as_secs_f32();
        if dur <= 0. {
            return 1.;
        }
        let raw = (now.saturating_duration_since(start).as_secs_f32() / dur).clamp(0., 1.);
        motion::out_cubic(raw)
    }

    fn is_revealing(&self, now: Instant, duration: Duration, reduced: bool) -> bool {
        !reduced
            && self
                .reveal_started
                .is_some_and(|start| now.saturating_duration_since(start) < duration)
    }
}

struct LazySlotState {
    visible: bool,
    measured_height: Option<Pixels>,
    last_estimate: Pixels,
    reveal_started: Option<Instant>,
    last_seen: Instant,
}

impl LazySlotState {
    fn new(estimate: Pixels, initially_visible: bool, now: Instant) -> Self {
        Self {
            visible: initially_visible,
            measured_height: None,
            last_estimate: estimate,
            reveal_started: initially_visible.then_some(now),
            last_seen: now,
        }
    }

    fn effective_height(&mut self, estimate: Pixels) -> Pixels {
        // If caller's estimate changed significantly (e.g. window resized / column
        // count changed), drop the stale measurement so the placeholder tracks the
        // new layout cleanly.
        if (self.last_estimate - estimate).abs() > px(1.) {
            self.last_estimate = estimate;
            self.measured_height = None;
        }
        self.measured_height.unwrap_or(estimate)
    }
}

struct DynamicStore {
    elements: HashMap<u64, ElementMotionState>,
    slots: HashMap<u64, LazySlotState>,
    last_prune: Instant,
}

impl DynamicStore {
    fn new() -> Self {
        Self {
            elements: HashMap::new(),
            slots: HashMap::new(),
            last_prune: Instant::now(),
        }
    }

    fn maybe_prune(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last_prune) < PRUNE_INTERVAL {
            return;
        }
        self.last_prune = now;
        self.elements
            .retain(|_, st| now.saturating_duration_since(st.last_seen) < PRUNE_AFTER);
        self.slots
            .retain(|_, st| now.saturating_duration_since(st.last_seen) < PRUNE_AFTER);
    }
}

thread_local! {
    static STORE: RefCell<DynamicStore> = RefCell::new(DynamicStore::new());
}

fn state_key(window: &Window, id: &ElementId) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    window.window_handle().window_id().hash(&mut h);
    id.hash(&mut h);
    h.finish()
}

/// Extension methods adding zero-reflow dynamic entrance and FLIP position
/// gliding to any styled GPUI element (`div()`, `v_flex()`, `h_flex()`, etc.).
pub trait DynamicExt: Styled + IntoElement + Sized {
    /// Smoothly fade and glide this element in when it first appears, without
    /// altering Taffy layout geometry.
    fn dynamic_reveal(self, id: impl Into<ElementId>) -> DynamicElement<Self> {
        DynamicElement {
            id: id.into(),
            child: Some(self),
            any: None,
            config: DynamicConfig {
                reveal: true,
                glide: GlideAxis::None,
                ..DynamicConfig::default()
            },
        }
    }

    /// Smoothly fade in on first appearance AND glide smoothly in 2D whenever
    /// its scroll-invariant layout position changes (e.g. window resize,
    /// filter change, sibling insert/remove).
    ///
    /// Safe inside normal flow and `overflow_y_scroll` containers.
    fn dynamic_motion(self, id: impl Into<ElementId>) -> DynamicElement<Self> {
        DynamicElement {
            id: id.into(),
            child: Some(self),
            any: None,
            config: DynamicConfig {
                reveal: true,
                glide: GlideAxis::Both,
                ..DynamicConfig::default()
            },
        }
    }

    /// Smoothly glide in 2D whenever its layout position changes, without an
    /// initial entrance fade/slide.
    #[allow(dead_code)]
    fn dynamic_glide(self, id: impl Into<ElementId>) -> DynamicElement<Self> {
        DynamicElement {
            id: id.into(),
            child: Some(self),
            any: None,
            config: DynamicConfig {
                reveal: false,
                glide: GlideAxis::Both,
                ..DynamicConfig::default()
            },
        }
    }

    /// Reveal on entrance + horizontal-only FLIP glide. Designed for cards
    /// inside `gpui::list` grids so column reflows glide smoothly without
    /// interfering with vertical virtualized scrolling.
    fn dynamic_grid_item(self, id: impl Into<ElementId>) -> DynamicElement<Self> {
        DynamicElement {
            id: id.into(),
            child: Some(self),
            any: None,
            config: DynamicConfig {
                reveal: true,
                glide: GlideAxis::Horizontal,
                ..DynamicConfig::default()
            },
        }
    }
}

impl<T: Styled + IntoElement + Sized> DynamicExt for T {}

/// Wraps a styled element with zero-reflow dynamic reveal and/or FLIP glide.
pub struct DynamicElement<E: Styled + IntoElement> {
    id: ElementId,
    child: Option<E>,
    any: Option<AnyElement>,
    config: DynamicConfig,
}

impl<E: Styled + IntoElement> DynamicElement<E> {
    /// Customize the vertical entrance slide distance (design px).
    #[allow(dead_code)]
    pub fn reveal_offset(mut self, offset: f32) -> Self {
        self.config.reveal_offset = offset;
        self
    }

    /// Customize the entrance reveal duration.
    #[allow(dead_code)]
    pub fn reveal_duration(mut self, duration: Duration) -> Self {
        self.config.reveal_duration = duration;
        self
    }
}

impl<E: Styled + IntoElement + 'static> Element for DynamicElement<E> {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
        let mut child = self.child.take().expect("DynamicElement laid out once");
        let now = Instant::now();
        let reduced = motion::reduced_motion();
        let key = state_key(window, &self.id);

        let alpha = STORE.with(|store| {
            let mut store = store.borrow_mut();
            store.maybe_prune(now);
            let entry = store
                .elements
                .entry(key)
                .or_insert_with(|| ElementMotionState::new(now, self.config.reveal));
            entry.reveal_progress(now, self.config.reveal_duration, reduced)
        });

        if alpha < 0.999 {
            let base = child.style().opacity.unwrap_or(1.);
            child.style().opacity = Some(base * alpha);
        }

        let mut any = child.into_any_element();
        let layout_id = any.request_layout(window, cx);
        self.any = Some(any);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let now = Instant::now();
        let reduced = motion::reduced_motion();
        let key = state_key(window, &self.id);
        // Subtract the accumulated scroll offset so scrolling an `overflow_y_scroll`
        // container does not look like a layout move.
        let logical_origin = bounds.origin - window.element_offset();

        let (offset, keep_animating) = STORE.with(|store| {
            let mut store = store.borrow_mut();
            let entry = store
                .elements
                .entry(key)
                .or_insert_with(|| ElementMotionState::new(now, self.config.reveal));

            let grid = (
                window.viewport_size().width,
                super::home::grid_metrics(window).0,
            );
            let resizing = entry.last_grid.is_some_and(|old| old.0 != grid.0);
            let reflow = entry.last_grid.is_some_and(|old| old.1 != grid.1);
            entry.last_grid = Some(grid);
            let was_continuous =
                now.saturating_duration_since(entry.last_seen) <= FLIP_CONTINUITY_WINDOW;

            if self.config.glide != GlideAxis::None
                && !reduced
                && was_continuous
                && (!resizing || reflow)
                && let Some(prev) = entry.last_origin
            {
                let dx = (prev.x - logical_origin.x).as_f32();
                let dy = if self.config.glide == GlideAxis::Both || reflow {
                    (prev.y - logical_origin.y).as_f32()
                } else {
                    0.
                };
                if dx.abs() > GLIDE_EPSILON && dx.abs() <= GLIDE_MAX_DELTA {
                    entry.offset_x = (entry.offset_x + dx).clamp(-GLIDE_MAX_DELTA, GLIDE_MAX_DELTA);
                    entry.spring_x = SpringValue::critically_damped(GLIDE_RESPONSE);
                    entry.spring_x.snap_to(entry.offset_x);
                }
                if dy.abs() > GLIDE_EPSILON && dy.abs() <= GLIDE_MAX_DELTA {
                    entry.offset_y = (entry.offset_y + dy).clamp(-GLIDE_MAX_DELTA, GLIDE_MAX_DELTA);
                    entry.spring_y = SpringValue::critically_damped(GLIDE_RESPONSE);
                    entry.spring_y.snap_to(entry.offset_y);
                }
            } else if reduced || !was_continuous {
                entry.offset_x = 0.;
                entry.offset_y = 0.;
                entry.spring_x.snap_to(0.);
                entry.spring_y.snap_to(0.);
            }

            entry.last_origin = Some(logical_origin);
            entry.last_seen = now;

            // Advance FLIP springs toward 0.
            let mut glide_moving = false;
            if entry.offset_x.abs() > 0.05 || entry.spring_x.is_moving() {
                entry.offset_x = entry.spring_x.sample(0., window);
                if entry.offset_x.abs() < 0.15 && !entry.spring_x.is_moving() {
                    entry.offset_x = 0.;
                } else {
                    glide_moving = true;
                }
            }
            if entry.offset_y.abs() > 0.05 || entry.spring_y.is_moving() {
                entry.offset_y = entry.spring_y.sample(0., window);
                if entry.offset_y.abs() < 0.15 && !entry.spring_y.is_moving() {
                    entry.offset_y = 0.;
                } else {
                    glide_moving = true;
                }
            }

            let reveal_t = entry.reveal_progress(now, self.config.reveal_duration, reduced);
            let reveal_dy = if self.config.reveal && reveal_t < 1. {
                sz(self.config.reveal_offset * (1. - reveal_t)).as_f32()
            } else {
                0.
            };
            let revealing = entry.is_revealing(now, self.config.reveal_duration, reduced);

            (
                point(px(entry.offset_x), px(entry.offset_y + reveal_dy)),
                revealing || glide_moving,
            )
        });

        if keep_animating {
            window.request_animation_frame();
        }

        if let Some(any) = self.any.as_mut() {
            if offset.is_zero() {
                any.prepaint(window, cx);
            } else {
                window.with_element_offset(offset, |window| any.prepaint(window, cx));
            }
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
        if let Some(any) = self.any.as_mut() {
            any.paint(window, cx);
        }
    }
}

/// Viewport-aware lazy container that only builds, lays out, and paints its
/// heavy child when intersecting the visible window viewport (plus overscan).
///
/// Offscreen slots keep their exact last-measured pixel height so scrolling
/// never jumps or reflows neighboring sections.
pub fn lazy_slot(
    id: impl Into<ElementId>,
    estimated_height: Pixels,
    build: impl FnOnce(&mut Window, &mut App) -> AnyElement + 'static,
) -> LazySlot {
    LazySlot {
        id: id.into(),
        estimated_height: estimated_height.max(px(1.)),
        overscan: sz(DEFAULT_OVERSCAN),
        initially_visible: false,
        build: Some(Box::new(build)),
        child: None,
    }
}

type SlotBuilder = Box<dyn FnOnce(&mut Window, &mut App) -> AnyElement>;

pub struct LazySlot {
    id: ElementId,
    estimated_height: Pixels,
    overscan: Pixels,
    initially_visible: bool,
    build: Option<SlotBuilder>,
    child: Option<AnyElement>,
}

impl LazySlot {
    /// Hint that this slot is likely above the fold on first render so it
    /// mounts immediately on frame 1 without waiting for a visibility probe.
    pub fn initially_visible(mut self, visible: bool) -> Self {
        self.initially_visible = visible;
        self
    }

    /// Override the viewport overscan margin.
    #[allow(dead_code)]
    pub fn overscan(mut self, overscan: Pixels) -> Self {
        self.overscan = overscan;
        self
    }
}

fn intersects_viewport(bounds: Bounds<Pixels>, viewport: Size<Pixels>, overscan: Pixels) -> bool {
    let top = bounds.origin.y;
    let bottom = bounds.origin.y + bounds.size.height;
    bottom >= -overscan && top <= viewport.height + overscan
}

impl Element for LazySlot {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
        let now = Instant::now();
        let reduced = motion::reduced_motion();
        let key = state_key(window, &self.id);

        let (visible, placeholder_h, reveal_alpha) = STORE.with(|store| {
            let mut store = store.borrow_mut();
            store.maybe_prune(now);
            let slot = store.slots.entry(key).or_insert_with(|| {
                LazySlotState::new(self.estimated_height, self.initially_visible, now)
            });
            slot.last_seen = now;
            let h = slot.effective_height(self.estimated_height);
            let alpha = if reduced {
                1.
            } else if let Some(start) = slot.reveal_started {
                let raw = (now.saturating_duration_since(start).as_secs_f32()
                    / REVEAL_DURATION.as_secs_f32())
                .clamp(0., 1.);
                motion::out_cubic(raw)
            } else {
                1.
            };
            (slot.visible, h, alpha)
        });

        if visible && let Some(build) = self.build.take() {
            let built = build(window, cx);
            let mut el = if reveal_alpha < 0.999 {
                div()
                    .w_full()
                    .opacity(reveal_alpha)
                    .child(built)
                    .into_any_element()
            } else {
                built
            };
            let layout_id = el.request_layout(window, cx);
            self.child = Some(el);
            return (layout_id, ());
        }

        // Offscreen: reserve a bare fixed-height placeholder with zero children.
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = placeholder_h.into();
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let now = Instant::now();
        let reduced = motion::reduced_motion();
        let key = state_key(window, &self.id);
        let in_view = intersects_viewport(bounds, window.viewport_size(), self.overscan);

        let (reveal_dy, need_frame) = STORE.with(|store| {
            let mut store = store.borrow_mut();
            let slot = store.slots.entry(key).or_insert_with(|| {
                LazySlotState::new(self.estimated_height, self.initially_visible, now)
            });
            slot.last_seen = now;

            if in_view {
                if self.child.is_some() {
                    if bounds.size.height > px(1.) {
                        slot.measured_height = Some(bounds.size.height);
                    }
                    let t = if reduced {
                        1.
                    } else if let Some(start) = slot.reveal_started {
                        let raw = (now.saturating_duration_since(start).as_secs_f32()
                            / REVEAL_DURATION.as_secs_f32())
                        .clamp(0., 1.);
                        motion::out_cubic(raw)
                    } else {
                        1.
                    };
                    let dy = if t < 1. {
                        sz(DEFAULT_REVEAL_OFFSET * (1. - t))
                    } else {
                        px(0.)
                    };
                    (dy, t < 1.)
                } else {
                    // Just scrolled into view: mount on the next frame with a reveal.
                    slot.visible = true;
                    slot.reveal_started = Some(now);
                    (px(0.), true)
                }
            } else {
                // Scrolled out of view: unmount children on the next frame while
                // keeping `measured_height` so layout never shifts.
                slot.visible = false;
                (px(0.), false)
            }
        });

        if need_frame {
            window.request_animation_frame();
        }

        if let Some(child) = self.child.as_mut() {
            if reveal_dy == px(0.) {
                child.prepaint(window, cx);
            } else {
                window.with_element_offset(point(px(0.), reveal_dy), |window| {
                    child.prepaint(window, cx)
                });
            }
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
        if let Some(child) = self.child.as_mut() {
            child.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ElementMotionState, LazySlotState, REVEAL_DURATION, intersects_viewport};
    use gpui_kit::{Bounds, point, px, size};
    use std::time::{Duration, Instant};

    #[test]
    fn reflow_keeps_visible_card_and_partial_scroll() {
        use super::{ListAlignment, ListState, reflow_grid};
        let list = ListState::new(21, ListAlignment::Top, px(300.));
        let mut initial = list.logical_scroll_top();
        initial.item_ix = 9;
        initial.offset_in_item = px(22.);
        list.scroll_to(initial);
        reflow_grid(&list, 5, 6, 18);
        let top = list.logical_scroll_top();
        assert_eq!(top.item_ix, 7);
        assert_eq!(top.offset_in_item, px(22.));
        assert_eq!(list.item_count(), 18);
    }

    #[test]
    fn reveal_progress_respects_reduced_motion_and_completes() {
        let t0 = Instant::now();
        let st = ElementMotionState::new(t0, true);
        assert_eq!(st.reveal_progress(t0, REVEAL_DURATION, true), 1.);
        assert!(st.reveal_progress(t0, REVEAL_DURATION, false) < 0.01);
        assert!(st.is_revealing(t0, REVEAL_DURATION, false));
        let done = t0 + REVEAL_DURATION + Duration::from_millis(10);
        assert_eq!(st.reveal_progress(done, REVEAL_DURATION, false), 1.);
        assert!(!st.is_revealing(done, REVEAL_DURATION, false));
    }

    #[test]
    fn lazy_slot_preserves_measured_height_until_estimate_changes() {
        let now = Instant::now();
        let mut slot = LazySlotState::new(px(300.), false, now);
        assert_eq!(slot.effective_height(px(300.)), px(300.));
        slot.measured_height = Some(px(412.));
        assert_eq!(slot.effective_height(px(300.)), px(412.));
        // Resize changes estimate -> drops stale measurement.
        assert_eq!(slot.effective_height(px(520.)), px(520.));
        assert!(slot.measured_height.is_none());
    }

    #[test]
    fn viewport_intersection_uses_overscan() {
        let vp = size(px(1200.), px(800.));
        let overscan = px(200.);
        // Just below viewport but within overscan.
        assert!(intersects_viewport(
            Bounds::new(point(px(0.), px(950.)), size(px(1200.), px(300.))),
            vp,
            overscan,
        ));
        // Far below viewport.
        assert!(!intersects_viewport(
            Bounds::new(point(px(0.), px(1050.)), size(px(1200.), px(300.))),
            vp,
            overscan,
        ));
        // Far above viewport.
        assert!(!intersects_viewport(
            Bounds::new(point(px(0.), px(-600.)), size(px(1200.), px(300.))),
            vp,
            overscan,
        ));
    }
}
