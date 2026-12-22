// Shared by the `mono-desktop` and `mono-cli` build scripts through `include!`.

/// Decoupled Windows 7 SP1 linker thunking via YY-Thunks (MIT).
///
/// Links `YY_Thunks_for_Win7.obj` into the final `mono.exe` / `mono-cli.exe` binary when present
/// (via `YY_THUNKS_WIN7_OBJ` or `compat/win7/cache/YY_Thunks_for_Win7.obj`) so
/// Win8/Win10+ APIs referenced by Rust std (`WaitOnAddress`, `ProcessPrng`,
/// `GetSystemTimePreciseAsFileTime`, `combase.dll`, WinRT stubs) fall back
/// cleanly on Windows 7 SP1 without changing application source code.
fn link_win7_yy_thunks() {
    println!("cargo:rerun-if-env-changed=YY_THUNKS_WIN7_OBJ");
    println!("cargo:rerun-if-env-changed=MONO_DISABLE_WIN7_THUNKS");
    if std::env::var("MONO_DISABLE_WIN7_THUNKS").is_ok_and(|v| v == "1" || v == "true") {
        return;
    }
    let manifest_dir = std::path::PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into()),
    );
    let default_obj = manifest_dir
        .join("..")
        .join("..")
        .join("compat")
        .join("win7")
        .join("cache")
        .join("YY_Thunks_for_Win7.obj");
    println!("cargo:rerun-if-changed={}", default_obj.display());

    let obj_path = std::env::var("YY_THUNKS_WIN7_OBJ")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or(default_obj);

    if obj_path.is_file() {
        let canonical = obj_path.canonicalize().unwrap_or(obj_path);
        // Strip extended-length `\\?\` prefix because MSVC `link.exe` prefers plain paths.
        let raw = canonical.to_string_lossy();
        let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        println!("cargo:rustc-link-arg-bins={clean}");
        println!("cargo:rustc-link-arg-bins=/FORCE:MULTIPLE");
    } else if std::env::var("PROFILE").as_deref() == Ok("release") {
        println!(
            "cargo:warning=YY_Thunks_for_Win7.obj not found at {}. Run `pwsh compat/win7/fetch_yy_thunks.ps1` to enable Windows 7 SP1 binary compatibility.",
            obj_path.display()
        );
    }
}
