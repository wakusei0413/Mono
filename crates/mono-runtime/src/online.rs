use crate::Command;
use anyhow::{Context, Result, bail};
use mono_core::{
    MusicProvider, ProviderId, SearchKind, SearchResults, Track, TrackKey,
    platform::{disable, register},
    storage,
};
use mono_plugin_host::Kind;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Once},
};

/// Bring the known platforms in line with the plugins. Plugins that were
/// changed are used from the next [`client`] on.
pub fn refresh() {
    let mut offered = vec![ProviderId::LOCAL];
    for plugin in mono_plugin_host::list() {
        if plugin.manifest.kind != Kind::Provider {
            continue;
        }
        match register(plugin.manifest.platform.clone(), plugin.active()) {
            Some(id) => offered.push(id),
            None => log::error!("invalid platform {:?}", plugin.id()),
        }
    }
    // Register the built-in experimental LX Music provider (zero-config, login-free).
    if let Some(id) = register(mono_lx_source::platform_descriptor(), true) {
        offered.push(id);
    }
    // Deleted ones lend their name to what the library still has of them.
    for plugin in mono_plugin_host::available() {
        register(plugin.platform, false);
    }
    for id in ProviderId::all_enabled() {
        if !offered.contains(&id) {
            disable(id);
        }
    }
}

/// Make the platforms known ([`ProviderId::all_enabled`]).
/// Everything that asks for the available platforms has to come through here
/// first.
pub fn init() {
    static KNOWN: Once = Once::new();
    KNOWN.call_once(|| {
        #[cfg(test)]
        {
            // The same one every time, but without what the last run decided.
            let dir = std::env::temp_dir().join("mono-test-plugins");
            let _ = std::fs::remove_file(dir.join("plugins.json"));
            mono_plugin_host::setup(dir, mono_plugin_host::Packages::built());
        }
        refresh();
    });
}

/// The online platforms of this app, in display order.
pub fn platforms() -> Vec<ProviderId> {
    init();
    let mut all = ProviderId::all_enabled();
    all.retain(|id| *id != ProviderId::LOCAL);
    all
}

/// The platform to start with: the first with a home page.
pub fn default_platform() -> ProviderId {
    platforms().first().copied().unwrap_or(ProviderId::LOCAL)
}

/// A new client, `None` for local files, platforms that aren't offered and
/// plugins that don't start (which is logged).
pub fn client(id: ProviderId) -> Option<Arc<dyn MusicProvider>> {
    init();
    if id == ProviderId::LOCAL || !id.enabled() {
        return None;
    }
    if id == mono_lx_source::PROVIDER_ID {
        return Some(Arc::new(mono_lx_source::LxMusicProvider::new()));
    }
    let client: Arc<dyn MusicProvider> = match mono_plugin_host::open(id.key()) {
        Ok(plugin) => Arc::new(plugin),
        Err(e) => {
            log::error!("the {} plugin does not start: {e:#}", id.key());
            return None;
        }
    };
    if !cfg!(test) {
        keep_device(id, &*client);
    }
    Some(client)
}

fn device_file(id: ProviderId) -> String {
    format!("{}-device.json", id.key())
}

/// A platform takes a device it never saw for a new one and asks for a
/// verification sooner, so all clients stay on the first one.
fn keep_device(id: ProviderId, client: &dyn MusicProvider) {
    if client.device().is_none() {
        return;
    }
    match storage::load::<String>(&device_file(id)) {
        Some(device) => client.import_session(&device),
        None => save_device(id, client),
    }
}

fn save_device(id: ProviderId, client: &dyn MusicProvider) {
    if let Some(device) = client.device()
        && let Err(e) = storage::save(&device_file(id), &device)
    {
        log::warn!("cannot save the {} device: {e}", id.key());
    }
}

/// Keep using the device an account was signed in on: a session taken over from
/// a computer stays on that computer for the platform, also after signing in
/// again.
pub fn adopt_device(id: ProviderId, session: &str) {
    if let Some(client) = client(id) {
        client.import_session(session);
        save_device(id, &*client);
    }
}

pub fn provider(key: &str) -> Result<ProviderId> {
    init();
    ProviderId::from_enabled_key(key)
        .filter(|id| *id != ProviderId::LOCAL)
        .context("unknown online provider; run providers")
}

pub fn play(reference: &str) -> Result<Command> {
    let (key, id) = reference.split_once(':').context("expected provider:id")?;
    Ok(Command::Online(TrackKey {
        provider: provider(key)?,
        id: id.into(),
    }))
}

#[derive(Default)]
pub(crate) struct Catalog {
    recent: Mutex<VecDeque<Track>>,
}
impl Catalog {
    pub async fn search(
        &self,
        provider: Arc<dyn MusicProvider>,
        query: &str,
        limit: u32,
    ) -> Result<Value> {
        let id = provider.id();
        let page = provider
            .search(query.trim(), SearchKind::Tracks, 0, limit)
            .await
            .context("provider search failed; check network and guest access")?;
        let SearchResults::Tracks(tracks) = page.results else {
            bail!("expected track results")
        };
        let mut recent = self.recent.lock().unwrap();
        let mut items = vec![];
        for t in tracks
            .into_iter()
            .filter(|t| t.key.provider == id)
            .take(limit as usize)
        {
            items.push(json!({"ref":format!("{}:{}",id.key(),t.id()),"name":t.name,"artist":t.artist_names(),"album":t.album.name,"duration_ms":t.duration_ms,"vip":t.vip}));
            recent.push_front(t);
        }
        recent.truncate(512);
        Ok(json!({"provider":id.key(),"total":page.total,"tracks":items}))
    }

    pub fn resolve(&self, key: TrackKey) -> Track {
        self.recent
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.key == key)
            .cloned()
            .unwrap_or_else(|| Track {
                name: format!("{}:{}", key.provider.key(), key.id),
                key,
                alias: None,
                artists: vec![],
                album: Default::default(),
                duration_ms: 0,
                vip: false,
            })
    }
}
pub fn keys() -> Vec<&'static str> {
    platforms().into_iter().map(ProviderId::key).collect()
}
