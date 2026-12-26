//! Android runtime builds: Rust (`libnsh.so`) with the NDK, Java with
//! `javac` + `d8` from the SDK. No Gradle.

use std::{
    cmp::Reverse,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, bail, ensure};

use crate::{runtime::RuntimeCrate, term};

/// ABIs built by default: phones' 64-bit and 32-bit processes, and the
/// emulators of x86-64 hosts.
pub(crate) const ABIS: [&str; 3] = ["arm64-v8a", "armeabi-v7a", "x86_64"];
/// Minimum Android API level (Android 8.0). Android 8.x gets what API 28
/// added another way: weights from Roboto's named families, text measured
/// without `PrecomputedText`, shadows drawn in software
/// (docs/dev/pitfalls.md, "Android 8").
pub(crate) const MIN_SDK: u32 = 26;
/// The SDK platform compiled against.
pub(crate) const COMPILE_SDK: u32 = 35;

/// Locations of the Android SDK and NDK.
pub(crate) struct Sdk {
    pub(crate) root: PathBuf,
    pub(crate) ndk: PathBuf,
    pub(crate) build_tools: PathBuf,
}

/// Where Android Studio installs the SDK by default on this platform.
fn default_sdk_root() -> Option<PathBuf> {
    if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Android/Sdk"))
    } else {
        let sub = if cfg!(target_os = "macos") {
            "Library/Android/sdk"
        } else {
            "Android/Sdk"
        };
        env::var_os("HOME").map(|h| PathBuf::from(h).join(sub))
    }
}

impl Sdk {
    pub(crate) fn find() -> anyhow::Result<Sdk> {
        let root = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
            .iter()
            .find_map(env::var_os)
            .map(PathBuf::from)
            // Android Studio's default place.
            .or_else(default_sdk_root)
            .filter(|p| p.exists())
            .context("Android SDK not found: set ANDROID_HOME")?;
        let ndk = match env::var_os("ANDROID_NDK_HOME") {
            Some(ndk) => PathBuf::from(ndk),
            None => {
                newest(&root.join("ndk")).context("no NDK in the SDK: install `ndk;<version>`")?
            }
        };
        let build_tools = newest(&root.join("build-tools")).context("no SDK build-tools")?;
        Ok(Sdk {
            root,
            ndk,
            build_tools,
        })
    }

    /// The `android.jar` the Java runtime compiles against: `COMPILE_SDK`
    /// (`platforms/android-35` or `android-35.<minor>`) when installed, else
    /// the lowest installed platform at or above `COMPILE_SDK` (such as
    /// `platforms/android-36` or `platforms/android-36.1` on SDKs set up for
    /// `nsh`'s default target SDK). Fails before compiling Rust when no
    /// usable platform is installed instead of passing a missing classpath
    /// entry to `javac`.
    pub(crate) fn android_jar(&self) -> anyhow::Result<PathBuf> {
        android_jar_in(&self.root.join("platforms"))
    }

    fn toolchain(&self) -> PathBuf {
        // The NDK's "darwin-x86_64" toolchain is universal.
        let host = if cfg!(target_os = "macos") {
            "darwin-x86_64"
        } else if cfg!(windows) {
            "windows-x86_64"
        } else {
            "linux-x86_64"
        };
        self.ndk.join("toolchains/llvm/prebuilt").join(host)
    }
}

/// Resolves `android.jar` under `platforms` (`$ANDROID_HOME/platforms`) for
/// [`COMPILE_SDK`] or the nearest newer installed platform.
fn android_jar_in(platforms: &Path) -> anyhow::Result<PathBuf> {
    let exact = platforms
        .join(format!("android-{COMPILE_SDK}"))
        .join("android.jar");
    if exact.is_file() {
        return Ok(exact);
    }
    let fallback = fs::read_dir(platforms)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let (major, minor) = parse_platform_dir(name.to_str()?)?;
            if major < COMPILE_SDK {
                return None;
            }
            let jar = entry.path().join("android.jar");
            jar.is_file()
                .then_some(((major, minor.is_some(), Reverse(minor.unwrap_or(0))), jar))
        })
        .min_by_key(|(key, _)| *key)
        .map(|(_, jar)| jar);
    match fallback {
        Some(jar) => Ok(jar),
        None => bail!(
            "{} missing (no Android SDK platform >= {COMPILE_SDK} found): \
             install one with `sdkmanager \"platforms;android-{COMPILE_SDK}\"` \
             (or `\"platforms;android-36\"`)",
            exact.display()
        ),
    }
}

/// Parses `android-<major>` or `android-<major>.<minor>` directory names
/// created by `sdkmanager` (ignoring preview names and `-extN` suffixes).
fn parse_platform_dir(name: &str) -> Option<(u32, Option<u32>)> {
    let rest = name.strip_prefix("android-")?;
    match rest.split_once('.') {
        None => Some((rest.parse().ok()?, None)),
        Some((major, minor)) => Some((major.parse().ok()?, Some(minor.parse().ok()?))),
    }
}

/// The directory of the NDK's own libclang (for bindgen's `LIBCLANG_PATH`),
/// when the NDK carries one: in `bin` on Windows, in `lib` elsewhere.
fn ndk_libclang_dir(toolchain: &Path) -> Option<PathBuf> {
    let library = if cfg!(windows) {
        "libclang.dll"
    } else if cfg!(target_os = "macos") {
        "libclang.dylib"
    } else {
        "libclang.so"
    };
    ["bin", "lib"]
        .into_iter()
        .map(|dir| toolchain.join(dir))
        .find(|dir| dir.join(library).exists())
}

/// The highest version-named subdirectory of `dir`.
fn newest(dir: &Path) -> Option<PathBuf> {
    let mut versions: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    let key = |p: &PathBuf| -> Vec<u64> {
        p.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .split(['.', '-'])
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    versions.sort_by_key(key);
    versions.pop()
}

fn triple(abi: &str) -> anyhow::Result<&'static str> {
    Ok(match abi {
        "arm64-v8a" => "aarch64-linux-android",
        "armeabi-v7a" => "armv7-linux-androideabi",
        "x86_64" => "x86_64-linux-android",
        other => bail!("unsupported ABI {other} (arm64-v8a, armeabi-v7a, x86_64)"),
    })
}

/// Repository root (this crate lives in `crates/xtask`).
pub(crate) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Builds `libnsh.so` for `abis` (unless `dex_only`, for an app that
/// builds its own library) and `classes.dex` into
/// `target/android/<profile>[-dev]`, returning that directory. With
/// `runtime`, `libnsh.so` is that crate's library, and the directory is in
/// its target directory: `nsh/android/<profile>[-dev]`.
///
/// Release libraries go into `lib/<abi>` without their symbol tables and
/// debug info (a quarter of each library),
/// debug ones without their debug info (most of them), keeping the symbol
/// table for the names in crash reports; `symbols/<abi>` keeps them whole,
/// for `ndk-stack`, debuggers, Play Console and the AAR (Gradle strips what
/// it packages and keeps the symbols itself).
pub(crate) fn build(
    release: bool,
    dev: bool,
    abis: &[String],
    dex_only: bool,
    runtime: Option<&RuntimeCrate>,
) -> anyhow::Result<PathBuf> {
    let sdk = Sdk::find()?;
    let android_jar = sdk.android_jar()?;
    let profile = if release { "release" } else { "debug" };
    let variant = if dev {
        format!("{profile}-dev")
    } else {
        profile.to_owned()
    };
    let out = match runtime {
        Some(runtime) => runtime.target_dir.join("nsh/android").join(variant),
        // The checkout's `target/`, wherever Cargo builds: a checkout's `nsh`
        // looks for it next to its own profile directory there.
        None => root().join("target/android").join(variant),
    };
    if !dex_only {
        for abi in abis {
            let triple = triple(abi)?;
            let so = cargo_lib(&sdk, triple, abi, release, dev, runtime)?;
            check_elf(&sdk, &so)?;
            check_exports(&sdk, &so, runtime.is_some())?;
            let dest = out.join("lib").join(abi);
            fs::create_dir_all(&dest)?;
            // Unchanged files keep their times: `nsh run` rebuilds and
            // reinstalls the development host when they change.
            let dest = dest.join("libnsh.so");
            let symbols = out.join("symbols").join(abi).join("libnsh.so");
            if up_to_date(&dest, std::slice::from_ref(&so)) && symbols.exists() {
                continue;
            }
            fs::create_dir_all(symbols.parent().context("symbols directory")?)?;
            fs::copy(&so, &symbols)?;
            strip(
                &sdk,
                if release {
                    "--strip-unneeded"
                } else {
                    "--strip-debug"
                },
                &so,
                &dest,
            )?;
            check_elf(&sdk, &dest)?;
        }
    }
    let java_dir = root().join("crates/nsh-platform-android/java");
    let mut sources = Vec::new();
    collect(&java_dir, &mut sources)?;
    // The directories too: removing a source changes its directory.
    let mut inputs = sources.clone();
    collect_dirs(&java_dir, &mut inputs)?;
    if !up_to_date(&out.join("classes.dex"), &inputs) || !out.join("classes.jar").exists() {
        let step = term::Step::start("compiling the Java runtime");
        java(&sdk, &android_jar, &out, &sources)?;
        step.done("compiled the Java runtime");
    }
    term::note(out.strip_prefix(root()).unwrap_or(&out).display());
    Ok(out)
}

/// Writes `library` to `to` stripped as `how` says: `--strip-unneeded`
/// leaves only the symbols something links against (the dynamic ones,
/// `JNI_OnLoad` and the `Java_*` natives), `--strip-debug` the symbol table.
fn strip(sdk: &Sdk, how: &str, library: &Path, to: &Path) -> anyhow::Result<()> {
    term::run(
        Command::new(sdk.toolchain().join("bin/llvm-strip"))
            .arg(how)
            .arg("-o")
            .arg(to)
            .arg(library),
    )
}

/// Check the linked ELF, before it is copied into a runtime or an AAR: its
/// LOAD alignment and its packed relocations (`nsh-platform-android/build.rs`).
fn check_elf(sdk: &Sdk, library: &Path) -> anyhow::Result<()> {
    let output = Command::new(sdk.toolchain().join("bin/llvm-objdump"))
        .arg("-p")
        .arg(library)
        .output()
        .with_context(|| format!("inspect ELF headers of {}", library.display()))?;
    if !output.status.success() {
        bail!(
            "llvm-objdump failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let headers = String::from_utf8(output.stdout)?;
    check_load_alignment(&headers)
        .with_context(|| format!("{} is not 16 KB aligned", library.display()))?;
    check_packed_relocations(&headers)
        .with_context(|| format!("{} has unpacked relocations", library.display()))
}

/// The dynamic section of `headers` (`llvm-objdump -p`) points the loader
/// at Android's packed relocation table (`ANDROID_RELA`, `ANDROID_REL` on
/// 32-bit ARM and x86) rather than a plain `RELA` / `REL` one, whose 24 or
/// 8 bytes per relocation made up megabytes of the library.
fn check_packed_relocations(headers: &str) -> anyhow::Result<()> {
    let tags: Vec<&str> = headers
        .lines()
        .skip_while(|line| !line.starts_with("Dynamic Section:"))
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    if tags.is_empty() {
        bail!("no dynamic section found");
    }
    if let Some(tag) = tags.iter().find(|tag| matches!(**tag, "RELA" | "REL")) {
        bail!("the dynamic section has a plain {tag} table; expected ANDROID_{tag}");
    }
    if !tags
        .iter()
        .any(|tag| matches!(*tag, "ANDROID_RELA" | "ANDROID_REL"))
    {
        bail!("the dynamic section has no ANDROID_RELA or ANDROID_REL table");
    }
    Ok(())
}

fn check_load_alignment(headers: &str) -> anyhow::Result<()> {
    let mut loads = 0;
    for line in headers
        .lines()
        .filter(|line| line.split_whitespace().next() == Some("LOAD"))
    {
        let (_, exponent) = line
            .rsplit_once("align 2**")
            .context("missing LOAD alignment")?;
        let exponent: u32 = exponent.trim().parse().context("invalid LOAD alignment")?;
        if exponent < 14 {
            bail!("LOAD alignment is 2**{exponent}; expected at least 2**14");
        }
        loads += 1;
    }
    if loads == 0 {
        bail!("no ELF LOAD segments found");
    }
    Ok(())
}

/// Checks that `library` exports what loading it needs: `JNI_OnLoad`, which
/// sets up the runtime, and a runtime crate's (`app_sets`) UI sets
/// (`ui_sets!`), which `nsh-platform-android` looks up by name.
fn check_exports(sdk: &Sdk, library: &Path, app_sets: bool) -> anyhow::Result<()> {
    let output = Command::new(sdk.toolchain().join("bin/llvm-nm"))
        .args(["-D", "--defined-only"])
        .arg(library)
        .output()
        .with_context(|| format!("list the dynamic symbols of {}", library.display()))?;
    ensure!(
        output.status.success(),
        "llvm-nm failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let symbols = String::from_utf8(output.stdout)?;
    missing_exports(&symbols, app_sets).with_context(|| format!("{}", library.display()))
}

/// The symbols of [`check_exports`] that `nm` (`llvm-nm -D` output) lacks.
fn missing_exports(nm: &str, app_sets: bool) -> anyhow::Result<()> {
    let exported: Vec<&str> = nm
        .lines()
        .filter_map(|line| line.split_whitespace().next_back())
        .collect();
    let mut needed = vec!["JNI_OnLoad"];
    if app_sets {
        needed.push("nsh_app_ui_sets");
    }
    let missing: Vec<_> = needed
        .into_iter()
        .filter(|name| !exported.contains(name))
        .collect();
    ensure!(
        missing.is_empty(),
        "it does not export {}{}",
        missing.join(", "),
        if app_sets && missing.contains(&"JNI_OnLoad") {
            " (rustc links no dependency a crate never names: the runtime crate calls `nsh::ui_sets!`)"
        } else if missing.contains(&"nsh_app_ui_sets") {
            " (a runtime crate calls `nsh::ui_sets!`, the `ui_sets!` of nsh-platform-android)"
        } else {
            ""
        }
    );
    Ok(())
}

/// What a runtime crate's library is linked with, as `nsh-platform-android`'s
/// `build.rs` links the official one (`cargo:rustc-link-arg-cdylib`, which
/// applies to that package's own library only): LOAD segments and RELRO
/// for 16 KB pages, packed relocations.
const LINK_ARGS: [&str; 3] = [
    "-Wl,-z,max-page-size=16384",
    "-Wl,-z,common-page-size=16384",
    "-Wl,--pack-dyn-relocs=android",
];

/// The NDK's name of `triple` in its compilers' names: ARMv7's is
/// `armv7a-linux-androideabi`, the others are Rust's.
fn clang_target(triple: &str) -> &str {
    match triple {
        "armv7-linux-androideabi" => "armv7a-linux-androideabi",
        other => other,
    }
}

/// `cargo <subcommand> --locked` set up to cross-compile for `triple` with
/// the NDK.
fn ndk_cargo(sdk: &Sdk, triple: &str, subcommand: &str) -> Command {
    let toolchain = sdk.toolchain();
    let bin = toolchain.join("bin");
    // On Windows the NDK's per-target compilers are batch files.
    let script = if cfg!(windows) { ".cmd" } else { "" };
    let clang = bin.join(format!("{}{MIN_SDK}-clang{script}", clang_target(triple)));
    let env_triple = triple.replace('-', "_");
    // New NDKs keep the C standard headers their clang carries (stdbool.h
    // &c.) out of the sysroot: whatever libclang bindgen of the C
    // dependencies loads, give it that directory to search as well. Last
    // (`-idirafter`), not first: ahead of the libclang's own headers, the
    // NDK's `stdint.h` reaches the libclang's through `#include_next`, which
    // its include guard empties, and the sysroot's `stdint.h` is never read
    // (NDK 27 with a system libclang: `unknown type name 'uint32_t'`).
    let clang_include = fs::read_dir(toolchain.join("lib/clang"))
        .ok()
        .and_then(|versions| {
            versions
                .filter_map(|version| version.ok().map(|version| version.path()))
                .map(|version| version.join("include"))
                .find(|include| include.is_dir())
        });
    let mut extra = format!(
        "--target={}{MIN_SDK} --sysroot=\"{}\"",
        clang_target(triple),
        toolchain
            .join("sysroot")
            .display()
            .to_string()
            .replace('\\', "/")
    );
    if let Some(include) = clang_include {
        let include = include.display().to_string().replace('\\', "/");
        extra.push_str(format!(" -idirafter \"{include}\"").as_str());
    }
    let mut cmd = crate::cargo::command(subcommand);
    cmd.current_dir(root())
        .env(format!("CC_{env_triple}"), &clang)
        .env(format!("AR_{env_triple}"), bin.join("llvm-ar"))
        .env(
            format!("CARGO_TARGET_{}_LINKER", env_triple.to_uppercase()),
            &clang,
        );
    // The C dependencies' bindgen runs against the NDK's own libclang,
    // rather than against whichever libclang the machine answers with
    // first. Setting LIBCLANG_PATH cuts clang-sys's own discovery off, so
    // only point it here when this NDK actually carries the library.
    if let Some(dir) = ndk_libclang_dir(&toolchain) {
        cmd.env("LIBCLANG_PATH", dir);
    }
    // bindgen splits this variable like a shell: quoted, with forward slashes,
    // so that the backslashes and spaces of a Windows path survive.
    cmd.env(format!("BINDGEN_EXTRA_CLANG_ARGS_{env_triple}"), extra);
    cmd
}

/// Clippy on the Android crate (it is empty on other targets): with every
/// feature, and as a Rust app's library (no JS); its tests too, which build
/// for Android only. Then `nsh-extra`'s modules, whose Android parts build
/// for Android only too.
pub(crate) fn clippy() -> anyhow::Result<()> {
    let sdk = Sdk::find()?;
    for features in ["--all-features", "--no-default-features"] {
        let status = ndk_cargo(&sdk, "aarch64-linux-android", "clippy")
            .args([
                "-p",
                "nsh-platform-android",
                "--target",
                "aarch64-linux-android",
                "--all-targets",
                features,
                "--",
                "-D",
                "warnings",
            ])
            .status()?;
        if !status.success() {
            bail!("clippy found problems ({features})");
        }
    }
    let status = ndk_cargo(&sdk, "aarch64-linux-android", "clippy")
        .args([
            "-p",
            "nsh-extra",
            "--features",
            "nsh-extra/camera,nsh-extra/location,nsh-extra/share,nsh-extra/speech",
            "--target",
            "aarch64-linux-android",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ])
        .status()?;
    if !status.success() {
        bail!("clippy found problems (nsh-extra)");
    }
    Ok(())
}

fn cargo_lib(
    sdk: &Sdk,
    triple: &str,
    abi: &str,
    release: bool,
    dev: bool,
    runtime: Option<&RuntimeCrate>,
) -> anyhow::Result<PathBuf> {
    let profile = if release { "release" } else { "debug" };
    if let Some(runtime) = runtime {
        // Its library, whatever crate types it lists, as a cdylib; the
        // APK and the AAR name it `libnsh.so`.
        let mut cmd = ndk_cargo(sdk, triple, "rustc");
        runtime.apply(&mut cmd);
        cmd.args(["--lib", "--crate-type", "cdylib", "--target", triple]);
        if release {
            cmd.arg("--release");
        }
        if dev {
            cmd.arg("--features").arg(runtime.features(&["dev"]));
        }
        cmd.arg("--");
        for arg in LINK_ARGS {
            cmd.arg("-C").arg(format!("link-arg={arg}"));
        }
        term::cargo(&mut cmd, &format!("libnsh.so for {abi}"))?;
        return Ok(runtime
            .target_dir
            .join(triple)
            .join(profile)
            .join(format!("lib{}.so", runtime.lib)));
    }
    let mut cmd = ndk_cargo(sdk, triple, "build");
    cmd.args(["-p", "nsh-platform-android", "--target", triple]);
    if release {
        cmd.arg("--release");
    }
    if dev {
        cmd.args(["--features", "dev"]);
    }
    term::cargo(&mut cmd, &format!("libnsh.so for {abi}"))?;
    Ok(crate::cargo::target_dir()?
        .join(triple)
        .join(profile)
        .join("libnsh.so"))
}

/// Whether `file` exists and is newer than each of `sources`.
fn up_to_date(file: &Path, sources: &[PathBuf]) -> bool {
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    let Some(built) = modified(file) else {
        return false;
    };
    sources
        .iter()
        .all(|s| modified(s).is_some_and(|m| m <= built))
}

/// Compiles the Java runtime (`sources`) to `out/classes.dex`.
fn java(sdk: &Sdk, android_jar: &Path, out: &Path, sources: &[PathBuf]) -> anyhow::Result<()> {
    let classes = out.join("classes");
    if classes.exists() {
        fs::remove_dir_all(&classes)?;
    }
    fs::create_dir_all(&classes)?;
    // Java 17 bytecode: d8 desugars it for every supported API level.
    term::run(
        jdk("javac")
            .args([
                "--release",
                "17",
                "-Xlint:-options",
                "-encoding",
                "UTF-8",
                "-classpath",
            ])
            .arg(android_jar)
            .arg("-d")
            .arg(&classes)
            .args(sources),
    )?;
    // One jar for d8 rather than every class file: on Windows `d8.bat` runs
    // through cmd.exe, whose command line ends at 8191 characters. It is
    // also the AAR's `classes.jar` (Gradle projects dex it themselves).
    let jar = out.join("classes.jar");
    let _ = fs::remove_file(&jar);
    term::run(
        jdk("jar")
            .arg("cf")
            .arg(&jar)
            .arg("-C")
            .arg(&classes)
            .arg("."),
    )?;
    let mut d8 = Command::new(
        sdk.build_tools
            .join(if cfg!(windows) { "d8.bat" } else { "d8" }),
    );
    d8.args(["--min-api", &MIN_SDK.to_string(), "--lib"])
        .arg(android_jar)
        .arg("--output")
        .arg(out)
        .arg(&jar);
    // `d8.bat` runs the `java` it finds on the PATH: the JDK's bin first.
    if let Some(home) = env::var_os("JAVA_HOME").map(PathBuf::from) {
        let mut paths = vec![home.join("bin")];
        paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
        if let Ok(path) = env::join_paths(paths) {
            d8.env("PATH", path);
        }
    }
    term::run(&mut d8)
}

/// A JDK tool (`javac`, `jar`): JAVA_HOME's rather than the PATH's, where a
/// machine that builds Android apps usually keeps a JDK.
fn jdk(command: &str) -> Command {
    let exe = if cfg!(windows) {
        format!("{command}.exe")
    } else {
        command.to_owned()
    };
    let from_home = env::var_os("JAVA_HOME")
        .map(PathBuf::from)
        .map(|home| home.join("bin").join(&exe))
        .filter(|tool| tool.exists());
    Command::new(from_home.unwrap_or_else(|| PathBuf::from(&exe)))
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    collect_ext(dir, "java", out)
}

/// `dir` and the directories in it.
fn collect_dirs(dir: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    out.push(dir.to_owned());
    for entry in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            collect_dirs(&path, out)?;
        }
    }
    Ok(())
}

fn collect_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            collect_ext(&path, ext, out)?;
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
    Ok(())
}

/// What `cargo xtask android-embed` builds.
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct EmbedOptions {
    /// Build only `nsh.aar`, not `nsh-dev.aar`.
    #[arg(long)]
    pub(crate) no_dev: bool,
    /// ABIs to build (default: arm64-v8a, armeabi-v7a and x86_64).
    #[arg(long)]
    pub(crate) abi: Vec<String>,
    /// Build this crate (its directory or `Cargo.toml`) as `libnsh.so`
    /// instead of `nsh-platform-android`: an embedding app's runtime with UI
    /// sets of its own. It depends on this checkout's `nsh-platform-android`
    /// (a path, or a git dependency on its commit) and calls `nsh::ui_sets!`
    /// with `nsh/base` and its sets; its library, of any name, is built as a
    /// cdylib. The archives go to `<its target directory>/nsh/embed/android`.
    #[arg(long, value_name = "CRATE")]
    pub(crate) runtime: Option<PathBuf>,
}

/// `cargo xtask android-embed`: the Android libraries into
/// `dist/nsh/embed/android`, or a runtime crate's into
/// `<its target directory>/nsh/embed/android`. Release only: the archive
/// carries `symbols/<abi>/libnsh.so`.
pub(crate) fn embed(options: EmbedOptions) -> anyhow::Result<PathBuf> {
    let abis = if options.abi.is_empty() {
        ABIS.iter().map(|abi| (*abi).to_string()).collect()
    } else {
        options.abi
    };
    let root = root();
    let runtime = match &options.runtime {
        Some(path) => Some(RuntimeCrate::resolve(
            path,
            "nsh-platform-android",
            triple(&abis[0])?,
            &["crates/nsh-platform-android/java"],
        )?),
        None => None,
    };
    let out = match &runtime {
        Some(runtime) => runtime.target_dir.join("nsh/embed/android"),
        None => root.join("dist/nsh/embed/android"),
    };
    let variants: &[(bool, &str)] = if options.no_dev {
        &[(false, "nsh.aar")]
    } else {
        &[(false, "nsh.aar"), (true, "nsh-dev.aar")]
    };
    for &(dev, name) in variants {
        let built = build(true, dev, &abis, false, runtime.as_ref())?;
        let aar = out.join(name);
        make_aar(&built, &abis, dev, &aar)?;
        term::done(format!(
            "packed {}",
            aar.strip_prefix(&root).unwrap_or(&aar).display()
        ));
    }
    Ok(out)
}

/// R8 rules the archive carries (`proguard.txt`), which an app's Gradle
/// build applies when it shrinks the app: `libnsh.so` finds the runtime's
/// classes, methods and fields by name over JNI (`TextLayouts` in
/// `JNI_OnLoad`) and binds `native` methods by their Java names, which R8
/// would remove or rename, Java code never naming most of them.
const AAR_KEEP_RULES: &str = "\
# Native Shell: libnsh.so finds these classes and members by name over JNI
# and binds native methods by their Java names.
-keep class com.longbridge.nsh.** { *; }
# The WebSocket client's TLS verifier (rustls-platform-verifier) calls these
# over JNI.
-keep class org.rustls.platformverifier.** { *; }
";

/// The baseline profile the archive carries (`baseline-prof.txt`), which an
/// app's Gradle build merges into its own: Android compiles the runtime's Java
/// code when it installs the app. Otherwise it interprets it until the device
/// next optimizes apps while idle, and the pages opened until then take the
/// main thread longer. All of the runtime, as opening and scrolling a page runs
/// most of it and a list of methods would have to follow every change.
const AAR_BASELINE_PROFILE: &str = "\
HSPLcom/longbridge/nsh/**->**(**)**
Lcom/longbridge/nsh/**;
";

/// An Android library archive: the Java runtime and `libnsh.so` per ABI,
/// with the R8 rules that keep the runtime ([`AAR_KEEP_RULES`]) and its
/// baseline profile ([`AAR_BASELINE_PROFILE`]).
///
/// The development library allows cleartext HTTP (merged into the app's
/// manifest): it loads assets from the `nsh dev` server over plain HTTP.
pub(crate) fn make_aar(built: &Path, abis: &[String], dev: bool, aar: &Path) -> anyhow::Result<()> {
    let work = aar.with_extension("aar-work");
    if work.exists() {
        fs::remove_dir_all(&work)?;
    }
    fs::create_dir_all(&work)?;
    fs::write(
        work.join("AndroidManifest.xml"),
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.longbridge.nsh">
    <uses-sdk android:minSdkVersion="{MIN_SDK}" />
    <!-- Keeps the receivers registered at run time to the app before
        Android 13, as `RECEIVER_NOT_EXPORTED` does from 13: androidx's
        name, so an app with androidx gets one permission. -->
    <permission android:name="${{applicationId}}.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION" android:protectionLevel="signature" />
    <uses-permission android:name="${{applicationId}}.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION" />
    <uses-permission android:name="android.permission.INTERNET" />
    <!-- The default network's callback (`network()`). -->
    <uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />
    <!-- Text actions (Translate and the like) the selection menu offers,
        as TextView's: Android 11+ hides other apps' activities otherwise. -->
    <queries>
        <intent>
            <action android:name="android.intent.action.PROCESS_TEXT" />
            <data android:mimeType="text/plain" />
        </intent>
    </queries>{}
</manifest>
"#,
            if dev {
                "\n    <application android:usesCleartextTraffic=\"true\" />"
            } else {
                ""
            }
        ),
    )?;
    fs::write(work.join("R.txt"), "")?;
    fs::write(work.join("proguard.txt"), AAR_KEEP_RULES)?;
    fs::write(work.join("baseline-prof.txt"), AAR_BASELINE_PROFILE)?;
    copy_file(&built.join("classes.jar"), &work.join("classes.jar"))?;
    // With their symbols: the app's Gradle build strips what it packages
    // and keeps them for its crash reports.
    for abi in abis {
        copy_file(
            &built.join("symbols").join(abi).join("libnsh.so"),
            &work.join("jni").join(abi).join("libnsh.so"),
        )?;
    }
    if let Some(dir) = aar.parent() {
        fs::create_dir_all(dir)?;
    }
    let _ = fs::remove_file(aar);
    zip_dir(&work, aar).with_context(|| format!("create {}", aar.display()))?;
    fs::remove_dir_all(&work)?;
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> anyhow::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::copy(from, to).with_context(|| format!("copy {} -> {}", from.display(), to.display()))?;
    Ok(())
}

/// Zips the files under `dir` into `archive`, by their paths relative to
/// `dir` (with `/`, whatever this machine's separator).
fn zip_dir(dir: &Path, archive: &Path) -> anyhow::Result<()> {
    use std::io::Write as _;

    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    let mut zip = ZipWriter::new(fs::File::create(archive)?);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        let mut entries: Vec<_> = fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                zip.add_directory(format!("{name}/"), options)?;
                pending.push((entry.path(), format!("{name}/")));
            } else {
                zip.start_file(name, options)?;
                zip.write_all(&fs::read(entry.path())?)?;
            }
        }
    }
    zip.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Read as _};

    use super::{
        AAR_BASELINE_PROFILE, AAR_KEEP_RULES, LINK_ARGS, android_jar_in, check_load_alignment,
        check_packed_relocations, make_aar, missing_exports,
    };

    fn make_platforms(name: &str, dirs: &[(&str, bool)]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("nsh-xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let platforms = root.join("platforms");
        fs::create_dir_all(&platforms).unwrap();
        for &(dir, with_jar) in dirs {
            let p = platforms.join(dir);
            fs::create_dir_all(&p).unwrap();
            if with_jar {
                fs::write(p.join("android.jar"), b"").unwrap();
            }
        }
        platforms
    }

    #[test]
    fn android_jar_prefers_compile_sdk_and_falls_back_to_nearest_newer_platform() {
        let platforms = make_platforms(
            "exact",
            &[
                ("android-34", true),
                ("android-35", true),
                ("android-35.1", true),
                ("android-36.1", true),
            ],
        );
        assert_eq!(
            android_jar_in(&platforms).unwrap(),
            platforms.join("android-35/android.jar")
        );
        fs::remove_dir_all(platforms.parent().unwrap()).unwrap();

        let platforms = make_platforms(
            "compile-minor",
            &[
                ("android-35.0", true),
                ("android-35.2", true),
                ("android-36", true),
            ],
        );
        assert_eq!(
            android_jar_in(&platforms).unwrap(),
            platforms.join("android-35.2/android.jar")
        );
        fs::remove_dir_all(platforms.parent().unwrap()).unwrap();

        let platforms = make_platforms(
            "newer-minor",
            &[
                ("android-34", true),
                ("android-35-ext15", true),
                ("android-Baklava", true),
                ("android-36", false),
                ("android-36.1", true),
                ("android-37.0", true),
                ("android-37.10", true),
            ],
        );
        assert_eq!(
            android_jar_in(&platforms).unwrap(),
            platforms.join("android-36.1/android.jar")
        );
        fs::remove_dir_all(platforms.parent().unwrap()).unwrap();

        let platforms = make_platforms(
            "newer-exact-over-minor",
            &[
                ("android-36", true),
                ("android-36.1", true),
                ("android-37.0", true),
            ],
        );
        assert_eq!(
            android_jar_in(&platforms).unwrap(),
            platforms.join("android-36/android.jar")
        );
        fs::remove_dir_all(platforms.parent().unwrap()).unwrap();

        let platforms = make_platforms(
            "too-old",
            &[
                ("android-34", true),
                ("android-35-ext15", true),
                ("android-36", false),
            ],
        );
        let error = android_jar_in(&platforms).unwrap_err().to_string();
        assert!(
            error.contains("android-35")
                && error.contains("android.jar")
                && error.contains("platforms;android-35"),
            "{error}"
        );
        fs::remove_dir_all(platforms.parent().unwrap()).unwrap();
    }

    /// A runtime crate's library is linked as the official one.
    #[test]
    fn runtime_crates_link_as_the_platform_crate() {
        let build_rs =
            fs::read_to_string(super::root().join("crates/nsh-platform-android/build.rs")).unwrap();
        let official: Vec<&str> = build_rs
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("println!(\"cargo:rustc-link-arg-cdylib=")
            })
            .map(|rest| rest.trim_end_matches("\");").trim_end_matches('"'))
            .collect();
        assert_eq!(official, LINK_ARGS);
    }

    #[test]
    fn a_runtime_exports_what_loading_it_needs() {
        let nm = "000000000123 T JNI_OnLoad\n000000000456 T Java_com_longbridge_nsh_Native_run\n";
        missing_exports(nm, false).unwrap();
        let error = missing_exports(nm, true).unwrap_err().to_string();
        assert!(error.contains("nsh_app_ui_sets"), "{error}");
        missing_exports(&format!("{nm}000000000789 T nsh_app_ui_sets\n"), true).unwrap();
        let error = missing_exports("000000000456 T nsh_app_ui_sets\n", true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("JNI_OnLoad"), "{error}");
    }

    #[test]
    fn load_segments_support_16_kb_pages() {
        let headers = "libnsh.so: file format elf64-littleaarch64\n\
            LOAD off 0x0000 vaddr 0x0000 paddr 0x0000 align 2**14\n\
            LOAD off 0x4000 vaddr 0x4000 paddr 0x4000 align 2**16\n\
            DYNAMIC off 0x4010 vaddr 0x4010 paddr 0x4010 align 2**3\n";
        check_load_alignment(headers).unwrap();
        for exponent in [12, 13] {
            let headers = headers.replace("align 2**16", &format!("align 2**{exponent}"));
            let error = check_load_alignment(&headers).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("LOAD alignment is 2**{exponent}"))
            );
        }
    }

    #[test]
    fn missing_or_invalid_load_headers_fail_the_check() {
        for headers in ["", "LOAD off 0x0000", "LOAD off 0x0000 align 2**invalid"] {
            assert!(check_load_alignment(headers).is_err(), "{headers}");
        }
    }

    /// `llvm-objdump -p` of NDK 29 libraries linked with and without
    /// `--pack-dyn-relocs=android`, 64- and 32-bit.
    #[test]
    fn relocations_are_packed() {
        let packed = "libnsh.so: file format elf64-littleaarch64\n\
            \n\
            Dynamic Section:\n\
            \x20 SONAME         libnsh.so\n\
            \x20 ANDROID_RELA   0x0000000000000420\n\
            \x20 ANDROID_RELASZ 0x0000000000000038\n\
            \x20 RELAENT        0x0000000000000018\n\
            \x20 JMPREL         0x0000000000000458\n\
            \x20 PLTREL         0x0000000000000007\n\
            \n\
            Version References:\n\
            \x20 required from libc.so:\n";
        check_packed_relocations(packed).unwrap();
        check_packed_relocations(&packed.replace("ANDROID_RELA", "ANDROID_REL")).unwrap();
        let plain = "Dynamic Section:\n\
            \x20 RELA         0x0000000000000420\n\
            \x20 RELASZ       0x0000000000000120\n\
            \x20 RELAENT      0x0000000000000018\n\
            \x20 RELACOUNT    0x000000000000000b\n\
            \x20 JMPREL       0x0000000000000540\n";
        let error = check_packed_relocations(plain).unwrap_err();
        assert!(error.to_string().contains("plain RELA table"), "{error}");
        let error = check_packed_relocations(&plain.replace("RELA", "REL")).unwrap_err();
        assert!(error.to_string().contains("plain REL table"), "{error}");
        // Only the dynamic section counts, and it must be there.
        for headers in [
            "",
            "LOAD off 0x0000 align 2**14\n",
            "Dynamic Section:\n  JMPREL 0x0\n",
        ] {
            assert!(check_packed_relocations(headers).is_err(), "{headers}");
        }
    }

    #[test]
    fn an_aar_carries_the_rules_that_keep_the_runtime_and_its_profile() {
        let dir = std::env::temp_dir().join(format!("nsh-aar-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let built = dir.join("built");
        fs::create_dir_all(built.join("symbols/arm64-v8a")).unwrap();
        fs::write(built.join("classes.jar"), b"jar").unwrap();
        fs::write(built.join("symbols/arm64-v8a/libnsh.so"), b"so").unwrap();
        let aar = dir.join("nsh.aar");
        make_aar(&built, &["arm64-v8a".to_string()], false, &aar).unwrap();
        let mut zip = zip::ZipArchive::new(fs::File::open(&aar).unwrap()).unwrap();
        let mut rules = String::new();
        zip.by_name("proguard.txt")
            .unwrap()
            .read_to_string(&mut rules)
            .unwrap();
        assert_eq!(rules, AAR_KEEP_RULES);
        assert!(rules.contains("-keep class com.longbridge.nsh.** { *; }"));
        let mut profile = String::new();
        zip.by_name("baseline-prof.txt")
            .unwrap()
            .read_to_string(&mut profile)
            .unwrap();
        assert_eq!(profile, AAR_BASELINE_PROFILE);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The opcodes of `Command` in `encode.rs`, and the `case` labels of
    /// `Mounter.command`, are numbers two PRs can pick at once: a duplicate
    /// label is a `javac` error, a duplicate opcode a command that runs as
    /// another one. `nsh-platform-android` is empty off Android, so this
    /// reads both sources as text.
    #[test]
    fn a_command_opcode_is_used_once() {
        let dir = super::root().join("crates/nsh-platform-android");
        let java = fs::read_to_string(dir.join("java/com/longbridge/nsh/Mounter.java")).unwrap();
        let rust = fs::read_to_string(dir.join("src/encode.rs")).unwrap();

        let start = java
            .find("    private void command(")
            .expect("Mounter.command");
        let body = &java[start..];
        let body = &body[..body.find("\n    }\n").expect("end of Mounter.command")];
        // A line is `case 1:`, `case 3: stop(); break;` or `case 4: case 5:`.
        let mut labels = Vec::new();
        for line in body.lines() {
            let Some(mut rest) = line.strip_prefix("            case ") else {
                continue;
            };
            loop {
                let (number, after) = rest.split_once(':').expect("a case label ends in a colon");
                labels.push(number.parse::<u32>().expect("a numeric case label"));
                match after.trim_start().strip_prefix("case ") {
                    Some(next) => rest = next,
                    None => break,
                }
            }
        }
        assert!(labels.len() > 40, "found only {} case labels", labels.len());
        assert_eq!(
            duplicates(&labels),
            Vec::<u32>::new(),
            "Mounter.command: duplicate case labels"
        );

        // The first `e.int(N)` after each `Command::` arm is its opcode;
        // arms that write -1 are not carried out and have none.
        let start = rust
            .find("MountItem::Command { id, command }")
            .expect("the command arm");
        let mut opcodes = Vec::new();
        let mut open = false;
        for line in rust[start..].lines() {
            let indent = line.len() - line.trim_start().len();
            if indent == 20 && line.trim_start().starts_with("Command::") {
                open = true;
            }
            if open && let Some(rest) = line.split("e.int(").nth(1) {
                let number = rest.split(')').next().unwrap();
                if let Ok(n) = number.parse::<u32>() {
                    opcodes.push(n);
                }
                open = false;
            }
            if indent < 20 && line.trim() == "}" && !opcodes.is_empty() && opcodes.len() > 40 {
                break;
            }
        }
        assert!(opcodes.len() > 40, "found only {} opcodes", opcodes.len());
        assert_eq!(
            duplicates(&opcodes),
            Vec::<u32>::new(),
            "encode.rs: duplicate command opcodes"
        );
    }

    fn duplicates(numbers: &[u32]) -> Vec<u32> {
        let mut seen = std::collections::BTreeSet::new();
        let mut again = std::collections::BTreeSet::new();
        for n in numbers {
            if !seen.insert(*n) {
                again.insert(*n);
            }
        }
        again.into_iter().collect()
    }
}
