//! A bounded image cache for cover art.
//!
//! GPUI's default `img(uri)` path keeps every decoded image (CPU bytes plus a
//! GPU atlas tile) for the life of the app, so browsing grows memory without
//! limit. This cache tracks decoded size and evicts least-recently-used images
//! once over budget, freeing their GPU textures as well.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;

/// Decoded-bytes budget (RGBA). Each decoded image also occupies roughly the
/// same space in the GPU atlas, so 16 MiB CPU caps total image memory around
/// ~32 MiB while comfortably holding visible grids, lists, and prefetched covers.
const BUDGET_BYTES: usize = 16 * 1024 * 1024;
/// Images used this recently are never evicted (they are on screen).
const KEEP_RECENT: Duration = Duration::from_millis(400);
/// Failed or never-decoded placeholder entries older than this are pruned.
const STALE_EMPTY_AGE: Duration = Duration::from_secs(60);

struct Entry {
    item: ImageCacheItem,
    last_used: Instant,
    bytes: usize,
    first_shown: Option<Instant>,
}

pub struct LruImageCache {
    pub(crate) resizing: bool,
    entries: HashMap<u64, Entry>,
    /// Maps a canonical (un-resized) cover URL hash to the latest decoded
    /// `entries` key for that cover, so crossing a resolution bucket keeps
    /// showing the existing decoded image instead of flashing blank.
    by_canonical: HashMap<u64, u64>,
    total: usize,
    eviction_scheduled: bool,
    this: WeakEntity<Self>,
    /// Images decoded so far (for debug stats).
    loaded: usize,
}

// All windows share the main cover cache. Keep the same lifetime for
// transition state as for the decoded image, including eviction.
struct CoverCache(WeakEntity<LruImageCache>);
impl Global for CoverCache {}

fn fade_opacity(elapsed: Duration) -> f32 {
    let t = (elapsed.as_secs_f32() / 0.2).min(1.);
    t * t * (3. - 2. * t)
}

impl LruImageCache {
    pub fn artwork(
        resource: &Resource,
        canonical_key: Option<u64>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<(Arc<RenderImage>, f32), ImageCacheError>> {
        let cache = cx.global::<CoverCache>().0.upgrade()?;
        cache.update(cx, |cache, cx| {
            let key = hash(resource);
            let previous = canonical_key
                .and_then(|ck| cache.by_canonical.get(&ck).copied())
                .filter(|prev| *prev != key);
            if cache.resizing
                && !cache.entries.contains_key(&key)
                && let Some(image) = cache.fallback(previous)
            {
                return Some(Ok((image, 1.)));
            }
            match cache.load(resource, window, cx) {
                Some(Ok(image)) => {
                    let had_existing = previous.is_some();
                    if let Some(ck) = canonical_key {
                        cache.by_canonical.insert(ck, key);
                    }
                    let Some(entry) = cache.entries.get_mut(&key) else {
                        return Some(Ok((image, 1.)));
                    };
                    if had_existing || cache.resizing {
                        entry.first_shown = Some(Instant::now() - Duration::from_millis(200));
                        return Some(Ok((image, 1.)));
                    }
                    let start = entry.first_shown.get_or_insert_with(Instant::now);
                    Some(Ok((image, fade_opacity(start.elapsed()))))
                }
                Some(Err(err)) => Some(cache.fallback(previous).map(|img| (img, 1.)).ok_or(err)),
                None => cache.fallback(previous).map(|img| Ok((img, 1.))),
            }
        })
    }

    fn fallback(&mut self, key: Option<u64>) -> Option<Arc<RenderImage>> {
        let entry = self.entries.get_mut(&key?)?;
        let image = entry.item.get()?.ok()?;
        entry.last_used = Instant::now();
        Some(image)
    }

    pub fn new(cx: &mut App) -> Entity<Self> {
        let cache = cx.new(|cx| Self {
            resizing: false,
            entries: HashMap::new(),
            by_canonical: HashMap::new(),
            total: 0,
            eviction_scheduled: false,
            this: cx.weak_entity(),
            loaded: 0,
        });
        cx.set_global(CoverCache(cache.downgrade()));
        cx.observe_release(&cache, |cache, cx| {
            let to_drop: Vec<Arc<RenderImage>> = cache
                .entries
                .drain()
                .filter_map(|(_, e)| e.item.get().and_then(Result::ok))
                .collect();
            if !to_drop.is_empty() {
                cx.defer(move |cx| {
                    for image in to_drop {
                        cx.drop_image(image, None);
                    }
                });
            }
        })
        .detach();
        cache
    }

    /// Start (or keep) loading `resource` before any element shows it, so the
    /// first frame that does finds it decoded. Re-renders the current view
    /// once it is ready.
    pub fn prefetch(&mut self, resource: &Resource, window: &mut Window, cx: &mut App) {
        let _ = self.load(resource, window, cx);
    }

    /// Return the decoded image for `resource` if it has already finished loading.
    pub fn get(&self, resource: &Resource) -> Option<Arc<RenderImage>> {
        let entry = self.entries.get(&hash(resource))?;
        entry.item.get().and_then(Result::ok)
    }

    /// Aggressively drop decoded images and GPU atlas tiles when the main
    /// window is hidden to the tray or minimized. Pass any resources still
    /// shown in floating windows (e.g. Mini Player) in `keep`.
    pub fn trim_background(
        &mut self,
        keep: &[Resource],
        mut window: Option<&mut Window>,
        cx: &mut App,
    ) {
        let keep_keys: std::collections::HashSet<u64> = keep.iter().map(hash).collect();
        let before = self.total;
        let mut evicted = 0usize;
        let stale: Vec<u64> = self
            .entries
            .keys()
            .copied()
            .filter(|k| !keep_keys.contains(k))
            .collect();
        for key in stale {
            if let Some(e) = self.entries.remove(&key) {
                self.total = self.total.saturating_sub(e.bytes);
                evicted += 1;
                if let Some(Ok(image)) = e.item.get() {
                    cx.drop_image(image, window.as_deref_mut());
                }
            }
        }
        self.entries.shrink_to_fit();
        self.by_canonical
            .retain(|_, k| self.entries.contains_key(k));
        if evicted > 0 {
            log::debug!(
                "image cache background trim: evicted {evicted}, {} -> {} KB, {} kept",
                before / 1024,
                self.total / 1024,
                self.entries.len()
            );
        }
    }

    fn size_of(image: &RenderImage) -> usize {
        let s = image.size(0);
        (s.width.0.max(0) as usize) * (s.height.0.max(0) as usize) * 4
    }

    fn evict(&mut self, window: &mut Window, cx: &mut App) {
        self.eviction_scheduled = false;
        let now = Instant::now();
        // Prune old failed / zero-byte entries so the map cannot grow forever.
        self.entries
            .retain(|_, e| e.bytes > 0 || now.duration_since(e.last_used) <= STALE_EMPTY_AGE);
        if self.total <= BUDGET_BYTES {
            return;
        }
        let mut candidates: Vec<(u64, Instant)> = self
            .entries
            .iter()
            .filter(|(_, e)| now.duration_since(e.last_used) > KEEP_RECENT)
            .map(|(k, e)| (*k, e.last_used))
            .collect();
        candidates.sort_by_key(|(_, t)| *t);
        let before = self.total;
        let mut evicted = 0;
        for (key, _) in candidates {
            if self.total <= BUDGET_BYTES * 3 / 4 {
                break;
            }
            if let Some(e) = self.entries.remove(&key) {
                self.total = self.total.saturating_sub(e.bytes);
                evicted += 1;
                if let Some(Ok(image)) = e.item.get() {
                    // Drop from all windows' atlases, including the active `window`
                    // (which GPUI temporarily removes from `App.windows` during updates).
                    cx.drop_image(image, Some(window));
                }
            }
        }
        log::debug!(
            "image cache: evicted {evicted}, {} -> {} KB, {} images",
            before / 1024,
            self.total / 1024,
            self.entries.len()
        );
        self.by_canonical
            .retain(|_, k| self.entries.contains_key(k));
    }
}

impl ImageCache for LruImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let key = hash(resource);
        let now = Instant::now();
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            item: ImageCacheItem::new(resource, cx),
            last_used: now,
            bytes: 0,
            first_shown: None,
        });
        entry.last_used = now;
        let result = entry.item.use_image(window);
        // Account for the decoded size once the image is ready.
        if entry.bytes == 0
            && let Some(Ok(image)) = &result
        {
            entry.bytes = Self::size_of(image).max(1);
            self.total += entry.bytes;
            self.loaded += 1;
            if self.loaded.is_multiple_of(20) {
                log::debug!(
                    "image cache: {} images, {} KB decoded",
                    self.entries.len(),
                    self.total / 1024
                );
            }
        }
        // Evict after this frame has drawn, so images still being laid out in
        // the current pass are not dropped and immediately reloaded.
        if self.total > BUDGET_BYTES && !self.eviction_scheduled {
            self.eviction_scheduled = true;
            let this = self.this.clone();
            window.on_next_frame(move |window, cx| {
                let _ = this.update(cx, |cache, cx| cache.evict(window, cx));
            });
        }
        result
    }
}

#[cfg(test)]
mod fade_tests {
    use super::{Duration, fade_opacity};

    #[test]
    fn fade_finishes_and_stays_opaque() {
        let at = |ms| fade_opacity(Duration::from_millis(ms));
        assert_eq!(at(0), 0.);
        assert_eq!(at(100), 0.5);
        assert_eq!(at(200), 1.);
        assert_eq!(at(60_000), 1.);
        assert!((0..200).all(|ms| at(ms) <= at(ms + 1)));
    }
}
