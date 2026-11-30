//! Read-only probe: where comment like / create tokens live in an
//! authenticated `WEB` comments response.
//! `cargo run -p mono-provider-ytmusic --example ytm_probe_comments -- <videoId>`

use mono_core::{MusicProvider, storage};
use mono_provider_ytmusic::YouTubeMusicProvider;
use serde_json::{Value, json};

fn paths(v: &Value, path: String, keys: &[&str], out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let p = format!("{path}.{k}");
                if keys.contains(&k.as_str()) {
                    out.push(format!(
                        "{p} = {}",
                        x.to_string().chars().take(160).collect::<String>()
                    ));
                }
                paths(x, p, keys, out);
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate().take(2) {
                paths(x, format!("{path}[{i}]"), keys, out);
            }
        }
        _ => {}
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let vid = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "SJKoWAd5ySo".into());
    let p = YouTubeMusicProvider::new();
    if let Some(sess) = storage::load::<String>("ytmusic-session.json") {
        p.import_session(&sess);
    }
    println!("logged in: {}", p.is_logged_in());
    let next = p.raw_web_youtube("next", json!({ "videoId": vid })).await?;
    let mut tok = None;
    let mut found = Vec::new();
    paths(&next, String::new(), &["token"], &mut found);
    for f in &found {
        if f.contains("engagementPanels") && f.contains("continuationCommand") {
            tok = f
                .split(" = ")
                .nth(1)
                .map(|s| s.trim_matches('"').to_string());
            break;
        }
    }
    let tok = tok.expect("comments token");
    let page = p
        .raw_web_youtube("next", json!({ "continuation": tok }))
        .await?;
    if let Some(muts) = page["frameworkUpdates"]["entityBatchUpdate"]["mutations"].as_array() {
        let mut seen = std::collections::HashSet::new();
        for m in muts {
            if let Some(obj) = m["payload"].as_object() {
                for (k, v) in obj {
                    if seen.insert(k.clone()) {
                        let s = if k == "engagementToolbarSurfaceEntityPayload" {
                            format!(
                                "{:?}",
                                v.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>())
                            )
                        } else {
                            v.to_string()
                        };
                        println!(
                            "--- {k} ({} chars): {}",
                            s.len(),
                            s.chars().take(1500).collect::<String>()
                        );
                    }
                }
            }
        }
    }
    let mut out = Vec::new();

    paths(
        &page,
        String::new(),
        &[
            "createCommentParams",
            "likeState",
            "performCommentActionEndpoint",
            "toolbarStateKey",
            "toolbarSurfaceKey",
            "commentKey",
            "entityKey",
        ],
        &mut out,
    );
    for o in out.iter().take(40) {
        println!("{o}");
    }
    Ok(())
}
