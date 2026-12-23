//! The distribution: everything an app developer needs, prebuilt.
//!
//! ```text
//! dist/nsh/bin/nsh                                             the CLI
//! dist/nsh/runtime/ios/iphoneos/nsh-ios-app                    packaged app runner
//! dist/nsh/runtime/ios/iphoneos/nsh-ios-host                   development host (devices)
//! dist/nsh/runtime/ios/iphonesimulator/{nsh-ios-app,nsh-ios-host}
//! dist/nsh/runtime/ios/maccatalyst/nsh-ios-host                development host
//! dist/nsh/runtime/macos/{nsh-macos-host,nsh-macos-app}        development host, packaged app runner
//! dist/nsh/runtime/macos/nsh-macos-app.link/                   the runner's link kit (arm64), linker/ its linker
//! dist/nsh/runtime/linux/{nsh-linux-host,nsh-linux-app}        development host, packaged app runner
//! dist/nsh/runtime/linux/nsh-linux-app.link/                   the runner's link kit (x86_64), linker/ its linker
//! dist/nsh/runtime/windows/{nsh-windows-host,nsh-windows-app}.exe  development host, packaged app runner
//! dist/nsh/runtime/windows/dxcompiler.dll                     the DirectX Shader Compiler (shader views)
//! dist/nsh/runtime/windows/nsh-windows-app.link/               the runner's link kit (x86_64), bin/ld.lld.exe its linker
//! dist/nsh/runtime/gpui/nsh-gpui-host[.exe]                   development host (GPUI; apps embed it, never package it)
//! dist/nsh/runtime/tui/nsh-tui-host[.exe]                     development host (the terminal, `nsh run --target tui`)
//! dist/nsh/runtime/android/{release,dev}/                      classes.dex, lib/<abi>/libnsh.so (stripped),
//!                                                              symbols/<abi>/libnsh.so (with symbols)
//! dist/nsh/runtime/web/{nsh-browser.wasm,nsh-dev.wasm,nsh.js,browser/}  the web runtimes (published apps' to link from, the dev host's)
//! dist/nsh/runtime/web/nsh-syntaxes.bin                       the syntaxes they fetch to highlight code
//! dist/nsh/embed/ios/{NativeShell,NativeShellDev}.xcframework  embedding in iOS apps
//! dist/nsh/embed/android/{nsh,nsh-dev}.aar                     embedding in Android apps
//! ```
//!
//! The iOS runtimes need Xcode and are built on a Mac, for its own simulator
//! and Mac Catalyst (arm64 on Apple silicon, x86_64 on Intel); the device
//! runner and the embedding SDK are built on Apple silicon only. The macOS
//! (AppKit) runtime is built on macOS, for this machine. The
//! Linux runtime is built for this machine, on Linux only (where it runs,
//! GTK 4, Pango and, for web views, WebKitGTK 6.0 must be installed;
//! without WebKitGTK's development files it is built with placeholders for
//! web views and needs only GTK); the Windows runtime likewise, on
//! Windows only (where the CLI is `bin/nsh.exe`). The GPUI and terminal
//! development hosts are built for this machine on each of the three. The web runtime is built
//! everywhere: it needs a clang that targets wasm32 and `llvm-ar`
//! (`docs/dev/web.md`). `NSH_DIST_NO_ANDROID` and `NSH_DIST_NO_WEB` leave the
//! Android and web runtimes out, which the release builds only once.

use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    path::Path,
    process::Command,
};

use anyhow::{Context as _, bail};

use crate::{android, term};

const IOS: &str = "aarch64-apple-ios";
const IOS_SIM: &str = if cfg!(target_arch = "x86_64") {
    "x86_64-apple-ios"
} else {
    "aarch64-apple-ios-sim"
};
const CATALYST: &str = if cfg!(target_arch = "x86_64") {
    "x86_64-apple-ios-macabi"
} else {
    "aarch64-apple-ios-macabi"
};
/// Whether the distribution has the iOS runtimes: on every Mac. Each is built
/// for this Mac's own simulator and Mac Catalyst, which run its processor.
const WITH_IOS: bool = cfg!(target_os = "macos");
/// Whether it also has the iOS device runner and the embedding SDK: on Apple
/// silicon only. Both are built with the iOS 26 SDK (Xcode 26), which does not
/// run on Intel Macs, so an Intel one's `nsh package --target ios` has no
/// runner.
const WITH_IOS_DEVICES: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

pub(crate) fn dist() -> anyhow::Result<()> {
    let root = android::root();
    let out = root.join("dist/nsh");
    if out.exists() {
        fs::remove_dir_all(&out)?;
    }
    let release = crate::cargo::target_dir()?.to_owned();

    // The GPUI host comes after every other build, `--locked` as they all
    // are: its workspace's lock is checked first, so that a stale one fails
    // in seconds rather than once the long builds are done.
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        let step = term::Step::start("checking crates/gpui/Cargo.lock");
        term::run(
            crate::cargo::command("fetch")
                .current_dir(&root)
                .args(["--manifest-path", "crates/gpui/Cargo.toml"]),
        )
        .context("crates/gpui/Cargo.lock is not current: refresh it (docs/dev/gpui.md)")?;
        step.done("crates/gpui/Cargo.lock is current");
    }

    // The CLI for this machine.
    cargo(&["build", "--release", "-p", "nsh-cli"], "nsh")?;
    copy_executable(
        &release.join("release").join(exe("nsh")),
        &out.join("bin").join(exe("nsh")),
    )?;

    if WITH_IOS {
        ios_runtimes(&release, &out)?;
    }
    if cfg!(target_os = "macos") {
        let package = "nsh-macos-host";
        // With the official nshm a TSX app runs without building Rust
        // (`nsh-cli` `runtime_nshm.rs`).
        cargo(
            &["build", "--release", "-p", package, "--features", "nshm"],
            "the development host for macOS",
        )?;
        copy_executable(
            &release.join("release").join(package),
            &out.join("runtime/macos").join(package),
        )?;
        macos_runner(&root, &release, &out.join("runtime/macos"))?;
    }
    if cfg!(target_os = "linux") {
        // Web views need WebKitGTK 6.0 to build (and then to run packaged
        // apps): without its development files the runtime is made with
        // placeholders for web views rather than not at all.
        let webkit = Command::new("pkg-config")
            .args(["--exists", "webkitgtk-6.0"])
            .status()
            .is_ok_and(|s| s.success());
        if !webkit {
            term::warn(
                "no WebKitGTK 6.0 (libwebkitgtk-6.0-dev): the Linux runtime shows placeholders for web views",
            );
        }
        let package = "nsh-linux-host";
        let mut args = vec!["build", "--release", "-p", package];
        if !webkit {
            args.push("--no-default-features");
        }
        cargo(&args, "the development host for Linux")?;
        copy_executable(
            &release.join("release").join(package),
            &out.join("runtime/linux").join(package),
        )?;
        linux_runner(&root, &release, &out.join("runtime/linux"), webkit)?;
    }
    if cfg!(windows) {
        let package = "nsh-windows-host";
        cargo(
            &["build", "--release", "-p", package],
            "the development host for Windows",
        )?;
        copy_executable(
            &release.join("release").join(exe(package)),
            &out.join("runtime/windows").join(exe(package)),
        )?;
        windows_runner(&root, &release, &out.join("runtime/windows"))?;
        dxc(&release, &out.join("runtime/windows"))?;
    }

    // GPUI is the backend for embedding in GPUI apps: its development
    // host only, no release runner.
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        let package = "nsh-gpui-host";
        // The GPUI backend is a workspace of its own (`crates/gpui`), built
        // into the same target directory; huacnlee/cargo ignores
        // `--target-dir` and puts it in the GPUI workspace's own `target/`.
        // The host is taken from whichever of the two the build wrote.
        let built = [release.clone(), root.join("crates/gpui/target")]
            .map(|dir| dir.join("release").join(exe(package)));
        for file in &built {
            remove(file)?;
        }
        term::cargo(
            crate::cargo::command("build")
                .current_dir(&root)
                .args([
                    "--release",
                    "--manifest-path",
                    "crates/gpui/Cargo.toml",
                    "-p",
                    package,
                    "--target-dir",
                ])
                .arg(&release),
            "the development host for GPUI",
        )?;
        let host = built
            .iter()
            .find(|file| file.exists())
            .context("the GPUI build wrote no development host")?;
        copy_executable(host, &out.join("runtime/gpui").join(exe(package)))?;

        // The terminal's development host (`nsh run --target tui`).
        let package = "nsh-tui-host";
        cargo(
            &["build", "--release", "-p", package],
            "the development host for the terminal",
        )?;
        copy_executable(
            &release.join("release").join(exe(package)),
            &out.join("runtime/tui").join(exe(package)),
        )?;
    }

    // The web runtimes, the same files on every machine, all running TSX on
    // the browser's JavaScript engine: the linkable one `nsh package` links
    // each published app's from (only what the app uses), and the
    // development host's (hot updates, `nsh test --target web`). They build
    // to the same file, copied in turn. They need a C compiler that can
    // actually target wasm32: without one the distribution is made without
    // them, as with the Android runtimes without an SDK. The compiler is
    // the one the build will use, which docs/dev/web.md lets a macOS
    // developer set to an LLVM toolchain outside PATH.
    // An explicitly configured compiler is a promise that the web runtimes
    // are wanted: on a release runner a broken one must fail the build
    // rather than quietly ship an archive with no `runtime/web`.
    // `NSH_DIST_NO_WEB` leaves them out: the release's builds that don't
    // publish the `web` component set it, as with `NSH_DIST_NO_ANDROID`.
    let configured = ["CC_wasm32_unknown_unknown", "CC"]
        .iter()
        .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty()));
    let compiler = wasm_cc(|key| env::var_os(key));
    let web = web_runtimes_plan(
        env::var_os("NSH_DIST_NO_WEB").is_some_and(|value| !value.is_empty()),
        configured,
        || {
            wasm_compiles(&compiler, |command| {
                command.status().is_ok_and(|status| status.success())
            })
        },
        &compiler,
    )?;
    match web {
        WebRuntimes::Build => web_runtimes(&root, &out, &release)?,
        WebRuntimes::OptedOut => {
            term::warn("NSH_DIST_NO_WEB is set: the distribution has no web runtime")
        }
        WebRuntimes::NoCompiler => term::warn(
            "no working wasm32 C compiler (set CC_wasm32_unknown_unknown): \
             the distribution has no web runtime",
        ),
    }

    // Android runtimes. Windows machines often have no Android SDK: the
    // distribution is then made without them. The NDK has no toolchain that
    // runs on arm64 Linux: there it never has them. `NSH_DIST_NO_ANDROID`
    // leaves them out anywhere: the release's builds that don't publish the
    // `android` component set it, so they skip it even where an SDK is found.
    let skip_android = android_skip(
        env::var_os("NSH_DIST_NO_ANDROID").is_some_and(|value| !value.is_empty()),
        !cfg!(all(target_os = "linux", not(target_arch = "x86_64"))),
        || !cfg!(windows) || android::Sdk::find().is_ok(),
    );
    if let Some(reason) = skip_android {
        term::warn(format!("{reason}: the distribution has no Android runtime"));
    }
    let android = skip_android.is_none();
    let abis: Vec<String> = android::ABIS.iter().map(|a| a.to_string()).collect();
    for (dev, name) in [(false, "release"), (true, "dev")]
        .into_iter()
        .filter(|_| android)
    {
        let built = android::build(true, dev, &abis, false, None)?;
        let dest = out.join("runtime/android").join(name);
        copy(&built.join("classes.dex"), &dest.join("classes.dex"))?;
        for abi in &abis {
            for dir in ["lib", "symbols"] {
                copy(
                    &built.join(dir).join(abi).join("libnsh.so"),
                    &dest.join(dir).join(abi).join("libnsh.so"),
                )?;
            }
        }
        let aar = out
            .join("embed/android")
            .join(if dev { "nsh-dev.aar" } else { "nsh.aar" });
        android::make_aar(&built, &abis, dev, &aar)?;
        term::done(format!(
            "packed {}",
            aar.strip_prefix(&root).unwrap_or(&aar).display()
        ));
    }

    if WITH_IOS_DEVICES {
        // iOS embedding: a static framework per platform (Rust + the Swift
        // module) in an XCFramework.
        crate::ios::xcframeworks(
            &out.join("embed/ios"),
            &out.join("work"),
            &crate::ios::Options::default(),
            None,
        )?;
        fs::remove_dir_all(out.join("work"))?;
    }
    term::note(out.strip_prefix(&root).unwrap_or(&out).display());
    Ok(())
}

/// The C compiler a wasm32 build uses: the documented per-target override,
/// then `CC`, then the `clang` the build defaults to (`docs/dev/web.md`).
fn wasm_cc(get: impl Fn(&str) -> Option<OsString>) -> OsString {
    for key in ["CC_wasm32_unknown_unknown", "CC"] {
        if let Some(value) = get(key)
            && !value.is_empty()
        {
            return value;
        }
    }
    OsString::from("clang")
}

/// Whether the distribution has the web runtimes.
#[derive(Debug, PartialEq, Eq)]
enum WebRuntimes {
    Build,
    /// `NSH_DIST_NO_WEB` is set.
    OptedOut,
    /// No compiler was configured and the default one cannot target wasm32.
    NoCompiler,
}

/// Whether to build the web runtimes. An opt-out wins without probing the
/// compiler. A developer who explicitly configured a wasm32 compiler expects
/// them: a broken toolchain must fail the release rather than quietly ship an
/// archive with no `runtime/web`. With nothing configured, a machine without
/// a wasm32 clang still gets a usable (web-less) distribution, as before.
fn web_runtimes_plan(
    opted_out: bool,
    configured: bool,
    compiles: impl FnOnce() -> bool,
    compiler: &OsStr,
) -> anyhow::Result<WebRuntimes> {
    if opted_out {
        return Ok(WebRuntimes::OptedOut);
    }
    if compiles() {
        return Ok(WebRuntimes::Build);
    }
    if configured {
        bail!(
            "the configured wasm32 C compiler ({}) cannot compile for wasm32: \
             refusing to build a distribution without web runtimes",
            compiler.to_string_lossy()
        );
    }
    Ok(WebRuntimes::NoCompiler)
}

/// Why the distribution is made without the Android runtimes, or `None` to
/// build them: not when `NSH_DIST_NO_ANDROID` opts out, not where the NDK has
/// no toolchain (`ndk_host`), and not without an SDK where one is optional
/// (`sdk`, asked last because it searches the disk).
fn android_skip(
    opted_out: bool,
    ndk_host: bool,
    sdk: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if opted_out {
        Some("NSH_DIST_NO_ANDROID is set")
    } else if !ndk_host {
        Some("the NDK does not run on this machine")
    } else if !sdk() {
        Some("no Android SDK (ANDROID_HOME)")
    } else {
        None
    }
}

/// Whether `compiler` can actually produce a wasm32 object. `clang
/// --version` is not an answer: Apple's clang has no WebAssembly target, and
/// a process that starts but exits nonzero still has an `Ok` status.
fn wasm_compiles(compiler: &OsStr, run: impl Fn(&mut Command) -> bool) -> bool {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = env::temp_dir().join(format!(
        "nsh-wasm-probe-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    if fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let source = dir.join("probe.c");
    let object = dir.join("probe.o");
    let ok = fs::write(&source, "int nsh_wasm_probe(void) { return 0; }\n").is_ok()
        && run(Command::new(compiler)
            .args(["--target=wasm32-unknown-unknown", "-c"])
            .arg(&source)
            .arg("-o")
            .arg(&object)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()));
    let _ = fs::remove_dir_all(&dir);
    ok
}

/// The web runtimes: the linkable one and the development host's, the same
/// build linked from in turn, with the scripts and syntaxes they fetch.
fn web_runtimes(root: &Path, out: &Path, release: &Path) -> anyhow::Result<()> {
    for (features, file) in [
        (
            &["--no-default-features", "--features", "published-page"][..],
            "nsh-browser.wasm",
        ),
        (
            &["--no-default-features", "--features", "dev"][..],
            "nsh-dev.wasm",
        ),
    ] {
        let mut web = crate::cargo::command("build");
        web.current_dir(root)
            .args(["--profile", "web", "-p", "nsh-platform-web"])
            .args(features)
            .args(["--target", "wasm32-unknown-unknown"]);
        if env::var_os("AR_wasm32_unknown_unknown").is_none() && env::var_os("AR").is_none() {
            web.env("AR_wasm32_unknown_unknown", "llvm-ar");
        }
        term::cargo(&mut web, "the web runtime")?;
        copy(
            &release.join("wasm32-unknown-unknown/web/nsh_platform_web.wasm"),
            &out.join("runtime/web").join(file),
        )?;
    }
    copy(
        &root.join("crates/nsh-platform-web/web/nsh.js"),
        &out.join("runtime/web/nsh.js"),
    )?;
    // The syntaxes the web runtime leaves out and fetches when it first
    // highlights code: two-face's dump, as this workspace resolves it.
    copy(
        &package_dir(root, "two-face")?.join("generated/syntaxes-fancy-newlines.bin"),
        &out.join("runtime/web/nsh-syntaxes.bin"),
    )?;

    for entry in fs::read_dir(root.join("crates/nsh-platform-web/web/browser"))? {
        let entry = entry?;
        if entry
            .path()
            .extension()
            .is_some_and(|ext| ext == "js" || ext == "txt")
        {
            copy(
                &entry.path(),
                &out.join("runtime/web/browser").join(entry.file_name()),
            )?;
        }
    }
    Ok(())
}

/// The iOS runtimes: release runners, development hosts.
fn ios_runtimes(release: &Path, out: &Path) -> anyhow::Result<()> {
    let release_runners: &[(&str, &str)] = if WITH_IOS_DEVICES {
        &[(IOS, "iphoneos"), (IOS_SIM, "iphonesimulator")]
    } else {
        &[(IOS_SIM, "iphonesimulator")]
    };
    for &(triple, dir) in release_runners {
        cargo(
            &[
                "build",
                "--release",
                "-p",
                "nsh-ios-app",
                "--target",
                triple,
            ],
            &format!("the release runner for {triple}"),
        )?;
        copy_executable(
            &release.join(triple).join("release/nsh-ios-app"),
            &out.join("runtime/ios").join(dir).join("nsh-ios-app"),
        )?;
    }
    let hosts: &[(&str, &str)] = if WITH_IOS_DEVICES {
        // The device's: `nsh run`/`nsh test --target ios --device <paired>`.
        &[
            (IOS, "iphoneos"),
            (IOS_SIM, "iphonesimulator"),
            (CATALYST, "maccatalyst"),
        ]
    } else {
        &[(IOS_SIM, "iphonesimulator"), (CATALYST, "maccatalyst")]
    };
    for &(triple, dir) in hosts {
        cargo(
            &[
                "build",
                "--release",
                "-p",
                "nsh-ios-host",
                "--target",
                triple,
            ],
            &format!("the development host for {triple}"),
        )?;
        copy_executable(
            &release.join(triple).join("release/nsh-ios-host"),
            &out.join("runtime/ios").join(dir).join("nsh-ios-host"),
        )?;
    }
    Ok(())
}

/// `cargo <args>` in the workspace, `--locked`: the step "building <what>".
pub(crate) fn cargo(args: &[&str], what: &str) -> anyhow::Result<()> {
    let (subcommand, args) = args.split_first().context("no cargo command")?;
    term::cargo(
        crate::cargo::command(subcommand)
            .current_dir(android::root())
            .args(args),
        what,
    )
}

/// The target of the Windows release runner on x86_64, linked by
/// `nsh package` again from its link kit (#1644).
const WINDOWS_GNULLVM: &str = "x86_64-pc-windows-gnullvm";

/// The Windows release runner, into `runtime`. On x86_64 with a gnullvm C
/// toolchain (llvm-mingw, `CC_x86_64_pc_windows_gnullvm`) it is built for
/// gnullvm from the one object of a fat LTO build, with its link kit
/// `nsh-windows-app.link/` (objects and libraries without rustc's metadata,
/// `link.rsp`) and the linker in the kit's `bin/ld.lld.exe` (the
/// toolchain's `rust-lld`, the `windows-linker` component). Without one,
/// and on arm64, it is built as before, for this machine and without a kit:
/// `nsh package` then uses it as it is.
fn windows_runner(root: &Path, release: &Path, runtime: &Path) -> anyhow::Result<()> {
    let package = "nsh-windows-app";
    let what = "the release runner for Windows";
    let gnullvm = cfg!(target_arch = "x86_64");
    if !gnullvm || env::var_os("CC_x86_64_pc_windows_gnullvm").is_none() {
        if gnullvm {
            term::warn(
                "no gnullvm C toolchain (llvm-mingw, CC_x86_64_pc_windows_gnullvm): the Windows \
                 runner is built without its link kit, and packaged apps keep every part",
            );
        }
        cargo(&["build", "--release", "-p", package], what)?;
        return copy_executable(
            &release.join("release").join(exe(package)),
            &runtime.join(exe(package)),
        );
    }
    let built = release.join(WINDOWS_GNULLVM).join("release");
    let runner = built.join(exe(package));
    let link_args = built.join("nsh-windows-app.link-args.txt");
    // Cargo runs rustc again, which prints the link's arguments, only when
    // the runner is not there.
    remove(&runner)?;
    remove(&link_args)?;
    // Fat LTO over one codegen unit, as the release profile and the macOS
    // runner have it: rustc keeps per-function/per-data COMDAT sections in
    // the LTO object and leaves `nsh_have_<part>` as global symbols, so
    // `ld.lld --gc-sections` still drops a part whose gate points at
    // `nsh_part_none`. `--config` wins over the release workflow's
    // `CARGO_PROFILE_RELEASE_*`.
    let print = format!("link-args={}", link_args.display());
    cargo(
        &[
            "rustc",
            "--release",
            "-p",
            package,
            "--bin",
            package,
            "--target",
            WINDOWS_GNULLVM,
            "--config",
            "profile.release.lto=\"fat\"",
            "--config",
            "profile.release.codegen-units=1",
            "--",
            "-C",
            "save-temps",
            "--print",
            &print,
        ],
        what,
    )?;
    copy_executable(&runner, &runtime.join(exe(package)))?;

    let kit = runtime.join("nsh-windows-app.link");
    let step = term::Step::start("making the Windows runner's link kit");
    term::run(
        Command::new("node")
            .arg(root.join("crates/nsh-windows-app/script/link-kit.js"))
            .arg(&link_args)
            .arg(&kit),
    )?;
    copy(&rust_lld()?, &kit.join("bin/ld.lld.exe"))?;
    step.done("made the Windows runner's link kit");
    Ok(())
}

/// The macOS release runner. On Apple silicon it is linked from the one
/// object of a fat LTO build, and its link kit made next to it (#1644): `nsh
/// package` links it again with only the parts an app imports, with the
/// kit's `rust-lld` (the component `macos-linker`) and no Xcode. On Intel
/// Macs it is built as before, with no kit.
fn macos_runner(root: &Path, release: &Path, runtime: &Path) -> anyhow::Result<()> {
    let package = "nsh-macos-app";
    let what = "the release runner for macOS";
    let built = release.join("release");
    let runner = built.join(package);
    if !cfg!(target_arch = "aarch64") {
        // No link kit to drop the official nshm with: built without them.
        cargo(&["build", "--release", "-p", package], what)?;
        return copy_executable(&runner, &runtime.join(package));
    }
    let link_args = built.join("nsh-macos-app.link-args.txt");
    // Cargo runs rustc again, which prints the link's arguments, only when
    // the runner is not there.
    remove(&runner)?;
    remove(&link_args)?;
    // Fat LTO over one codegen unit, as the release profile has it: the
    // kit holds the one object it makes, and ld64 still drops what only a
    // part's gate reaches (each function is an atom of its own,
    // `.subsections_via_symbols`), a part an app does not import with it.
    // A fifth smaller than without LTO, its kit under half the size.
    // `--config` wins over the release workflow's `CARGO_PROFILE_RELEASE_*`.
    let print = format!("link-args={}", link_args.display());
    cargo(
        &[
            "rustc",
            "--release",
            "-p",
            package,
            "--bin",
            package,
            // The official nshm as parts (`nsh-cli` `runtime_nshm.rs`).
            "--features",
            "nshm",
            "--config",
            "profile.release.lto=\"fat\"",
            "--config",
            "profile.release.codegen-units=1",
            "--",
            "-C",
            "save-temps",
            "--print",
            &print,
        ],
        what,
    )?;
    copy_executable(&runner, &runtime.join(package))?;

    let kit = runtime.join("nsh-macos-app.link");
    let step = term::Step::start("making the macOS runner's link kit");
    term::run(
        Command::new("node")
            .arg(root.join("crates/nsh-macos-app/script/link-kit.js"))
            .arg(&link_args)
            .arg(&runner)
            .arg(&kit),
    )?;
    // rust-lld loads the toolchain's libLLVM through `@loader_path/../lib`.
    let lld = rust_lld()?;
    let llvm = lld
        .ancestors()
        .nth(5)
        .map(|sysroot| sysroot.join("lib/libLLVM.dylib"))
        .filter(|dylib| dylib.is_file())
        .context("no libLLVM.dylib in the toolchain's lib/ for rust-lld")?;
    copy(&lld, &kit.join("linker/bin/rust-lld"))?;
    copy(&llvm, &kit.join("linker/lib/libLLVM.dylib"))?;
    nshm_metadata(&kit)?;
    step.done("made the macOS runner's link kit");
    Ok(())
}

/// What the official nshm the runner links as parts declare for the
/// package (`[package.metadata.nsh]`: each module's `Info.plist` keys and
/// entitlements), into the kit's `nshm.json`, `{ "<package>": <metadata> }`:
/// `nsh package` merges the sections of the features an app turns on
/// without asking Cargo (`nsh-cli` `runtime_nshm.rs`).
fn nshm_metadata(kit: &Path) -> anyhow::Result<()> {
    let out = crate::cargo::command("metadata")
        .current_dir(android::root())
        .args(["--format-version", "1", "--no-deps"])
        .output()
        .context("cargo metadata")?;
    anyhow::ensure!(
        out.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let mut nshm = serde_json::Map::new();
    for package in json["packages"].as_array().into_iter().flatten() {
        if package["name"] == "nsh-extra" {
            nshm.insert("nsh-extra".into(), package["metadata"]["nsh"].clone());
        }
    }
    anyhow::ensure!(
        nshm.contains_key("nsh-extra"),
        "cargo metadata has no nsh-extra"
    );
    fs::write(kit.join("nshm.json"), serde_json::to_string_pretty(&nshm)?)?;
    Ok(())
}

/// The Linux release runner, into `runtime`, with every part of
/// `nsh/base` (without WebKitGTK, web views are placeholders). On x86_64 it
/// is linked from the one object of a fat LTO build and comes with its link
/// kit `nsh-linux-app.link/` (objects and static libraries without rustc's
/// metadata, glibc's start files, `link.rsp`) and the linker in the kit's
/// `linker/` (the toolchain's `rust-lld` and its LLVM library, the
/// `linux-linker` component): `nsh package` links it again with only the
/// parts an app imports (#1644). On arm64 it is built as before, without a
/// kit.
fn linux_runner(root: &Path, release: &Path, runtime: &Path, webkit: bool) -> anyhow::Result<()> {
    let package = "nsh-linux-app";
    let what = "the release runner for Linux";
    let mut features = Vec::new();
    if !webkit {
        // Without web views only: the release runner keeps the rest.
        features.extend([
            "--no-default-features",
            "--features",
            "js,shader,editor,highlight,math,plot,rich-editor,zlib,crypto,websocket,updater,svg,net,sound",
        ]);
    }
    let built = release.join("release");
    let runner = built.join(package);
    if !cfg!(target_arch = "x86_64") {
        let mut args = vec!["build", "--release", "-p", package];
        args.extend(&features);
        cargo(&args, what)?;
        return copy_executable(&runner, &runtime.join(package));
    }
    let link_args = built.join("nsh-linux-app.link-args.txt");
    // Cargo runs rustc again, which prints the link's arguments, only when
    // the runner is not there.
    remove(&runner)?;
    remove(&link_args)?;
    // Fat LTO over one codegen unit, as the release profile and the macOS
    // runner have it: rustc keeps per-function/per-data ELF sections in the
    // LTO object and leaves `nsh_have_<part>` as global symbols, so
    // `ld.lld --gc-sections` still drops a part whose gate points at
    // `nsh_part_none`. `--config` wins over the release workflow's
    // `CARGO_PROFILE_RELEASE_*`.
    let print = format!("link-args={}", link_args.display());
    let mut args = vec!["rustc", "--release", "-p", package, "--bin", package];
    args.extend(&features);
    args.extend([
        "--config",
        "profile.release.lto=\"fat\"",
        "--config",
        "profile.release.codegen-units=1",
        "--",
        "-C",
        "save-temps",
        "--print",
        &print,
    ]);
    cargo(&args, what)?;
    copy_executable(&runner, &runtime.join(package))?;

    let kit = runtime.join("nsh-linux-app.link");
    let step = term::Step::start("making the Linux runner's link kit");
    term::run(
        Command::new("node")
            .arg(root.join("crates/nsh-linux-app/script/link-kit.js"))
            .arg(&link_args)
            .arg(&kit),
    )?;
    // `rust-lld` loads the toolchain's LLVM library (its RUNPATH has
    // `$ORIGIN/../lib`).
    let lld = rust_lld()?;
    copy(&lld, &kit.join("linker/bin/ld.lld"))?;
    let toolchain_lib = lld
        .ancestors()
        .nth(5)
        .context("rust-lld's sysroot")?
        .join("lib");
    for entry in fs::read_dir(&toolchain_lib)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with("libLLVM") && name.contains(".so") {
            copy(&path, &kit.join("linker/lib").join(&*name))?;
        }
    }
    step.done("made the Linux runner's link kit");
    Ok(())
}

/// The `rust-lld` of the toolchain that builds the distribution.
fn rust_lld() -> anyhow::Result<std::path::PathBuf> {
    let rustc = |arg: &str| -> anyhow::Result<String> {
        let output = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .arg(arg)
            .output()
            .context("run rustc")?;
        anyhow::ensure!(output.status.success(), "rustc {arg} failed");
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let sysroot = rustc("--print=sysroot")?;
    let version = rustc("-vV")?;
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .context("rustc -vV names no host")?;
    let lld = Path::new(sysroot.trim())
        .join("lib/rustlib")
        .join(host.trim())
        .join("bin")
        .join(exe("rust-lld"));
    anyhow::ensure!(lld.is_file(), "no rust-lld at {}", lld.display());
    Ok(lld)
}

/// The file of executable `name` built for this machine (`nsh.exe` on
/// Windows).
fn exe(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

/// The directory of package `name` as the workspace at `root` resolves
/// it (`cargo metadata`).
fn package_dir(root: &Path, name: &str) -> anyhow::Result<std::path::PathBuf> {
    // `--locked`: `cargo metadata` writes a stale lock too.
    let output = crate::cargo::command("metadata")
        .current_dir(root)
        .args(["--format-version", "1"])
        .output()
        .context("run cargo metadata")?;
    anyhow::ensure!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("cargo metadata's output")?;
    let mut found = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["name"].as_str() == Some(name));
    let package = found
        .next()
        .with_context(|| format!("the workspace resolves no {name}"))?;
    anyhow::ensure!(
        found.next().is_none(),
        "the workspace resolves several versions of {name}"
    );
    let manifest = package["manifest_path"]
        .as_str()
        .context("cargo metadata: a package without manifest_path")?;
    Ok(Path::new(manifest)
        .parent()
        .context("a manifest without directory")?
        .to_path_buf())
}

/// Removes `file` if it is there, so that a build that writes it again
/// shows where it went.
pub(crate) fn remove(file: &Path) -> anyhow::Result<()> {
    match fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("remove {}", file.display()))
        }
        _ => Ok(()),
    }
}

/// Copies the executable `from` to `to` without its symbol table: a sixth
/// or so of each executable, which nothing that runs it reads (panics name
/// no functions). Stripped after the build, not by the release profile's
/// `strip`, which would build everything again apart from the builds a
/// checkout keeps for profiling. Windows' executables keep their symbols in
/// PDB files, which the distribution leaves out.
fn copy_executable(from: &Path, to: &Path) -> anyhow::Result<()> {
    copy(from, to)?;
    if cfg!(target_os = "macos") {
        term::run(Command::new("strip").arg(to))?;
        // Stripping invalidates the linker's ad-hoc signature, without
        // which Apple silicon refuses to run the file.
        term::run(
            Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(to),
        )?;
    } else if cfg!(target_os = "linux") {
        term::run(Command::new("strip").arg("--strip-all").arg(to))?;
    }
    Ok(())
}

/// The DirectX Shader Compiler release `dxc` puts in the Windows runtime.
const DXC_URL: &str = "https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.10.2611/dxc_2026_11_26.zip";
/// The SHA-256 of [`DXC_URL`].
const DXC_SHA256: &str = "c3a3a2ae487b80907671eb2b141749a875fe316f50de228d1bf20eb96374f113";

/// `dxcompiler.dll` and its licences, into the Windows runtime: wgpu takes
/// a `dxcompiler.dll` next to the executable over Windows' own FXC, which
/// compiles a shader's pipeline about ten times slower (seconds for a
/// large one, #4763). The development host loads it from there; `nsh
/// package` copies it next to an app that keeps the `shader` feature.
fn dxc(release: &Path, runtime: &Path) -> anyhow::Result<()> {
    use sha2::Digest as _;
    let step = term::Step::start("adding the DirectX Shader Compiler");
    let zip = release
        .join("dxc")
        .join(DXC_URL.rsplit('/').next().unwrap_or("dxc.zip"));
    let current =
        fs::read(&zip).is_ok_and(|bytes| hex(&sha2::Sha256::digest(&bytes)) == DXC_SHA256);
    if !current {
        if let Some(dir) = zip.parent() {
            fs::create_dir_all(dir)?;
        }
        // curl.exe comes with Windows 10 and later.
        term::run(
            Command::new("curl")
                .args([
                    "--fail",
                    "--location",
                    "--silent",
                    "--show-error",
                    "--output",
                ])
                .arg(&zip)
                .arg(DXC_URL),
        )
        .context("download the DirectX Shader Compiler")?;
        let got = hex(&sha2::Sha256::digest(fs::read(&zip)?));
        anyhow::ensure!(
            got == DXC_SHA256,
            "{DXC_URL} has SHA-256 {got}, not {DXC_SHA256}"
        );
    }
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let wanted = [
        (format!("bin/{arch}/dxcompiler.dll"), "dxcompiler.dll"),
        ("LICENSE-LLVM.txt".to_owned(), "dxcompiler.LICENSE-LLVM.txt"),
        ("LICENCE-MIT.txt".to_owned(), "dxcompiler.LICENSE-MIT.txt"),
        ("LICENSE-MS.txt".to_owned(), "dxcompiler.LICENSE-MS.txt"),
    ];
    let mut archive = zip::ZipArchive::new(fs::File::open(&zip)?)?;
    let mut found = 0;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        // The release's names use `\` as the separator.
        let name = file.name()?.replace('\\', "/");
        let Some((_, to)) = wanted.iter().find(|(entry, _)| *entry == name) else {
            continue;
        };
        let mut out = fs::File::create(runtime.join(to))?;
        std::io::copy(&mut file, &mut out)?;
        found += 1;
    }
    anyhow::ensure!(
        found == wanted.len(),
        "{} lacks files nsh ships from it",
        zip.display()
    );
    step.done("added the DirectX Shader Compiler (dxcompiler.dll)");
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn copy(from: &Path, to: &Path) -> anyhow::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::copy(from, to).with_context(|| format!("copy {} -> {}", from.display(), to.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};

    use super::{WebRuntimes, android_skip, wasm_cc, wasm_compiles, web_runtimes_plan};

    #[test]
    fn the_configured_wasm_compiler_is_probed_not_a_bare_clang() {
        // docs/dev/web.md: a macOS developer points this at an LLVM clang
        // outside PATH. Looking for `clang` on PATH instead would skip the
        // web runtimes even though the build has a working toolchain.
        let compiler = wasm_cc(|key| {
            (key == "CC_wasm32_unknown_unknown").then(|| OsString::from("/opt/llvm/bin/clang"))
        });
        assert_eq!(compiler, OsString::from("/opt/llvm/bin/clang"));
        assert!(wasm_compiles(&compiler, |command| {
            assert_eq!(command.get_program(), OsStr::new("/opt/llvm/bin/clang"));
            true
        }));
        assert_eq!(
            wasm_cc(|key| (key == "CC").then(|| OsString::from("cc"))),
            OsString::from("cc")
        );
        assert_eq!(wasm_cc(|_| None), OsString::from("clang"));
    }

    #[test]
    fn a_compiler_without_wasm32_is_not_enough() {
        // `clang --version` would have passed: the probe must require an
        // actual successful wasm32 compile.
        assert!(!wasm_compiles(OsStr::new("clang"), |_| false));
        assert!(wasm_compiles(OsStr::new("clang"), |_| true));
    }

    #[test]
    fn a_compiler_that_cannot_run_is_not_enough() {
        // The old guard's `.is_ok()` also accepted a process that never
        // started, or started and exited nonzero.
        let missing = std::env::temp_dir().join("nsh-no-such-clang");
        assert!(!wasm_compiles(missing.as_os_str(), |command| {
            command.status().is_ok_and(|status| status.success())
        }));
    }

    #[test]
    fn an_explicit_compiler_failure_fails_the_distribution() {
        let cc = OsStr::new("/opt/llvm/bin/clang");
        let plan = |configured, compiles| web_runtimes_plan(false, configured, || compiles, cc);
        assert_eq!(plan(false, true).unwrap(), WebRuntimes::Build);
        assert_eq!(plan(true, true).unwrap(), WebRuntimes::Build);
        // Nothing configured: a machine with no wasm32 clang still gets a
        // distribution, just without the web runtimes.
        assert_eq!(plan(false, false).unwrap(), WebRuntimes::NoCompiler);
        // release.yml sets CC_wasm32_unknown_unknown where it builds them: a
        // broken toolchain there must not quietly ship an archive with no
        // runtime/web.
        let error = plan(true, false).unwrap_err().to_string();
        assert!(error.contains("/opt/llvm/bin/clang"), "{error}");
    }

    #[test]
    fn web_is_left_out_when_opted_out() {
        let cc = OsStr::new("/opt/llvm/bin/clang");
        // The opt-out wins over a configured compiler, without probing it.
        let plan = web_runtimes_plan(true, true, || panic!("probed the compiler"), cc);
        assert_eq!(plan.unwrap(), WebRuntimes::OptedOut);
    }

    /// A stripped executable (this test's own) is smaller and still runs:
    /// on macOS, signed again.
    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn a_stripped_executable_still_runs() {
        use std::fs;

        let dir = std::env::temp_dir().join(format!("nsh-strip-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let exe = std::env::current_exe().unwrap();
        let stripped = dir.join("stripped");
        super::copy_executable(&exe, &stripped).unwrap();
        let size = |p: &std::path::Path| fs::metadata(p).unwrap().len();
        assert!(
            size(&stripped) < size(&exe),
            "{} >= {}",
            size(&stripped),
            size(&exe)
        );
        let output = std::process::Command::new(&stripped)
            .args(["--list", "--format", "terse"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("a_stripped_executable_still_runs")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn android_is_left_out_when_opted_out_or_unbuildable() {
        assert_eq!(android_skip(false, true, || true), None);
        assert_eq!(
            android_skip(true, true, || true),
            Some("NSH_DIST_NO_ANDROID is set")
        );
        assert_eq!(
            android_skip(false, false, || true),
            Some("the NDK does not run on this machine")
        );
        assert_eq!(
            android_skip(false, true, || false),
            Some("no Android SDK (ANDROID_HOME)")
        );
        // The opt-out wins without searching for an SDK.
        assert!(android_skip(true, true, || panic!("searched for an SDK")).is_some());
    }
}
