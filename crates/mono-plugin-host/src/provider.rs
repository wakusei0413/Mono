//! A plugin as a [`MusicProvider`]. Methods and arguments go over by name;
//! the plugin's side is `mono_plugin::guest`.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result, bail, ensure};
use async_trait::async_trait;
use mono_core::*;
use mono_plugin::wire::{Described, Reply};
use parking_lot::Mutex;
use serde::{Serialize, de::DeserializeOwned};

use crate::engine::Plugin;
use crate::instance::Instance;

pub struct PluginProvider {
    id: ProviderId,
    plugin: Plugin,
    instance: Arc<Instance>,
    capabilities: ProviderCapabilities,
}

impl PluginProvider {
    pub fn new(plugin: Plugin) -> Result<Self> {
        let key = &plugin.manifest().platform.id;
        let id = ProviderId::from_key(key).with_context(|| format!("invalid platform {key:?}"))?;
        let instance = Instance::new(plugin.clone());
        let d: Described = decode(&instance.call_now("describe", ())?)?;
        Ok(Self {
            id,
            capabilities: ProviderCapabilities {
                requires_login: d.requires_login,
                login_methods: login_methods(d.login_methods),
                features: d.features,
            },
            plugin,
            instance,
        })
    }

    /// Bytes the plugin occupies right now.
    pub fn memory(&self) -> usize {
        self.instance.memory()
    }

    /// How long the plugin has been computing in total.
    pub fn busy(&self) -> std::time::Duration {
        std::time::Duration::from_micros(self.instance.busy.load(Ordering::Relaxed))
    }

    async fn call<T: DeserializeOwned>(&self, method: &str, args: impl Serialize) -> Result<T> {
        decode(&self.instance.call(method, args).await?)
    }
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice::<Reply<T>>(bytes)
        .context("unexpected answer from a plugin")?
        .map_err(|failure| failure.into_error(unsupported_key))
}

/// [`Unsupported`] wants a key that lives forever; plugins can only name ones
/// the app has a text for.
fn unsupported_key(key: &str) -> &'static str {
    const FALLBACK: &str = "unsupported.plugin";
    static KEYS: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Mutex::default);
    let mut keys = KEYS.lock();
    if let Some(known) = keys.get(key) {
        return known;
    }
    if !key.starts_with("unsupported.") || key.len() > 64 || keys.len() >= 128 {
        return FALLBACK;
    }
    let key: &'static str = String::leak(key.into());
    keys.insert(key);
    key
}

/// The same few lists for every instance.
fn login_methods(methods: Vec<LoginMethod>) -> &'static [LoginMethod] {
    static LISTS: Mutex<Vec<&'static [LoginMethod]>> = Mutex::new(Vec::new());
    let mut lists = LISTS.lock();
    if let Some(list) = lists.iter().find(|l| ***l == *methods) {
        return list;
    }
    let list: &'static [LoginMethod] = Vec::leak(methods);
    lists.push(list);
    list
}

#[async_trait]
impl MusicProvider for PluginProvider {
    fn id(&self) -> ProviderId {
        self.id
    }
    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities
    }

    fn export_session(&self) -> Option<String> {
        self.instance.session()
    }
    fn import_session(&self, session: &str) {
        if let Err(e) = self.instance.call_now("import_session", (session,)) {
            log::error!("cannot restore the {} session: {e:#}", self.id.key());
        }
    }
    fn is_logged_in(&self) -> bool {
        self.instance.logged_in()
    }
    fn logout(&self) {
        if let Err(e) = self.instance.call_now("logout", ()) {
            log::error!("cannot sign out of {}: {e:#}", self.id.key());
        }
    }
    fn device(&self) -> Option<String> {
        self.instance.device()
    }
    fn session_health(&self) -> Option<&SessionHealth> {
        Some(&self.instance.health)
    }
    fn take_verification_url(&self) -> Option<String> {
        self.instance.take_verification_url()
    }
    async fn keep_alive(&self) -> Result<()> {
        self.call("keep_alive", ()).await
    }

    async fn login_start(&self, method: LoginMethod) -> Result<LoginChallenge> {
        self.call("login_start", (method,)).await
    }
    async fn login_poll(&self, challenge: &LoginChallenge) -> Result<LoginStatus> {
        self.call("login_poll", (challenge,)).await
    }
    async fn login_complete(&self, challenge: &LoginChallenge, code: &str) -> Result<()> {
        self.call("login_complete", (challenge, code)).await
    }
    async fn login_send_code(&self, phone: &str, country_code: &str) -> Result<()> {
        self.call("login_send_code", (phone, country_code)).await
    }
    async fn login_with(&self, credentials: &Credentials) -> Result<()> {
        self.call("login_with", (credentials,)).await
    }
    async fn current_user(&self) -> Result<Option<UserProfile>> {
        self.call("current_user", ()).await
    }

    async fn search(
        &self,
        keyword: &str,
        kind: SearchKind,
        offset: u32,
        limit: u32,
    ) -> Result<SearchPage> {
        self.call("search", (keyword, kind, offset, limit)).await
    }
    async fn playlist(&self, id: &str) -> Result<Playlist> {
        self.call("playlist", (id,)).await
    }
    async fn hot_searches(&self) -> Result<Vec<String>> {
        self.call("hot_searches", ()).await
    }
    async fn search_suggestions(&self, keyword: &str) -> Result<Vec<String>> {
        self.call("search_suggestions", (keyword,)).await
    }
    async fn home(&self) -> Result<Vec<HomeSection>> {
        self.call("home", ()).await
    }
    async fn home_more(&self, page: u32) -> Result<Vec<HomeSection>> {
        self.call("home_more", (page,)).await
    }
    async fn charts(&self) -> Result<Vec<ChartSummary>> {
        self.call("charts", ()).await
    }
    async fn chart(&self, id: &str) -> Result<Chart> {
        self.call("chart", (id,)).await
    }
    async fn daily_tracks(&self) -> Result<Vec<Track>> {
        self.call("daily_tracks", ()).await
    }
    async fn radio(&self, seed: Option<&str>) -> Result<Vec<Track>> {
        self.call("radio", (seed,)).await
    }
    async fn user_playlists(&self, user_id: &str) -> Result<Vec<PlaylistSummary>> {
        self.call("user_playlists", (user_id,)).await
    }
    async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>)> {
        self.call("album", (id,)).await
    }
    async fn artist(&self, id: &str) -> Result<(ArtistSummary, Vec<Track>)> {
        self.call("artist", (id,)).await
    }
    async fn artist_tracks(&self, id: &str, offset: u32, limit: u32) -> Result<Vec<Track>> {
        self.call("artist_tracks", (id, offset, limit)).await
    }
    async fn artist_albums(&self, id: &str) -> Result<Vec<AlbumSummary>> {
        self.call("artist_albums", (id,)).await
    }

    async fn stream(&self, track_id: &str, quality: Quality) -> Result<PlaybackRoute> {
        let route: PlaybackRoute = self.call("stream", (track_id, quality)).await?;
        let PlaybackRoute::Stream(source) = &route else {
            bail!("a plugin can only return a stream");
        };
        // The engine also opens local files, which are none of a plugin's business.
        ensure!(
            source.url.starts_with("https://") || source.url.starts_with("http://"),
            "a plugin can only return a web address"
        );
        Ok(route)
    }
    async fn track_qualities(&self, track_id: &str) -> Result<Vec<Quality>> {
        self.call("track_qualities", (track_id,)).await
    }
    async fn lyrics(&self, track_id: &str) -> Result<Lyrics> {
        self.call("lyrics", (track_id,)).await
    }
    async fn chapters(&self, track_id: &str) -> Result<Vec<Chapter>> {
        self.call("chapters", (track_id,)).await
    }

    fn like_key(&self, track_id: &str) -> String {
        self.plugin
            .manifest()
            .platform
            .like_key(track_id)
            .to_string()
    }
    async fn liked_track_ids(&self, user_id: &str) -> Result<Vec<String>> {
        self.call("liked_track_ids", (user_id,)).await
    }
    async fn set_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        self.call("set_liked", (track_id, liked)).await
    }
    async fn set_playlist_subscribed(&self, playlist_id: &str, subscribed: bool) -> Result<()> {
        self.call("set_playlist_subscribed", (playlist_id, subscribed))
            .await
    }
    async fn create_playlist(&self, name: &str) -> Result<PlaylistSummary> {
        self.call("create_playlist", (name,)).await
    }
    async fn add_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        self.call("add_to_playlist", (playlist_id, track_id)).await
    }
    async fn remove_from_playlist(&self, playlist_id: &str, track_id: &str) -> Result<()> {
        self.call("remove_from_playlist", (playlist_id, track_id))
            .await
    }
    async fn saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        self.call("saved_albums", ()).await
    }
    async fn set_album_saved(&self, album_id: &str, saved: bool) -> Result<()> {
        self.call("set_album_saved", (album_id, saved)).await
    }
    async fn followed_artists(&self) -> Result<Vec<ArtistSummary>> {
        self.call("followed_artists", ()).await
    }
    async fn set_artist_followed(&self, artist_id: &str, followed: bool) -> Result<()> {
        self.call("set_artist_followed", (artist_id, followed))
            .await
    }

    async fn track_like_count(&self, track_id: &str) -> Result<(u64, String)> {
        self.call("track_like_count", (track_id,)).await
    }
    async fn comments(&self, track_id: &str, offset: u32, limit: u32) -> Result<CommentPage> {
        self.call("comments", (track_id, offset, limit)).await
    }
    async fn set_comment_liked(&self, track_id: &str, comment_id: &str, liked: bool) -> Result<()> {
        self.call("set_comment_liked", (track_id, comment_id, liked))
            .await
    }
    async fn post_comment(&self, track_id: &str, content: &str) -> Result<Comment> {
        self.call("post_comment", (track_id, content)).await
    }
}
