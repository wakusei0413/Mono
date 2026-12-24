fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=native/mono_dsp.h");
    println!("cargo:rerun-if-changed=native/mono_dsp.cpp");
    println!("cargo:rerun-if-changed=native/ffmpeg_bridge.h");
    println!("cargo:rerun-if-changed=native/ffmpeg_bridge.c");
    println!("cargo:rerun-if-changed=native/asio_bridge.h");
    println!("cargo:rerun-if-changed=native/asio_bridge.cpp");

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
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
    if target_os == "android" {
        // Link the C++ runtime statically: the APK then needs no libc++_shared.so.
        dsp.cpp_link_stdlib("c++_static");
    }
    dsp.compile("mono_dsp");
    if target_os == "android" {
        println!("cargo:rustc-link-lib=c++abi");
    }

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

    if target_os == "windows" && target_arch == "x86_64" {
        let mut asio = cc::Build::new();
        asio.cpp(true)
            .file("native/asio_bridge.cpp")
            .include("native")
            .warnings(true);
        if is_msvc {
            asio.static_crt(true)
                .flag("/std:c++17")
                .flag("/O2")
                .flag("/EHsc");
        } else {
            asio.flag("-std=c++17").flag("-O3");
        }
        asio.compile("mono_asio_bridge");
        println!("cargo:rustc-link-lib=ole32");
    }
}
