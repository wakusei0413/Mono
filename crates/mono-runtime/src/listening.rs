//! Per-play journal. Sample decoder progress, not elapsed time spent in the UI.
use anyhow::{Context, Result, ensure};
use mono_audio::{PlaybackState, Status};
use mono_core::{Database, ProviderId, Track, now_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    time::Instant,
};

#[derive(Serialize, Deserialize, Default)]
struct Listen {
    started_ms: u64,
    updated_ms: u64,
    duration_ms: u64,
    start_position_ms: u64,
    position_ms: u64,
    listened_ms: u64,
    pauses: u32,
    seeks: u32,
    outcome: Option<String>,
    #[serde(rename = "ref")]
    reference: String,
    name: String,
    artists: Vec<String>,
    album: String,
}
impl Listen {
    fn complete(&self) -> bool {
        self.outcome.as_deref() == Some("ended")
            && self.duration_ms > 0
            && self.listened_ms as f64 >= self.duration_ms as f64 * 0.9
    }
}
#[derive(Default)]
pub(crate) struct Recorder {
    active: Option<(i64, Listen)>,
    sample: Option<Instant>,
    saved: Option<Instant>,
}
impl Recorder {
    pub fn reset_sample(&mut self) {
        self.sample = None;
    }
    fn save(&mut self, db: &Database) {
        if let Some((id, event)) = &mut self.active {
            event.updated_ms = now_ms();
            if let Err(e) = db.update_listen(*id, event) {
                log::warn!("listening checkpoint: {e}");
            }
            self.saved = Some(Instant::now());
        }
    }
    pub fn pause(&mut self, db: &Database) {
        if let Some((_, event)) = &mut self.active {
            event.pauses += 1;
        }
        self.reset_sample();
        self.save(db);
    }
    pub fn seek(&mut self, db: &Database) {
        if let Some((_, event)) = &mut self.active {
            event.seeks += 1;
        }
        self.reset_sample();
        self.save(db);
    }
    pub fn finish(&mut self, db: &Database, reason: &str) {
        if let Some((_, event)) = &mut self.active {
            event.outcome = Some(reason.into());
        }
        self.save(db);
        *self = Self::default();
    }
    pub fn observe(&mut self, db: &Database, t: &Track, s: &Status) {
        self.at(db, t, s, Instant::now())
    }
    fn at(&mut self, db: &Database, t: &Track, s: &Status, now: Instant) {
        if s.state != PlaybackState::Playing {
            self.reset_sample();
            return;
        }
        let pos = s.position.as_millis() as u64;
        let duration = if s.duration.is_zero() {
            t.duration_ms
        } else {
            s.duration.as_millis() as u64
        };
        if self.active.is_none() {
            let time = now_ms();
            let event = Listen {
                started_ms: time,
                updated_ms: time,
                start_position_ms: pos,
                position_ms: pos,
                duration_ms: duration,
                reference: format!("{}:{}", t.key.provider.key(), t.id()),
                name: t.name.clone(),
                artists: t.artists.iter().map(|a| a.name.clone()).collect(),
                album: t.album.name.clone(),
                ..Default::default()
            };
            match db.start_listen(t.key.provider, time, &event) {
                Ok(id) => self.active = Some((id, event)),
                Err(e) => {
                    log::warn!("start listening event: {e}");
                    return;
                }
            }
            self.saved = Some(now);
        }
        let (_, event) = self.active.as_mut().unwrap();
        if let Some(last) = self.sample {
            let elapsed = now.saturating_duration_since(last).as_millis() as u64;
            let delta = pos.saturating_sub(event.position_ms);
            // Ignore discontinuities, including delayed seeks after the initial reset.
            if delta <= elapsed + 250 {
                event.listened_ms += delta;
            }
        }
        self.sample = Some(now);
        event.position_ms = pos;
        event.duration_ms = duration;
        if self
            .saved
            .is_some_and(|last| now.saturating_duration_since(last).as_secs() >= 10)
        {
            self.save(db);
        }
    }
}

#[derive(Default, Serialize)]
struct Totals {
    plays: u64,
    listened_ms: u64,
    ended: u64,
    completed: u64,
    skipped: u64,
    quick_skips: u64,
    open: u64,
    errors: u64,
    pauses: u64,
    seeks: u64,
}
impl Totals {
    fn add(&mut self, e: &Listen) {
        self.plays += 1;
        self.listened_ms += e.listened_ms;
        self.pauses += e.pauses as u64;
        self.seeks += e.seeks as u64;
        match e.outcome.as_deref() {
            Some("ended") => {
                self.ended += 1;
                self.completed += u64::from(e.complete());
            }
            Some("skipped") => {
                self.skipped += 1;
                self.quick_skips += u64::from(e.listened_ms < 30000);
            }
            Some("error") => self.errors += 1,
            None => self.open += 1,
            _ => {}
        }
    }
}

pub fn report(args: &[&str]) -> Result<Value> {
    let mut from = None;
    let mut to = None;
    let mut days = None;
    let mut provider = None;
    let mut limit = 20usize;
    let mut offset = 0usize;
    let mut min = 0u64;
    let (view, opts) = args
        .split_first()
        .context("expected summary, events, tracks, artists or providers")?;
    for pair in opts.chunks(2) {
        match pair {
            ["--days", n] => days = Some(n.parse::<u64>()?),
            ["--from-ms", n] => from = Some(n.parse::<u64>()?),
            ["--to-ms", n] => to = Some(n.parse::<u64>()?),
            ["--provider", p] => {
                provider = Some(ProviderId::from_enabled_key(p).context("unknown provider")?)
            }
            ["--limit", n] => limit = n.parse()?,
            ["--offset", n] => offset = n.parse()?,
            ["--min-ms", n] => min = n.parse()?,
            _ => anyhow::bail!("invalid listening option; see --help"),
        }
    }
    ensure!(
        matches!(
            *view,
            "summary" | "events" | "tracks" | "artists" | "providers"
        ),
        "unknown listening view"
    );
    ensure!(
        days.is_none() || from.is_none(),
        "choose --days or --from-ms"
    );
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    let end = to.unwrap_or_else(|| now_ms() + 1);
    let start = from.unwrap_or(
        end.saturating_sub(
            days.unwrap_or(7)
                .checked_mul(86400000)
                .context("days overflow")?,
        ),
    );
    ensure!(start < end && end <= i64::MAX as u64, "invalid time range");
    let db = Database::open_read_only()?;
    analyze(
        &db,
        Window {
            start,
            end,
            provider,
            min,
        },
        view,
        offset,
        limit,
    )
}

struct Window {
    start: u64,
    end: u64,
    provider: Option<ProviderId>,
    min: u64,
}
fn analyze(db: &Database, w: Window, view: &str, offset: usize, limit: usize) -> Result<Value> {
    let since = db.listening_since()?;
    let mut totals = Totals::default();
    let mut unique = HashSet::new();
    let mut groups = BTreeMap::<String, (String, Totals)>::new();
    let mut items = Vec::new();
    for (id, e) in db.listens::<Listen>(w.start, w.end, w.provider)? {
        if e.listened_ms < w.min {
            continue;
        }
        totals.add(&e);
        unique.insert(e.reference.clone());
        let mut add = |key: &str, label: &str| {
            groups
                .entry(key.into())
                .or_insert_with(|| (label.into(), Totals::default()))
                .1
                .add(&e)
        };
        match view {
            "events" => {
                if totals.plays > offset as u64 && items.len() < limit {
                    let mut row = json!(e);
                    row["id"] = json!(id);
                    row["completed"] = json!(e.complete());
                    items.push(row);
                }
            }
            "tracks" => add(&e.reference, &e.name),
            "artists" => {
                for a in e
                    .artists
                    .iter()
                    .filter(|a| !a.is_empty())
                    .collect::<HashSet<_>>()
                {
                    add(a, a);
                }
            }
            "providers" => {
                if let Some((key, _)) = e.reference.split_once(':') {
                    add(key, key);
                }
            }
            _ => {}
        }
    }
    let mut data = json!({"from_ms":w.start,"to_ms":w.end,"recording_since_ms":since,"partial":w.start<since,"min_ms":w.min,"totals":totals,"unique_tracks":unique.len(),"repeat_plays":totals.plays-unique.len() as u64});
    let decided = totals.ended + totals.skipped;
    data["skip_rate"] = json!((decided > 0).then(|| totals.skipped as f64 / decided as f64));
    data["completion_rate"] =
        json!((decided > 0).then(|| totals.completed as f64 / decided as f64));
    if view != "summary" {
        let total = if view == "events" {
            totals.plays as usize
        } else {
            let mut rows: Vec<_> = groups.into_iter().collect();
            rows.sort_by_key(|(_, (_, t))| std::cmp::Reverse((t.listened_ms, t.plays)));
            let len = rows.len();
            items.extend(
                rows.into_iter()
                    .skip(offset)
                    .take(limit)
                    .map(|(key, (name, t))| json!({"key":key,"name":name,"totals":t})),
            );
            len
        };
        let next = offset.saturating_add(limit);
        data["total"] = json!(total);
        data["next_offset"] = json!((next < total).then_some(next));
        data[view] = Value::Array(items);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn repeated_track_pause_seek_and_clear() -> Result<()> {
        let db = Database::open_in_memory()?;
        let t = Track {
            key: mono_core::TrackKey {
                provider: ProviderId::NetEase,
                id: "42".into(),
            },
            name: "example".into(),
            artists: vec![],
            album: Default::default(),
            duration_ms: 10000,
            alias: None,
            vip: false,
        };
        let mut r = Recorder::default();
        let start = Instant::now();
        let sample = |r: &mut Recorder, sec, pos| {
            r.at(
                &db,
                &t,
                &Status {
                    state: PlaybackState::Playing,
                    position: Duration::from_secs(pos),
                    ..Default::default()
                },
                start + Duration::from_secs(sec),
            )
        };
        sample(&mut r, 0, 0);
        sample(&mut r, 1, 1);
        r.pause(&db);
        sample(&mut r, 61, 1);
        r.seek(&db);
        sample(&mut r, 62, 9);
        sample(&mut r, 63, 10);
        r.finish(&db, "ended");
        sample(&mut r, 64, 0);
        sample(&mut r, 74, 10);
        r.finish(&db, "ended");
        sample(&mut r, 75, 0);
        r.finish(&db, "skipped");
        let summary = |min| {
            analyze(
                &db,
                Window {
                    start: 0,
                    end: now_ms() + 1,
                    provider: Some(ProviderId::NetEase),
                    min,
                },
                "events",
                0,
                2,
            )
        };
        let v = summary(0)?;
        assert_eq!(v["totals"]["listened_ms"], 12000);
        assert_eq!(v["repeat_plays"], 2);
        assert_eq!(v["totals"]["completed"], 1);
        assert_eq!(v["totals"]["quick_skips"], 1);
        assert_eq!(v["next_offset"], 2);
        assert_eq!(v["events"][0]["outcome"], "skipped");
        assert_eq!(summary(3000)?["total"], 1);
        db.clear_play_history()?;
        assert_eq!(summary(0)?["total"], 0);
        Ok(())
    }
}
