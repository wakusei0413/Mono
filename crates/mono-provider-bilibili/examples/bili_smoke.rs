//! Live check of Bilibili's anonymous read paths, plus the signed-in ones
//! when `%APPDATA%\Mono\bilibili-session.json` exists.
//!
//! `cargo run -p mono-provider-bilibili --example bili_smoke -- 晴天 [play]`
//! With `play`, the first result's audio is decoded by Mono's engine at
//! volume 0 for a few seconds, then seeked, to check DASH (fMP4) playback.

use std::time::Duration;

use mono_core::{MusicProvider, PlaybackRoute, Quality, SearchKind, SearchResults};
use mono_provider_bilibili::BilibiliProvider;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let keyword = args.first().cloned().unwrap_or_else(|| "晴天 钢琴".into());
    let play = args.iter().any(|a| a == "play");
    let p = BilibiliProvider::new();
    if let Some(s) = mono_core::storage::load_secret("bilibili-session.json") {
        p.import_session(&s);
        println!(
            "session imported, user: {:?}",
            p.current_user().await.map(|u| u.map(|u| u.nickname))
        );
    }

    println!("hot: {:?}", p.hot_searches().await);
    println!("suggest: {:?}", p.search_suggestions("晴").await);
    match p.home().await {
        Ok(secs) => println!(
            "home: {} sections ({:?})",
            secs.len(),
            secs.iter()
                .map(|s| match s {
                    mono_core::HomeSection::TrackGrid { title, items } =>
                        (title.as_str(), items.len()),
                    mono_core::HomeSection::PlaylistGrid { title, items } =>
                        (title.as_str(), items.len()),
                    mono_core::HomeSection::DailyHero { title, .. } => (title.as_str(), 0),
                })
                .collect::<Vec<_>>()
        ),
        Err(e) => println!("home error: {e}"),
    }
    match p.charts().await {
        Ok(list) => {
            println!(
                "charts: {:?}",
                list.iter().map(|c| (&c.id, &c.name)).collect::<Vec<_>>()
            );
            if let Some(first_chart) = list.first() {
                match p.chart(&first_chart.id).await {
                    Ok(c) => println!(
                        "chart {}: {} entries, #1 = {:?}",
                        c.summary.name,
                        c.entries.len(),
                        c.entries.first().map(|e| &e.track.name)
                    ),
                    Err(e) => println!("chart error: {e}"),
                }
            }
        }
        Err(e) => println!("charts error: {e}"),
    }

    let page = p.search(&keyword, SearchKind::Tracks, 0, 10).await?;
    let SearchResults::Tracks(tracks) = page.results else {
        unreachable!()
    };
    println!("search total {}:", page.total);
    for t in &tracks {
        println!(
            "  {} | {} | {} | {}ms | album {:?}",
            t.key.id,
            t.name,
            t.artist_names(),
            t.duration_ms,
            t.album.id
        );
    }
    let a = p.search(&keyword, SearchKind::Artists, 0, 5).await?;
    if let SearchResults::Artists(list) = a.results {
        for c in &list {
            println!("  creator {} {} videos={}", c.id, c.name, c.album_count);
        }
    }

    let first = tracks.first().cloned().expect("a result");
    match p.stream(first.id(), Quality::Higher).await? {
        PlaybackRoute::Stream(s) => {
            println!(
                "stream {:?} {}bps dur={:?} exp={:?}\n  {}",
                s.quality,
                s.bitrate,
                s.duration_ms,
                s.expires_at,
                &s.url[..s.url.len().min(120)]
            );
            if play {
                check_playback(&s).await;
            }
        }
        other => println!("route {other:?}"),
    }
    println!("qualities: {:?}", p.track_qualities(first.id()).await);
    match p.lyrics(first.id()).await {
        Ok(l) => println!(
            "lyrics: {} lines, first {:?}",
            l.lines.len(),
            l.lines.first().map(|l| &l.text)
        ),
        Err(e) => println!("lyrics error: {e}"),
    }
    println!(
        "chapters: {:?}",
        p.chapters(first.id()).await.map(|c| c.len())
    );
    match p.comments(first.id(), 0, 20).await {
        Ok(c) => println!(
            "comments total {} hot {} latest {} more {}",
            c.total,
            c.hot.len(),
            c.comments.len(),
            c.has_more
        ),
        Err(e) => println!("comments error: {e}"),
    }
    println!("fav count: {:?}", p.track_like_count(first.id()).await);
    match p.radio(Some(first.id())).await {
        Ok(r) => println!("related: {} e.g. {:?}", r.len(), r.first().map(|t| &t.name)),
        Err(e) => println!("related error: {e}"),
    }
    if let Some(mid) = first.artists.first().map(|a| a.id.clone()) {
        match p.artist(&mid).await {
            Ok((c, t)) => {
                println!(
                    "creator {} uploads {} (archives {})",
                    c.name,
                    t.len(),
                    c.album_count
                );
                if c.album_count as usize > t.len() {
                    println!(
                        "  page 2 uploads: {:?}",
                        p.artist_tracks(&mid, t.len() as u32, 50)
                            .await
                            .map(|v| v.len())
                    );
                }
            }
            Err(e) => println!("creator error: {e}"),
        }
        match p.artist_albums(&mid).await {
            Ok(a) => {
                println!(
                    "collections: {:?}",
                    a.iter().map(|a| (&a.id, &a.name)).collect::<Vec<_>>()
                );
                if let Some(first) = a.first() {
                    println!(
                        "  album: {:?}",
                        p.album(&first.id).await.map(|(s, t)| (s.name, t.len()))
                    );
                }
            }
            Err(e) => println!("collections error: {e}"),
        }
    }
    if first.album.id.is_empty() {
        println!(
            "album of single video: {:?}",
            p.album(first.id()).await.map(|(a, t)| (a.name, t.len()))
        );
    } else {
        println!(
            "parts: {:?}",
            p.album(&first.album.id).await.map(|(a, t)| (
                a.name,
                t.iter().map(|t| t.key.id.clone()).collect::<Vec<_>>()
            ))
        );
    }

    if let Ok(Some(me)) = p.current_user().await {
        let pls = p.user_playlists(&me.id).await?;
        for pl in &pls {
            println!(
                "  playlist {} {} ({}) liked={} by {:?}",
                pl.id,
                pl.name,
                pl.track_count,
                pl.is_liked,
                pl.creator.as_ref().map(|c| &c.nickname)
            );
        }
        println!("liked ids: {:?}", p.liked_track_ids(&me.id).await);
        if let Some(pl) = pls.iter().find(|p| !p.is_liked) {
            println!(
                "playlist {}: {:?}",
                pl.id,
                p.playlist(&pl.id).await.map(|p| p.tracks.len())
            );
        }
        println!(
            "followings: {:?}",
            p.followed_artists().await.map(|a| a.len())
        );
        println!(
            "feed: {:?}",
            p.radio(None)
                .await
                .map(|t| t.iter().map(|t| t.name.clone()).collect::<Vec<_>>())
        );
    }
    Ok(())
}

async fn check_playback(s: &mono_core::StreamSource) {
    use mono_audio::{LoadRequest, Player};
    let player = Player::new();
    player.set_volume(0.0);
    player.load(LoadRequest {
        url: s.url.clone(),
        size: None,
        format: Some(s.format.clone()),
        duration: Duration::from_millis(s.duration_ms.unwrap_or(0)),
        autoplay: true,
        start_at: Duration::ZERO,
        headers: s.headers.clone(),
        range_start: Duration::ZERO,
        range_end: None,
        cache_key: None,
        cache_meta: None,
        gain: 1.0,
        replay_gain_db: None,
        bit_depth: None,
        bitrate_kbps: None,
        decrypt: s.decrypt,
        body_offset: s.body_offset,
    });
    for i in 0..16 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let st = player.status();
        println!(
            "  t+{:.1}s {:?} pos={:?} dur={:?} buf={:.2}",
            (i + 1) as f32 * 0.5,
            st.state,
            st.position,
            st.duration,
            st.buffered
        );
        if i == 7 {
            println!("  seek -> 60s");
            player.seek(Duration::from_secs(60));
        }
    }
    println!(
        "  events: {:?}",
        mono_audio::PlaybackBackend::drain_events(&player)
    );
}
