//! Debounced filesystem watcher for local music folders.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use parking_lot::Mutex;

const DEBOUNCE: Duration = Duration::from_millis(1200);

pub struct FolderWatcher {
    watcher: Option<RecommendedWatcher>,
    watched: Vec<PathBuf>,
    dirty_since: Arc<Mutex<Option<Instant>>>,
}

impl Default for FolderWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl FolderWatcher {
    pub fn new() -> Self {
        let dirty_since = Arc::new(Mutex::new(None));
        let flag = dirty_since.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(ev) = res {
                use notify::EventKind;
                if matches!(
                    ev.kind,
                    EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_)
                ) {
                    *flag.lock() = Some(Instant::now());
                }
            }
        })
        .map_err(|e| log::warn!("local folder watcher init failed: {e}"))
        .ok();
        Self {
            watcher,
            watched: Vec::new(),
            dirty_since,
        }
    }

    pub fn sync_folders(&mut self, folders: &[PathBuf]) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        for old in &self.watched {
            if !folders.contains(old) {
                let _ = watcher.unwatch(old);
            }
        }
        let mut next_watched = Vec::with_capacity(folders.len());
        for folder in folders {
            if self.watched.contains(folder) {
                next_watched.push(folder.clone());
                continue;
            }
            if !folder.is_dir() {
                continue;
            }
            match watcher.watch(folder, RecursiveMode::Recursive) {
                Ok(()) => next_watched.push(folder.clone()),
                Err(e) => log::warn!("watch {} failed: {e}", folder.display()),
            }
        }
        self.watched = next_watched;
    }

    /// Returns `true` once filesystem activity has settled past the debounce
    /// window, and clears the pending dirty flag.
    pub fn take_ready(&self) -> bool {
        let mut guard = self.dirty_since.lock();
        if let Some(t) = *guard
            && t.elapsed() >= DEBOUNCE
        {
            *guard = None;
            return true;
        }
        false
    }
}
