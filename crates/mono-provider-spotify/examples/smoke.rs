//! Read-only live check of every Spotify read path.
//!
//! ```sh
//! cargo run -p mono-provider-spotify --example smoke [-- <cookies.json | session.json>]
//! ```
//! Without an argument it uses the saved `%APPDATA%\Mono\spotify-session.json`.
//! A `cookies.json` is a `{ "name": "value" }` map of `.spotify.com` cookies.

use anyhow::{Context, Result};
use mono_core::{LoginChallenge, MusicProvider, SearchKind, SearchResults, storage};
use mono_provider_spotify::{LIKED_ID, SpotifyProvider};

#[tokio::main]
async fn main() -> Result<()> {
    let p = SpotifyProvider::new();
    match std::env::args().nth(1) {
        Some(path) => {
            let raw = std::fs::read_to_string(&path).context("read cookies file")?;
            let v: serde_json::Value = serde_json::from_str(&raw)?;
            let header = match v.get("cookies") {
                Some(c) => c.as_object().cloned().unwrap_or_default(),
                None => v.as_object().cloned().unwrap_or_default(),
            }
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or_default()))
            .collect::<Vec<_>>()
            .join("; ");
            let challenge = LoginChallenge::Cookie {
                open_url: String::new(),
                instructions: String::new(),
                placeholder: String::new(),
            };
            p.login_complete(&challenge, &header).await?;
        }
        None => {
            let s: String = storage::load("spotify-session.json").context("no saved session")?;
            p.import_session(&s);
        }
    }

    let me = p.current_user().await?.context("not signed in")?;
    println!("user: {} ({})", me.nickname, me.id);

    for kind in SearchKind::ALL {
        let page = p.search("周杰伦", kind, 0, 5).await?;
        let first = match &page.results {
            SearchResults::Tracks(v) => v
                .first()
                .map(|t| format!("{} - {}", t.name, t.artist_names())),
            SearchResults::Playlists(v) => v.first().map(|x| x.name.clone()),
            SearchResults::Albums(v) => {
                v.first().map(|x| format!("{} / {}", x.name, x.artist_name))
            }
            SearchResults::Artists(v) => v.first().map(|x| x.name.clone()),
        };
        println!(
            "search {:?}: {} of {} → {:?}",
            kind,
            page.len(),
            page.total,
            first
        );
    }
    println!("suggestions: {:?}", p.search_suggestions("周杰").await?);

    let home = p.home().await?;
    println!("home: {} sections", home.len());
    for s in home.iter().take(3) {
        if let mono_core::HomeSection::PlaylistGrid { title, items } = s {
            println!(
                "  {title}: {}",
                items
                    .iter()
                    .map(|i| i.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }

    let t0 = std::time::Instant::now();
    let daily = p.daily_tracks().await?;
    println!(
        "daily: {} tracks in {:?}, first {:?}",
        daily.len(),
        t0.elapsed(),
        daily.iter().take(4).map(|t| &t.name).collect::<Vec<_>>()
    );

    let playlists = p.user_playlists(&me.id).await?;
    println!("library playlists: {}", playlists.len());
    for pl in &playlists {
        println!(
            "  {}{} [{}] by {:?}",
            if pl.is_liked { "♥ " } else { "" },
            pl.name,
            pl.track_count,
            pl.creator.as_ref().map(|c| c.nickname.as_str())
        );
    }
    let liked = p.playlist(LIKED_ID).await?;
    println!(
        "liked: {} tracks, first {:?}",
        liked.tracks.len(),
        liked.tracks.first().map(|t| &t.name)
    );
    let ids = p.liked_track_ids(&me.id).await?;
    println!("liked ids: {}", ids.len());

    let top = p.playlist("37i9dQZF1DXcBWIGoYBM5M").await?;
    println!(
        "playlist {}: {} tracks ({}), desc {:?}",
        top.summary.name,
        top.tracks.len(),
        top.summary.track_count,
        top.description
    );
    if let Some(own) = playlists.iter().find(|p| !p.is_liked) {
        let pl = p.playlist(&own.id).await?;
        println!(
            "library playlist {}: {} tracks",
            pl.summary.name,
            pl.tracks.len()
        );
    }

    let (album, tracks) = p.album("6WdM1OfmVIPuQ56QPmaJIr").await?;
    println!(
        "album {} / {} [{}]: {} tracks, cover {:?}",
        album.name,
        album.artist_name,
        album.track_count,
        tracks.len(),
        tracks.first().and_then(|t| t.album.cover_url.as_ref())
    );
    let (artist, top) = p.artist("2elBjNSdBE2Y3f0j1mjrql").await?;
    println!(
        "artist {} ({} albums): {} top tracks, bio {} chars",
        artist.name,
        artist.album_count,
        top.len(),
        artist.description.as_ref().map_or(0, |d| d.chars().count())
    );
    let albums = p.artist_albums("2elBjNSdBE2Y3f0j1mjrql").await?;
    println!(
        "artist albums: {}, newest {:?}",
        albums.len(),
        albums.first().map(|a| &a.name)
    );
    println!("saved albums: {}", p.saved_albums().await?.len());
    println!("followed artists: {}", p.followed_artists().await?.len());
    println!(
        "stream: {:?}",
        p.stream("4uLU6hMCjMI75M1A2tKUQC", Default::default())
            .await?
    );
    Ok(())
}
