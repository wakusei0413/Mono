# Development notes

## Build and run

Requirements: Rust (pinned by `rust-toolchain.toml`). On Windows you also need
the MSVC build tools with the x64 libraries.

```sh
cargo run              # runs apps/mono-desktop (binary: `mono`)
cargo run --release    # optimized build
cargo test --workspace
```

The first build compiles GPUI and takes several minutes. Incremental builds
after that take a few seconds. See [Fast iteration](#fast-iteration)
for linker tips and developer shortcuts.

### Keyboard shortcuts

| Key | Action |
| --- | --- |
| `Ctrl+P` | Play / pause |
| `Ctrl+←` / `Ctrl+→` | Previous / next track |
| `Ctrl+L` | Toggle the lyrics page |
| `Ctrl+F` | Focus search |
| `Ctrl+O` | Open and play files |
| `Alt+←` | Back |

Windows installers and portable builds include the FFmpeg helpers. When running Mono from source, install [FFmpeg](https://ffmpeg.org/download.html) and put both `ffmpeg` and `ffprobe` on `PATH`, or place them in a directory called `ffmpeg` next to the Mono executable.

## Fast iteration

- **Dev profile** (root `Cargo.toml`): workspace crates build at `opt-level=0`
  for fast incremental builds. All dependencies build at `opt-level=2`, so text
  shaping, rendering and audio decoding stay smooth in debug builds.
- **Linker**: on Windows, `lld-link` cuts incremental link times a lot.
  1. Install LLVM (`winget install LLVM.LLVM`) or the Visual Studio component
     *C++ Clang tools for Windows*, so that `lld-link.exe` is on `PATH`.
  2. Uncomment the `linker = "lld-link.exe"` line in `.cargo/config.toml`.

  `rust-lld.exe` (bundled with rustup) also works, but only when the MSVC `LIB`
  environment is set, for example inside a *x64 Native Tools* prompt.
- **Memory**: `[build] jobs = 8` in `.cargo/config.toml` limits peak memory on
  16 GB machines.

### Windows: `LNK1104: cannot open file 'msvcrt.lib'`

rustc picks the newest Visual Studio installation it finds. If that
installation has no *x64* MSVC libraries (for example a VS Community install
without the "Desktop development with C++" workload), linking fails. Fix it in
one of these ways:

- Install the x64 MSVC toolset into that Visual Studio installation, or
- Build from a *x64 Native Tools Command Prompt* of a complete installation
  (`vcvars64.bat`). This sets `VCINSTALLDIR` / `LIB`, and rustc then uses that
  environment.

## Appearance & motion settings

Appearance mode, accent color, radii, font sizes, lyric scroll stiffness, and
smooth wheel-scrolling parameters live in `Settings::theme` (`MonoTheme`,
persisted in SQLite `mono.db`) and are edited live under Settings → 配色与动效.

## Jump straight to a page

Set these environment variables to land on a page right after a rebuild:

```sh
MONO_DEV_ROUTE=playlist:3778678     # or: daily | settings | search:<keyword>[:tracks|playlists|albums|artists]
MONO_DEV_PLAY=1                     # start playing that page
MONO_DEV_LYRICS=1                   # open the lyrics page
MONO_DEV_LOGIN=1                    # open the QR login dialog
```

For login diagnostics, run with
`RUST_LOG=info,mono_provider_netease=debug`. Each QR poll then logs its status
code (`801` waiting, `802` scanned, `803` confirmed), plus the names (never the
values) of any cookies received.

## Provider smoke test

```sh
cargo run -p mono-provider-netease --example smoke -- 晴天
```

This hits the anonymous NetEase endpoints (home, search, stream URL, lyrics,
playlist, QR key) and prints the results.

## Local data

The app stores these files under the platform config directory
(`%APPDATA%\Mono` on Windows):

- `netease-session.json`: NetEase cookies. **Do not share this file.**
- `mono.db`: SQLite database storing settings (including appearance & motion), play history, playback state, and caches.
