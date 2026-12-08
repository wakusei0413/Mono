//! Read-only live smoke check for Apple Music (anonymous catalog + optional signed-in library/TTML).
//!
//! ```sh
//! cargo run -p mono-provider-applemusic --example am_smoke
//! cargo run -p mono-provider-applemusic --example am_smoke -- <token-file-or-raw-token>
//! ```
//! Without an argument, loads `%APPDATA%\Mono\applemusic-session.json` if present,
//! otherwise runs the anonymous catalog read checks (search, hints, charts, album, artist, preview).

use anyhow::{Context, Result};
use mono_core::{LoginChallenge, MusicProvider, SearchKind, SearchResults, storage};
use mono_provider_applemusic::{AppleMusicProvider, LIKED_ID};

#[tokio::main]
async fn main() -> Result<()> {
    let p = AppleMusicProvider::new();

    if let Some(arg) = std::env::args().nth(1) {
        let input = if std::path::Path::new(&arg).is_file() {
            std::fs::read_to_string(&arg).context("read token/cookie file")?
        } else {
            arg
        };
        let challenge = LoginChallenge::Cookie {
            open_url: String::new(),
            instructions: String::new(),
            placeholder: String::new(),
        };
        p.login_complete(&challenge, &input).await?;
    } else if let Some(saved) = storage::load_secret("applemusic-session.json") {
        p.import_session(&saved);
    }

    let me = if p.is_logged_in() {
        let u = p.current_user().await?;
        if let Some(ref u) = u {
            println!(
                "user: {} ({}), subscription={}",
                u.nickname,
                u.id,
                p.has_subscription()
            );
        }
        u
    } else {
        println!("running anonymous catalog smoke (no saved applemusic-session.json)");
        None
    };

    let mut sample_track_id: Option<String> = None;
    let mut sample_album_id: Option<String> = None;
    let mut sample_artist_id: Option<String> = None;

    for kind in SearchKind::ALL {
        let page = p.search("周杰伦", kind, 0, 5).await?;
        let first = match &page.results {
            SearchResults::Tracks(v) => {
                if let Some(t) = v.first() {
                    sample_track_id = Some(t.id().to_string());
                    if !t.album.id.is_empty() {
                        sample_album_id = Some(t.album.id.clone());
                    }
                    if let Some(a) = t.artists.first().filter(|a| !a.id.is_empty()) {
                        sample_artist_id = Some(a.id.clone());
                    }
                    Some(format!(
                        "{} - {} [album={}]",
                        t.name,
                        t.artist_names(),
                        t.album.id
                    ))
                } else {
                    None
                }
            }
            SearchResults::Playlists(v) => v.first().map(|x| x.name.clone()),
            SearchResults::Albums(v) => {
                if sample_album_id.is_none() {
                    sample_album_id = v.first().map(|a| a.id.clone());
                }
                v.first().map(|x| format!("{} / {}", x.name, x.artist_name))
            }
            SearchResults::Artists(v) => {
                if sample_artist_id.is_none() {
                    sample_artist_id = v.first().map(|a| a.id.clone());
                }
                v.first().map(|x| x.name.clone())
            }
        };
        println!(
            "search {:?}: {} of {} -> {:?}",
            kind,
            page.len(),
            page.total,
            first
        );
    }

    println!("suggestions: {:?}", p.search_suggestions("周杰").await?);
    println!("hot_searches: {:?}", p.hot_searches().await?);

    let charts = p.charts().await?;
    println!("charts: {} entries", charts.len());
    for c in charts.iter().take(4) {
        println!("  chart: {} ({})", c.name, c.id);
    }
    if let Some(first_chart) = charts.first() {
        let full = p.chart(&first_chart.id).await?;
        println!(
            "chart[0] {}: {} ranked tracks, #1 = {:?}",
            full.summary.name,
            full.entries.len(),
            full.entries.first().map(|e| &e.track.name)
        );
    }

    if let Some(aid) = sample_album_id {
        let (album, tracks) = p.album(&aid).await?;
        println!(
            "album {} / {} [{}]: {} tracks",
            album.name,
            album.artist_name,
            album.track_count,
            tracks.len()
        );
    }

    if let Some(artist_id) = sample_artist_id {
        let (artist, top) = p.artist(&artist_id).await?;
        println!(
            "artist {} ({} albums): {} top tracks, bio {} chars",
            artist.name,
            artist.album_count,
            top.len(),
            artist.description.as_ref().map_or(0, |d| d.chars().count())
        );
        let albums = p.artist_albums(&artist_id).await?;
        println!(
            "artist albums: {}, newest {:?}",
            albums.len(),
            albums.first().map(|a| &a.name)
        );
    }

    if let Some(tid) = sample_track_id.as_deref() {
        println!(
            "stream({tid}): {:?}",
            p.stream(tid, Default::default()).await
        );
    }

    let home = p.home().await?;
    println!("home: {} sections", home.len());

    if let Some(me) = me {
        let daily = p.daily_tracks().await;
        println!("daily: {:?}", daily.as_ref().map(Vec::len));

        let radio = p.radio(None).await;
        println!("radio(personal): {:?}", radio.as_ref().map(Vec::len));

        match p.user_playlists(&me.id).await {
            Ok(playlists) => {
                println!("user playlists: {}", playlists.len());
                for pl in playlists.iter().take(6) {
                    println!(
                        "  {}{} [{}]",
                        if pl.is_liked { "♥ " } else { "" },
                        pl.name,
                        pl.track_count
                    );
                }
            }
            Err(e) => println!("user playlists: {e}"),
        }

        println!(
            "favorite songs: {:?}",
            p.playlist(LIKED_ID).await.map(|pl| pl.tracks.len())
        );
        println!(
            "liked ids: {:?}",
            p.liked_track_ids(&me.id).await.map(|v| v.len())
        );
        println!(
            "saved albums: {:?}",
            p.saved_albums().await.map(|v| v.len())
        );
        println!(
            "followed artists: {:?}",
            p.followed_artists().await.map(|v| v.len())
        );

        if let Some(tid) = sample_track_id.as_deref() {
            let lyrics = p.lyrics(tid).await?;
            println!(
                "lyrics({tid}): {} lines, word_timing={}, has_translation={}",
                lyrics.lines.len(),
                lyrics.has_word_timing(),
                lyrics.has_translation()
            );
        }
    }

    Ok(())
}
