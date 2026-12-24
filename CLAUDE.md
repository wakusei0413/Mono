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
MONO_DEV_ROUTE=playlist:<id> | album:<id> | daily | radio | settings | playlists | albums | artists | search:<kw>[:tracks|playlists|albums|artists]
MONO_DEV_SUGGEST=<kw>  # open the search-box dropdown (a single space = hot searches)
MONO_DEV_PLAY=1      # autoplay that route
MONO_DEV_LYRICS=1    # open the now-playing page
MONO_DEV_LOGIN=1     # open the QR login dialog
MONO_DEV_PROVIDER=<key>   # target another platform than the primary one (e.g. spotify, with playlist:liked)
MONO_DATA_DIR=<dir>  # separate data dir (combine with MONO_ALLOW_MULTIPLE=1 to run alongside an existing Mono)
RUST_LOG=info,mono_provider_netease=debug,mono::image_cache=debug
```

`cargo run -p mono-provider-spotify --example smoke` runs every Spotify read path against the saved session.
`cargo run -p mono-provider-applemusic --example am_smoke` runs Apple Music catalog (anonymous) and signed-in MusicKit read paths.

`crates/mono-provider-netease/examples/probe*.rs` are read-only endpoint probes. They import the saved session from `%APPDATA%\Mono\netease-session.json` and use `raw_weapi` / `raw_eapi` to inspect response shapes before writing parsers.

## Architecture

```
crates/mono-core              UI-agnostic: domain models, MusicProvider trait, PlayQueue, LRC/TTML parser, Local-First SQLite (`db/`)
crates/mono-contract          Cross-platform frontend contract (`CoreFeature`, `PlatformCapability`, shared design tokens)
crates/mono-fx                Cross-platform `wgpu` GPU shader effects (Oklab backdrop, glass blur, 3D crystal cover, lyrics bloom)
crates/mono-audio             audio thread + progressive HTTP streaming into rodio/symphonia + WASAPI Exclusive / ASIO
crates/mono-runtime           UI-agnostic application controller (`state/`), playback/library/search orchestration, IPC
crates/mono-provider-netease  NetEase client (weapi/eapi crypto, endpoints, JSON -> model parsing)
crates/mono-provider-qqmusic  QQ Music client (login, sign, QRC lyrics, endpoints)
crates/mono-provider-ytmusic  YouTube Music client (InnerTube API, auth, stream, lyrics)
crates/mono-provider-spotify  Spotify metadata via the web player's GraphQL (pathfinder) with the web session + librespot Premium streaming
crates/mono-provider-applemusic Apple Music compliant MusicKit API (metadata, library, charts, TTML syllable lyrics)
crates/mono-provider-bilibili Bilibili audio/video metadata, chapters, and streaming
crates/mono-provider-local    Local music scanner, CUE sheets, tag editing, file watcher, smart playlists
apps/mono-desktop             GPUI + gpui-kit desktop shell
apps/mono-cli                 Headless CLI & IPC controller
apps/mono-android             Android app (Kotlin + Jetpack Compose, `com.mono.mobile`); stays at 0.1.1 until it matches the desktop
crates/mono-ffi               UniFFI bindings of mono-runtime for the mobile apps (one core thread, state pushed through `CoreListener`)
crates/mono-bindgen           Generates the Kotlin bindings (called by Gradle)
```

**Provider abstraction.** `mono_core::MusicProvider` (async-trait, `Send + Sync`) is the single interface to a platform. Only `id`, `capabilities`, `search`, `playlist` and `stream` are required; every other method defaults to a typed `Unsupported` error (`mono_core::is_unsupported`). `capabilities()` returns a `Capabilities` flag set (Home, Daily, LikedTracks, Like, SavedAlbums, Comments, LikeCount, …) plus `login_methods`, and the UI shows or hides entries from it: sidebar categories, like/comment buttons, the comments tab. Login is `login_start(LoginMethod) -> LoginChallenge`, then `login_poll` (QR) or `login_complete` (browser cookie, OAuth PKCE). `LoginMethod::Password` / `SmsCode` skip `login_start`: the dialog shows a form and calls `login_send_code` and `login_with(Credentials)` (NetEase: password, SMS and QR, eapi first since weapi sign-in is risk-controlled; QQ Music: SMS via `music.login.LoginServer` plus QQ/WeChat QR; QQ password sign-in needs Tencent's slider captcha and is not offered). `stream()` returns `PlaybackRoute::Stream(StreamSource { url, headers, expires_at, range… })` for Mono's engine, or `PlaybackRoute::Delegated` for DRM platforms (Spotify via its official embed player, see below; Apple Music not yet). Every `Track` carries a `TrackKey { provider, id }`, and the desktop dispatches each call to the provider that owns the track. Implemented: NetEase, QQ Music, YouTube Music, Spotify, Apple Music, Bilibili, local files. Platforms in `ProviderId::ALL` without an implementation are shown as "即将支持" in settings.

**Playback.** `mono_audio::PlaybackBackend` (load/play/pause/seek/status + `drain_events()` for `Ended`/`Failed { expired }`) is all `AppState` talks to; `mono_audio::Player` is the rodio backend. When a signed URL expires (HTTP 403/410, or past `expires_at` when resuming with the download incomplete), `AppState` resolves a fresh URL once and reloads at the same position (`LoadKind::Refresh`). `PlayQueue` may mix platforms; the engine is picked per track (`load_into_engine` / `load_delegated` switch `active_backend`). When a track's own platform has no copyright or only a VIP preview, `AppState::play_substitute` plays the same recording (strict title/artist/version/duration match, `find_substitute`) from another signed-in platform in `SUBSTITUTE_ORDER`, and falls back to the preview or the error otherwise. Radio (`Capability::Radio`, `MusicProvider::radio(seed)`: `None` = personal station 私人 FM, `Some(track)` = similar songs) feeds `AppState::radio`: `maybe_extend_queue` appends the next batch when one track is left; with `Settings::autoplay` (switch in the queue card) a finished queue continues as a similar-songs station of its last track.

**NetEase specifics.** `weapi` (web encryption) works for most reads. Several endpoints are rejected by risk control (`-460`/`-462`/`50000005`) and must use `eapi` (the desktop client's encryption): search (`/cloudsearch/pc`), QR login (`type: 3`), stream URLs, and likes (`/song/like`). Account-changing calls go through `NetEaseProvider::write`, which tries weapi and falls back to eapi on `-46x`. Cookies are tracked manually so they can be persisted, and the login cookie arrives via `Set-Cookie` on the eapi `803` response. Counts can come back as floats (`num()` in `parse.rs`). The playable quality for an account is `privileges[].plLevel` from `/v3/song/detail`.

**Spotify (cross-platform pure Rust, no WebView2).** Primary sign-in is OAuth 2.0 Authorization Code with PKCE (`LoginMethod::OAuthPkce`, handled in `ui/login.rs` with a loopback `127.0.0.1` callback listener and system browser `cx.open_url`, plus a manual paste fallback); legacy `sp_*` cookie import remains supported for metadata-only backward compatibility. Data: `api-partner.spotify.com/pathfinder/v2/query` with persisted-query hashes (`client.rs::BUILTIN_OPS`, auto-rescanned on HTTP 412) plus `client-token` for OAuth sessions. Playback (`crates/mono-provider-spotify/src/stream.rs`): **Premium** accounts (always verified via `/v1/me` `product == "premium"` before connecting `librespot_core::Session`, avoiding `librespot-core`'s process exit on Free accounts) resolve the CDN URL (`storage-resolve`) and 16-byte AES-128-CTR key (`audio_key`) in parallel and return a standard `PlaybackRoute::Stream(StreamSource { decrypt: Some(Aes128Ctr), body_offset: 0xa7, ... })` that flows transparently through `mono-audio::decrypt::DecryptSubfile` (full EQ, ReplayGain, speed, gapless/crossfade, disk cache, prefetch, WASAPI Exclusive/ASIO, and cross-platform support, up to 320 kbps Ogg Vorbis). **Free** accounts provide no native audio stream and return an error so `AppState::play_substitute` automatically plays the track from another signed-in platform. Lyrics: Premium accounts fetch official synced lyrics via `librespot_metadata::Lyrics::get` and fall back to QQ/NetEase (`AppState::load_fallback_lyrics`) when unavailable or on Free accounts. 每日推荐 is Spotify's Daily Mixes (named 每日推荐 1–6 in its Chinese UI) from the home feed, interleaved and deduplicated (`daily_tracks`). Write endpoints (`addToLibrary`/`removeFromLibrary`) are untested against the live account.

**Apple Music (pure Rust, zero resident WebView, compliant MusicKit API).** Sign-in uses `LoginMethod::BrowserCookie` with Windows' ephemeral WebView2 login window (`webview_login.rs`, isolated temp profile, automatically captures `media-user-token` and destroys itself immediately after sign-in, plus manual paste fallback for token/Cookie/headers/cURL). The public MusicKit Web Developer Token (`iss == "AMPWebPlay"`) is automatically extracted and cached from `music.apple.com`'s JS bundle and refreshed on expiry or HTTP 401. All catalog, recommendation, chart, radio, library, playlist, album, artist, and write endpoints target `amp-api.music.apple.com` using the user's detected storefront (`/v1/me/storefront`) and verified subscription state (`/v1/me/account?meta=subscription`). Lyrics fetch `syllable-lyrics` (word/syllable TTML) with fallback to line-synced `lyrics` TTML parsed by `mono_core::Lyrics::from_ttml`, and fall back to QQ/NetEase when unavailable. Playback (`stream()`) returns the official 30-second AAC preview (`trial: true`) when available so `AppState::play_substitute` automatically plays the full-length lossless recording from another signed-in platform through `mono-audio` (with Gapless/Crossfade, EQ, WASAPI Exclusive/ASIO), falling back to the preview only when no substitute is found.

**Application state.** `mono_runtime::state::AppState` (split by domain under `crates/mono-runtime/src/state/`: `mod.rs`, `types.rs`, `playback.rs`, `library.rs`, `navigation.rs`, `accounts.rs`, `search.rs`, `local.rs`, `comments.rs`, `lyrics.rs`, `settings.rs`, `charts.rs`, `cache.rs`, `imports.rs`, `profiles.rs`) is the UI-agnostic controller; `apps/mono-desktop/src/state/mod.rs` wraps it as a GPUI `Entity<AppState>` and handles desktop-specific lifecycle (`updater.rs`, theme/scale, event flushing). It owns the provider registry, the `Player`, the queue, routes and back stack, and all loaded pages; views read it and call its methods. Key patterns:
- `AppState::io(cx, future, done)` runs a future on the Tokio runtime in `runtime.rs` and applies the result on the GPUI thread. All network I/O goes through it.
- UI changes are optimistic. Likes, collections and comment likes update local state first and roll back on error.
- `play_token` invalidates stale async results when the track changes. `loaded_generation` pairs with `mono_audio::Status::generation`.
- A 100 ms ticker polls `Player::status()` to drive progress and auto-advance.
- `Route` enumerates pages. `Route::Search`, `Route::Recent`, and the collection routes are built from dedicated state, not the `pages` map.
- Local persistence is Local-First SQLite (`mono_core::Database`, `%APPDATA%\Mono\mono.db` in WAL mode) for settings, play history, playback queue/progress, multi-platform library/page/lyrics caches, Spotify query hashes, and local music index/playlists/enrichments (with automatic one-time migration from legacy JSON files). Provider sessions remain `<provider>-session.json` under `mono_core::storage::data_dir()` until the encrypted vault lands.

**Desktop UI (`apps/mono-desktop/src/ui`).** `MonoApp` in `mod.rs` is the root view: title bar, sidebar, routed content, player bar, then overlays. The sidebar (`sidebar.rs`) has one entry per category, never per platform. 我喜欢的音乐, 每日推荐 and 私人 FM open one platform's page (the last one shown, `AppState::feed_entry`); with several platforms its header shows platform pills (`widgets::source_pill`) that switch in place via `AppState::switch_feed` without touching the back stack. There is deliberately no merged "全部" view for these two, so no platform's list is presented as a mix with others. 歌单 / 专辑 / 歌手 are single merged pages (`Route::Playlists | SavedAlbums | FollowedArtists`, `collection.rs`) across every signed-in platform plus local, with a 创建的/收藏的 tab (`AppState::playlist_tab`), a source filter (`library_source`) and a platform badge on mixed grids. Library data is re-synced in the background (`AppState::sync_library`, throttled) when those pages open, when a library playlist opens, and when the window is re-activated; cached track pages older than `PAGE_FRESH` are revalidated without a spinner. The search box dropdown (`search_box.rs`) shows the primary platform's `hot_searches` / `search_suggestions`. The search page (`search.rs`) defaults to 全部平台 (`AppState::search_all`): one section per platform from `search_platforms()` (primary, then signed-in platforms, then local; never platforms the user hasn't signed in to), never merged or deduplicated across platforms. Only the primary section is queried on submit; the others start when their section first renders (`load_search_from`). 查看全部 switches to that platform's full results. Large covers use `widgets::layered_cover` (player-bar thumbnail underneath) and the current/next track's covers are prefetched into the image cache, so the now-playing transition never flashes.
 The now-playing page (`lyrics.rs`, with a 歌词/评论 tab) sits *under* the player bar, which turns transparent in proportion to `lyrics_progress`. The queue card renders on top. Slide and cover-flight animations use `lyrics::LyricsAnim` (`new` for the page, `drawer` for the queue) driven by `request_animation_frame`. Track lists and search grids are virtualized with `gpui::list`, one item per row.

GPUI and gpui-kit pitfalls already solved in this codebase (reuse these solutions):
- Interactive children of gpui-kit `TitleBar` must be wrapped in `.occlude()` (`title_bar::control`). Otherwise the Windows drag area (HTCAPTION) swallows their clicks.
- Clipping doesn't round images: set `.rounded(..)` on the `img` itself.
- Every `img()` goes through `image_cache::LruImageCache` (a 32 MB decoded budget, with eviction deferred to the next frame). Request covers with `widgets::thumb`, which asks NetEase's CDN for exactly the physical pixel size.
- Mouse-wheel smoothing lives in `smooth_scroll.rs`. A capture-phase interceptor replays wheel notches as pixel deltas; touchpad (pixel) deltas pass through untouched.
- Only about 100 Lucide icons are embedded by default. Any additional icon must be added to `icon_assets!` in `assets.rs` and used via `widgets::lucide("name")`. Mono's own SVGs and the brand logos are in `OWN`.
- gpui-kit ghost/outline buttons have fixed light hover colors. Immersive (dark) surfaces use `widgets::icon_button` or plain divs instead.
- Text and component sizes follow the window rem size. Hard-coded lengths must use `widgets::sz(px)` so they respect the UI zoom. "100%" zoom is `state::UI_BASE` (0.9 of the raw layout), at the user's request.

Visual and motion knobs (appearance mode, accent color, control/cover radius, base/lyric font size, lyric scroll stiffness, `scroll_smoothness`, `scroll_wheel_distance`) live in `Settings::theme` (`MonoTheme`, persisted in SQLite) and are configured live in Settings → 配色与动效.

Windows integration: `app_identity.rs` sets an AppUserModelID (and registers a display name and icon under HKCU) before any window opens, so SMTC doesn't show "未知应用". `media.rs` wires SMTC through `souvlaki`, `touch.rs` subclasses the HWND to bridge Win32 `WM_POINTER*` (`PT_TOUCH`) contacts into GPUI's native `PlatformInput::Touch` gesture stack (tap, inertial pan scroll, long-press context menus, slider `TouchDragEvent`), and `build.rs` embeds the exe icon and version info.

## Working conventions

- All user-visible strings go through `rust-i18n`'s `t!`; never add new hardcoded UI text. Locale data lives in each crate's `locales/*.toml` (`ui.zh-CN.toml` / `ui.en.toml`), parsed at startup from `settings.json` (`language: auto | zh-CN | en`, default `auto` = system). Placeholders use `%{name}`; keep the placeholder set identical in both languages. `apps/mono-desktop/tests/locales.rs` checks key and placeholder parity.
- Platform content (song / playlist / comment text, server-provided home-section names) is not translated. Provider errors and login instructions are translated in their own crate's locales.
- Don't scale the whole UI to fix sizing complaints. Adjust only the specific elements that are too small.
- Verify UI changes with the real app. Synthetic input should go through window messages (`PostMessage` of `WM_MOUSEMOVE`/`WM_LBUTTONDOWN`/`WM_MOUSEWHEEL`) rather than moving the user's cursor. Write endpoints (likes, collecting, comments) change the user's real account; leave testing them to the user.
- Commits end with a `Co-Authored-By` trailer; the remote is a private GitHub repo on `main`.
