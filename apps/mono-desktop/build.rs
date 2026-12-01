fn main() {
    println!("cargo:rerun-if-env-changed=MONO_VERSION");
    // Exe icon + version info (FileDescription is what Windows shows for the
    // app in places like the media flyout when no other identity is known).
    #[cfg(windows)]
    {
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
