# Windows 7 SP1 Compatibility Layer (Decoupled)

This directory isolates **all** Windows 7 SP1 (NT 6.1) compatibility code so that:
1. Windows 10 / 11 runs 100% of the modern upstream DirectComposition, DXGI 1.2+, DirectWrite 1.5, SMTC, and `WM_POINTER` code paths untouched.
2. Dropping Windows 7 support in the future is painless and zero-risk.

## What lives here

1. **`fetch_yy_thunks.ps1` + `cache/YY_Thunks_for_Win7.obj` (gitignored)**
   - Links official MIT-licensed [YY-Thunks](https://github.com/Chuyu-Team/YY-Thunks) (`v1.2.3`) via `yy_thunks.rs`, shared by the `mono-desktop` and `mono-cli` build scripts.
   - Polyfills Win8/Win10+ APIs statically referenced by Rust `std` and crates (`WaitOnAddress`, `WakeByAddress*`, `ProcessPrng`, `GetSystemTimePreciseAsFileTime`, `combase.dll`, `RoGetActivationFactory`, etc.) down to Windows 7 SP1.
2. **`gpui-pre-windows/`** (patched via `[patch.crates-io]` in root `Cargo.toml`)
   - `src/win7_compat.rs`: Dynamic `GetProcAddress` wrappers for `GetDpiForWindow`, `GetSystemMetricsForDpi`, `GetDpiForMonitor`, `RegisterSuspendResumeNotification`, `UnregisterSuspendResumeNotification`, `GetPointerType`, and `dcomp.dll!DCompositionCreateDevice`.
   - `src/direct_write_win7.rs`: Self-contained Windows 7 DirectWrite 1.0 (`IDWriteFactory` + custom in-memory COM font loader) fallback activated only when `IDWriteFactory5` (Win10 1703+) is unavailable.
   - `src/directx_devices.rs` & `src/directx_renderer.rs`: Uses `IDXGIFactory1` (`CreateDXGIFactory1`) and `IDXGISwapChain`, preferring `IDXGIFactory2::CreateSwapChainForComposition` / `CreateSwapChainForHwnd` on Win8+ and falling back to classic `IDXGIFactory1::CreateSwapChain` (`DXGI_SWAP_EFFECT_DISCARD`) on Win7 SP1.
   - `src/destination_list.rs`: Replaces `icuuc.dll!u_strlen` (Win10 1903+) with pure Rust slice scan.
   - `src/window.rs` & `src/events.rs`: Makes `DirectManipulationHandler` optional (Win8+ COM class).
3. **App-side counterpart**: `apps/mono-desktop/src/win7_compat.rs` (runtime `RtlGetVersion` check, sets `GPUI_DISABLE_DIRECT_COMPOSITION=1` and DPI fallback on Win7, skips WinRT SMTC in `media.rs`, and dynamically loads `WM_POINTER*` in `touch.rs`).

## Static VC++ Runtime (applies to ALL Windows versions)

`.cargo/config.toml` enables `-C target-feature=+crt-static` on `x86_64-pc-windows-msvc` so `mono.exe` statically links `libvcruntime` and `libucrt` — eliminating "Missing VCRUNTIME140.dll" errors on fresh Windows 10/11 and Windows 7 SP1 machines alike.

## How to remove Windows 7 compatibility in the future

1. Delete `compat/win7/` and remove `[patch.crates-io]` from root `Cargo.toml`.
2. Delete `apps/mono-desktop/src/win7_compat.rs` and remove its calls in `main.rs`, `media.rs`, and `touch.rs`.
3. Remove `link_win7_yy_thunks()` from `apps/mono-desktop/build.rs` and the `Fetch YY-Thunks` step from `.github/workflows/release.yml`.
4. Keep `-C target-feature=+crt-static` in `.cargo/config.toml` (it benefits Windows 10/11 too).
