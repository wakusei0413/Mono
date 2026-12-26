use crate::Command;
use anyhow::{Context, Result, bail};
use mono_core::{
    MusicProvider, ProviderId, SearchKind, SearchResults, Track, TrackKey, platform::register,
    storage,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, LazyLock, Mutex},
};
/// A platform that is compiled into the app instead of being a plugin.
struct BuiltIn {
    manifest: &'static str,
    new: fn() -> Arc<dyn MusicProvider>,
    /// Off: the code is there, but the platform isn't offered yet.
    enabled: bool,
}

const BUILT_IN: [BuiltIn; 4] = [
    BuiltIn {
        manifest: mono_provider_qqmusic::MANIFEST,
        new: || Arc::new(mono_provider_qqmusic::QqMusicProvider::new()),
        enabled: false,
    },
    BuiltIn {
        manifest: mono_provider_ytmusic::MANIFEST,
        new: || Arc::new(mono_provider_ytmusic::YouTubeMusicProvider::new()),
        enabled: false,
    },
    BuiltIn {
        manifest: mono_provider_spotify::MANIFEST,
        new: || Arc::new(mono_provider_spotify::SpotifyProvider::new()),
        enabled: false,
    },
    BuiltIn {
        manifest: mono_provider_applemusic::MANIFEST,
        new: || Arc::new(mono_provider_applemusic::AppleMusicProvider::new()),
        enabled: false,
    },
];

type New = fn() -> Arc<dyn MusicProvider>;

/// The built-in platforms by id, after making all platforms known. Everything
/// that asks for the available platforms has to come through here first.
fn built_in() -> &'static [(ProviderId, New)] {
    static KNOWN: LazyLock<Vec<(ProviderId, New)>> = LazyLock::new(|| {
        let mut known = Vec::new();
        for platform in &BUILT_IN {
            let manifest = serde_json::from_str(platform.manifest).expect("a valid plugin.json");
            let id = register(manifest, platform.enabled).expect("a new platform");
            known.push((id, platform.new));
        }
        for platform in mono_plugin_host::platforms() {
            if register(platform.clone(), true).is_none() {
                log::error!("there already is a platform {:?}", platform.id);
            }
        }
        known
    });
    &KNOWN
}

/// Make the platforms known ([`ProviderId::all_enabled`]).
pub fn init() {
    built_in();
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
    let built_in = built_in();
    if id == ProviderId::LOCAL || !id.enabled() {
        return None;
    }
    let client: Arc<dyn MusicProvider> = match built_in.iter().find(|(known, _)| *known == id) {
        Some((_, new)) => new(),
        None => match mono_plugin_host::open(id.key()) {
            Ok(plugin) => Arc::new(plugin),
            Err(e) => {
                log::error!("the {} plugin does not start: {e:#}", id.key());
                return None;
            }
        },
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
