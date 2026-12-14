# Mono CLI

Build with `cargo build -p mono-cli`. Run `mono-cli serve` in a dedicated
terminal or start Mono Desktop. Use another terminal for commands. Both
processes must use the same `MONO_DATA_DIR` (or leave it unset in both).
Starting Desktop transfers ownership from the background player and reloads
the current track. A short playback interruption is possible.

```text
mono-cli providers
mono-cli search piano --provider qqmusic --limit 5
mono-cli play PROVIDER:ID
mono-cli play first.wav "second song.flac"
mono-cli queue list
mono-cli queue jump 1
mono-cli mode shuffle
mono-cli volume 35
mono-cli seek 30000
mono-cli pause
mono-cli resume
mono-cli next
mono-cli previous
mono-cli status
mono-cli watch
mono-cli history
mono-cli library search piano
mono-cli queue clear
mono-cli shutdown
```

Commands return JSON with `ok` and either `data` or `error`. Failures exit
nonzero. Use the `ref` from a search result for `PROVIDER:ID`. The default
provider is netease. Search limits range from 1 to 50. A successful `play`
acknowledges the request; check `status` for asynchronous playback errors.
Some services require login or a desktop player.

Queue indices are zero-based, seek uses milliseconds, and volume is 0 to 100.
Modes are `all`, `one`, and `shuffle`. `watch` polls every 500 ms and emits
changed snapshots as JSON lines until interrupted. History and indexed library
search return at most 100 tracks. Library search does not scan new folders.

`shutdown` applies only to `serve`. Both frontends use the same playback
controller, SQLite queue, resume rules, account selection and settings.
Restoring the saved queue does not automatically start playback. Online
tracks are resolved through their provider when loaded.

## Building another frontend

Use `mono_runtime::state::AppState` with `Events::default()`. Drive `pump`
on the owning thread roughly every 100 ms, passing `None` when there is no
IPC request. Drain `Events.messages` and redraw when `Events.changed` is set.
The controller owns playback, catalog, account refresh, local library watchers
and async completions. Call `prepare_for_quit` before dropping it. Windowing,
system integration and rendering belong to the frontend. No desktop toolkit
is required to compile or test the runtime.
