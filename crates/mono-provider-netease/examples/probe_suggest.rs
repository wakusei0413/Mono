//! Read-only probe of the search-box endpoints (hot searches, suggestions):
//! `cargo run -p mono-provider-netease --example probe_suggest -- 晴`
use mono_provider_netease::NetEaseProvider;
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let kw = std::env::args().nth(1).unwrap_or_else(|| "晴".into());
    let p = NetEaseProvider::new();
    for (name, res) in [
        (
            "weapi hot/detail",
            p.raw_weapi("/hotsearchlist/get", json!({})).await,
        ),
        (
            "weapi search/hot/detail",
            p.raw_weapi("/search/hot/detail", json!({})).await,
        ),
        (
            "weapi suggest/keyword",
            p.raw_weapi("/search/suggest/keyword", json!({ "s": kw }))
                .await,
        ),
        (
            "eapi suggest/keyword",
            p.raw_eapi("/search/suggest/keyword", json!({ "s": kw }))
                .await,
        ),
        (
            "weapi suggest/web",
            p.raw_weapi("/search/suggest/web", json!({ "s": kw })).await,
        ),
    ] {
        match res {
            Ok(v) => println!(
                "{name}: {}\n",
                v.to_string().chars().take(700).collect::<String>()
            ),
            Err(e) => println!("{name}: ERR {e}\n"),
        }
    }
    Ok(())
}
