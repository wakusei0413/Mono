use anyhow::{Context, Result, bail};
use mono_runtime::{Command as C, ipc};
use serde_json::{Value, json};
use std::process::ExitCode;

const HELP: &str = "mono-cli [--json] serve | providers | search QUERY [--provider KEY] [--limit 1..50] | play PROVIDER:ID | play FILE... | status | watch | history | library search QUERY | queue [list|jump INDEX|clear] | mode all|one|shuffle | pause | resume | next | previous | seek MILLISECONDS | volume 0..100 | shutdown
Offline: accounts list | likes list | playlists list | playlists tracks PROVIDER:ID | history list | stats artists | stats tracks
Options: [--provider KEY] (except playlists tracks) [--limit 1..100] [--offset N]
listening summary|events|tracks|artists|providers|likes [--days N | --from-ms N] [--to-ms N] [--min-ms N] [--provider KEY] [--all (likes only) | --limit 1..100 --offset N]
For favorites analysis see listening likes --help";

fn inspect(query: mono_runtime::insights::Query, options: &[&str]) -> Result<Value> {
    let mut provider = None;
    let mut limit = 20;
    let mut offset = 0;
    for pair in options.chunks(2) {
        match pair {
            ["--provider", key] if provider.is_none() => provider = Some(*key),
            ["--limit", n] => limit = n.parse().context("invalid limit")?,
            ["--offset", n] => offset = n.parse().context("invalid offset")?,
            _ => bail!(HELP),
        }
    }
    let data = mono_runtime::insights::read(query, provider, limit, offset)?;
    Ok(json!({"ok":true,"data":data}))
}

fn run() -> Result<Value> {
    use mono_runtime::insights::Query;
    let args: Vec<_> = std::env::args().skip(1).filter(|a| a != "--json").collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let cmd = match args.as_slice() {
        [] | ["--help" | "-h"] => return Ok(json!({"ok":true,"usage":HELP})),
        ["listening", "--help" | "-h"] => {
            return Ok(json!({"ok":true,
            "usage":"mono-cli listening summary|events|tracks|artists|providers|likes [--days N | --from-ms N] [--to-ms N] [--min-ms N] [--provider KEY] [--all (likes only) | --limit 1..100 --offset N]",
            "details":"See mono-cli listening likes --help for favorites analysis."}));
        }
        ["listening", "likes", "--help" | "-h"] => {
            return Ok(json!({"ok":true,
            "usage":"mono-cli listening likes [--provider KEY] [--days N | --from-ms N] [--to-ms N] [--min-ms N] [--all | --limit 1..100 --offset N]",
            "example":"mono-cli listening likes --provider netease --days 7 --all",
            "scope":"Current locally cached likes ranked by window listened_ms, then history_play_count. Default: 7 days, 20 rows. Summary covers all matching likes. Check partial and recording_since_ms.",
            "history_play_count":"Local history including starts, independent of window and --min-ms. Null means no matching history.",
            "window":"Only logged events matching time and minimum duration. Null means no matching event."}));
        }
        ["listening", args @ ..] => {
            return Ok(json!({"ok":true,"data":mono_runtime::listening::report(args)?}));
        }
        ["serve"] => {
            mono_runtime::serve()?;
            return Ok(json!({"ok":true}));
        }
        ["providers"] => return Ok(json!({"ok":true,"data":mono_runtime::online::keys()})),
        ["search", query, options @ ..] => {
            let mut key = mono_runtime::online::default_platform().key();
            let mut limit = 10;
            for pair in options.chunks(2) {
                match pair {
                    ["--provider", v] => key = v,
                    ["--limit", n] => limit = n.parse()?,
                    _ => bail!(HELP),
                }
            }
            C::Search(
                mono_runtime::online::provider(key)?,
                query.to_string(),
                limit,
            )
        }
        ["play", reference]
            if reference
                .split_once(':')
                .is_some_and(|(k, _)| k.len() > 1 && !k.contains(['/', '\\'])) =>
        {
            mono_runtime::online::play(reference)?
        }
        ["play", paths @ ..] => C::Play(
            paths
                .iter()
                .map(std::path::absolute)
                .collect::<std::io::Result<_>>()?,
        ),
        ["watch"] => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let mut last = Value::Null;
            loop {
                let current = rt.block_on(ipc::send(C::Status))?;
                if current["ok"] != true {
                    return Ok(current);
                }
                if current != last {
                    use std::io::Write;
                    writeln!(std::io::stdout().lock(), "{current}")?;
                    last = current;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
        ["history"] => C::History,
        ["history", "list", opts @ ..] | ["history", opts @ ..] => {
            return inspect(Query::History, opts);
        }
        ["accounts", "list", opts @ ..] => return inspect(Query::Accounts, opts),
        ["likes", "list", opts @ ..] => return inspect(Query::Likes, opts),
        ["playlists", "list", opts @ ..] => return inspect(Query::Playlists, opts),
        ["playlists", "tracks", id, opts @ ..] => return inspect(Query::Playlist(id), opts),
        ["stats", "artists", opts @ ..] => return inspect(Query::Artists, opts),
        ["stats", "tracks", opts @ ..] => return inspect(Query::Tracks, opts),
        ["library", "search", q] => C::Library(q.to_string()),
        ["mode", mode] => C::mode(mode)?,
        ["queue", "jump", i] => C::Jump(i.parse()?),
        ["queue", "clear"] => C::Clear,
        ["status"] => C::Status,
        ["queue"] | ["queue", "list"] => C::Queue,
        ["pause"] => C::Pause,
        ["resume"] => C::Resume,
        ["next"] => C::Next,
        ["previous"] => C::Previous,
        ["seek", ms] => C::Seek(ms.parse()?),
        ["volume", v] => C::Volume(v.parse()?),
        ["shutdown"] => C::Shutdown,
        _ => bail!(HELP),
    };
    cmd.validate()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(ipc::send(cmd))
        .context("Cannot contact Mono; open the desktop app or run mono-cli serve")
}

fn main() -> ExitCode {
    let response = run().unwrap_or_else(|e| json!({"ok":false,"error":format!("{e:#}")}));
    println!("{response}");
    if response["ok"] == true {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
