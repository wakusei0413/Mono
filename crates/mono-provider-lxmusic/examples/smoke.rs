//! Live smoke test for `mono-provider-lxmusic` standalone capabilities.
//!
//! Usage:
//!   cargo run -p mono-provider-lxmusic --example smoke -- 晴天

use anyhow::Result;
use mono_core::{HomeSection, MusicProvider, PlaybackRoute, Quality, SearchKind, SearchResults};
use mono_provider_lxmusic::LxMusicProvider;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let keyword = std::env::args().nth(1).unwrap_or_else(|| "晴天".into());
    let provider = LxMusicProvider::new();

    let home = provider.home().await?;
    println!("Home OK: {} sections", home.len());
    for s in &home {
        match s {
            HomeSection::DailyHero { title, subtitle } => {
                println!("  DailyHero: {title} ({subtitle})")
            }
            HomeSection::TrackGrid { title, items } => {
                println!("  TrackGrid: {title} ({} tracks)", items.len())
            }
            HomeSection::PlaylistGrid { title, items } => {
                println!("  PlaylistGrid: {title} ({} playlists)", items.len())
            }
        }
    }

    let daily = provider.daily_tracks().await?;
    println!("Daily OK: {} tracks", daily.len());

    let radio = provider.radio(None).await?;
    println!("Radio OK: {} tracks", radio.len());

    let charts = provider.charts().await?;
    println!("Charts OK: {} charts", charts.len());
    let chart = provider.chart(&charts[0].id).await?;
    println!(
        "Chart '{}' OK: {} entries",
        chart.summary.name,
        chart.entries.len()
    );

    let pl = provider.playlist("chart:26").await?;
    println!(
        "Playlist '{}' OK: {} tracks",
        pl.summary.name,
        pl.tracks.len()
    );

    let hot = provider.hot_searches().await?;
    println!(
        "Hot searches OK: {} keywords ({:?})",
        hot.len(),
        &hot[..hot.len().min(4)]
    );

    let page = provider.search(&keyword, SearchKind::Tracks, 0, 5).await?;
    let SearchResults::Tracks(tracks) = page.results else {
        anyhow::bail!("unexpected results");
    };
    println!("Search '{keyword}' OK: {} tracks", tracks.len());
    let first = tracks.first().expect("at least one track");
    match provider.stream(first.id(), Quality::Higher).await? {
        PlaybackRoute::Stream(s) => {
            println!(
                "Stream OK: {} {}kbps -> {}",
                s.format,
                s.bitrate / 1000,
                s.url
            );
        }
        PlaybackRoute::Delegated(_) => println!("Delegated"),
    }

    let lyrics = provider.lyrics(first.id()).await?;
    println!("Lyrics OK: {} lines", lyrics.lines.len());
    Ok(())
}
