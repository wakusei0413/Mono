fn main() {
    // Without the thunks mono-cli.exe imports Win8+ APIs and Windows 7 refuses
    // to start it (STATUS_ENTRYPOINT_NOT_FOUND).
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
    {
        link_win7_yy_thunks();
    }
}

#[cfg(windows)]
include!("../../compat/win7/yy_thunks.rs");
