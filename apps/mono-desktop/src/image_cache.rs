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

/// Decoded-bytes budget (RGBA). Cover art is requested at display size, so a
/// grid card is ~1 MB and a list thumbnail ~30 KB.
const BUDGET_BYTES: usize = 32 * 1024 * 1024;
/// Images used this recently are never evicted (they are on screen).
const KEEP_RECENT: Duration = Duration::from_millis(400);

struct Entry {
    item: ImageCacheItem,
    last_used: Instant,
    bytes: usize,
}

pub struct LruImageCache {
    entries: HashMap<u64, Entry>,
    total: usize,
    eviction_scheduled: bool,
    this: WeakEntity<Self>,
    /// Images decoded so far (for debug stats).
    loaded: usize,
}

impl LruImageCache {
    pub fn new(cx: &mut App) -> Entity<Self> {
        let cache = cx.new(|cx| Self {
            entries: HashMap::new(),
            total: 0,
            eviction_scheduled: false,
            this: cx.weak_entity(),
            loaded: 0,
        });
        cx.observe_release(&cache, |cache, cx| {
            for (_, e) in cache.entries.drain() {
                if let Some(Ok(image)) = e.item.get() {
                    cx.drop_image(image, None);
                }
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

    fn size_of(image: &RenderImage) -> usize {
        let s = image.size(0);
        (s.width.0.max(0) as usize) * (s.height.0.max(0) as usize) * 4
    }

    fn evict(&mut self, window: &mut Window, cx: &mut App) {
        self.eviction_scheduled = false;
        if self.total <= BUDGET_BYTES {
            return;
        }
        let now = Instant::now();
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
                self.total -= e.bytes;
                evicted += 1;
                if let Some(Ok(image)) = e.item.get() {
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
