//! Compiles `src/cxx_guard.cpp` for Windows with the MSVC toolchain: the C++
//! exception barrier around calls into `msftedit.dll` (`src/cxx_guard.rs`).
//! Its `try`/`catch` needs MSVC's C++ exception model and flags (`/EHs`,
//! `/EHc-`, `/Gy`).
//!
//! When checking for `windows-msvc` from a non-Windows host without an
//! MSVC-like C++ compiler (`cl` or `clang-cl`), the C++ build is skipped with
//! a warning (`nsh_cxx_guard` unset) so `cargo check --target
//! x86_64-pc-windows-msvc --no-default-features` works off Windows. Native
//! Windows MSVC builds always compile `cxx_guard.cpp` and fail if the C++
//! compiler does not accept MSVC flags.

fn main() {
    println!("cargo:rerun-if-changed=src/cxx_guard.cpp");
    println!("cargo::rustc-check-cfg=cfg(nsh_cxx_guard)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os == "windows" && env == "msvc" {
        let mut build = cc::Build::new();
        build.cpp(true);
        if !cfg!(windows)
            && !build
                .try_get_compiler()
                .is_ok_and(|tool| tool.is_like_msvc())
        {
            println!(
                "cargo:warning=skipping src/cxx_guard.cpp: no MSVC-like C++ compiler on \
                 non-Windows host; building without the msftedit.dll C++ exception barrier"
            );
            return;
        }
        build
            .file("src/cxx_guard.cpp")
            // Synchronous C++ exceptions, and functions with C linkage may
            // throw: `body` is a Rust function whose callee throws. `/Gy` puts
            // each function in its own COMDAT section so non-test binaries
            // dead-strip `nsh_cxx_guard_test_throw`.
            .flag("/EHs")
            .flag("/EHc-")
            .flag("/Gy")
            .compile("nsh_platform_windows_cxx_guard");
        println!("cargo:rustc-cfg=nsh_cxx_guard");
    }
}
