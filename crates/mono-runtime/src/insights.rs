//! Offline queries shared by frontends. Never initialize playback or provider sessions.
use anyhow::{Context, Result, ensure};
use mono_core::{Database, PlaylistSummary, ProviderId, Track};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy)]
pub enum Query<'a> {
    Accounts,
    Likes,
    Playlists,
    Playlist(&'a str),
    History,
    Artists,
    Tracks,
}

#[derive(serde::Deserialize)]
struct Page {
    tracks: Vec<Track>,
}

fn track(t: &Track) -> Value {
    json!({"ref":format!("{}:{}",t.key.provider.key(),t.id()),"name":t.name,"artist":t.artist_names(),"album":t.album.name,"duration_ms":t.duration_ms,"vip":t.vip})
}

fn provider(key: &str) -> Result<ProviderId> {
    ProviderId::from_enabled_key(key).context("unknown provider; use local or a key from providers")
}

pub fn read(query: Query<'_>, key: Option<&str>, limit: usize, offset: usize) -> Result<Value> {
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    let filter = key.map(provider).transpose()?;
    let db = Database::open_read_only()?;
    let mut data = json!({"source":"local_snapshot","offset":offset,"limit":limit});
    let mut items = Vec::new();
    match query {
        Query::History | Query::Artists | Query::Tracks => {
            let mut rows = db.history_entries(filter)?;
            if matches!(query, Query::Artists) {
                let mut counts = BTreeMap::new();
                for (t, _, count) in &rows {
                    for name in t
                        .artists
                        .iter()
                        .map(|a| a.name.trim())
                        .filter(|s| !s.is_empty())
                        .collect::<HashSet<_>>()
                    {
                        *counts.entry(name).or_insert(0u64) += count;
                    }
                }
                let mut artists: Vec<_> = counts.into_iter().collect();
                artists.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
                items.extend(
                    artists
                        .into_iter()
                        .map(|(name, count)| json!({"artist":name,"play_count":count})),
                );
            } else {
                if matches!(query, Query::Tracks) {
                    rows.sort_by_key(|r| std::cmp::Reverse(r.2));
                }
                for (t, time, count) in rows {
                    let mut item = track(&t);
                    item["played_at_ms"] = json!(time);
                    item["play_count"] = json!(count);
                    items.push(item);
                }
            }
        }
        Query::Playlist(reference) => {
            ensure!(
                filter.is_none(),
                "playlist reference already includes provider"
            );
            let (key, id) = reference
                .split_once(':')
                .filter(|(_, id)| !id.is_empty())
                .context("expected provider:id")?;
            if key == "hybrid" {
                let list = db
                    .hybrid_playlists()
                    .into_iter()
                    .find(|l| l.id == id)
                    .context("unknown hybrid playlist")?;
                data["updated_at_ms"] = json!(list.updated_at_ms);
                items.extend(list.tracks.iter().map(track));
            } else if provider(key)? == ProviderId::Local {
                let list = db
                    .local_playlists()
                    .into_iter()
                    .find(|l| l.id == id)
                    .context("unknown local playlist")?;
                ensure!(
                    list.query.is_none(),
                    "dynamic playlists require the library engine"
                );
                items = local_tracks(&db, list.track_ids);
            } else {
                let (page, time) = db
                    .load_page::<Page>(&format!("playlist:{reference}"))
                    .context("playlist not cached; open it in Mono to refresh")?;
                data["updated_at_ms"] = json!(time);
                items.extend(page.tracks.iter().map(track));
            }
        }
        _ => {
            let mut sources = Vec::new();
            for p in ProviderId::ENABLED
                .into_iter()
                .filter(|p| filter.is_none_or(|f| f == *p))
            {
                let key = p.key();
                if p == ProviderId::Local {
                    match query {
                        Query::Likes => items.extend(local_tracks(&db, db.local_liked_ids())),
                        Query::Playlists => {
                            for l in db.local_playlists() {
                                items.push(json!({"ref":format!("local:{}",l.id),"name":l.name,"dynamic":l.query.is_some(),"track_count":l.query.is_none().then_some(l.track_ids.len())}));
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                let lists = db.collection_snapshot::<Vec<PlaylistSummary>>(p, "playlists")?;
                let likes = db.collection_snapshot::<Vec<String>>(p, "liked")?;
                let mut summary = json!({"provider":key,"likes":likes.as_ref().map(|v|v.0.len()),"likes_updated_at_ms":likes.as_ref().map(|v|v.1),"playlists":lists.as_ref().map(|v|v.0.len()),"playlists_updated_at_ms":lists.as_ref().map(|v|v.1)});
                let lists = lists.map(|v| v.0).unwrap_or_default();
                match query {
                    Query::Accounts => {
                        let profile = db.load_account_profile(p);
                        if profile.is_some() || likes.is_some() || !summary["playlists"].is_null() {
                            summary["nickname"] = json!(profile.map(|u| u.nickname));
                            items.push(summary);
                        }
                    }
                    Query::Playlists => {
                        for l in lists {
                            items.push(json!({"ref":format!("{key}:{}",l.id),"name":l.name,"track_count":l.track_count,"is_liked":l.is_liked}));
                        }
                        sources.push(summary);
                    }
                    Query::Likes => {
                        let cached = lists.iter().find(|l| l.is_liked).and_then(|l| {
                            db.load_page::<Page>(&format!("playlist:{key}:{}", l.id))
                        });
                        summary["page_updated_at_ms"] = json!(cached.as_ref().map(|v| v.1));
                        let mut remaining = likes.map(|v| v.0.into_iter().collect::<HashSet<_>>());
                        if let Some((page, _)) = cached {
                            for t in page.tracks {
                                if t.key.provider == p
                                    && remaining.as_mut().is_none_or(|ids| ids.remove(t.id()))
                                {
                                    items.push(track(&t));
                                }
                            }
                        }
                        if let Some(ids) = remaining {
                            summary["outside_playlist"] = json!(ids.len());
                            if !ids.is_empty() {
                                let known: HashMap<_, _> = db
                                    .history_entries(Some(p))?
                                    .into_iter()
                                    .map(|(t, _, _)| (t.id().to_owned(), t))
                                    .collect();
                                let mut ids: Vec<_> = ids.into_iter().collect();
                                ids.sort();
                                for id in ids {
                                    let mut v = known.get(&id).map(track).unwrap_or_else(
                                        || json!({"ref":format!("{key}:{id}"),"name":null}),
                                    );
                                    v["unordered"] = json!(true);
                                    items.push(v);
                                }
                            }
                        }
                        sources.push(summary);
                    }
                    _ => unreachable!(),
                }
            }
            if matches!(query, Query::Playlists) && filter.is_none() {
                for l in db.hybrid_playlists() {
                    items.push(json!({"ref":format!("hybrid:{}",l.id),"name":l.name,"track_count":l.tracks.len()}));
                }
            }
            if !sources.is_empty() {
                data["sources"] = json!(sources);
            }
        }
    }
    let field = match query {
        Query::Accounts => "accounts",
        Query::Artists => "artists",
        Query::Playlists => "playlists",
        _ => "tracks",
    };
    data["total"] = json!(items.len());
    let end = offset.saturating_add(limit);
    data["next_offset"] = json!((end < items.len()).then_some(end));
    data[field] = Value::Array(items.into_iter().skip(offset).take(limit).collect());
    Ok(data)
}

fn local_tracks(db: &Database, ids: Vec<String>) -> Vec<Value> {
    if ids.is_empty() {
        return Vec::new();
    }
    let index: HashMap<_, _> = db
        .local_load_tracks()
        .into_iter()
        .map(|r| (r.track.id().to_owned(), r.track))
        .collect();
    ids.into_iter()
        .map(|id| {
            index
                .get(&id)
                .map(track)
                .unwrap_or_else(|| json!({"ref":format!("local:{id}"),"name":null}))
        })
        .collect()
}
