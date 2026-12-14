use anyhow::{Context, Result, bail};
use mono_runtime::{Command as C, ipc};
use serde_json::{Value, json};
use std::process::ExitCode;

const HELP: &str = "mono-cli [--json] serve | providers | search QUERY [--provider KEY] [--limit 1..50] | play PROVIDER:ID | play FILE... | status | watch | history | library search QUERY | queue [list|jump INDEX|clear] | mode all|one|shuffle | pause | resume | next | previous | seek MILLISECONDS | volume 0..100 | shutdown";

fn run() -> Result<Value> {
    let args: Vec<_> = std::env::args().skip(1).filter(|a| a != "--json").collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let cmd = match args.as_slice() {
        [] | ["--help" | "-h"] => return Ok(json!({"ok":true,"usage":HELP})),
        ["serve"] => {
            mono_runtime::serve()?;
            return Ok(json!({"ok":true}));
        }
        ["providers"] => return Ok(json!({"ok":true,"data":mono_runtime::online::keys()})),
        ["search", query, options @ ..] => {
            let mut key = "netease";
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
