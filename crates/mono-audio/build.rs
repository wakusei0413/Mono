fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=native/mono_dsp.h");
    println!("cargo:rerun-if-changed=native/mono_dsp.cpp");
    println!("cargo:rerun-if-changed=native/ffmpeg_bridge.h");
    println!("cargo:rerun-if-changed=native/ffmpeg_bridge.c");

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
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

    let mut ff = cc::Build::new();
    ff.file("native/ffmpeg_bridge.c")
        .include("native")
        .warnings(true);
    if is_msvc {
        ff.static_crt(true).flag("/std:c11").flag("/O2");
    } else {
        ff.flag("-std=c11").flag("-O3");
    }
    ff.compile("mono_ffmpeg_bridge");
    if target_os != "windows" {
        println!("cargo:rustc-link-lib=dl");
    }
}