fn main() {
    println!("cargo:rerun-if-env-changed=MONO_VERSION");
    // Exe icon + version info (FileDescription is what Windows shows for the
    // app in places like the media flyout when no other identity is known).
    #[cfg(windows)]
    {
        // Match macOS/Linux 8 MiB default stack size so deep GPUI render frames
        // (especially in opt-level=0 debug builds) never hit Windows' 1 MiB limit.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg=/STACK:8388608");
        }
        println!("cargo:rerun-if-changed=assets/mono.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/mono.ico")
            .set("FileDescription", "Mono")
            .set("ProductName", "Mono")
            .set("InternalName", "mono");
        if let Ok(ver) = std::env::var("MONO_VERSION")
            && !ver.trim().is_empty()
        {
            res.set("ProductVersion", ver.trim())
                .set("FileVersion", ver.trim());
        }
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed Windows resources: {e}");
        }
    }
}
