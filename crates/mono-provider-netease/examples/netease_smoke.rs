//! Live smoke test against NetEase (anonymous endpoints only).
//! `cargo run -p mono-provider-netease --example smoke -- [keyword]`

use mono_core::{
    HomeSection, LoginChallenge, LoginMethod, MusicProvider, PlaybackRoute, QrVariant, Quality,
    SearchKind, SearchResults,
};
use mono_provider_netease::NetEaseProvider;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let keyword = std::env::args().nth(1).unwrap_or_else(|| "晴天".into());
    let p = NetEaseProvider::new();

    let home = p.home().await?;
    for s in &home {
        if let HomeSection::PlaylistGrid { title, items } = s {
            println!(
                "[home] {title}: {} playlists, first = {:?}",
                items.len(),
                items.first().map(|i| &i.name)
            );
        }
    }

    let tracks = match p.search(&keyword, SearchKind::Tracks, 0, 5).await?.results {
        SearchResults::Tracks(t) => t,
        _ => vec![],
    };
    for t in &tracks {
        println!(
            "[search] {} - {} ({}ms, vip={})",
            t.name,
            t.artist_names(),
            t.duration_ms,
            t.vip
        );
    }

    if let Some(t) = tracks.first() {
        match p.stream(t.id(), Quality::Higher).await {
            Ok(PlaybackRoute::Stream(s)) => println!(
                "[stream] {} {}kbps trial={} expires_at={:?} {}",
                s.format,
                s.bitrate / 1000,
                s.trial,
                s.expires_at,
                &s.url[..60.min(s.url.len())]
            ),
            Ok(other) => println!("[stream] delegated: {other:?}"),
            Err(e) => println!("[stream] error: {e}"),
        }
        let l = p.lyrics(t.id()).await?;
        println!(
            "[lyrics] {} lines, first = {:?}",
            l.lines.len(),
            l.lines.first()
        );
    }

    if let Some(HomeSection::PlaylistGrid { items, .. }) = home.last()
        && let Some(first) = items.first()
    {
        let pl = p.playlist(&first.id).await?;
        println!(
            "[playlist] {} -> {} tracks",
            pl.summary.name,
            pl.tracks.len()
        );
    }

    let qr = p.login_start(LoginMethod::Qr(QrVariant::App)).await?;
    if let LoginChallenge::Qr { image, .. } = &qr {
        println!("[qr] {image:?}");
    }
    println!("[qr] status = {:?}", p.login_poll(&qr).await?);
    Ok(())
}
