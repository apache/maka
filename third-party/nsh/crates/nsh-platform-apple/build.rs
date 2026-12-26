//! Compiles `src/os_log.c` and `src/sound_calls.m` for Apple targets:
//! `os_log_with_type` is a C macro, which `unified_log.rs` calls through that
//! function, and `audio.rs` needs `@catch`. Off Apple platforms the crate is
//! empty (Mac Catalyst's target OS is `ios`).
//!
//! Without Apple's clang and SDK (`os/log.h`) the C build is skipped with a
//! warning, so `cargo check --target aarch64-apple-darwin` works on another
//! host. A real link then fails on the missing `platform_apple_*`.

fn main() {
    println!("cargo:rerun-if-changed=src/os_log.c");
    println!("cargo:rerun-if-changed=src/sound_calls.m");
    println!("cargo:rerun-if-env-changed=SDKROOT");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os != "macos" && os != "ios" {
        return;
    }
    let host_is_apple = std::env::var("HOST").is_ok_and(|host| host.contains("apple"));
    if !host_is_apple && std::env::var_os("SDKROOT").is_none() {
        println!(
            "cargo:warning=skipping src/os_log.c and src/sound_calls.m: no Apple SDK (host is not macOS and SDKROOT is unset); \
             linking this target will fail on platform_apple_*"
        );
        return;
    }
    cc::Build::new()
        .file("src/os_log.c")
        .file("src/sound_calls.m")
        // Mac Catalyst's flags carry the iOSSupport library path, which
        // compiling alone leaves unused.
        .flag("-Wno-unused-command-line-argument")
        .compile("nsh_platform_apple");
}
