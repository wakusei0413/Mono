# Mono · 单声道

> 多平台聚合，归于一处纯粹听感。

Mono is a lightweight, cross-platform music client. It uses a pure Rust core
and a native GPU UI with no Electron and no WebView. This repository currently
holds the **desktop MVP**, built on [GPUI](https://www.gpui.rs/) and
[gpui-kit](https://github.com/longbridge/gpui-kit), with NetEase Cloud Music
as the first source.

## Features (desktop MVP)

- **NetEase Cloud Music** via a pure Rust client (`weapi` / `eapi` encryption). Requests go straight from your device; there is no proxy server.
  - QR-code login (scan with the NetEase mobile app); the session is saved locally
  - Home: daily recommendations and recommended playlists
  - My playlists, liked songs (with optimistic like / unlike), and search
  - Stream URLs at Standard / Higher / Lossless / Hi-Res quality (Lossless and above need a membership)
  - Lyrics with translations
- The **audio engine** streams MP3, FLAC, AAC and other formats over HTTP via rodio / Symphonia, with seeking, volume and gapless playback. The local library also scans and plays APE, WavPack, DSD (DSF and DFF, decoded to PCM), Musepack, TAK, WMA, AC-3, E-AC-3 and DTS through FFmpeg.
- **Play queue**: repeat all / repeat one / shuffle, play next, and remove or clear items.
- **UI**: sidebar, virtualized track lists, a player bar, and a full-window lyrics page. The lyrics page has spring-animated scrolling and an ambient cover backdrop.
- **Live appearance & motion settings**: adjust appearance mode, accent color, corner radii, font sizes, lyric scroll spring, and smooth mouse-wheel scrolling in Settings with instant preview.

Windows installers and portable builds include the FFmpeg helpers. When running Mono from source, install [FFmpeg](https://ffmpeg.org/download.html) and put both `ffmpeg` and `ffprobe` on `PATH`, or place them in a directory called `ffmpeg` next to the Mono executable.

## Layout

```text
mono/
├── crates/
│   ├── mono-core/              # Domain models, MusicProvider trait, PlayQueue, LRC parser, local storage
│   ├── mono-audio/             # Audio thread, progressive HTTP stream reader, rodio playback
│   └── mono-provider-netease/  # NetEase provider (weapi/eapi crypto + endpoints)
├── apps/
│   └── mono-desktop/           # GPUI + gpui-kit desktop client
└── docs/
```

## Build and run

Requirements: Rust (pinned by `rust-toolchain.toml`). On Windows you also need
the MSVC build tools with the x64 libraries.

```sh
cargo run              # runs apps/mono-desktop (binary: `mono`)
cargo run --release    # optimized build
cargo test --workspace
```

The first build compiles GPUI and takes several minutes. Incremental builds
after that take a few seconds. See [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)
for linker tips and developer shortcuts.

### Keyboard shortcuts

| Key | Action |
| --- | --- |
| `Ctrl+P` | Play / pause |
| `Ctrl+←` / `Ctrl+→` | Previous / next track |
| `Ctrl+L` | Toggle the lyrics page |
| `Ctrl+F` | Focus search |
| `Alt+←` | Back |

## Roadmap

The full plan is in [docs/PLAN.md](docs/PLAN.md). Next up:

- Local-First SQLite cache, an LRU cover cache, and a persisted play queue
- Word-by-word (YRC) lyrics and a shader-based flowing background
- System media controls (Windows SMTC / macOS Now Playing)
- Mono account and zero-knowledge sync (Phase 2), Android client (Phase 3), more providers (Phase 4)

## Disclaimer

Mono is an unofficial client for personal study and use. All music content and
trademarks belong to their respective owners. Please respect the terms of
service of each platform.
