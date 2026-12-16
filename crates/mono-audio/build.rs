fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=native/mono_dsp.h");
    println!("cargo:rerun-if-changed=native/mono_dsp.cpp");

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let is_msvc = target_env == "msvc";

    let mut dsp = cc::Build::new();
    dsp.cpp(true)
        .file("native/mono_dsp.cpp")
        .include("native")
        .warnings(true);
    if is_msvc {
        // Match `.cargo/config.toml` (`+crt-static`) to avoid /MT vs /MD linker conflicts.
        dsp.static_crt(true)
            .flag("/std:c++17")
            .flag("/O2")
            .flag("/EHsc");
    } else {
        dsp.flag("-std=c++17").flag("-O3");
    }
    dsp.compile("mono_dsp");
}