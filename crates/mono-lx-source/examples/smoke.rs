//! Live end-to-end smoke test of the zero-config `LxMusicProvider`:
//!   1. Anonymous search ("晴天" or CLI arg)
//!   2. Zero-config `pdone/lx-music-source` allinone stream URL resolution
//!   3. Synced lyrics fetch
//!
//! Usage:
//!   cargo run -p mono-lx-source --example smoke
//!   cargo run -p mono-lx-source --example smoke -- 七里香

use anyhow::Result;
use mono_core::{MusicProvider, PlaybackRoute, Quality, SearchKind, SearchResults};
use mono_lx_source::LxMusicProvider;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let keyword = std::env::args().nth(1).unwrap_or_else(|| "晴天".into());
    let provider = LxMusicProvider::new();

    println!("1. Searching '{keyword}' via LxMusicProvider (zero-config, no login)...");
    let page = provider.search(&keyword, SearchKind::Tracks, 0, 5).await?;
    let SearchResults::Tracks(tracks) = page.results else {
        anyhow::bail!("unexpected search result type");
    };
    println!(
        "   Found {} total tracks, showing top {}:",
        page.total,
        tracks.len()
    );
    for (i, t) in tracks.iter().enumerate() {
        println!(
            "   [{}] {} - {} (album: {}, id: {}, duration: {}s)",
            i + 1,
            t.name,
            t.artist_names(),
            t.album.name,
            t.id(),
            t.duration_ms / 1000
        );
    }

    let first = tracks.first().expect("at least one track returned");
    println!(
        "\n2. Resolving stream for '{}' ({}) at Higher (320k)...",
        first.name,
        first.id()
    );
    let started = std::time::Instant::now();
    match provider.stream(first.id(), Quality::Higher).await? {
        PlaybackRoute::Stream(s) => {
            println!(
                "   SUCCESS in {:?}! format={}, bitrate={}kbps, trial={}\n   URL: {}",
                started.elapsed(),
                s.format,
                s.bitrate / 1000,
                s.trial,
                s.url
            );
        }
        PlaybackRoute::Delegated(_) => println!("   Delegated playback"),
    }

    println!("\n3. Fetching lyrics for '{}'...", first.name);
    let lyrics = provider.lyrics(first.id()).await?;
    println!("   Loaded {} synced lyric lines", lyrics.lines.len());
    for line in lyrics.lines.iter().take(3) {
        println!("   [{:>6}ms] {}", line.time_ms, line.text);
    }

    Ok(())
}
