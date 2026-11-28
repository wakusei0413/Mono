# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Mono (单声道) is a lightweight music client: a pure Rust core plus a native GPUI desktop UI (no Electron or WebView). It aggregates music platforms; NetEase Cloud Music is the only one implemented so far. The long-term plan (mobile via UniFFI, sync server, more providers) is in `docs/PLAN.md`. Current focus is **desktop, debug builds only**.

## Commands

```sh
cargo run                                   # desktop app (default member apps/mono-desktop, binary `mono`)
cargo build -p mono-desktop
cargo test --workspace                      # unit tests live in mono-core and mono-provider-netease
cargo test -p mono-core queue::tests::shuffle_keeps_current_and_visits_all   # single test
cargo clippy --workspace --message-format short
cargo fmt --all
cargo run -p mono-provider-netease --example smoke -- 晴天   # live check of anonymous NetEase endpoints
```

The first build compiles GPUI and takes about 6 minutes; incremental builds take about 5 seconds. Windows linking problems (`LNK1104 msvcrt.lib`, lld-link setup) are covered in `docs/DEVELOPMENT.md`. A running `mono.exe` locks the binary, so close it (or rename the running exe) before rebuilding.

Dev shortcuts (env vars read at startup, see `AppState::apply_dev_start` and `MonoApp::new`):

```sh
MONO_DEV_ROUTE=playlist:<id> | daily | settings | search:<kw>[:tracks|playlists|albums|artists]
MONO_DEV_PLAY=1      # autoplay that route
MONO_DEV_LYRICS=1    # open the now-playing page
MONO_DEV_LOGIN=1     # open the QR login dialog
RUST_LOG=info,mono_provider_netease=debug,mono::image_cache=debug
```

`crates/mono-provider-netease/examples/probe*.rs` are read-only endpoint probes. They import the saved session from `%APPDATA%\Mono\netease-session.json` and use `raw_weapi` / `raw_eapi` to inspect response shapes before writing parsers.

## Architecture

```
crates/mono-core              UI-agnostic: domain models, MusicProvider trait, PlayQueue, LRC parser, JSON storage
crates/mono-audio             audio thread + progressive HTTP streaming into rodio/symphonia
crates/mono-provider-netease  NetEase client (weapi/eapi crypto, endpoints, JSON -> model parsing)
apps/mono-desktop             GPUI + gpui-kit desktop app
```

**Provider abstraction.** `mono_core::MusicProvider` (async-trait, `Send + Sync`) is the single interface to a platform. Only `id`, `capabilities`, `search`, `playlist` and `stream` are required; every other method defaults to a typed `Unsupported` error (`mono_core::is_unsupported`). `capabilities()` returns a `Capabilities` flag set (Home, Daily, LikedTracks, Like, SavedAlbums, Comments, LikeCount, …) plus `login_methods`, and the UI shows or hides entries from it: sidebar categories, like/comment buttons, the comments tab. Login is `login_start(LoginMethod) -> LoginChallenge`, then `login_poll` (QR) or `login_complete` (OAuth PKCE, not used yet). `stream()` returns `PlaybackRoute::Stream(StreamSource { url, headers, expires_at, range… })` for Mono's engine, or `PlaybackRoute::Delegated` for DRM platforms (Spotify/Apple Music via official SDKs, not wired up yet). Every `Track` carries a `TrackKey { provider, id }`, and the desktop dispatches each call to the provider that owns the track. Implemented: NetEase, QQ Music, local files. Platforms in `ProviderId::ALL` without an implementation are shown as "即将支持" in settings.

**Playback.** `mono_audio::PlaybackBackend` (load/play/pause/seek/status + `drain_events()` for `Ended`/`Failed { expired }`) is all `AppState` talks to; `mono_audio::Player` is the rodio backend. When a signed URL expires (HTTP 403/410, or past `expires_at` when resuming with the download incomplete), `AppState` resolves a fresh URL once and reloads at the same position (`LoadKind::Refresh`). `PlayQueue` holds a single platform's tracks: `replace` keeps only the clicked track's platform (e.g. from mixed play history), and `play_next` refuses other platforms.

**NetEase specifics.** `weapi` (web encryption) works for most reads. Several endpoints are rejected by risk control (`-460`/`-462`/`50000005`) and must use `eapi` (the desktop client's encryption): search (`/cloudsearch/pc`), QR login (`type: 3`), stream URLs, and likes (`/song/like`). Account-changing calls go through `NetEaseProvider::write`, which tries weapi and falls back to eapi on `-46x`. Cookies are tracked manually so they can be persisted, and the login cookie arrives via `Set-Cookie` on the eapi `803` response. Counts can come back as floats (`num()` in `parse.rs`). The playable quality for an account is `privileges[].plLevel` from `/v3/song/detail`.

**Desktop app state.** `state.rs::AppState` is the single controller entity. It owns the provider registry (`accounts: BTreeMap<ProviderId, Account>`), the `Player`, the queue, routes and back stack, and all loaded pages; views read it and call its methods. Key patterns:
- `AppState::io(cx, future, done)` runs a future on the Tokio runtime in `runtime.rs` and applies the result on the GPUI thread. All network I/O goes through it.
- UI changes are optimistic. Likes, collections and comment likes update local state first and roll back on error.
- `play_token` invalidates stale async results when the track changes. `loaded_generation` pairs with `mono_audio::Status::generation`.
- A 100 ms ticker polls `Player::status()` to drive progress and auto-advance.
- `Route` enumerates pages. `Route::Search`, `Route::Recent`, and the collection routes are built from dedicated state, not the `pages` map.
- Local persistence is JSON under `mono_core::storage::data_dir()` (`%APPDATA%\Mono`): `<provider>-session.json`, `settings.json`, and `recent.json`.

**Desktop UI (`apps/mono-desktop/src/ui`).** `MonoApp` in `mod.rs` is the root view: title bar, sidebar, routed content, player bar, then overlays. The sidebar is category first, platform second (`sidebar.rs`): a category lists the signed-in platforms whose capabilities support it, is hidden with none, and skips the platform level with exactly one. Open/closed state is kept in `Settings::sidebar_toggled`, not in gpui-kit's positional submenu state. The now-playing page (`lyrics.rs`, with a 歌词/评论 tab) sits *under* the player bar, which turns transparent in proportion to `lyrics_progress`. The queue card renders on top. Slide and cover-flight animations use `lyrics::LyricsAnim` (`new` for the page, `drawer` for the queue) driven by `request_animation_frame`. Track lists and search grids are virtualized with `gpui::list`, one item per row.

GPUI and gpui-kit pitfalls already solved in this codebase (reuse these solutions):
- Interactive children of gpui-kit `TitleBar` must be wrapped in `.occlude()` (`title_bar::control`). Otherwise the Windows drag area (HTCAPTION) swallows their clicks.
- Clipping doesn't round images: set `.rounded(..)` on the `img` itself.
- Every `img()` goes through `image_cache::LruImageCache` (a 32 MB decoded budget, with eviction deferred to the next frame). Request covers with `widgets::thumb`, which asks NetEase's CDN for exactly the physical pixel size.
- Mouse-wheel smoothing lives in `smooth_scroll.rs`. A capture-phase interceptor replays wheel notches as pixel deltas; touchpad (pixel) deltas pass through untouched.
- Only about 100 Lucide icons are embedded by default. Any additional icon must be added to `icon_assets!` in `assets.rs` and used via `widgets::lucide("name")`. Mono's own SVGs and the brand logos are in `OWN`.
- gpui-kit ghost/outline buttons have fixed light hover colors. Immersive (dark) surfaces use `widgets::icon_button` or plain divs instead.
- Text and component sizes follow the window rem size. Hard-coded lengths must use `widgets::sz(px)` so they respect the UI zoom. "100%" zoom is `state::UI_BASE` (0.9 of the raw layout), at the user's request.

Visual knobs (accent color, radius, font size, lyric scroll stiffness, `scroll_smoothness`, `scroll_wheel_distance`) live in `apps/mono-desktop/theme.toml`, which is hot-reloaded. Debug builds read it from the source tree.

Windows integration: `app_identity.rs` sets an AppUserModelID (and registers a display name and icon under HKCU) before any window opens, so SMTC doesn't show "未知应用". `media.rs` wires SMTC through `souvlaki`, and `build.rs` embeds the exe icon and version info.

## Working conventions

- Don't scale the whole UI to fix sizing complaints. Adjust only the specific elements that are too small.
- Verify UI changes with the real app. Synthetic input should go through window messages (`PostMessage` of `WM_MOUSEMOVE`/`WM_LBUTTONDOWN`/`WM_MOUSEWHEEL`) rather than moving the user's cursor. Write endpoints (likes, collecting, comments) change the user's real account; leave testing them to the user.
- Commits end with a `Co-Authored-By` trailer; the remote is a private GitHub repo on `main`.
