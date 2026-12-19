# Mono CLI

Build with `cargo build -p mono-cli`. Run `mono-cli serve` in a dedicated
terminal or start Mono Desktop. Use another terminal for commands. Both
processes must use the same `MONO_DATA_DIR` (or leave it unset in both).
Starting Desktop transfers ownership from the background player and reloads
the current track. A short playback interruption is possible.

```text
mono-cli providers
mono-cli search piano --provider netease --limit 5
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

## Offline queries

These commands read an existing Mono database without starting Desktop or
`serve`. No network refresh is performed. Use the same `MONO_DATA_DIR`.

```text
mono-cli accounts list
mono-cli likes list --provider netease --limit 5
mono-cli playlists list --provider bilibili
mono-cli playlists tracks PROVIDER:ID --offset 20
mono-cli history list --limit 10
mono-cli stats tracks
mono-cli stats artists --provider netease
```

Use `data.next_offset` until null. Limits are 1..100 (default 20).
All except playlist detail accept an optional provider key. Account summaries
describe cached data, not live login status. Null counts indicate missing data.
Use playlist refs as returned, including local and hybrid lists. Online details
require a cached page. Dynamic local playlists need the library engine.

Likes are grouped by provider, in cached playlist order, followed by IDs
outside the page marked `unordered` (null name if unknown). Local likes are
newest first. Source times are cache writes, not individual likes.
History lists distinct tracks by last play. Stats use lifetime counts in Mono
history, crediting each distinct artist name once per play. Bare `history`
retains its original IPC behavior.

## Listening journal

Start the updated player once to migrate the library. Both Desktop and
`serve` record locally. Clearing Recent also deletes journal entries.
Old lifetime counts cannot be reconstructed into plays. Check
`recording_since_ms` and `partial` before comparing periods.

```text
mono-cli listening summary --days 3
mono-cli listening events --days 3 --limit 50
mono-cli listening artists --days 30 --min-ms 30000
mono-cli listening tracks --provider netease --days 7
mono-cli listening providers --from-ms 1797292800000 --to-ms 1797552000000
```

Windows select whole plays by start time, inclusive from and exclusive to
(Unix milliseconds, default last 7 rolling days). Pin both bounds when
paging with --offset. --min-ms filters by measured listening time before
aggregation. Rankings use listening time, then plays. Collaborators each
receive full credit. Repeat plays count starts beyond the first per track
and provider, including manual replays.

Recording starts on observed Playing. Duration estimates use sampled
media progress, excluding pause and seek jumps. Checkpoints every 10s
can lag; open events include interruptions without a final checkpoint.
Rates use natural endings plus manual skips as denominator (null if none).
Completion requires natural end and at least 90% of known duration played;
quick skips are manual switches under 30s. Shutdown, stop and errors
are excluded from rates. Very short plays between polls may be missed.

## Analyze favorites from an agent

```text
mono-cli listening likes --provider netease
mono-cli listening likes --provider netease --days 30 --min-ms 30000 --all
mono-cli listening likes --help
```

This read-only report joins current cached likes to Mono history and logged
plays by provider-qualified `ref`. Check `sources` for snapshot timestamps and
`partial` / `recording_since_ms` for journal coverage. Missing cache metadata
can leave names unknown. Collection duration sums known positive durations.
History counts include starts across all available local history. Only
`totals`, rates, unique/repeat plays and each track's `window` use the time
and minimum-duration filters. Null history or window means no matching record.
The first 20 likes are ordered by measured time (treating missing events as 0)
then history starts, with zero-ms events ahead of completely unobserved likes
at the end. Summary counts span every page.
Use `--all` instead of pagination for a single export. The existing
`listening tracks` view returns both `ref` and its original `key`.

## Building another frontend

Use `mono_runtime::state::AppState` with `Events::default()`. Drive `pump`
on the owning thread roughly every 100 ms, passing `None` when there is no
IPC request. Drain `Events.messages` and redraw when `Events.changed` is set.
The controller owns playback, catalog, account refresh, local library watchers
and async completions. Call `prepare_for_quit` before dropping it. Windowing,
system integration and rendering belong to the frontend. No desktop toolkit
is required to compile or test the runtime.
