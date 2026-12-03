//! Live smoke test for anonymous YouTube Music endpoints:
//! search, home, daily, playlist, album, artist, stream, lyrics and comments.
//!
//! Run: `cargo run -p mono-provider-ytmusic --example ytm_smoke -- 晴天`

use mono_core::{MusicProvider, PlaybackRoute, Quality, SearchKind, SearchResults};
use mono_provider_ytmusic::YouTubeMusicProvider;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let keyword = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "周杰伦 晴天".into());
    let p = YouTubeMusicProvider::new();

    println!("=== 1. Home ===");
    let sections = p.home().await?;
    println!("Home sections: {}", sections.len());
    for s in sections.iter().take(4) {
        match s {
            mono_core::HomeSection::DailyHero { title, subtitle } => {
                println!("  [DailyHero] {title} - {subtitle}");
            }
            mono_core::HomeSection::PlaylistGrid { title, items } => {
                println!("  [Grid] {title} ({} items)", items.len());
            }
            mono_core::HomeSection::TrackGrid { title, items } => {
                println!("  [TrackGrid] {title} ({} items)", items.len());
            }
        }
    }

    println!("\n=== 2. Daily (Quick Picks) ===");
    let daily = p.daily_tracks().await?;
    println!("Daily tracks: {}", daily.len());
    for t in daily.iter().take(3) {
        println!("  {} - {} ({})", t.name, t.artist_names(), t.id());
    }

    println!("\n=== 3. Search Tracks: {keyword} ===");
    let page = p.search(&keyword, SearchKind::Tracks, 0, 10).await?;
    let first_track = match page.results {
        SearchResults::Tracks(tracks) => {
            println!("Found {} tracks:", tracks.len());
            for t in tracks.iter().take(5) {
                println!(
                    "  {} | {} | album={} ({}) | {}ms | id={}",
                    t.name,
                    t.artist_names(),
                    t.album.name,
                    t.album.id,
                    t.duration_ms,
                    t.id()
                );
            }
            tracks.into_iter().next()
        }
        _ => None,
    };

    if let Some(track) = first_track {
        println!("\n=== 4. Stream ({}) ===", track.id());
        let route = p.stream(track.id(), Quality::Higher).await?;
        if let PlaybackRoute::Stream(src) = route {
            println!(
                "  format={} br={} size={} expires_at={:?} url_prefix={}...",
                src.format,
                src.bitrate,
                src.size,
                src.expires_at,
                &src.url[..src.url.len().min(60)]
            );
        }

        println!("\n=== 5. Lyrics ({}) ===", track.id());
        let lyr = p.lyrics(track.id()).await?;
        let synced = lyr.lines.iter().any(|l| l.time_ms > 0);
        println!("  synced={} lines={}", synced, lyr.lines.len());
        for l in lyr.lines.iter().take(3) {
            println!("    [{}ms] {}", l.time_ms, l.text);
        }

        println!("\n=== 6. Comments ({}) ===", track.id());
        let comments = p.comments(track.id(), 0, 20).await?;
        println!(
            "  total={} hot={} comments={} has_more={}",
            comments.total,
            comments.hot.len(),
            comments.comments.len(),
            comments.has_more
        );
        for c in comments.comments.iter().take(2) {
            println!(
                "    @{}: {}",
                c.user.nickname,
                c.content.chars().take(60).collect::<String>()
            );
        }

        if !track.album.id.is_empty() {
            println!("\n=== 7. Album ({}) ===", track.album.id);
            let (al, al_tracks) = p.album(&track.album.id).await?;
            println!(
                "  {} by {} ({} tracks)",
                al.name,
                al.artist_name,
                al_tracks.len()
            );
        }

        if let Some(ar) = track.artists.first().filter(|a| !a.id.is_empty()) {
            println!("\n=== 8. Artist ({}) ===", ar.id);
            let (artist, hot) = p.artist(&ar.id).await?;
            let albums = p.artist_albums(&ar.id).await?;
            println!(
                "  {} | hot_tracks={} | albums={}",
                artist.name,
                hot.len(),
                albums.len()
            );
        }
    }

    println!("\n=== 9. Search Playlists: {keyword} ===");
    let pl_page = p.search(&keyword, SearchKind::Playlists, 0, 5).await?;
    if let SearchResults::Playlists(pls) = pl_page.results {
        println!("Found {} playlists", pls.len());
        if let Some(first) = pls.first() {
            let detail = p.playlist(&first.id).await?;
            println!(
                "  Loaded playlist '{}' ({}): {} tracks",
                detail.summary.name,
                detail.summary.id,
                detail.tracks.len()
            );
        }
    }

    Ok(())
}
