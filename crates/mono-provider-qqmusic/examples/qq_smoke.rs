//! Live smoke check of anonymous QQ Music endpoints (home, search, album,
//! artist, lyrics, comments, stream).
//!
//! Run: `cargo run -p mono-provider-qqmusic --example smoke -- 晴天`

use mono_core::{MusicProvider, Quality, SearchKind, SearchResults};
use mono_provider_qqmusic::QqMusicProvider;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let keyword = std::env::args().nth(1).unwrap_or_else(|| "晴天".into());
    let qq = QqMusicProvider::new();

    println!("=== 1. Home ===");
    match qq.home().await {
        Ok(sections) => {
            for s in &sections {
                if let mono_core::HomeSection::PlaylistGrid { title, items } = s {
                    println!("  {title}: {} playlists", items.len());
                    for p in items.iter().take(3) {
                        println!("    - [{}] {} ({} plays)", p.id, p.name, p.play_count);
                    }
                    if let Some(first) = items.first() {
                        match qq.playlist(&first.id).await {
                            Ok(pl) => println!(
                                "  Playlist detail [{}]: {} ({} tracks)",
                                first.id,
                                pl.summary.name,
                                pl.tracks.len()
                            ),
                            Err(e) => println!("  Playlist detail ERR: {e}"),
                        }
                    }
                }
            }
        }
        Err(e) => println!("  Home ERR: {e}"),
    }

    println!("\n=== 2. Search '{keyword}' ===");
    let page = qq.search(&keyword, SearchKind::Tracks, 0, 5).await?;
    println!("  Total tracks: {}", page.total);
    if let SearchResults::Tracks(tracks) = page.results {
        for t in &tracks {
            println!(
                "  - [{}] {} - {} ({}) vip={}",
                t.id(),
                t.name,
                t.artist_names(),
                t.album.name,
                t.vip
            );
        }
        if let Some(first) = tracks.first() {
            println!("\n=== 3. Qualities & Stream for {} ===", first.name);
            println!("  Qualities: {:?}", qq.track_qualities(first.id()).await);
            match qq.stream(first.id(), Quality::Higher).await {
                Ok(mono_core::PlaybackRoute::Stream(s)) => println!(
                    "  Stream: format={} quality={:?} trial={} expires_at={:?} url={}...",
                    s.format,
                    s.quality,
                    s.trial,
                    s.expires_at,
                    &s.url.chars().take(70).collect::<String>()
                ),
                Ok(other) => println!("  Stream: delegated {other:?}"),
                Err(e) => println!("  Stream ERR: {e}"),
            }

            println!("\n=== 4. Lyrics ===");
            match qq.lyrics(first.id()).await {
                Ok(l) => println!("  Lines: {}", l.lines.len()),
                Err(e) => println!("  Lyrics ERR: {e}"),
            }

            println!("\n=== 5. Comments ===");
            match qq.comments(first.id(), 0, 5).await {
                Ok(c) => println!(
                    "  Total: {}, hot: {}, latest: {}",
                    c.total,
                    c.hot.len(),
                    c.comments.len()
                ),
                Err(e) => println!("  Comments ERR: {e}"),
            }

            if !first.album.id.is_empty() {
                println!("\n=== 6. Album {} ===", first.album.id);
                match qq.album(&first.album.id).await {
                    Ok((a, ts)) => println!("  {} ({} tracks)", a.name, ts.len()),
                    Err(e) => println!("  Album ERR: {e}"),
                }
            }
            if let Some(art) = first.artists.first()
                && !art.id.is_empty()
            {
                println!("\n=== 7. Artist {} ===", art.id);
                match qq.artist(&art.id).await {
                    Ok((a, ts)) => println!("  {} ({} hot tracks)", a.name, ts.len()),
                    Err(e) => println!("  Artist ERR: {e}"),
                }
                match qq.artist_albums(&art.id).await {
                    Ok(albs) => println!("  Artist albums: {}", albs.len()),
                    Err(e) => println!("  Artist albums ERR: {e}"),
                }
            }
        }
    }

    for kind in [
        SearchKind::Playlists,
        SearchKind::Albums,
        SearchKind::Artists,
    ] {
        match qq.search(&keyword, kind, 0, 3).await {
            Ok(p) => println!("Search {:?}: total={}, got={}", kind, p.total, p.len()),
            Err(e) => println!("Search {:?} ERR: {e}", kind),
        }
    }

    println!("\n=== 8. QR Login Creation (QQ & WeChat) ===");
    for method in [
        mono_core::LoginMethod::Qr(mono_core::QrVariant::Qq),
        mono_core::LoginMethod::Qr(mono_core::QrVariant::WeChat),
    ] {
        match qq.login_start(method).await {
            Ok(mono_core::LoginChallenge::Qr { key, image }) => {
                let bytes = match &image {
                    mono_core::QrImage::Image(b) => b.len(),
                    mono_core::QrImage::Text(t) => t.len(),
                };
                println!("  {:?} QR ok: key={} ({} bytes)", method, key, bytes);
            }
            Ok(other) => println!("  {:?} unexpected challenge {other:?}", method),
            Err(e) => println!("  {:?} QR ERR: {e}", method),
        }
    }

    Ok(())
}
