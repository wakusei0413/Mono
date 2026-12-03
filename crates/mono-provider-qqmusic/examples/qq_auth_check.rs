//! Exhaustive read-only verification of ALL QQ Music endpoints using exact
//! arguments that `mono-desktop` (`state.rs`) passes.
//! NEVER plays audio, NEVER mutates the user's account, NEVER prints secrets.

use mono_core::{
    HomeSection, MusicProvider, PlaybackRoute, Quality, SearchKind, SearchResults, storage,
};
use mono_provider_qqmusic::QqMusicProvider;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let qq = QqMusicProvider::new();
    let session =
        storage::load::<String>("qqmusic-session.json").expect("qqmusic-session.json required");
    qq.import_session(&session);
    assert!(qq.is_logged_in());

    let http = reqwest::Client::new();
    let mut failures: Vec<String> = Vec::new();
    let mut check = |name: &str, ok: bool, detail: String| {
        if ok {
            println!("  [PASS] {name}: {detail}");
        } else {
            println!("  [FAIL] {name}: {detail}");
            failures.push(format!("{name}: {detail}"));
        }
    };

    // 1. current_user
    let user = qq.current_user().await?;
    let u = user.expect("logged-in user");
    check(
        "current_user",
        !u.id.is_empty() && !u.nickname.is_empty() && u.avatar_url.is_some(),
        format!(
            "id={} nick={} avatar={}",
            u.id,
            u.nickname,
            u.avatar_url.is_some()
        ),
    );

    // 2. home
    let sections = qq.home().await?;
    let mut has_hero = false;
    let mut home_pl_id = None;
    let mut home_count = 0;
    for s in sections {
        match s {
            HomeSection::DailyHero { .. } => has_hero = true,
            HomeSection::PlaylistGrid { items, .. } => {
                home_count = items.len();
                home_pl_id = items.first().map(|p| p.id.clone());
            }
            HomeSection::TrackGrid { .. } => {}
        }
    }
    check(
        "home",
        has_hero && home_count >= 10,
        format!("hero={has_hero} playlists={home_count}"),
    );

    // 3. daily_tracks
    match qq.daily_tracks().await {
        Ok(tracks) => check(
            "daily_tracks",
            !tracks.is_empty(),
            format!(
                "{} tracks (first: {})",
                tracks.len(),
                tracks.first().map(|t| t.name.as_str()).unwrap_or("")
            ),
        ),
        Err(e) => check("daily_tracks", false, format!("{e:#}")),
    }

    // 4. user_playlists + created vs collected split (exact logic of Account::split_playlists)
    let pls = qq.user_playlists(&u.id).await?;
    let liked_pl = pls.iter().find(|p| p.is_liked).cloned();
    let (created, subscribed): (Vec<_>, Vec<_>) = pls
        .iter()
        .filter(|p| !p.is_liked)
        .partition(|p| p.creator.as_ref().map(|c| c.id.as_str()) == Some(u.id.as_str()));
    check(
        "user_playlists",
        liked_pl.is_some() && !created.is_empty() && !subscribed.is_empty(),
        format!(
            "liked={} created={} subscribed={}",
            liked_pl.is_some(),
            created.len(),
            subscribed.len()
        ),
    );

    // 5. playlist detail (liked, created, collected, home)
    let mut sample_free_track = None;
    let mut sample_vip_track = None;
    for (label, id_opt) in [
        ("playlist(liked)", liked_pl.as_ref().map(|p| p.id.clone())),
        ("playlist(created)", created.first().map(|p| p.id.clone())),
        (
            "playlist(collected)",
            subscribed.first().map(|p| p.id.clone()),
        ),
        ("playlist(home)", home_pl_id),
    ] {
        if let Some(id) = id_opt {
            match qq.playlist(&id).await {
                Ok(pl) => {
                    if label == "playlist(liked)" {
                        sample_free_track = pl.tracks.iter().find(|t| !t.vip).cloned();
                        sample_vip_track = pl.tracks.iter().find(|t| t.vip).cloned();
                    }
                    check(
                        label,
                        !pl.tracks.is_empty(),
                        format!("'{}' tracks={}", pl.summary.name, pl.tracks.len()),
                    );
                }
                Err(e) => check(label, false, format!("{e:#}")),
            }
        }
    }

    // 6. liked_track_ids
    let liked_ids = qq.liked_track_ids(&u.id).await?;
    check(
        "liked_track_ids",
        !liked_ids.is_empty(),
        format!("{} ids", liked_ids.len()),
    );

    // 7. saved_albums
    match qq.saved_albums().await {
        Ok(albs) => check(
            "saved_albums",
            !albs.is_empty(),
            format!(
                "{} albums (first: '{}' by '{}', cover={})",
                albs.len(),
                albs.first().map(|a| a.name.as_str()).unwrap_or(""),
                albs.first().map(|a| a.artist_name.as_str()).unwrap_or(""),
                albs.first().is_some_and(|a| a.cover_url.is_some()),
            ),
        ),
        Err(e) => check("saved_albums", false, format!("{e:#}")),
    }

    // 8. followed_artists
    match qq.followed_artists().await {
        Ok(arts) => check(
            "followed_artists",
            !arts.is_empty(),
            format!(
                "{} artists (first: '{}', avatar={})",
                arts.len(),
                arts.first().map(|a| a.name.as_str()).unwrap_or(""),
                arts.first().is_some_and(|a| a.avatar_url.is_some()),
            ),
        ),
        Err(e) => check("followed_artists", false, format!("{e:#}")),
    }

    // 9. search with EXACT state.rs limits (100 for Tracks, 60 for others)
    for (kind, limit) in [
        (SearchKind::Tracks, 100),
        (SearchKind::Playlists, 60),
        (SearchKind::Albums, 60),
        (SearchKind::Artists, 60),
    ] {
        match qq.search("晴天", kind, 0, limit).await {
            Ok(p) => check(
                &format!("search({kind:?}, limit={limit})"),
                !p.is_empty(),
                format!("total={} got={}", p.total, p.len()),
            ),
            Err(e) => check(
                &format!("search({kind:?}, limit={limit})"),
                false,
                format!("{e:#}"),
            ),
        }
    }

    // 10. stream URL resolution + HTTP HEAD reachability check (NO audio playback!)
    for (label, track_opt) in [
        ("stream(free)", sample_free_track.as_ref()),
        ("stream(vip)", sample_vip_track.as_ref()),
    ] {
        if let Some(t) = track_opt {
            match qq.stream(t.id(), Quality::Higher).await {
                Ok(PlaybackRoute::Stream(s)) => {
                    let mut req = http.head(&s.url);
                    for (k, v) in &s.headers {
                        req = req.header(k, v);
                    }
                    let status = req.send().await.map(|r| r.status().as_u16()).unwrap_or(0);
                    check(
                        label,
                        status == 200 || status == 206,
                        format!(
                            "'{}' fmt={} q={:?} trial={} http={status}",
                            t.name, s.format, s.quality, s.trial
                        ),
                    );
                }
                Ok(PlaybackRoute::Delegated(_)) => {
                    check(label, false, "unexpected delegated".into())
                }
                Err(e) => check(label, false, format!("'{}' {e:#}", t.name)),
            }
        }
    }

    // 11. comments with EXACT state.rs args: offset=0, limit=30 AND page 2 offset=25, limit=30!
    // Use a FRESH provider instance to also verify cold-cache `song_numeric_id` resolution!
    let qq_cold = QqMusicProvider::new();
    qq_cold.import_session(&session);
    let test_mid = "0039MnYb0qxYhV"; // 晴天
    match qq_cold.comments(test_mid, 0, 30).await {
        Ok(p0) => {
            check(
                "comments(cold, offset=0, limit=30)",
                !p0.hot.is_empty() && !p0.comments.is_empty() && p0.total > 0,
                format!(
                    "total={} hot={} latest={} has_more={}",
                    p0.total,
                    p0.hot.len(),
                    p0.comments.len(),
                    p0.has_more
                ),
            );
            let p0_first = p0.comments.first().map(|c| c.id.clone());
            match qq_cold
                .comments(test_mid, p0.comments.len() as u32, 30)
                .await
            {
                Ok(p1) => {
                    let p1_first = p1.comments.first().map(|c| c.id.clone());
                    check(
                        "comments(page2, limit=30)",
                        !p1.comments.is_empty() && p1_first != p0_first,
                        format!(
                            "latest={} distinct_page={}",
                            p1.comments.len(),
                            p1_first != p0_first
                        ),
                    );
                }
                Err(e) => check("comments(page2, limit=30)", false, format!("{e:#}")),
            }
        }
        Err(e) => check(
            "comments(cold, offset=0, limit=30)",
            false,
            format!("{e:#}"),
        ),
    }

    // 12. lyrics (both Chinese and English track with translation)
    match qq.lyrics(test_mid).await {
        Ok(l) => check(
            "lyrics(晴天)",
            !l.is_empty(),
            format!("{} lines", l.lines.len()),
        ),
        Err(e) => check("lyrics(晴天)", false, format!("{e:#}")),
    }
    if let Some(t) = sample_vip_track.as_ref() {
        match qq.lyrics(t.id()).await {
            Ok(l) => {
                let with_tr = l.lines.iter().filter(|x| x.translation.is_some()).count();
                check(
                    "lyrics(liked track)",
                    !l.is_empty(),
                    format!("'{}' lines={} translated={with_tr}", t.name, l.lines.len()),
                );
            }
            Err(e) => check("lyrics(liked track)", false, format!("{e:#}")),
        }
    }

    // 13. album, artist, artist_albums
    let search_t = qq.search("周杰伦", SearchKind::Tracks, 0, 5).await?;
    if let SearchResults::Tracks(ts) = search_t.results
        && let Some(t) = ts.first()
    {
        match qq.album(&t.album.id).await {
            Ok((a, list)) => check(
                "album",
                !list.is_empty(),
                format!("'{}' ({} tracks)", a.name, list.len()),
            ),
            Err(e) => check("album", false, format!("{e:#}")),
        }
        if let Some(art) = t.artists.first() {
            match qq.artist(&art.id).await {
                Ok((a, list)) => check(
                    "artist",
                    !list.is_empty(),
                    format!(
                        "'{}' ({} tracks, {} albums)",
                        a.name,
                        list.len(),
                        a.album_count
                    ),
                ),
                Err(e) => check("artist", false, format!("{e:#}")),
            }
            match qq.artist_albums(&art.id).await {
                Ok(albs) => check(
                    "artist_albums",
                    !albs.is_empty(),
                    format!("{} albums", albs.len()),
                ),
                Err(e) => check("artist_albums", false, format!("{e:#}")),
            }
        }
    }

    println!("\n=== SUMMARY: {} failures ===", failures.len());
    if !failures.is_empty() {
        for f in &failures {
            println!("  - {f}");
        }
        std::process::exit(1);
    }
    Ok(())
}
