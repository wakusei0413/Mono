use crate::Command;
use anyhow::{Context, Result, bail};
use mono_core::{MusicProvider, ProviderId, SearchKind, SearchResults, Track, TrackKey, storage};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
pub fn client(id: ProviderId) -> Option<Arc<dyn MusicProvider>> {
    if !id.enabled() {
        return None;
    }
    Some(match id {
        ProviderId::NetEase => Arc::new(netease()),
        ProviderId::QqMusic => Arc::new(mono_provider_qqmusic::QqMusicProvider::new()),
        ProviderId::YouTubeMusic => Arc::new(mono_provider_ytmusic::YouTubeMusicProvider::new()),
        ProviderId::Spotify => Arc::new(mono_provider_spotify::SpotifyProvider::new()),
        ProviderId::AppleMusic => Arc::new(mono_provider_applemusic::AppleMusicProvider::new()),
        ProviderId::Bilibili => Arc::new(mono_provider_bilibili::BilibiliProvider::new()),
        ProviderId::Local => return None,
    })
}

/// NetEase takes a device id it never saw for a new device and asks for a
/// verification sooner, so keep the first one instead of a random one per start.
fn netease() -> mono_provider_netease::NetEaseProvider {
    const FILE: &str = "netease-device.json";
    let provider = mono_provider_netease::NetEaseProvider::new();
    if cfg!(test) {
        return provider;
    }
    if let Some(device) = storage::load::<String>(FILE) {
        provider.import_session(&device);
    } else if let Some(device) = provider.export_session() {
        // A fresh client holds nothing but its device cookies.
        if let Err(e) = storage::save(FILE, &device) {
            log::warn!("cannot save the NetEase device id: {e}");
        }
    }
    provider
}

pub fn provider(key: &str) -> Result<ProviderId> {
    ProviderId::from_enabled_key(key)
        .filter(|id| *id != ProviderId::Local)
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
    ProviderId::ENABLED
        .into_iter()
        .filter(|id| *id != ProviderId::Local)
        .map(ProviderId::key)
        .collect()
}
