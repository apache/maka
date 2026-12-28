//! Building the workspace's programs and installing what they make.

use super::*;

/// Filename of the simulated entitlements property list written beside
/// `build.rs` for iOS Simulator binaries (`__TEXT,__entitlements`).
pub(super) const SIMULATOR_ENTITLEMENTS_FILE: &str = "simulator.xcent";

/// Which generated iOS binary package is being linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IosBinary {
    /// Development host (`ios-host`, `CFBundleIdentifier = app id`, or
    /// `com.longbridge.nsh.host` for an app without one).
    Host,
    /// Packaged release runner (`ios-app`, `CFBundleIdentifier = app id`).
    App,
    /// Rust-root app runner (`rust-ios`, `CFBundleIdentifier = app id`).
    RustApp,
}

/// Writes the `build.rs` of the generated package at `dir`: the crates'
/// linker arguments (`[package.metadata.nsh.ios.linkerArgs]`), and when
/// `simulator_entitlements` is true, the `-sectcreate __TEXT __entitlements`
/// linker flags embedding [`SIMULATOR_ENTITLEMENTS_FILE`] in the binary.
///
/// A build script is the only way to add an argument to the link of a binary
/// from outside its own package: Cargo keeps a dependency's
/// `rustc-link-arg` for that dependency's targets, and `target.<triple>`'s
/// `rustflags` would replace the app's own `build.rustflags` and give every
/// crate of the graph a new fingerprint.
pub(super) fn write_link_args(
    dir: &Path,
    args: &[String],
    simulator_entitlements: bool,
) -> anyhow::Result<()> {
    let mut script = String::from(
        "//! The linker arguments the app's crates declare (`[package.metadata.nsh.ios.linkerArgs]`)\n\
         //! and, for iOS Simulator targets, the simulated entitlements section\n\
         //! (`cargo:rustc-link-arg-bins`).\n\
         fn main() {\n    println!(\"cargo:rerun-if-changed=build.rs\");\n",
    );
    if simulator_entitlements {
        script.push_str(&format!(
            "    println!(\"cargo:rerun-if-changed={SIMULATOR_ENTITLEMENTS_FILE}\");\n\
             \x20   let entitlements = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")).join({SIMULATOR_ENTITLEMENTS_FILE:?});\n\
             \x20   for argument in [\"-Xlinker\", \"-sectcreate\", \"-Xlinker\", \"__TEXT\", \"-Xlinker\", \"__entitlements\", \"-Xlinker\"] {{\n\
             \x20       println!(\"cargo:rustc-link-arg-bins={{argument}}\");\n\
             \x20   }}\n\
             \x20   println!(\"cargo:rustc-link-arg-bins={{}}\", entitlements.display());\n"
        ));
    }
    if !args.is_empty() {
        script.push_str(&format!(
            "    let arguments: &[&str] = &{args:?};\n    for argument in arguments {{\n        \
             println!(\"cargo:rustc-link-arg-bins={{argument}}\");\n    }}\n"
        ));
    }
    script.push_str("}\n");
    write(&dir.join("build.rs"), &script)
}

impl RustApp {
    /// The target directory: `CARGO_TARGET_DIR` when it is set, as for any
    /// Cargo build (a directory several checkouts or CI jobs share), else
    /// the app's own `target` (the workspace is `<app>/.nsh/rust`), where its
    /// crates build with `cargo` too.
    pub(super) fn target_dir(&self) -> anyhow::Result<PathBuf> {
        target_dir(&self.workspace, env::var_os("CARGO_TARGET_DIR"))
    }

    /// `cargo build`s package `package` of the workspace `workspace` (for
    /// `triple`, else the host), the step "building <what>", and returns its
    /// binary (named as the package, with the executable suffix of this
    /// machine when built for it).
    pub(super) fn build(
        &self,
        workspace: &Path,
        package: &str,
        triple: Option<&str>,
        release: bool,
        extra: &[&str],
        what: &str,
    ) -> anyhow::Result<PathBuf> {
        self.build_profiled(workspace, package, triple, release, None, extra, what)
    }

    /// [`Self::build`] with `profile` (a release runner's, [`RUNNER_PROFILE`])
    /// instead of `release`'s.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_profiled(
        &self,
        workspace: &Path,
        package: &str,
        triple: Option<&str>,
        release: bool,
        profile: Option<&str>,
        extra: &[&str],
        what: &str,
    ) -> anyhow::Result<PathBuf> {
        let artifact = format!("{package}{}", crate::runtime::exe_suffix(triple));
        let build = Build {
            workspace,
            package,
            triple,
            release,
            profile,
            extra,
            artifact: &artifact,
            what,
        };
        self.build_with(cargo_command(), &build)
    }

    /// The generated iOS binary kind and directory of `package` in `workspace`,
    /// when it is one: the development host, the release runner, or a Rust
    /// app's runner.
    pub(super) fn ios_binary(
        &self,
        workspace: &Path,
        package: &str,
    ) -> Option<(IosBinary, PathBuf)> {
        [
            (IosBinary::Host, "ios-host"),
            (IosBinary::App, "ios-app"),
            (IosBinary::RustApp, "rust-ios"),
        ]
        .into_iter()
        .find(|(_, dir)| self.bin(dir) == package)
        .map(|(kind, dir)| (kind, workspace.join(dir)))
    }

    /// Writes `dir/build.rs` (and, for iOS Simulator triples only,
    /// `dir/simulator.xcent`) for `kind` linked against `triple`.
    ///
    /// Keeping `simulator.xcent` inside the generated member directory lets
    /// `BuiltOnce` hash its exact contents automatically and lets `build.rs`
    /// track it with a portable `cargo:rerun-if-changed=simulator.xcent`.
    pub(super) fn prepare_ios_link_in(
        &self,
        dir: &Path,
        kind: IosBinary,
        triple: &str,
        package_id: Option<&str>,
        meta: &crate::module_meta::ModuleMeta,
    ) -> anyhow::Result<()> {
        let xcent = dir.join(SIMULATOR_ENTITLEMENTS_FILE);
        if crate::apple::is_ios_simulator_triple(triple) {
            let bundle_id = match kind {
                IosBinary::Host => crate::run::dev_host_id(self.ios_simulator.id.as_deref()),
                IosBinary::App | IosBinary::RustApp => {
                    package_id.unwrap_or(&self.ios_simulator.app_id)
                }
            };
            let mut raw = self.ios_simulator.entitlements.clone();
            if matches!(kind, IosBinary::App | IosBinary::RustApp) {
                crate::module_meta::under(&mut raw, &meta.ios_entitlements);
            }
            let mut entitlements = crate::apple::entitlements_from_map(&raw, ApplePlatform::Ios)?;
            if matches!(kind, IosBinary::App | IosBinary::RustApp)
                && let Some(links) = &self.ios_simulator.links
            {
                let mut config = crate::package::AppConfig::default();
                config.links = Some(links.clone());
                config.add_links_to_entitlements(&mut entitlements)?;
            }
            let simulated = crate::apple::simulator_entitlements(bundle_id, entitlements)?;
            let mut xml = Vec::new();
            plist::Value::Dictionary(simulated)
                .to_writer_xml(&mut xml)
                .context("encode iOS simulator entitlements")?;
            let xml = String::from_utf8(xml).context("iOS simulator entitlements is UTF-8")?;
            write(&xcent, &xml)?;
            write_link_args(dir, &meta.ios_linker_args, true)?;
        } else {
            let _ = fs::remove_file(&xcent);
            write_link_args(dir, &meta.ios_linker_args, false)?;
        }
        Ok(())
    }

    pub(super) fn build_with(
        &self,
        mut cmd: Command,
        build: &Build<'_>,
    ) -> anyhow::Result<PathBuf> {
        let Build {
            workspace,
            package,
            triple,
            release,
            profile,
            extra,
            artifact,
            what,
        } = *build;
        crate::runtime::cross_build(&mut cmd, triple)?;
        set_deployment_target(&mut cmd, triple, &self.minimums, |name| {
            env::var_os(name).is_some()
        });
        // The crates declare what their frameworks' linkers need (`-ObjC` for
        // a static framework's categories), and iOS Simulator builds embed
        // simulated entitlements (`__TEXT,__entitlements`) for Apple Keychain
        // access: both reach the binary through its generated `build.rs`,
        // which no other package's or platform's build reads.
        if let Some(triple) = triple
            && ApplePlatform::of_triple(Some(triple)) == Some(ApplePlatform::Ios)
            && let Some((kind, dir)) = self.ios_binary(workspace, package)
        {
            let meta =
                crate::module_meta::for_ios_build(&self.workspace.join("Cargo.toml"), triple)?;
            let package_id = PACKAGE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|identity| identity.id.clone());
            self.prepare_ios_link_in(&dir, kind, triple, package_id.as_deref(), &meta)?;
        }
        cmd.arg("build")
            .arg("--manifest-path")
            .arg(workspace.join("Cargo.toml"))
            .args(["-p", package])
            .args(extra)
            .env("CARGO_TARGET_DIR", self.target_dir()?);
        if let Some(triple) = triple {
            cmd.args(["--target", triple]);
            if triple == "wasm32-unknown-unknown" {
                crate::runtime::web_build_flags(&mut cmd);
            }
        }
        if let Some(profile) = profile {
            cmd.args(["--profile", profile]);
        } else if release {
            cmd.arg("--release");
        }
        // Built once with what cannot change since: nothing to ask Cargo.
        let once = BuiltOnce::of(workspace, package, &cmd);
        if let Some(path) = once.as_ref().and_then(BuiltOnce::built) {
            ui::debug(format!("{what}: built already ({})", ui::path(&path)));
            return Ok(path);
        }
        let profile_dir = |mut path: PathBuf, triple: Option<&str>| {
            if let Some(triple) = triple {
                path.push(triple);
            }
            path.push(match profile {
                Some(profile) => profile,
                None if release => "release",
                None => "debug",
            });
            path
        };
        let place = |root: PathBuf| profile_dir(root, triple).join(artifact);
        // Windows does not let Cargo replace an executable that runs: the
        // development host this session started, which `nsh run` builds
        // anew while it runs. It is moved aside first ([`move_aside`]).
        let aside: Vec<(PathBuf, PathBuf)> = if cfg!(windows) {
            [self.target_dir()?, workspace.join("target")]
                .into_iter()
                .map(place)
                .filter_map(|exe| move_aside(&exe).map(|old| (exe, old)))
                .collect()
        } else {
            Vec::new()
        };
        if let Err(error) = ui::cargo(&mut cmd, what) {
            put_back(&aside);
            // An nshm built for another nsh fails on mismatched types deep
            // in its build: say which one instead.
            if let Some(message) = workspace_stale_nsh_core(workspace, triple) {
                return Err(error.context(message));
            }
            // A development session that ran: a mistake in the code just
            // saved waits for the fix (the command line runs again).
            if RESTARTED.load(std::sync::atomic::Ordering::Relaxed)
                && !PREBUILDING.load(std::sync::atomic::Ordering::Relaxed)
            {
                self.wait_after(&error)?;
                return Err(Restart.into());
            }
            return Err(error);
        }
        for (_, old) in &aside {
            // Gone unless it still runs; the next build tries again.
            let _ = fs::remove_file(old);
        }
        // Two nsh-core build side by side without an error, and calls into
        // the one that never started panic when the app runs.
        if let Some(message) = linked_twice(workspace, triple) {
            bail!("{message}");
        }
        let target = self.target_dir()?;
        // A cargo that keeps its own target directory (a wrapper ignoring
        // CARGO_TARGET_DIR) built it elsewhere: Cargo says where, or it is
        // the generated workspace's own `target` (a cargo that always uses
        // `./target`, whatever its metadata reports).
        let root = if place(target.clone()).exists() {
            target
        } else {
            cargo_target_directory(workspace)
                .into_iter()
                .chain([workspace.join("target")])
                .find(|root| place(root.clone()).exists())
                .with_context(|| {
                    format!(
                        "Cargo built {package} but {} is missing (another build \
                         in the same target directory may have replaced it)",
                        place(target).display()
                    )
                })?
        };
        let path = place(root.clone());
        if let Some(once) = once {
            // A cross build runs build scripts and builds proc-macros for
            // the host, in the host's profile directory.
            let mut dirs = vec![profile_dir(root.clone(), triple)];
            if triple.is_some() {
                dirs.push(profile_dir(root, None));
            }
            once.record(&path, &dirs);
        }
        Ok(path)
    }

    /// The development host (`runner` false) or release runner of the app,
    /// built for `platform`, for `triple` (`None`: this machine), which is
    /// the platform's own ([`Platform::triple`]) but for a macOS package
    /// for a given processor.
    pub(crate) fn runtime(
        &self,
        platform: Platform,
        runner: bool,
        triple: Option<&str>,
    ) -> anyhow::Result<PathBuf> {
        {
            let mut built = RUNTIMES.lock().unwrap_or_else(|e| e.into_inner());
            let key = (platform, runner, triple.map(str::to_owned));
            if !built.contains(&key) {
                built.push(key);
            }
        }
        // Cargo runs in this directory, so rustup picks its toolchain here.
        let triple = crate::runtime::build_target(platform, triple, None)?;
        if self.root.is_some() {
            return self.rust_runner(platform, runner, triple);
        }
        self.host(platform, runner, triple)
    }

    /// The development host `nsh test --target` runs the app in: a Rust
    /// app's too, built with its root (its runners have no dev server
    /// client), which it runs when the test session says so.
    pub(crate) fn test_host(&self, platform: Platform) -> anyhow::Result<PathBuf> {
        self.host(platform, false, platform.triple())
    }

    /// The development host (`runner` false) or release runner for
    /// `platform` with the app's crates, built for `triple`.
    pub(super) fn host(
        &self,
        platform: Platform,
        runner: bool,
        triple: Option<&str>,
    ) -> anyhow::Result<PathBuf> {
        let name = match (platform, runner) {
            (Platform::Linux, false) => "linux-host",
            (Platform::Linux, true) => "linux-app",
            (Platform::MacOs, false) => "macos-host",
            (Platform::MacOs, true) => "macos-app",
            (Platform::Windows, false) => "windows-host",
            (Platform::Windows, true) => "windows-app",
            (Platform::Tui, false) => "tui-host",
            (Platform::Tui, true) => {
                anyhow::bail!("terminal packaging needs the terminal release runner")
            }
            (Platform::Gpui, false) => "gpui-host",
            (Platform::Gpui, true) => unreachable!("GPUI apps are embedded, never packaged"),
            (_, false) => "ios-host",
            (_, true) => "ios-app",
        };
        let what = platform.host(runner);
        let platform_crate = match platform {
            Platform::Linux => "nsh-platform-linux",
            Platform::Windows => "nsh-platform-windows",
            Platform::MacOs => "nsh-platform-macos",
            _ => "nsh-platform-ios",
        };
        let trimmed = if runner && !matches!(platform, Platform::Gpui | Platform::Tui) {
            runner_feature_args(platform_crate)
        } else {
            Vec::new()
        };
        let mut trimmed: Vec<&str> = trimmed.iter().map(String::as_str).collect();
        if matches!(platform, Platform::Linux) && !runner {
            trimmed.extend(dev_host_web_view(
                || may_make_web_view(self),
                || !cfg!(target_os = "linux") || crate::runtime::linux_web_views(),
            ));
        }
        let (workspace, features) = match platform {
            Platform::Gpui => (self.gpui_workspace()?, crate::runtime::gpui_features()),
            Platform::Tui => (self.tui_workspace()?, &[][..]),
            _ => (self.workspace.clone(), &trimmed[..]),
        };
        if runner {
            // Its `main.rs` with the parts chosen now ([`Self::write_host`]).
            self.write_host(
                &workspace,
                name,
                &format!("nsh-{name}"),
                "release runner",
                true,
            )?;
        }
        let package = self.bin(name);
        let asked = RELEASE_HOSTS.load(std::sync::atomic::Ordering::Relaxed);
        // A shared workspace's development host is optimized as a release
        // one already (`write_workspace_manifest`): one build serves both.
        let release = runner || asked && !self.shared;
        let what = if asked && !runner {
            format!("{what} (release build)")
        } else {
            what
        };
        let what = format!("{what}{}", crate::runtime::other_triple(platform, triple));
        let profile = runner.then_some(RUNNER_PROFILE);
        self.build_profiled(
            &workspace, &package, triple, release, profile, features, &what,
        )
    }

    /// A Rust app's runner for `platform` (`rust-<platform>`): a release
    /// build for packages (`release`), a debug one for `nsh run`. Both run
    /// the app's root with no JS runtime.
    pub(super) fn rust_runner(
        &self,
        platform: Platform,
        release: bool,
        triple: Option<&str>,
    ) -> anyhow::Result<PathBuf> {
        let dir = match platform {
            Platform::Linux => "rust-linux",
            Platform::MacOs => "rust-macos",
            Platform::Windows => "rust-windows",
            Platform::Tui => return self.host(platform, false, triple),
            Platform::Gpui => unreachable!("a Rust app does not run on GPUI's host"),
            Platform::IphoneOs | Platform::IphoneSimulator | Platform::MacCatalyst => "rust-ios",
        };
        let what = format!(
            "the {} runner of {}{}{}",
            match platform {
                Platform::Linux => "Linux",
                Platform::MacOs => "macOS",
                Platform::Windows => "Windows",
                Platform::Tui | Platform::Gpui => unreachable!(),
                Platform::IphoneOs => "iOS",
                Platform::IphoneSimulator => "iOS simulator",
                Platform::MacCatalyst => "Mac Catalyst",
            },
            self.packages(),
            if release { "" } else { " (debug)" },
            crate::runtime::other_triple(platform, triple)
        );
        let features = self.rust_runner_args(platform, release);
        let features: Vec<&str> = features.iter().map(String::as_str).collect();
        self.build_profiled(
            &self.workspace,
            &self.bin(dir),
            triple,
            release,
            release.then_some(RUNNER_PROFILE),
            &features,
            &what,
        )
    }

    /// The features [`Self::rust_runner`] builds with, as cargo arguments.
    fn rust_runner_args(&self, platform: Platform, release: bool) -> Vec<String> {
        let mut features = rust_runner_features(platform, release, || {
            (rust_code_features(self), rust_code_use(self).sound)
        });
        features.extend(
            rust_runner_web_view(platform, || may_make_web_view(self))
                .into_iter()
                .map(str::to_owned),
        );
        features
    }

    /// Whether a Rust app's Windows release runner, built already, links
    /// NSH's shaders (`nsh-engine`'s `shader`), as Cargo resolved it: the
    /// app's code, `nsh.json` or the features its crates turn on may each
    /// keep them. True when Cargo cannot say.
    pub(crate) fn windows_runner_links_shaders(&self) -> bool {
        let mut cmd = cargo_command();
        cmd.args(["tree", "--offline", "-e", "normal", "--prefix", "none"])
            .args(["-f", "{p}|{f}", "-p", &self.bin("rust-windows")])
            .args(self.rust_runner_args(Platform::Windows, true))
            .arg("--manifest-path")
            .arg(self.workspace.join("Cargo.toml"));
        if let Some(triple) = Platform::Windows.triple() {
            cmd.args(["--target", triple]);
        }
        match cmd.output() {
            Ok(output) if output.status.success() => tree_has_feature(
                &String::from_utf8_lossy(&output.stdout),
                "nsh-engine",
                "shader",
            ),
            Ok(output) => {
                ui::debug(format!(
                    "cargo tree of the Windows runner failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
                true
            }
            Err(e) => {
                ui::debug(format!("cargo tree of the Windows runner did not run: {e}"));
                true
            }
        }
    }

    /// Waits until `stop` returns true (or the user stops the command);
    /// a change to the app's Rust code ends it with [`Restart`] (a Rust
    /// app's `nsh run`: `nsh` builds the app again and runs it anew).
    pub(crate) fn watch(
        &self,
        mut stop: impl FnMut() -> anyhow::Result<bool>,
    ) -> anyhow::Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event {
                    let _ = tx.send(event);
                }
            })?;
        self.watch_with(&mut watcher)?;
        loop {
            if ui::stop_requested() || stop()? {
                return Ok(());
            }
            let Ok(event) = rx.recv_timeout(std::time::Duration::from_millis(200)) else {
                continue;
            };
            // Reads (inotify reports them) change nothing.
            if !matches!(event.kind, notify::EventKind::Access(_))
                && event
                    .paths
                    .iter()
                    .any(|p| self.is_rust(p) && !self.in_watch_ignore(p))
            {
                return Err(Restart.into());
            }
        }
    }

    /// The Android runtime of the app: the prebuilt runtime's `classes.dex`
    /// with the app's `libnsh.so` for each of `abis` (empty: every ABI).
    /// `development`: built for a session that rebuilds it
    /// on every change (`nsh run`), which is no release runner.
    pub(crate) fn android(
        &self,
        prebuilt: &Path,
        dev: bool,
        development: bool,
        abis: &[String],
    ) -> anyhow::Result<PathBuf> {
        self.android_runtime(prebuilt, dev, development, self.root.is_some(), abis)
    }

    /// The Android runtime `nsh test --target android` runs the app in: the
    /// development library, a Rust app's too (with its root, which it runs
    /// when the test session says so), for each of `abis` (empty: every
    /// ABI).
    pub(crate) fn test_android(&self, prebuilt: &Path, abis: &[String]) -> anyhow::Result<PathBuf> {
        self.android_runtime(prebuilt, true, true, false, abis)
    }

    /// The ABIs an app library is built for: the request's, or every
    /// ABI there is when it names none.
    pub(super) fn listed_abis(abis: &[String]) -> Vec<String> {
        if abis.is_empty() {
            crate::android::ABIS.iter().map(|a| a.to_string()).collect()
        } else {
            abis.to_vec()
        }
    }

    /// [`Self::android`]; `rust`: a Rust app's runner library, with no
    /// development support.
    pub(super) fn android_runtime(
        &self,
        prebuilt: &Path,
        dev: bool,
        development: bool,
        rust: bool,
        abis: &[String],
    ) -> anyhow::Result<PathBuf> {
        let sdk = crate::android::Sdk::find()?;
        let out = self
            .workspace
            .join(android_runtime_dir(rust, dev, development));
        fs::create_dir_all(&out)?;
        install(&prebuilt.join("classes.dex"), &out.join("classes.dex"))?;
        // Only what the APK takes: each ABI is a build of its own,
        // named by the request (every ABI when it names none) — never
        // listed from a prebuilt lib/ directory, which a dex-only
        // prebuilt does not have.
        for abi in Self::listed_abis(abis) {
            let triple = match abi.as_str() {
                "arm64-v8a" => "aarch64-linux-android",
                "armeabi-v7a" => "armv7-linux-androideabi",
                "x86_64" => "x86_64-linux-android",
                "x86" => "i686-linux-android",
                other => bail!("unknown Android ABI {other}"),
            };
            // A Rust app's library has no development support (it has no
            // JS to reload): `nsh run` builds it in debug.
            // A TSX app's release library has only the features `nsh package`
            // chose ([`set_runner_features`]).
            let trimmed = if !dev && !rust {
                runner_feature_args("nsh-platform-android")
            } else {
                Vec::new()
            };
            let trimmed: Vec<&str> = trimmed.iter().map(String::as_str).collect();
            let features: &[&str] = if dev && !rust {
                &["--features", "dev"]
            } else {
                &trimmed
            };
            let package = self.bin(if rust { "rust-android" } else { "android" });
            let artifact = format!("lib{}.so", self.android_lib(rust));
            let build = Build {
                workspace: &self.workspace,
                package: &package,
                triple: Some(triple),
                release: !dev,
                // A release library is a runner like the desktop ones: fat
                // LTO over one codegen unit. `release` alone has neither, and
                // made an app's library far larger than its desktop runner.
                // A development session (`nsh run --target android`, which
                // rebuilds this library on every change) links `release`
                // alone: minutes of LTO per edit is not worth the size there.
                profile: android_lib_profile(dev, development),
                extra: features,
                artifact: &artifact,
                what: &match self.packages() {
                    // A TSX app's own library (`runner_only`) has no crates.
                    p if p.is_empty() => format!("libnsh.so for {abi}"),
                    p => format!("libnsh.so of {p} for {abi}"),
                },
            };
            let mut cargo = sdk.ndk_cargo(triple)?;
            // The runner profile strips, but `symbols/<abi>` below keeps the
            // symbol table for crash reports: the APK's copy is stripped here.
            cargo.env("CARGO_PROFILE_RUNNER_STRIP", "false");
            let lib = self.build_with(cargo, &build)?;
            let dir = out.join("lib").join(&abi);
            fs::create_dir_all(&dir)?;
            let dest = dir.join("libnsh.so");
            // `symbols/<abi>` keeps the library whole, for `ndk-stack`,
            // debuggers and Play Console.
            let symbols = out.join("symbols").join(&abi).join("libnsh.so");
            if dev {
                // Without its debug info: most of a debug build, it made an
                // app's development APK too large to update on an emulator.
                // The symbol table stays, for the names in crash reports.
                install_stripped(&lib, &dest, &symbols, |from, to| sdk.strip_debug(from, to))?;
            } else {
                // Without its symbol tables and debug info, which APKs
                // store uncompressed.
                install_stripped(&lib, &dest, &symbols, |from, to| sdk.strip(from, to))?;
            }
        }
        Ok(out)
    }
}

/// A `cargo build` of a package of the workspace ([`RustApp::build_with`]).
#[derive(Clone, Copy)]
pub(super) struct Build<'a> {
    /// The workspace it is a package of.
    pub(super) workspace: &'a Path,
    pub(super) package: &'a str,
    /// The target (`None`: the host).
    pub(super) triple: Option<&'a str>,
    pub(super) release: bool,
    /// A profile of its own (`web`), instead of `release`'s.
    pub(super) profile: Option<&'a str>,
    /// More arguments (features).
    pub(super) extra: &'a [&'a str],
    /// The file it makes, in the target directory.
    pub(super) artifact: &'a str,
    /// What the step says it builds.
    pub(super) what: &'a str,
}

/// Link arguments belong to the final cdylib, so apps' Android runtimes
/// need the same ones as `nsh-platform-android`'s `build.rs`: 16 KB
/// alignment and packed relocations.
pub(super) const ANDROID_BUILD_RS: &str = include_str!("templates/android_build.rs");

/// The `build.rs` of the web runtimes: the 8 MiB stack nsh's own has.
pub(super) const WEB_BUILD_RS: &str = include_str!("templates/web_build.rs");

/// What tells one build of `program` from another: its size and time.
pub(super) fn stamp(program: &Path) -> anyhow::Result<String> {
    let metadata = fs::metadata(program).with_context(|| format!("no {}", program.display()))?;
    let modified = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Ok(format!("{}:{}", metadata.len(), modified.as_nanos()))
}

/// The sets of `crates` (`what` the steps call them) in `text`, the output
/// of their describe program: a description of this nsh's format and
/// version, one set per crate, each imported by a specifier of its own and
/// followed by the submodules it serves; and how each crate's set is split
/// ([`SetSplit`], one per crate, in their order).
pub(super) fn read_description(
    text: &str,
    crates: &[AppCrate],
    what: &str,
) -> anyhow::Result<(Vec<SetDescription>, Vec<SetSplit>)> {
    let description = Description::from_json(text)
        .map_err(|e| anyhow::anyhow!("the description of {what}: {e}"))?;
    if description.nsh != VERSION {
        bail!(
            "{what} were described by nsh {} and this nsh is {VERSION}",
            description.nsh
        );
    }
    let submodule_of = nsh_core::element::description::submodules_from_json(text)
        .map_err(|e| anyhow::anyhow!("the description of {what}: {e}"))?;
    let parts = nsh_core::element::description::parts_from_json(text)
        .map_err(|e| anyhow::anyhow!("the description of {what}: {e}"))?;
    // Each crate's set, then the submodules it serves.
    let mut splits: Vec<SetSplit> = Vec::new();
    for (set, served_by) in description.sets.iter().zip(&submodule_of) {
        match (served_by, splits.last_mut()) {
            (None, _) => {
                let parts = parts.iter().find(|p| p.specifier == set.specifier);
                splits.push(SetSplit {
                    specifier: set.specifier.clone(),
                    parts: parts.map(|p| p.parts.clone()).unwrap_or_default(),
                    split_changes: parts.is_some_and(|p| p.split_changes),
                    submodules: Vec::new(),
                    foreign: false,
                });
            }
            (Some(parent), Some(split)) if *parent == split.specifier => {
                split.submodules.push(set.specifier.clone());
            }
            (Some(parent), _) => bail!(
                "the description of {what} lists the submodule {:?} of {parent:?} out of place",
                set.specifier
            ),
        }
    }
    if splits.len() != crates.len() {
        bail!(
            "the description of {what} has {} UI sets for {} crates",
            splits.len(),
            crates.len()
        );
    }
    check_specifiers(crates, &splits)?;
    Ok((description.sets, splits))
}

/// The nshm of `crates` linked through Cargo alone ([`Link::Cargo`]), by
/// the crate each one's set records in `defined` (`sets` are those of
/// `crates`, one per crate in their order, [`read_description`]). No
/// prebuilt runner serves them: an app whose crates link them builds its
/// hosts, so they carry no source.
pub(super) fn linked_through_cargo(
    crates: &[AppCrate],
    sets: &[SetSplit],
    defined: &[nsh_core::element::description::SetCrateDescription],
) -> Vec<crate::nshm::LockedRust> {
    debug_assert_eq!(crates.len(), sets.len());
    crates
        .iter()
        .zip(sets)
        .filter(|(krate, _)| matches!(krate.link, Link::Cargo(_)))
        .filter_map(|(app_crate, set)| {
            let krate = defined.iter().find(|c| c.specifier == set.specifier)?;
            Some(crate::nshm::LockedRust {
                name: krate.name.clone(),
                version: krate.version.clone(),
                source: None,
                module: set.specifier.clone(),
                dir: Some(app_crate.dir.clone()),
                commit: None,
            })
        })
        .collect()
}

/// Checks the specifiers of `sets` (those of `crates`, one per crate in
/// their order): each set and each submodule it serves is imported by its
/// specifier, so none may be one of nsh's modules or another set's.
pub(super) fn check_specifiers(crates: &[AppCrate], sets: &[SetSplit]) -> anyhow::Result<()> {
    let nsh: Vec<&str> = nsh_core::js::NATIVE_MODULES
        .iter()
        .copied()
        .chain(
            nsh_core::runtime::registries()
                .iter()
                .flat_map(nsh_core::element::Registry::sets)
                .filter_map(|r| r.specifier()),
        )
        .chain(
            crate::own_sets()
                .iter()
                .flat_map(nsh_core::element::Registry::sets)
                .filter_map(|r| r.specifier()),
        )
        .collect();
    // Each specifier imported so far, with its crate and whether it is
    // one of the crate's submodules.
    let mut imported: Vec<(&str, &AppCrate, bool)> = Vec::new();
    for (krate, set) in crates.iter().zip(sets) {
        let specifiers = std::iter::once((&set.specifier, false))
            .chain(set.submodules.iter().map(|s| (s, true)));
        for (specifier, submodule) in specifiers {
            let specifier = specifier.as_str();
            let named = |krate: &AppCrate, submodule: bool| match submodule {
                false => format!("the crate {}", krate.package),
                true => format!("the submodule {specifier:?} of the crate {}", krate.package),
            };
            if nsh.contains(&specifier) {
                bail!(
                    "{} is imported as {specifier:?}, one of nsh's own modules: give its `#[native_module(\"…\")]` a specifier of its own",
                    named(krate, submodule)
                );
            }
            match imported.iter().find(|(s, _, _)| *s == specifier) {
                Some((_, other, false)) if !submodule => bail!(
                    "the crates {} and {} are both imported as {specifier:?}: give each crate of the app a `#[native_module(\"…\")]` specifier of its own",
                    other.package,
                    krate.package
                ),
                Some((_, other, other_submodule)) => bail!(
                    "{} and {} are both imported as {specifier:?}: give each its own specifier",
                    named(other, *other_submodule),
                    named(krate, submodule)
                ),
                None => imported.push((specifier, krate, submodule)),
            }
        }
    }
    // The web runtime exports a gate per crate's set, which serves its
    // submodules, or per part of a set registered in parts, named after
    // its specifier and the part's name (`crate::web::ui_set_gate`), which
    // writes some characters alike: two of them must still differ.
    let mut gates: Vec<(String, String)> = Vec::new();
    for (krate, split) in crates.iter().zip(sets) {
        let specifier = &split.specifier;
        let named: Vec<(String, String)> = if split.parts.is_empty() {
            vec![(
                crate::web::ui_set_gate(specifier),
                format!("the UI set {specifier:?} of the crate {}", krate.package),
            )]
        } else {
            split
                .parts
                .iter()
                .map(|part| {
                    (
                        crate::web::ui_set_part_gate(specifier, &part.name),
                        format!(
                            "the part {:?} of the UI set {specifier:?} of the crate {}",
                            part.name, krate.package
                        ),
                    )
                })
                .collect()
        };
        for (gate, what) in named {
            if let Some((_, other)) = gates.iter().find(|(g, _)| *g == gate) {
                bail!(
                    "{other} and {what} have the same name in the web runtime, `{gate}`: give the set another specifier, or register the component by another name (a part is named after the type as its `register` call writes it, so a `use … as` alias renames it)"
                );
            }
            gates.push((gate, what));
        }
    }
    Ok(())
}

/// Copies `from` to `to` unless `to` already holds the same bytes. File
/// times cannot tell: an installed runtime component keeps its archive's
/// times (the release build's), older than a copy taken from another
/// runtime (#5333).
pub(super) fn install(from: &Path, to: &Path) -> anyhow::Result<()> {
    let len = |p: &Path| fs::metadata(p).map(|m| m.len()).ok();
    if len(to).is_some() && len(to) == len(from) && fs::read(to).ok() == fs::read(from).ok() {
        return Ok(());
    }
    fs::copy(from, to).with_context(|| format!("copy {} to {}", from.display(), to.display()))?;
    Ok(())
}

/// Whether `file` exists and is no older than `source`.
pub(super) fn up_to_date(file: &Path, source: &Path) -> bool {
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    modified(file).is_some() && modified(file) >= modified(source)
}

/// Installs both release artifacts. Older CLIs copied an unstripped library
/// to `to`; its timestamp alone cannot establish that stripping has run.
pub(super) fn install_stripped(
    from: &Path,
    to: &Path,
    symbols: &Path,
    strip: impl FnOnce(&Path, &Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if up_to_date(to, from) && up_to_date(symbols, from) {
        return Ok(());
    }
    fs::create_dir_all(symbols.parent().context("symbols directory")?)?;
    strip(from, to)?;
    fs::copy(from, symbols)?;
    Ok(())
}

/// Moves the executable at `exe` aside, so Cargo can write a new one in its
/// place, and returns where it went (`None`: there was none, or it could not
/// be moved, and Cargo reports why it cannot replace it). Windows does not let
/// a running executable be replaced or deleted (Cargo's "failed to remove
/// file … (os error 5)" while `nsh run` builds anew the development host it
/// runs), but lets it be renamed: it goes to `<name>.old<n>.exe` beside it
/// and runs on from there. Earlier copies are deleted first; those still
/// running stay, and are deleted by a later build.
pub(super) fn move_aside(exe: &Path) -> Option<PathBuf> {
    if !exe.is_file() {
        return None;
    }
    let dir = exe.parent()?;
    let stem = exe.file_stem()?.to_str()?;
    let ext = exe
        .extension()
        .and_then(|e| e.to_str())
        .map_or(String::new(), |e| format!(".{e}"));
    let prefix = format!("{stem}.old");
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(n) = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(&ext))
            && n.parse::<u32>().is_ok()
        {
            // Fails while that copy still runs: it is kept until it ends.
            let _ = fs::remove_file(entry.path());
        }
    }
    let old = (0u32..)
        .map(|n| dir.join(format!("{prefix}{n}{ext}")))
        .find(|old| !old.exists())?;
    match fs::rename(exe, &old) {
        Ok(()) => {
            ui::debug(format!(
                "moved {} aside to {}",
                ui::path(exe),
                ui::path(&old)
            ));
            Some(old)
        }
        Err(error) => {
            ui::debug(format!("could not move {} aside: {error}", ui::path(exe)));
            None
        }
    }
}

/// After a failed build, puts back the executables [`move_aside`] moved
/// where Cargo wrote none, so the last good one stays where it was.
pub(super) fn put_back(aside: &[(PathBuf, PathBuf)]) {
    for (exe, old) in aside {
        if !exe.exists()
            && let Err(error) = fs::rename(old, exe)
        {
            ui::debug(format!("could not put {} back: {error}", ui::path(exe)));
        }
    }
}

/// The target directory Cargo reports for the workspace at `workspace`.
pub(crate) fn cargo_target_directory(workspace: &Path) -> Option<PathBuf> {
    let out = cargo_command()
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--manifest-path",
        ])
        .arg(workspace.join("Cargo.toml"))
        .current_dir(workspace)
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    json.get("target_directory")?.as_str().map(PathBuf::from)
}

/// The `cargo` to run: Cargo's own when it runs `nsh`, else the one on
/// `PATH`.
pub(crate) fn cargo() -> std::ffi::OsString {
    env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// Has `cmd`, a build for `triple` (`None`: this machine), compile for the
/// oldest Apple system the app's packages declare
/// ([`AppleMinimums::deployment_target`]), unless `set` says the user set
/// the variable, whose value is kept.
pub(super) fn set_deployment_target(
    cmd: &mut Command,
    triple: Option<&str>,
    minimums: &AppleMinimums,
    set: impl Fn(&str) -> bool,
) {
    if let Some((name, version)) = minimums.deployment_target(triple)
        && !set(name)
    {
        cmd.env(name, version);
    }
}

/// A build of the generated workspace that is done once: one that links
/// only code that cannot change (the generated workspace and the nshm
/// installed in `~/.nsh/nshms`, each version there written once), so its
/// binary stays right until what produced it changes or the binary goes.
/// Cargo is then not run at all: even a build with nothing to do takes it
/// a moment, and a Cargo that copies its binaries anew each time makes
/// macOS check a new executable's signature on every launch.
///
/// The record (`<workspace>/.built/<package>…`) keeps a fingerprint of
/// this CLI, the workspace's manifests and lock file, the package's
/// generated files, the command line and the environment Cargo reads, and
/// the binary's size, time and content hash. It also keeps the variables
/// the build's units turned out to read (a build script's
/// `rerun-if-env-changed`, a crate's `env!`), which Cargo rebuilds for
/// when they change, with a digest of their values. Paths in the record
/// and in what the fingerprint hashes are taken relative to the workspace
/// and to NSH's home, and the binary is checked by content when its time
/// differs, so a `~/.nsh` restored from a CI cache, or under another
/// home, still holds. An app's own crates and nshm from a
/// directory can change at any time: their builds are always Cargo's. So
/// is a build with the app's crates retargeted into `app-crates/`: those
/// manifests name the app's own sources, which nothing here hashes.
pub(super) struct BuiltOnce {
    pub(super) record: PathBuf,
    pub(super) fingerprint: String,
    /// Roots that paths are recorded against, longest first: the
    /// workspace, then NSH's home.
    pub(super) roots: Vec<(PathBuf, &'static str)>,
    /// The variables the command sets (or removes, `None`) for Cargo in
    /// place of this process's.
    envs: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)>,
}

impl BuiltOnce {
    /// The build of `package` in `workspace` that `cmd` runs, when it
    /// links nothing that can change.
    pub(super) fn of(workspace: &Path, package: &str, cmd: &Command) -> Option<Self> {
        let home = nsh_bundler::nshm::home();
        Self::of_in(workspace, package, cmd, home.as_deref())
    }

    /// [`Self::of`] with NSH's home `home`.
    pub(super) fn of_in(
        workspace: &Path,
        package: &str,
        cmd: &Command,
        home: Option<&Path>,
    ) -> Option<Self> {
        use sha2::Digest as _;
        let installed =
            nsh_bundler::nshm::installed_dir().and_then(|d| dunce::canonicalize(d).ok());
        let given = (workspace, home);
        let workspace = dunce::canonicalize(workspace).ok()?;
        if workspace.join("app-crates").exists() {
            return None;
        }
        let home = home.and_then(|h| dunce::canonicalize(h).ok());
        let mut roots = vec![(workspace.clone(), "$WORKSPACE")];
        roots.extend(home.map(|h| (h, "$NSH_HOME")));
        roots.sort_by_key(|(p, _)| std::cmp::Reverse(p.as_os_str().len()));
        // The command may name the roots as given rather than canonical
        // (macOS's `/var` for `/private/var`, a Windows 8.3 short name):
        // those are the same roots too.
        let mut aliases = roots.clone();
        let given = [(Some(given.0), "$WORKSPACE"), (given.1, "$NSH_HOME")];
        for (path, name) in given {
            if let Some(path) = path.filter(|p| p.is_absolute())
                && !aliases.iter().any(|(p, _)| p == path)
            {
                aliases.push((path.to_path_buf(), name));
            }
        }
        aliases.sort_by_key(|(p, _)| std::cmp::Reverse(p.as_os_str().len()));
        let portable = |text: &std::ffi::OsStr| relative_to(&aliases, text);
        let mut hash = sha2::Sha256::new();
        hash.update(concat!(env!("CARGO_PKG_VERSION"), "\n").as_bytes());
        // This nsh, by content: another build of it may generate other code.
        let exe = env::current_exe().ok()?;
        hash.update(content_hash(&exe)?.as_bytes());
        for name in ["Cargo.toml", "Cargo.lock"] {
            hash.update(fs::read(workspace.join(name)).ok()?);
        }
        let mut member = None;
        let mut members: Vec<PathBuf> = Vec::new();
        for entry in fs::read_dir(&workspace).ok()?.flatten() {
            let manifest = entry.path().join("Cargo.toml");
            let Ok(text) = fs::read_to_string(&manifest) else {
                continue;
            };
            members.push(entry.path());
            let name = text.lines().find_map(|l| toml_string(l.trim(), "name"));
            if name.as_deref() == Some(package) {
                member = Some(entry.path());
            }
        }
        let member = member?;
        // The dependency closure of `package`: the paths its manifest
        // (and the workspace root's, for `[patch]`) names, walked
        // transitively through workspace members and external crates
        // alike. Paths in the workspace or the nshm installation are
        // generated or released and stay unhashed (the exe hash above
        // covers the latter); every other directory the closure reads
        // is hashed below, so an external crate's change is a miss here
        // instead of the bail-out this used to be — an app's own path
        // crate, and a checkout CLI's crates, live out there.
        let mut external: Vec<PathBuf> = Vec::new();
        let mut workspace_roots: Vec<PathBuf> = Vec::new();
        let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        let mut queue = vec![member.clone(), workspace.clone()];
        while let Some(dir) = queue.pop() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            let Ok(text) = fs::read_to_string(dir.join("Cargo.toml")) else {
                continue;
            };
            // An external crate may inherit dependencies, features or
            // path patches from its own workspace root (`foo.workspace =
            // true`): that manifest, and the `path = "…"` values it
            // declares (`[workspace.dependencies]`, `[patch]`), are
            // inputs the crate's own manifest never names. Hash the
            // root manifest below and queue it like any other, so a
            // change there (or in a crate it points at) is a miss
            // here instead of a stale hit. The root is found as
            // Cargo finds it: the nearest manifest at or above the
            // crate declaring a workspace.
            if !dir.starts_with(&workspace)
                && !installed.as_deref().is_some_and(|d| dir.starts_with(d))
                && let Some(root) = owning_workspace_root(&dir)
            {
                if !workspace_roots.contains(&root) {
                    workspace_roots.push(root.clone());
                }
                if root != dir && !seen.contains(&root) {
                    queue.push(root);
                }
            }
            for path in toml_paths(&text) {
                let full = resolve_path(&dir, &path);
                if full.starts_with(&workspace) {
                    if members.contains(&full) {
                        queue.push(full);
                    }
                } else if installed.as_deref().is_some_and(|d| full.starts_with(d)) {
                    // Released with nsh: covered by the exe hash above.
                } else {
                    if !external.contains(&full) {
                        external.push(full.clone());
                    }
                    queue.push(full);
                }
            }
        }
        external.sort();
        // A crate inside another hashed crate is already covered.
        external.dedup_by(|b, a| b.starts_with(a));
        workspace_roots.sort();
        workspace_roots.dedup();
        for root in &workspace_roots {
            hash.update(b"\0workspace-root:");
            hash.update(relative_to(&aliases, root.as_os_str()).as_bytes());
            hash.update(fs::read(root.join("Cargo.toml")).ok()?);
        }
        hash_dir(&mut hash, &member).ok()?;
        let mut budget = EXTERNAL_HASH_CAP;
        for dir in &external {
            hash.update(b"\0external:");
            hash.update(relative_to(&aliases, dir.as_os_str()).as_bytes());
            if dir.is_dir() {
                hash_dir_limited(&mut hash, dir, &mut budget).ok()?;
            } else {
                let bytes = fs::read(dir).ok()?;
                if (bytes.len() as u64) > budget {
                    return None;
                }
                budget -= bytes.len() as u64;
                hash.update(&bytes);
            }
        }
        hash.update(cmd.get_program().as_encoded_bytes());
        for arg in cmd.get_args() {
            hash.update(b"\0");
            hash.update(portable(arg).as_bytes());
        }
        let mut envs: Vec<_> = cmd.get_envs().collect();
        envs.sort();
        for (key, value) in envs {
            hash.update(b"\0");
            hash.update(key.as_encoded_bytes());
            hash.update(b"=");
            hash.update(value.map(portable).unwrap_or_default().as_bytes());
        }
        for (key, value) in env::vars_os() {
            let key_text = key.to_string_lossy();
            let read = key_text.starts_with("CARGO_")
                || key_text.starts_with("RUST")
                || key_text.ends_with("_DEPLOYMENT_TARGET")
                || matches!(&*key_text, "CC" | "CXX" | "CFLAGS" | "CXXFLAGS" | "SDKROOT");
            if read && !cmd.get_envs().any(|(k, _)| k == key) {
                hash.update(b"\0");
                hash.update(key.as_encoded_bytes());
                hash.update(b"=");
                hash.update(portable(&value).as_bytes());
            }
        }
        let fingerprint = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        let name: String = cmd
            .get_args()
            .filter_map(|a| a.to_str())
            .filter(|a| !a.contains('/') && !a.contains('\\'))
            .collect::<Vec<_>>()
            .join("-")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        Some(BuiltOnce {
            record: workspace.join(".built").join(format!("{name}.json")),
            fingerprint,
            roots,
            envs: cmd
                .get_envs()
                .map(|(k, v)| (k.to_owned(), v.map(ToOwned::to_owned)))
                .collect(),
        })
    }

    /// The value of `name` in Cargo's environment: the command's, else
    /// this process's.
    pub(super) fn var(&self, name: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
        match self.envs.iter().find(|(k, _)| k == name) {
            Some((_, value)) => value.clone(),
            None => env::var_os(name),
        }
    }

    /// A digest of the values `var` gives the variables `names`, portable
    /// like the fingerprint.
    fn env_hash(
        &self,
        names: &[&str],
        var: &dyn Fn(&std::ffi::OsStr) -> Option<std::ffi::OsString>,
    ) -> String {
        use sha2::Digest as _;
        let mut hash = sha2::Sha256::new();
        for name in names {
            hash.update(name.as_bytes());
            match var(name.as_ref()) {
                Some(value) => {
                    hash.update(b"=");
                    hash.update(relative_to(&self.roots, &value).as_bytes());
                }
                None => hash.update(b"\x01"),
            }
            hash.update(b"\0");
        }
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The binary this build made, when it still holds.
    pub(super) fn built(&self) -> Option<PathBuf> {
        self.built_in(&|name| self.var(name))
    }

    /// [`Self::built`] in the environment `var`.
    pub(super) fn built_in(
        &self,
        var: &dyn Fn(&std::ffi::OsStr) -> Option<std::ffi::OsString>,
    ) -> Option<PathBuf> {
        let mut record: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&self.record).ok()?).ok()?;
        if record["fingerprint"].as_str()? != self.fingerprint {
            return None;
        }
        // A variable a unit read changed: Cargo builds that unit again.
        let names: Vec<&str> = record["env"]
            .as_array()?
            .iter()
            .map(serde_json::Value::as_str)
            .collect::<Option<_>>()?;
        if record["env_hash"].as_str()? != self.env_hash(&names, var) {
            return None;
        }
        let path = absolute_in(&self.roots, record["binary"].as_str()?);
        if binary_stamp(&path)? == record["stamp"].as_str()? {
            return Some(path);
        }
        // Another time (an archive restored, a copy): the same bytes still
        // hold, and the record takes the new time for next time.
        let hash = record["hash"].as_str()?;
        if content_hash(&path)? != hash {
            return None;
        }
        if let Some(stamp) = binary_stamp(&path) {
            record["stamp"] = stamp.into();
            self.save(&record);
        }
        Some(path)
    }

    /// Records that this build made `binary`, Cargo's build in the profile
    /// directories `dirs` (the target's, and the host's for a cross
    /// build).
    pub(super) fn record(&self, binary: &Path, dirs: &[PathBuf]) {
        self.record_in(binary, dirs, &|name| self.var(name));
    }

    /// [`Self::record`] in the environment `var`.
    pub(super) fn record_in(
        &self,
        binary: &Path,
        dirs: &[PathBuf],
        var: &dyn Fn(&std::ffi::OsStr) -> Option<std::ffi::OsString>,
    ) {
        // Units built elsewhere (a `build-dir` of its own) may read any
        // variable: without them, Cargo decides every time.
        let Some(names) = tracked_env(dirs) else {
            return;
        };
        let (Some(stamp), Some(hash)) = (binary_stamp(binary), content_hash(binary)) else {
            return;
        };
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let binary = dunce::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf());
        let record = serde_json::json!({
            "fingerprint": self.fingerprint,
            "binary": relative_to(&self.roots, binary.as_os_str()),
            "stamp": stamp,
            "hash": hash,
            "env": names,
            "env_hash": self.env_hash(&names, var),
        });
        self.save(&record);
    }

    fn save(&self, record: &serde_json::Value) {
        // A record not written only means Cargo runs next time.
        if let Some(dir) = self.record.parent()
            && fs::create_dir_all(dir).is_ok()
        {
            // Renamed into place: a reader never sees a record cut short.
            let _ = write(&self.record, &record.to_string());
        }
    }
}

/// The variables the units Cargo built in the profile directories `dirs`
/// read, which Cargo builds them again for when they change: those a
/// build script declared (`cargo:rerun-if-env-changed=NAME`) and those
/// the compiler found a crate's source reading (`env!`, `option_env!`;
/// `# env-dep:NAME` in its dep-info). `None` when none of `dirs` holds
/// Cargo's units.
///
/// Both of Cargo's layouts are read: `build/<package>-<hash>/output` and
/// `deps/*.d`, and `build/<package>/<hash>/{run/stdout,out/*.d}`. Units
/// of other builds in the same directory add variables that can only
/// make a later build run Cargo, never skip it.
pub(super) fn tracked_env(dirs: &[PathBuf]) -> Option<std::collections::BTreeSet<String>> {
    type Names = std::collections::BTreeSet<String>;
    let entries = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten();
    let read = |path: &Path, names: &mut Names, take: fn(&str) -> Option<&str>| {
        let Ok(bytes) = fs::read(path) else { return };
        for line in String::from_utf8_lossy(&bytes).lines() {
            if let Some(name) = take(line) {
                names.insert(name.trim().to_owned());
            }
        }
    };
    let dep_info = |path: &Path, names: &mut Names| {
        read(path, names, |line| {
            let rest = line.strip_prefix("# env-dep:")?;
            Some(rest.split_once('=').map_or(rest, |(name, _)| name))
        });
    };
    let script_output = |path: &Path, names: &mut Names| {
        read(path, names, |line| {
            line.strip_prefix("cargo::rerun-if-env-changed=")
                .or_else(|| line.strip_prefix("cargo:rerun-if-env-changed="))
        });
    };
    let is_dep_info = |path: &Path| path.extension().is_some_and(|e| e == "d");
    let mut names = Names::new();
    let mut found = false;
    for dir in dirs {
        let deps = dir.join("deps");
        let build = dir.join("build");
        found |= deps.is_dir() || build.is_dir();
        for entry in entries(&deps) {
            if is_dep_info(&entry.path()) {
                dep_info(&entry.path(), &mut names);
            }
        }
        for unit in entries(&build) {
            for entry in entries(&unit.path()) {
                let path = entry.path();
                if entry.file_name() == "output" {
                    script_output(&path, &mut names);
                } else if is_dep_info(&path) {
                    // A build script's own (the `build/<package>-<hash>` layout).
                    dep_info(&path, &mut names);
                } else if entry.file_name() != "out" && entry.file_type().is_ok_and(|t| t.is_dir())
                {
                    // `build/<package>/<hash>`: the script's output, or
                    // the crate's dep-info.
                    script_output(&path.join("run").join("stdout"), &mut names);
                    for entry in entries(&path.join("out")) {
                        if is_dep_info(&entry.path()) {
                            dep_info(&entry.path(), &mut names);
                        }
                    }
                }
            }
        }
    }
    found.then_some(names)
}

/// A binary's size and modification time: another binary, or none, is
/// another stamp.
pub(super) fn binary_stamp(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let time = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{}:{time}", meta.len()))
}

/// The SHA-256 of a file's content.
pub(super) fn content_hash(path: &Path) -> Option<String> {
    use sha2::Digest as _;
    let mut hash = sha2::Sha256::new();
    let mut file = fs::File::open(path).ok()?;
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf).ok()?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Some(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// `text` with each of `roots` (longest first) written as its name: the
/// same on every machine, whatever the home.
pub(super) fn relative_to(roots: &[(PathBuf, &str)], text: &std::ffi::OsStr) -> String {
    let mut text = text.to_string_lossy().into_owned();
    for (root, name) in roots {
        let root = root.to_string_lossy();
        if !root.is_empty() {
            text = text.replace(&*root, name);
        }
    }
    text
}

/// A path recorded by [`relative_to`], on this machine.
pub(super) fn absolute_in(roots: &[(PathBuf, &str)], text: &str) -> PathBuf {
    for (root, name) in roots {
        if let Some(rest) = text.strip_prefix(name) {
            return PathBuf::from(format!("{}{rest}", root.to_string_lossy()));
        }
    }
    PathBuf::from(text)
}

/// `path`, as the manifest in `dir` names it, made absolute without
/// touching the filesystem (`.`/`..` folded as written: a generated
/// file may not be there yet).
pub(super) fn resolve_path(dir: &Path, path: &str) -> PathBuf {
    let mut full = PathBuf::new();
    for part in dir.join(path).components() {
        match part {
            std::path::Component::ParentDir => {
                full.pop();
            }
            std::path::Component::CurDir => {}
            other => full.push(other),
        }
    }
    full
}

/// Whether the manifest `text` declares a workspace: a `[workspace]`
/// header, or a `[workspace.…]` one (`[workspace.dependencies]` &c.
/// declare the table implicitly).
pub(super) fn manifest_declares_workspace(text: &str) -> bool {
    text.lines().any(|line| {
        let Some(header) = line.trim().strip_prefix('[') else {
            return false;
        };
        let header = header.split(']').next().unwrap_or_default().trim();
        let header = header.trim_start_matches('[').trim();
        let header = header.trim_matches('"').trim_matches('\'');
        header == "workspace" || header.starts_with("workspace.")
    })
}

/// The workspace root `dir` belongs to, as Cargo finds it: the nearest
/// directory at or above `dir` whose manifest declares a workspace
/// ([`manifest_declares_workspace`]). A root package's manifest (with
/// a `[package]` of its own) is a workspace root too, and is returned
/// like any other; nested workspaces resolve to the nearest one.
pub(super) fn owning_workspace_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find_map(|ancestor| {
        let text = fs::read_to_string(ancestor.join("Cargo.toml")).ok()?;
        manifest_declares_workspace(&text).then_some(ancestor.to_path_buf())
    })
}

/// The `path = "…"` values of a manifest.
pub(super) fn toml_paths(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("path") {
        let key_start = text.len() - rest.len() + i;
        rest = &rest[i + 4..];
        let whole_key = text[..key_start]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'));
        if whole_key
            && let Some(value) = rest.trim_start().strip_prefix('=')
            && let Some(value) = value.trim_start().strip_prefix('"')
            && let Some(end) = value.find('"')
        {
            out.push(value[..end].to_owned());
        }
    }
    out
}

/// The most content [`BuiltOnce`] hashes from external path
/// dependencies: past it the shortcut gives up (Cargo runs, as it
/// always could) rather than spending the saving on the hash itself.
pub(super) const EXTERNAL_HASH_CAP: u64 = 512 << 20;

/// Feeds the files of a generated directory to `hash`, in order.
pub(crate) fn hash_dir(hash: &mut sha2::Sha256, dir: &Path) -> std::io::Result<()> {
    let mut budget = u64::MAX;
    hash_dir_limited(hash, dir, &mut budget)
}

/// [`hash_dir`] within `budget` bytes hashed: an error past it (the
/// caller then gives up on the shortcut, never serving a stale binary).
/// `target/`, `.git/` and `node_modules/` are never read — build
/// output and VCS/dependency-internal state, not crate sources.
/// Symlinked directories are never followed (an error, so the caller
/// gives up): a link back to an ancestor would otherwise recurse
/// until the stack gave out, the byte budget counting only file
/// bytes that an empty-directory loop never spends. A symlink to a
/// file is still read: following it is bounded by `budget`, which
/// every visit's bytes spend against.
pub(super) fn hash_dir_limited(
    hash: &mut sha2::Sha256,
    dir: &Path,
    budget: &mut u64,
) -> std::io::Result<()> {
    use sha2::Digest as _;
    if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) && dir.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "symlinked directory in hashed crate",
        ));
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    entries.sort();
    for path in entries {
        if path
            .file_name()
            .is_some_and(|n| matches!(n.to_str(), Some("target" | ".git" | "node_modules")))
        {
            continue;
        }
        hash.update(path.file_name().unwrap_or_default().as_encoded_bytes());
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() && path.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "symlinked directory in hashed crate",
            ));
        }
        if meta.is_dir() {
            hash_dir_limited(hash, &path, budget)?;
        } else {
            let bytes = fs::read(&path)?;
            if (bytes.len() as u64) > *budget {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "directory too large to hash",
                ));
            }
            *budget -= bytes.len() as u64;
            hash.update(&bytes);
        }
    }
    Ok(())
}

/// The target directory of the generated `workspace` ([`RustApp::target_dir`]):
/// `cargo_target_dir` (a relative one against the current directory, as Cargo
/// takes it), else the app's `target`.
pub(super) fn target_dir(
    workspace: &Path,
    cargo_target_dir: Option<std::ffi::OsString>,
) -> anyhow::Result<PathBuf> {
    if let Some(dir) = cargo_target_dir.filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        return Ok(if dir.is_absolute() {
            dir
        } else {
            env::current_dir()?.join(dir)
        });
    }
    let app = workspace
        .parent()
        .and_then(Path::parent)
        .context("the generated workspace is not in an app's .nsh")?;
    Ok(app.join("target"))
}

/// The directory of nsh's crate `name` in the checkout at `source`: the GPUI
/// backend's crates are a workspace of their own, in `crates/gpui`.
pub(super) fn nsh_crate(source: &Path, name: &str) -> PathBuf {
    match name {
        "nsh-platform-gpui" | "nsh-gpui-host" => source.join("crates/gpui").join(name),
        _ => source.join("crates").join(name),
    }
}

/// The file in `web-runtime/` an app's web runtime of `kind` is put in;
/// `rust`: a Rust app's. One per kind: the development one goes through
/// wasm-bindgen as it is built and the published one does not
/// (`bindgen::install_linkable`), so neither may replace the other's module
/// or remove its glue (`nsh dev` serves the development one as it finds it).
pub(super) fn web_runtime_file(kind: crate::runtime::WebKind, rust: bool) -> &'static str {
    match (rust, kind) {
        (true, crate::runtime::WebKind::Browser) => "nsh-rust-browser.wasm",
        (true, crate::runtime::WebKind::Dev) => "nsh-rust-dev.wasm",
        (false, kind) => kind.file(),
    }
}

/// The profile the generated workspace builds release runners with
/// (`nsh package`): `release` with fat LTO over one codegen unit.
pub(super) const RUNNER_PROFILE: &str = "runner";
/// The directory an Android runtime is written to: a Rust app's library
/// (`rust`) has no development support, and a development session rebuilds
/// it on every change, so it gets a directory of its own — `nsh run` and
/// `nsh package` never invalidate each other's build.
pub(super) fn android_runtime_dir(rust: bool, dev: bool, development: bool) -> &'static str {
    match (rust, dev, development) {
        // A debug build (`dev`) and a development session's plain-release one
        // never share a directory: alternating them would swap a debug library
        // and a release one in place, rebuilding both each time.
        (true, true, _) => "android-rust-dev",
        (true, false, true) => "android-rust-run",
        (true, false, false) => "android-rust-release",
        // The prebuilt runtime's own library, with development support or not.
        (false, true, _) => "android-dev",
        (false, false, _) => "android-release",
    }
}

/// The profile an Android runtime's library builds with. `nsh package` links
/// a release runner (fat LTO over one codegen unit, minutes to link); a
/// development session rebuilds it on every Rust change, so it builds as
/// plain `release` (`--profile` none), as it did before the runner profile
/// reached Android.
pub(super) fn android_lib_profile(dev: bool, development: bool) -> Option<&'static str> {
    (!dev && !development).then_some(RUNNER_PROFILE)
}
/// The crates whose code runs on loads and one-off events, not every
/// frame (highlighting a code block, drawing an SVG, decoding an image,
/// checking a signature, a TLS handshake, parsing HTML, translating a
/// shader), which nsh's `Cargo.toml` builds for size in its own release
/// runners: an app's own runner ([`RUNNER_PROFILE`]) builds them the
/// same, or it is larger than the prebuilt one for no speed (#3831).
pub(super) const SIZE_OPTIMIZED_CRATES: &[&str] = &[
    "syntect",
    "two-face",
    "resvg",
    "usvg",
    "filtra",
    "filtra_core",
    "filtra_kernels",
    "filtra_types",
    "harfrust",
    "fontdb",
    "skrifa",
    "read-fonts",
    "tiny-skia",
    "tiny-skia-path",
    "image",
    "zune-jpeg",
    "zune-core",
    "png",
    "fdeflate",
    "gif",
    "simplecss",
    "flate2",
    "miniz_oxide",
    "imagesize",
    "wuff",
    "brotli-decompressor",
    "ed25519-dalek",
    "curve25519-dalek",
    "sha2",
    "rustls",
    "ring",
    "ureq",
    "html5ever",
    "markup5ever",
    "markup5ever_rcdom",
    "markdown",
    "naga",
    "oxc_sourcemap",
    "nsh-package",
    "nsh-updater",
    "url",
    "idna",
    "cap-std",
    "cap-primitives",
    "quickjs-jit-stdlib",
    "serde_json",
    "chrono",
    "regex-automata",
    "regex-syntax",
    "aho-corasick",
];

/// The [`RUNNER_PROFILE`]'s package tables: [`SIZE_OPTIMIZED_CRATES`] at
/// `opt-level = "s"`, as nsh's `release` profile has them.
pub(super) fn runner_package_profiles() -> String {
    SIZE_OPTIMIZED_CRATES
        .iter()
        .map(|c| format!("[profile.{RUNNER_PROFILE}.package.{c}]\nopt-level = \"s\"\n"))
        .collect()
}

/// The profile the describing program builds with when the command builds
/// no `dev` program for this machine to share with
/// ([`RustApp::describe_profile`]).
pub(super) const DESCRIBE_PROFILE: &str = "describe";

/// The profile the app's web runtime of `kind` builds with: `web` for
/// published apps, `web-dev` for development ([`RustApp::web_dev_profile`]).
pub(super) fn web_profile(kind: crate::runtime::WebKind) -> &'static str {
    match kind {
        crate::runtime::WebKind::Browser => "web",
        crate::runtime::WebKind::Dev => "web-dev",
    }
}
