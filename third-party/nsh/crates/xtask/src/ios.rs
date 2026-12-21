//! The iOS embedding SDK: `NativeShell.xcframework` (and `NativeShellDev`
//! with development support).
//!
//! Each platform slice is a `NativeShell.framework` (static, or dynamic with
//! `--dynamic`) whose binary
//! holds the Rust runtime (`nsh-platform-ios` with feature `embed`, built as
//! a static library) and the `NativeShell` Swift module
//! (`crates/nsh-platform-ios/swift`), compiled with library evolution so apps
//! built with other Swift compilers can import it (`.swiftinterface`). The C
//! ABI (`NativeShellC`) is only used to compile the Swift module and is not
//! shipped.
//!
//! The Rust runtime goes into the framework as one relocatable object that
//! exports only the C ABI (`nsh_*`): Rust's runtime symbols
//! (`rust_eh_personality`), the standard library's and QuickJS' (`JS_*`)
//! become local, so apps that link another Rust static library (or QuickJS)
//! link NativeShell without duplicate symbols.
//!
//! With `--runtime <crate>` the Rust part is an embedding app's own crate
//! (`runtime.rs`): `nsh-platform-ios` with the app's UI sets (`ui_sets!`),
//! packed the same way, into that crate's target directory.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, ensure};

use crate::{
    android,
    dist::{cargo, copy},
    runtime::RuntimeCrate,
    term::{self, run},
};

/// The lowest iOS the frameworks support (as `.cargo/config.toml`).
const MIN_IOS: &str = "15.0";

/// What `cargo xtask ios-embed` builds.
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct Options {
    /// Also build the x86_64 simulator slice (apps whose simulator builds run
    /// under Rosetta, Intel Macs); needs `rustup target add x86_64-apple-ios`.
    #[arg(long)]
    pub(crate) x86_64_simulator: bool,
    /// Leave out the Mac Catalyst slice.
    #[arg(long)]
    pub(crate) no_catalyst: bool,
    /// Build only `NativeShell.xcframework`, not `NativeShellDev`.
    #[arg(long)]
    pub(crate) no_dev: bool,
    /// Build dynamic frameworks (embedded in the app) instead of static
    /// ones: the runtime gets an image of its own, with its own compact
    /// unwind table (an image can encode three personality routines; an app
    /// with the Objective-C and C++ ones and another Rust library's has no
    /// room for NSH's).
    #[arg(long)]
    pub(crate) dynamic: bool,
    /// Build this crate (its directory or `Cargo.toml`) as the Rust part
    /// instead of `nsh-platform-ios`: an embedding app's runtime with UI sets
    /// of its own. It depends on this checkout's `nsh-platform-ios` (a path,
    /// or a git dependency on its commit) and calls
    /// `nsh_platform_ios::ui_sets!` with `nsh/base` and its sets; the task
    /// enables the feature that serves them (`app-ui-sets`). The frameworks
    /// go to `<its target directory>/nsh/embed/ios`.
    #[arg(long, value_name = "CRATE")]
    pub(crate) runtime: Option<PathBuf>,
}

/// One architecture of a platform.
struct Arch {
    /// Rust target.
    rust: &'static str,
    /// Swift target, without the OS version.
    swift: (&'static str, &'static str),
}

impl Arch {
    /// The Swift (and clang) target with the OS version.
    fn target(&self) -> String {
        let (arch_os, env) = self.swift;
        format!("{arch_os}{MIN_IOS}{env}")
    }
}

/// A platform: one framework in the XCFramework, its binary holding every
/// architecture (merged with `lipo`).
struct Platform {
    archs: Vec<Arch>,
    /// SDK name for `xcrun --sdk`.
    sdk: &'static str,
    /// Mac Catalyst frameworks use the macOS (versioned) bundle layout.
    versioned: bool,
}

fn platforms(options: &Options) -> Vec<Platform> {
    let mut simulator = vec![Arch {
        rust: "aarch64-apple-ios-sim",
        swift: ("arm64-apple-ios", "-simulator"),
    }];
    if options.x86_64_simulator {
        simulator.push(Arch {
            rust: "x86_64-apple-ios",
            swift: ("x86_64-apple-ios", "-simulator"),
        });
    }
    let mut platforms = vec![
        Platform {
            archs: vec![Arch {
                rust: "aarch64-apple-ios",
                swift: ("arm64-apple-ios", ""),
            }],
            sdk: "iphoneos",
            versioned: false,
        },
        Platform {
            archs: simulator,
            sdk: "iphonesimulator",
            versioned: false,
        },
    ];
    if !options.no_catalyst {
        platforms.push(Platform {
            archs: vec![Arch {
                rust: "aarch64-apple-ios-macabi",
                swift: ("arm64-apple-ios", "-macabi"),
            }],
            sdk: "macosx",
            versioned: true,
        });
    }
    platforms
}

/// Builds `NativeShell.xcframework` and `NativeShellDev.xcframework` into
/// `out`; intermediate files go to `work`. The Rust part is
/// `nsh-platform-ios`, or `runtime`.
pub(crate) fn xcframeworks(
    out: &Path,
    work: &Path,
    options: &Options,
    runtime: Option<&RuntimeCrate>,
) -> anyhow::Result<()> {
    let root = android::root();
    let crate_dir = root.join("crates/nsh-platform-ios");
    let platforms = platforms(options);
    // The Swift module, once per architecture (the same for both variants).
    let step = term::Step::start("compiling the NativeShell Swift module");
    for platform in &platforms {
        for arch in &platform.archs {
            compile_swift(
                platform,
                arch,
                &crate_dir,
                &work.join("swift").join(arch.rust),
            )?;
        }
    }
    step.done("compiled the NativeShell Swift module");
    let variants: &[(bool, &str)] = if options.no_dev {
        &[(false, "NativeShell")]
    } else {
        &[(false, "NativeShell"), (true, "NativeShellDev")]
    };
    for &(dev, name) in variants {
        let mut frameworks = Vec::new();
        for platform in &platforms {
            let mut binaries = Vec::new();
            for arch in &platform.archs {
                let features: &[&str] = if dev { &["embed", "dev"] } else { &["embed"] };
                let rust_lib = rust_runtime(runtime, arch, features, name)?;
                let dir = work.join(name).join(arch.rust);
                fs::create_dir_all(&dir)?;
                let object = dir.join("nsh-runtime.o");
                hide_symbols(platform, arch, &rust_lib, &object)?;
                check_exports(&object, &crate_dir.join("include/nsh.h"), runtime.is_some())
                    .with_context(|| format!("the runtime of {name} for {}", arch.rust))?;
                let binary = dir.join("NativeShell");
                if options.dynamic {
                    link_dynamic(platform, arch, &crate_dir, &object, &binary)?;
                } else {
                    run(Command::new("xcrun")
                        .args(["libtool", "-static", "-no_warning_for_no_symbols", "-o"])
                        .arg(&binary)
                        .arg(&object)
                        .arg(
                            work.join("swift")
                                .join(arch.rust)
                                .join("libNativeShellSwift.a"),
                        ))?;
                }
                binaries.push(binary);
            }
            let first = platform.archs[0].rust;
            let framework = work.join(name).join(first).join("NativeShell.framework");
            let swift: Vec<_> = platform
                .archs
                .iter()
                .map(|arch| work.join("swift").join(arch.rust))
                .collect();
            make_framework(platform, &binaries, &swift, &framework)?;
            frameworks.push(framework);
        }
        let xcframework = out.join(format!("{name}.xcframework"));
        if xcframework.exists() {
            fs::remove_dir_all(&xcframework)?;
        }
        let mut cmd = Command::new("xcodebuild");
        cmd.arg("-create-xcframework");
        for framework in &frameworks {
            cmd.arg("-framework").arg(framework);
        }
        cmd.arg("-output").arg(&xcframework);
        run(&mut cmd)?;
        term::done(format!("packed {name}.xcframework"));
    }
    Ok(())
}

/// Builds the Rust part of a framework for `arch` with the platform crate's
/// `features`: `nsh-platform-ios`, or `runtime` (with them and
/// `app-ui-sets`, which serves its `ui_sets!`, enabled on its
/// `nsh-platform-ios`), as a static library. Returns the library.
fn rust_runtime(
    runtime: Option<&RuntimeCrate>,
    arch: &Arch,
    features: &[&str],
    name: &str,
) -> anyhow::Result<PathBuf> {
    let what = format!("the runtime of {name} for {}", arch.rust);
    let Some(runtime) = runtime else {
        cargo(
            &[
                "rustc",
                "--release",
                "-p",
                "nsh-platform-ios",
                "--target",
                arch.rust,
                "--features",
                &features.join(","),
                "--crate-type",
                "staticlib",
            ],
            &what,
        )?;
        return Ok(crate::cargo::target_dir()?
            .join(arch.rust)
            .join("release/libnsh_platform_ios.a"));
    };
    let mut cmd = crate::cargo::command("rustc");
    runtime.apply(&mut cmd);
    cmd.args(["--lib", "--release", "--target", arch.rust])
        .arg("--features")
        .arg(runtime.features(&[features, &["app-ui-sets"]].concat()))
        .args(["--crate-type", "staticlib"]);
    term::cargo(&mut cmd, &what)?;
    Ok(runtime
        .target_dir
        .join(arch.rust)
        .join("release")
        .join(format!("lib{}.a", runtime.lib)))
}

/// Checks the runtime `object` ([`hide_symbols`]) before it is packed:
/// it defines every function of the C ABI the Swift module is compiled
/// against (`header`), and needs no `nsh_*` symbol from elsewhere, which only
/// the app's link would report (a runtime crate, built with `app-ui-sets`,
/// that never calls `ui_sets!`). A runtime crate's (`app_sets`) defines its
/// sets.
fn check_exports(object: &Path, header: &Path, app_sets: bool) -> anyhow::Result<()> {
    let output = Command::new("xcrun")
        .args(["nm", "-g"])
        .arg(object)
        .output()
        .context("run nm")?;
    ensure!(
        output.status.success(),
        "nm {}: {}",
        object.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let (defined, undefined) = global_symbols(&String::from_utf8_lossy(&output.stdout));
    let header =
        fs::read_to_string(header).with_context(|| format!("read {}", header.display()))?;
    let mut needed = c_functions(&header);
    if app_sets {
        needed.push("nsh_app_ui_sets".to_owned());
    }
    let missing: Vec<_> = needed
        .iter()
        .filter(|name| !defined.contains(&format!("_{name}")))
        .collect();
    // rustc links no dependency the crate never names: a runtime crate
    // without `ui_sets!` that uses nothing else of nsh-platform-ios has none
    // of it.
    ensure!(
        !app_sets || missing.len() < needed.len(),
        "it has none of nsh-platform-ios: the crate must call `nsh_platform_ios::ui_sets!`"
    );
    ensure!(
        missing.is_empty(),
        "it does not define {}{}",
        missing
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", "),
        if missing.iter().any(|name| *name == "nsh_app_ui_sets") {
            " (a runtime crate calls `nsh_platform_ios::ui_sets!`)"
        } else {
            ""
        }
    );
    let unresolved: Vec<_> = undefined
        .iter()
        .filter(|name| name.starts_with("_nsh_"))
        .collect();
    ensure!(
        unresolved.is_empty(),
        "it needs {} from elsewhere{}",
        unresolved
            .iter()
            .map(|name| format!("`{}`", &name[1..]))
            .collect::<Vec<_>>()
            .join(", "),
        if unresolved.iter().any(|name| *name == "_nsh_app_ui_sets") {
            ": the runtime crate does not call `nsh_platform_ios::ui_sets!`"
        } else {
            ""
        }
    );
    Ok(())
}

/// The global symbols `nm -g` lists: those `nm_output` defines, and those it
/// needs (`U`).
fn global_symbols(nm_output: &str) -> (Vec<String>, Vec<String>) {
    let mut defined = Vec::new();
    let mut undefined = Vec::new();
    for line in nm_output.lines() {
        let mut fields = line.split_whitespace().rev();
        let (Some(name), Some(kind)) = (fields.next(), fields.next()) else {
            continue;
        };
        match kind {
            "U" => undefined.push(name.to_owned()),
            _ => defined.push(name.to_owned()),
        }
    }
    (defined, undefined)
}

/// The functions a C header declares (`nsh_app *nsh_app_create(...);`):
/// each `nsh_*` name a `(` follows.
fn c_functions(header: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = header;
    while let Some(start) = rest.find("nsh_") {
        let preceded = rest[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let tail = &rest[start..];
        let len = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(tail.len());
        let name = &tail[..len];
        if !preceded
            && tail[len..].trim_start().starts_with('(')
            && !names.iter().any(|n| n == name)
        {
            names.push(name.to_owned());
        }
        rest = &tail[len..];
    }
    names
}

/// The Rust static library as one relocatable object (`ld -r`) that exports
/// only the C ABI: every other global symbol (Rust's runtime and standard
/// library, QuickJS, the crates' C code) becomes local, so the app's other
/// Rust static libraries do not clash with it (`rust_eh_personality` is
/// defined by each of them).
fn hide_symbols(
    platform: &Platform,
    arch: &Arch,
    rust_lib: &Path,
    out: &Path,
) -> anyhow::Result<()> {
    let exports = out.with_extension("exports");
    // The C ABI. A runtime crate's `nsh_app_ui_sets` (Rust ABI) matches too
    // and stays global on purpose: nothing outside the runtime calls it, and
    // `check_exports` finds it among the globals.
    fs::write(&exports, "_nsh_*\n")?;
    let sdk = sdk_path(platform.sdk)?;
    run(Command::new("xcrun")
        .args(["--sdk", platform.sdk, "clang", "-r", "-nostdlib"])
        .args(["-target", &arch.target(), "-isysroot", &sdk])
        .arg(format!("-Wl,-force_load,{}", rust_lib.display()))
        .arg(format!("-Wl,-exported_symbols_list,{}", exports.display()))
        .arg("-o")
        .arg(out))
}

fn sdk_path(sdk: &str) -> anyhow::Result<String> {
    let output = Command::new("xcrun")
        .args(["--sdk", sdk, "--show-sdk-path"])
        .output()
        .context("run xcrun")?;
    anyhow::ensure!(output.status.success(), "no {sdk} SDK (install Xcode)");
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// Compiles the Swift module into `dir`: `libNativeShellSwift.a` and the
/// module files named by the target (`arm64-apple-ios-simulator.*`).
fn compile_swift(
    platform: &Platform,
    arch: &Arch,
    crate_dir: &Path,
    dir: &Path,
) -> anyhow::Result<()> {
    fs::create_dir_all(dir)?;
    let (arch_os, env) = arch.swift;
    let target = arch.target();
    let module = dir.join(format!("{arch_os}{env}"));
    let sdk = sdk_path(platform.sdk)?;
    run(swiftc(platform, &target, &sdk)
        .args(["-emit-library", "-static"])
        .arg("-emit-module-path")
        .arg(module.with_extension("swiftmodule"))
        .arg("-emit-module-interface-path")
        .arg(module.with_extension("swiftinterface"))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg(crate_dir.join("swift/NativeShell.swift"))
        .arg("-o")
        .arg(dir.join("libNativeShellSwift.a")))
}

/// `swiftc` set up to compile the `NativeShell` module for `target`.
fn swiftc(platform: &Platform, target: &str, sdk: &str) -> Command {
    let mut swiftc = Command::new("xcrun");
    swiftc.arg("swiftc");
    if platform.versioned {
        // Mac Catalyst: UIKit and its Swift overlays live in the macOS SDK's
        // iOSSupport.
        let support = format!("{sdk}/System/iOSSupport");
        swiftc
            .arg("-Fsystem")
            .arg(format!("{support}/System/Library/Frameworks"))
            .arg("-I")
            .arg(format!("{support}/usr/lib/swift"));
    }
    swiftc
        .args(["-parse-as-library", "-module-name", "NativeShell"])
        .args(["-target", target, "-sdk", sdk])
        .args(["-swift-version", "5", "-enable-library-evolution"])
        .args(["-O", "-whole-module-optimization"]);
    swiftc
}

/// A dynamic library: the Swift module linked with the Rust runtime
/// (`runtime`, which exports only the C ABI), installed at
/// `@rpath/NativeShell.framework/...`. The module files are the static
/// build's (`compile_swift`): the same source and flags.
fn link_dynamic(
    platform: &Platform,
    arch: &Arch,
    crate_dir: &Path,
    runtime: &Path,
    out: &Path,
) -> anyhow::Result<()> {
    let sdk = sdk_path(platform.sdk)?;
    let install_name = if platform.versioned {
        "@rpath/NativeShell.framework/Versions/A/NativeShell"
    } else {
        "@rpath/NativeShell.framework/NativeShell"
    };
    run(swiftc(platform, &arch.target(), &sdk)
        .arg("-emit-library")
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg(crate_dir.join("swift/NativeShell.swift"))
        .arg(runtime)
        .args(["-Xlinker", "-install_name", "-Xlinker", install_name])
        .args(["-Xlinker", "-dead_strip"])
        .arg("-o")
        .arg(out))
}

/// A framework: the binaries of the platform's architectures (each the Rust
/// runtime and the Swift library, as a static library or a dylib) merged
/// into one, the Swift module of every architecture and an Info.plist.
fn make_framework(
    platform: &Platform,
    binaries: &[PathBuf],
    swift: &[PathBuf],
    framework: &Path,
) -> anyhow::Result<()> {
    if framework.exists() {
        fs::remove_dir_all(framework)?;
    }
    let contents = if platform.versioned {
        framework.join("Versions/A")
    } else {
        framework.to_path_buf()
    };
    let resources = if platform.versioned {
        contents.join("Resources")
    } else {
        contents.clone()
    };
    fs::create_dir_all(&resources)?;
    let binary = contents.join("NativeShell");
    if let [single] = binaries {
        copy(single, &binary)?;
    } else {
        run(Command::new("xcrun")
            .arg("lipo")
            .arg("-create")
            .args(binaries)
            .arg("-output")
            .arg(&binary))?;
    }
    let modules = contents.join("Modules/NativeShell.swiftmodule");
    fs::create_dir_all(&modules)?;
    for dir in swift {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let keep = path
                .extension()
                .is_some_and(|e| e == "swiftinterface" || e == "swiftmodule" || e == "swiftdoc");
            let private = path.to_string_lossy().ends_with(".private.swiftinterface");
            if keep && !private {
                copy(&path, &modules.join(path.file_name().expect("file")))?;
            }
        }
    }
    fs::write(resources.join("Info.plist"), info_plist(platform))?;
    if platform.versioned {
        let link = |target: &str, name: &str| -> anyhow::Result<()> {
            symlink(target, &framework.join(name)).with_context(|| format!("link {name}"))
        };
        link("A", "Versions/Current")?;
        link("Versions/Current/NativeShell", "NativeShell")?;
        link("Versions/Current/Modules", "Modules")?;
        link("Versions/Current/Resources", "Resources")?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(target: &str, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Frameworks are built with Xcode, on macOS only.
#[cfg(not(unix))]
fn symlink(_target: &str, _link: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

fn info_plist(platform: &Platform) -> String {
    let platform = match platform.sdk {
        "iphoneos" => "iPhoneOS",
        "iphonesimulator" => "iPhoneSimulator",
        _ => "MacOSX",
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>NativeShell</string>
    <key>CFBundleIdentifier</key><string>com.longbridge.nsh.NativeShell</string>
    <key>CFBundleName</key><string>NativeShell</string>
    <key>CFBundlePackageType</key><string>FMWK</string>
    <key>CFBundleShortVersionString</key><string>{version}</string>
    <key>CFBundleVersion</key><string>{version}</string>
    <key>CFBundleSupportedPlatforms</key><array><string>{platform}</string></array>
    <key>MinimumOSVersion</key><string>{MIN_IOS}</string>
</dict>
</plist>
"#,
        version = env!("CARGO_PKG_VERSION"),
    )
}

/// `cargo xtask ios-embed`: only the XCFrameworks, into
/// `dist/nsh/embed/ios`, or a runtime crate's into
/// `<its target directory>/nsh/embed/ios`.
pub(crate) fn build(options: Options) -> anyhow::Result<PathBuf> {
    let root = android::root();
    let runtime = match &options.runtime {
        Some(path) => Some(RuntimeCrate::resolve(
            path,
            "nsh-platform-ios",
            platforms(&options)[0].archs[0].rust,
            &[
                "crates/nsh-platform-ios/swift",
                "crates/nsh-platform-ios/include",
            ],
        )?),
        None => None,
    };
    let (out, work) = match &runtime {
        Some(runtime) => {
            let dir = runtime.target_dir.join("nsh");
            (dir.join("embed/ios"), dir.join("ios-embed"))
        }
        // Its own intermediate files, not a cargo build's: in the checkout.
        None => (
            root.join("dist/nsh/embed/ios"),
            root.join("target/ios-embed"),
        ),
    };
    xcframeworks(&out, &work, &options, runtime.as_ref())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{c_functions, global_symbols};

    #[test]
    fn the_c_functions_of_a_header() {
        let header = "typedef struct nsh_app nsh_app;
            typedef void (*nsh_handler)(void *context, const char *message);
            nsh_app *nsh_app_create(void);
            void nsh_app_free(nsh_app *app);
            char *nsh_app_load (nsh_app *app, nsh_handler handler);
            void nsh_app_free(nsh_app *app);
";
        assert_eq!(
            c_functions(header),
            ["nsh_app_create", "nsh_app_free", "nsh_app_load"]
        );
    }

    #[test]
    fn the_sdk_header_declares_the_c_abi() {
        let header = std::fs::read_to_string(
            crate::android::root().join("crates/nsh-platform-ios/include/nsh.h"),
        )
        .unwrap();
        let functions = c_functions(&header);
        assert!(functions.len() > 40, "{functions:?}");
        assert!(functions.iter().any(|f| f == "nsh_app_create"));
        assert!(functions.iter().all(|f| f.starts_with("nsh_")));
    }

    #[test]
    fn global_symbols_are_defined_or_needed() {
        let nm = "
/tmp/nsh-runtime.o:
            0000000000001000 T _nsh_app_create
            0000000000002000 S _nsh_data
                             U _nsh_app_ui_sets
                             U _malloc
";
        let (defined, undefined) = global_symbols(nm);
        assert_eq!(defined, ["_nsh_app_create", "_nsh_data"]);
        assert_eq!(undefined, ["_nsh_app_ui_sets", "_malloc"]);
    }
}
