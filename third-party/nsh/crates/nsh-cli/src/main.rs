//! `nsh`, the command line tool. It links `nsh/base`; an app with Rust
//! components of its own (`nsh.json` `"rust"`) is known to it by the
//! description its describe program prints (`rust_app.rs`), and runs in the
//! hosts and runners built for it.

mod android;
mod app_assets;
mod app_extensions;
mod apple;
mod bindgen;
mod build;
mod cdp;
mod check;
mod compat;
mod component;
mod dev;
mod dev_port;
mod elf;
mod entry;
mod extension;
mod headless;
mod icon_resize;
mod init;
mod ios_device;
mod linux_pkg;
mod linux_store;
mod logger;
mod module_meta;
mod msix;
mod native_features;
mod nsh_lock;
mod nshm;
mod nshm_api;
mod package;
mod platforms;
mod play;
mod provisioning;
mod publish_ios;
mod publish_windows;
mod requires;
mod run;
mod runner_link;
mod runtime;
mod rust_app;
mod self_update;
mod sign;
mod store;
mod test;
mod test_android;
mod test_attach;
mod test_host;
mod test_ios;
mod test_web;
mod ui;
mod updater;
mod web;
mod windows;
mod xar;

/// `bytes` in lowercase hex: a digest as checksums and manifests write it
/// (`sha2` 0.11's digests have no `LowerHex`).
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

use std::{
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, OnceLock, RwLock},
};

use anyhow::Context as _;
use clap::{Args, Parser, Subcommand};
use nsh_core::element::{Registry, description::SetDescription};

/// The UI sets this command line links: `nsh/base`.
pub(crate) fn own_sets() -> &'static [Registry] {
    static OWN: OnceLock<Vec<Registry>> = OnceLock::new();
    OWN.get_or_init(|| vec![nsh_base::registry()])
}

/// The UI sets of the command's app, as data ([`set_app_sets`]).
static UI_SETS: RwLock<Option<Arc<[SetDescription]>>> = RwLock::new(None);

/// How the app's own UI sets are split ([`set_app_sets`]).
static APP_SPLITS: RwLock<Option<Arc<[web::SetSplit]>>> = RwLock::new(None);

/// How the app's own UI sets are split, as their describe program found
/// ([`set_app_sets`]); none before.
pub(crate) fn app_splits() -> Arc<[web::SetSplit]> {
    APP_SPLITS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| Arc::new([]))
}

/// The UI sets the hosts serve, as data: what bundles import natively,
/// what bytecode links against, what `.nsh/types` declares. `nsh/base`,
/// then an app's own sets ([`set_app_sets`]).
pub(crate) fn ui_sets() -> Arc<[SetDescription]> {
    if let Some(sets) = &*UI_SETS.read().unwrap_or_else(|e| e.into_inner()) {
        return sets.clone();
    }
    let sets: Arc<[SetDescription]> = own_sets()
        .iter()
        .flat_map(nsh_core::element::Registry::sets)
        .map(SetDescription::from)
        .collect();
    *UI_SETS.write().unwrap_or_else(|e| e.into_inner()) = Some(sets.clone());
    sets
}

/// Makes [`ui_sets`] `nsh/base` and `app`, the sets of the app's crates
/// (described again after a change to its Rust code), split as `splits`
/// say ([`app_splits`]).
pub(crate) fn set_app_sets(app: Vec<SetDescription>, splits: Vec<web::SetSplit>) {
    *APP_SPLITS.write().unwrap_or_else(|e| e.into_inner()) = Some(splits.into());
    let sets: Arc<[SetDescription]> = own_sets()
        .iter()
        .flat_map(nsh_core::element::Registry::sets)
        .map(SetDescription::from)
        .chain(app)
        .collect();
    *UI_SETS.write().unwrap_or_else(|e| e.into_inner()) = Some(sets);
}

#[derive(Parser)]
#[command(name = "nsh", version = env!("NSH_VERSION_TEXT"), about = "Build and run nsh apps")]
struct Cli {
    /// Show everything: log lines with their targets, cargo's output and
    /// the hosts' own.
    #[arg(
        short,
        long,
        global = true,
        env = "NSH_VERBOSE",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    verbose: bool,
    /// Build with no network: every Cargo runs offline, taking the app's
    /// crates from what `nsh vendor` wrote (else Cargo's caches).
    #[arg(long, global = true)]
    offline: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Clone)]
#[allow(clippy::large_enum_variant)] // one per run of the CLI, parsed once
enum Command {
    /// Create an app: in TSX, in Rust, or in TSX with a Rust crate of its
    /// own (`--template`). Generates the app's entry points, configuration
    /// and editor declarations.
    Init {
        /// Directory of the app (created if missing).
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Display name (default: the directory's name).
        #[arg(long)]
        name: Option<String>,
        /// What the app is written in (asked on a terminal; else `ts`).
        #[arg(long, value_enum)]
        template: Option<init::Template>,
        /// With `--template rust` or `mixed`: depend on the nsh crates of
        /// this checkout by path, instead of crates.io's at this CLI's
        /// version (the app's hosts build from the same place).
        #[arg(long, value_name = "DIR")]
        nsh_source: Option<PathBuf>,
    },
    /// Bundle an app and compile it to QuickJS bytecode; a Rust app
    /// (`nsh.json` `"root"`): build its crates and gather the files they ship.
    Build {
        /// The entry module, or the app's directory (default: the current one),
        /// whose `nsh.json` `"entry"` is the entry (default: its `App.tsx`).
        #[arg(default_value = ".")]
        entry: PathBuf,
        /// Output directory.
        #[arg(short, long, default_value = ".nsh/out")]
        out: PathBuf,
        /// Minify and strip debug info.
        #[arg(long)]
        release: bool,
        /// Split what `import()` loads into chunk files next to the bundle
        /// (`Screen.js`, ...), loaded on demand: how web apps are published.
        #[arg(long)]
        split: bool,
    },
    /// Run an app's tests headless: its test files (`*.test.tsx`,
    /// `*.test.ts`, importing `nsh/test`), each test opening the app on an
    /// engine of its own, after the `cargo test` of its Rust crates
    /// (`nsh.json` `"rust"`) in the directory; or, given the app's entry,
    /// open it and take the steps standard input gives
    /// (`await app.press("Add")`).
    Test {
        /// Test files, directories whose test files to run (default: the
        /// current one), or a single app entry.
        #[arg(value_name = "PATH", default_value = ".")]
        paths: Vec<PathBuf>,
        /// The entry of the app `paths` are part of (set from them).
        #[arg(skip)]
        entry: PathBuf,
        /// Run only the tests whose name contains this substring
        /// (repeatable; multiple filters match any; `cargo test`'s too).
        #[arg(long, value_name = "PATTERN")]
        filter: Vec<String>,
        /// Rerun only the test files and test cases that failed in the
        /// previous run (saved in `.nsh/test/last-failed.json`).
        #[arg(long)]
        only_failed: bool,
        /// Stop running remaining tests and files once N failures occur
        /// (default: 1 when passed without a value). Put PATHs before `--bail`
        /// when omitting N (or pass `--bail=N` or `--`).
        #[arg(
            long,
            value_name = "N",
            num_args = 0..=1,
            default_missing_value = "1",
            value_parser = clap::value_parser!(std::num::NonZeroUsize),
        )]
        bail: Option<std::num::NonZeroUsize>,
        /// Retry failed tests up to N additional times (default: 0), cleanly
        /// re-running `beforeEach`/`afterEach` and opening fresh apps on each
        /// attempt.
        #[arg(long, value_name = "N", default_value_t = 0)]
        retry: u32,
        /// Run only test files affected by Git changes since BASE (staged,
        /// unstaged, committed since BASE, and untracked files). Defaults to
        /// HEAD; if the working tree is clean, falls back to the merge-base
        /// with origin/main (then main, origin/master, master). Falls back to
        /// running all tests when shared config, manifests, Rust sources, or
        /// deleted non-test files change. Put PATH before `--changed` when
        /// omitting BASE (or pass `--changed=BASE`).
        #[arg(long, value_name = "BASE", num_args = 0..=1)]
        changed: Option<Option<String>>,
        /// Build and run in release mode: minify and strip debug info from the
        /// app bundles under test, run the crates' Rust tests with
        /// `cargo test --release`, and build an app with Rust crates' headless
        /// runner and development hosts optimized (`--release`).
        #[arg(long)]
        release: bool,
        /// Write an LCOV report for the app's JavaScript and TypeScript
        /// sources used by headless tests.
        #[arg(long)]
        coverage: bool,
        /// Print every mount batch of the apps the tests open, under the
        /// step it came in, and the time of every commit.
        #[arg(long)]
        trace: bool,
        /// Log the performance monitor's readings of the apps the tests
        /// open, once a second: frame rate, frame and commit costs, CPU,
        /// memory (`--target linux`, `macos`, `windows`, `ios` or `android`;
        /// shown with `-v`).
        #[arg(long)]
        fps: bool,
        /// Output format for test results: `default` (terminal on stderr) or
        /// `json` (single versioned JSON document on stdout; conflicts with
        /// `--trace`).
        #[arg(long, value_enum, default_value_t)]
        reporter: test::Reporter,
        /// Also write the results to this file as a JUnit XML report, the
        /// format CI services read.
        #[arg(long, value_name = "FILE")]
        junit: Option<PathBuf>,
        /// How many test files run at once, each on its own engine (by
        /// default as many as the machine has cores). Their results show
        /// file by file, in order. Headless runs only: with --target or
        /// --trace the files run one at a time.
        #[arg(long, short = 'j', value_name = "N")]
        jobs: Option<std::num::NonZeroUsize>,
        /// Run the apps the tests open on this platform's development host
        /// instead of headless: the steps act with the platform's own input
        /// (macos, linux, windows, gpui, tui, web, ios and android; tui uses
        /// an in-memory terminal; web runs them
        /// in a headless Chrome, Edge or Chromium, ios in a simulator,
        /// android on a device or emulator: see --device).
        #[arg(long, value_enum)]
        target: Option<run::Target>,
        /// The Chrome, Edge or Chromium executable `--target web` runs the
        /// apps in (default: the one installed on this machine).
        #[arg(long, value_name = "PATH")]
        browser: Option<PathBuf>,
        /// The web page's host module (default: `nsh.json` `web.host`), which
        /// exports `createHost(player)`: in headless runs it answers the
        /// `nsh/host` calls of each app the tests open and sends its events.
        #[arg(long, value_name = "JS")]
        web_host: Option<PathBuf>,
        /// With `--target ios`: the simulator the apps run in (name or
        /// UDID), or a paired iPhone or iPad (its name or UDID, as `xcrun
        /// devicectl list devices` lists it; needs `--sign` and
        /// `--profile`); default: a booted simulator, else the newest
        /// iPhone. With `--target android`: the device or emulator (its
        /// serial, as `adb devices` lists it); default: the one
        /// `ANDROID_SERIAL` names, else the first one. With `--attach`: the
        /// session's host (its name, or its platform as `--target` names
        /// it); default: the one that connected last.
        #[arg(long, value_name = "DEVICE")]
        device: Option<String>,
        /// With `--target ios` and a physical `--device`: the code signing
        /// identity of the development host, as `nsh package --sign` takes
        /// it, e.g. "Apple Development: …".
        #[arg(long)]
        sign: Option<String>,
        /// With `--target ios` and a physical `--device`: the development
        /// provisioning profile (`.mobileprovision`) listing the device, for
        /// the host's bundle id (a wildcard profile signs any).
        #[arg(long)]
        profile: Vec<PathBuf>,
        /// With `--target macos` or `gpui`: the display the apps' windows
        /// open on, centered: 1 is the primary display (on macOS the one with
        /// the menu bar), 2 the next, and so on; the main one when there is
        /// no such display. Default: the first display besides the primary
        /// one (not a mirror of it), so that a run keeps off the screen in
        /// use; the primary one when there is no other.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        display: Option<u32>,
        /// With `--target macos`, `windows`, `gpui` or `linux`: lets the apps
        /// become the active app, as they would run for a user. By default
        /// they run in the background: their windows show but never take the
        /// keyboard from the app in use, and the tests' input goes to them
        /// directly (on Linux the keys go to the widgets, as on Wayland,
        /// except on a display nobody types on, such as Xvfb).
        #[arg(long)]
        foreground: bool,
        /// With `--target`: nothing of the apps shows on this machine's
        /// screen, and nothing the run started is left running after it.
        /// The hosts and their rendering are the platform's own, pictures
        /// included. On macOS, Windows and GPUI the windows stay off the
        /// screen; on Linux they open on a virtual display (Xvfb); on iOS
        /// and Android the apps run in a simulator or emulator of NSH's own
        /// without a window, like the one `--device` names, else the newest.
        /// Runs without `--target`, and on `web` and `tui`, never show
        /// anything.
        #[arg(long, conflicts_with_all = ["foreground", "attach"])]
        headless: bool,
        /// Drive the app of a development session that runs already (`nsh
        /// run`, `nsh dev`) in the window it shows, as it is, instead of
        /// opening one: the session on this port, else the one running on
        /// this machine (the app's, when several run). Its host the
        /// connected last takes the steps, or the one `--device` names (its
        /// name, or its platform as `--target` names it). From this machine
        /// only; `open` takes no options, and the app keeps running after.
        #[arg(long, value_name = "PORT", num_args = 0..=1, require_equals = true)]
        attach: Option<Option<u16>>,
    },
    /// Type check an app with TypeScript's native compiler (TypeScript 7,
    /// downloaded once from the npm registry; no Node needed); an app with
    /// Rust crates (`nsh.json` `"rust"`): `cargo check` them first, and a
    /// Rust app (`"root"`) without a `tsconfig.json` only that.
    Check {
        /// The entry module, or the app's directory (default: the current one),
        /// whose `nsh.json` `"entry"` is the entry (default: its `App.tsx`).
        #[arg(default_value = ".")]
        entry: PathBuf,
        /// The `tsc` to run instead of the pinned TypeScript 7.
        #[arg(long, env = "NSH_TSC")]
        tsc: Option<PathBuf>,
        /// `json`: print every diagnostic (type errors, the source checks'
        /// warnings, what stopped the check) as one JSON document on
        /// stdout, with stable codes and positions, for agents and CI.
        #[arg(long, value_enum, default_value_t)]
        format: check::Format,
        /// Further arguments for `tsc` (after `--`).
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Run an app in this system’s native host with hot reload.
    Dev {
        /// The entry module, or the app's directory (default: the current one),
        /// whose `nsh.json` `"entry"` is the entry (default: its `App.tsx`).
        #[arg(default_value = ".")]
        entry: PathBuf,
        /// Dev server port (replaces the previous NSH development session on
        /// it). Default: the port this app had last, else the first free one
        /// from 8790; with --server-only, 8790.
        #[arg(long)]
        port: Option<u16>,
        /// IPv4 address to bind. Defaults to all interfaces for --server-only
        /// and network targets, or loopback for local targets.
        #[arg(long)]
        host: Option<Ipv4Addr>,
        /// Minify and strip debug info.
        #[arg(long)]
        release: bool,
        /// Run the app as an app embedded in another one would, with the
        /// VM limits such an app sets: `memory` and `stack` (`KB`, `MB`,
        /// `GB`), `load` and `call` (`ms`, `s`) and `nodes`, as in
        /// `--limits memory=128MB,call=500ms`; the rest keep the embedding
        /// defaults (256 MB, 4 MB, 10 s, 2 s, 200000), which `--limits`
        /// alone runs with. Without it the app runs on its own, with none.
        #[arg(long, value_name = "LIMITS", num_args = 0..=1, default_missing_value = "", value_parser = parse_limits)]
        limits: Option<nsh_core::js::HostLimits>,
        /// Where to run; defaults to this system's native desktop host.
        #[arg(long, value_enum, default_value_t = run::Target::native())]
        target: run::Target,
        /// The iOS simulator to use (name or UDID), or the Android device or
        /// emulator (its serial, as `adb devices` lists it; default: the one
        /// `ANDROID_SERIAL` names, else the first one).
        #[arg(long)]
        device: Option<String>,
        /// Serve hot reload to hosts you start yourself.
        #[arg(long, conflicts_with_all = ["target", "device"])]
        server_only: bool,
        /// Apply each build as soon as it is ready, as hot reload did
        /// before the update prompt: desktop hosts then show no "Update
        /// ready · Reload" and a change to the app's Rust code restarts the
        /// app at once. Off by default, so typing in a form or editing
        /// alongside an agent is not interrupted; Cmd+R (Ctrl+R) applies a
        /// waiting build either way.
        #[arg(
            long,
            env = "NSH_AUTO_RELOAD",
            value_parser = clap::builder::BoolishValueParser::new()
        )]
        auto_reload: bool,
    },
    /// Package an installable app from the prebuilt runtime (no Rust
    /// needed). Metadata comes from `nsh.json` next to the entry, overridden
    /// by the flags below.
    Package(Box<PackageArgs>),
    /// Run an app in a development host with hot reload. Defaults to
    /// AppKit on macOS, GTK on Linux and Win32 on Windows; select mobile
    /// hosts, Mac Catalyst, GPUI, a terminal or a browser with --target.
    Run {
        /// The entry module, or the app's directory (default: the current one),
        /// whose `nsh.json` `"entry"` is the entry (default: its `App.tsx`).
        #[arg(default_value = ".")]
        entry: PathBuf,
        /// Arguments for the desktop app after --, excluding the host's options.
        #[arg(last = true, value_name = "ARG")]
        app_args: Vec<String>,
        /// Dev server port (replaces the previous NSH development session on
        /// it). Default: the port this app had last, else the first free one
        /// from 8790; with --server-only, 8790.
        #[arg(long)]
        port: Option<u16>,
        /// Minify and strip debug info.
        #[arg(long)]
        release: bool,
        /// Run the app as an app embedded in another one would, with the
        /// VM limits such an app sets: `memory` and `stack` (`KB`, `MB`,
        /// `GB`), `load` and `call` (`ms`, `s`) and `nodes`, as in
        /// `--limits memory=128MB,call=500ms`; the rest keep the embedding
        /// defaults (256 MB, 4 MB, 10 s, 2 s, 200000), which `--limits`
        /// alone runs with. Without it the app runs on its own, with none.
        #[arg(long, value_name = "LIMITS", num_args = 0..=1, default_missing_value = "", value_parser = parse_limits)]
        limits: Option<nsh_core::js::HostLimits>,
        /// Log per-commit timings.
        #[arg(long)]
        trace: bool,
        /// Show the performance monitor over the app: frame rate, frame and
        /// commit costs, CPU, GPU, memory (`--target macos` and `linux`; on
        /// `macos`, `linux`, `windows`, `ios` and `android` the host also logs
        /// its readings once a second, shown with `-v`). On `tui`, show FPS/idle,
        /// frame p95, apply/draw/flush times, bytes and changed Cells; C-h p
        /// toggles the line.
        #[arg(long)]
        fps: bool,
        /// Where to run.
        #[arg(long, value_enum, default_value_t = run::Target::native())]
        target: run::Target,
        /// The iOS simulator to use (name or UDID; default: a booted one,
        /// else the newest iPhone) or a paired iPhone or iPad (its name or
        /// UDID, as `xcrun devicectl list devices` lists it; needs `--sign`
        /// and `--profile`), or the Android device or emulator (its serial,
        /// as `adb devices` lists it; default: the one `ANDROID_SERIAL`
        /// names, else the first one).
        #[arg(long)]
        device: Option<String>,
        /// With `--target ios` and a physical `--device`: the development
        /// provisioning profile (`.mobileprovision`) listing the device, for
        /// the app's `nsh.json` `"id"` (a wildcard profile signs any); the
        /// identity is `--sign`'s.
        #[arg(long)]
        profile: Vec<PathBuf>,
        /// Points per terminal Cell, overriding nsh.json tui.pointsPerCell (default: 8x16).
        #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = run::parse_points_per_cell)]
        points_per_cell: Option<String>,
        /// The app's name in the host (the menu bar, the window title;
        /// `nsh.json`'s name by default; `--target macos` only).
        #[arg(long)]
        name: Option<String>,
        /// The window's initial size, `WxH` in points (the host's default
        /// by default; the desktop hosts: `--target macos`, `linux`,
        /// `windows`, `gpui`).
        #[arg(long = "window-size", value_name = "WIDTHxHEIGHT")]
        size: Option<String>,
        /// The display the window opens on, centered: 1 is the primary
        /// display (the one with the menu bar), 2 the next, and so on; the
        /// main one when there is no such display (`--target macos` only).
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        display: Option<u32>,
        /// With `--target macos`, `linux`, `windows` or `gpui`: the app
        /// never becomes the active app, as `nsh test` runs its apps. Its
        /// window shows (behind the active app's), the keyboard stays with
        /// the app in use, and input sent to its windows still reaches it
        /// (TSX entries).
        #[arg(long)]
        background: bool,
        /// Nothing of the app shows on this machine's screen: it runs as
        /// `nsh test --target <platform> --headless` runs its apps, for an
        /// agent or a script that drives it (`nsh test --attach`). With
        /// `--target macos`, `linux`, `windows`, `gpui`, `ios` or `android`
        /// and a TSX entry.
        #[arg(long)]
        headless: bool,
        /// Code signing identity for the macOS host (`--target macos`), as
        /// `nsh package --sign` takes it, e.g. "Apple Development: …": the
        /// host's signature then stays the same across rebuilds, so what
        /// macOS ties to it (the app's keychain items) stays the app's.
        /// Default: signed ad hoc. With `--target ios` and a physical
        /// `--device`: the identity the host is signed with for the device
        /// (required, with `--profile`).
        #[arg(long)]
        sign: Option<String>,
        /// An extension package's entry (or directory) to run on top of the
        /// app, as an installed one runs (repeatable): built and served with
        /// the app, the app reloaded when it changes. The app declares the
        /// API it offers (`nsh.json` `"extensions"`).
        #[arg(long = "extension", value_name = "ENTRY")]
        extensions: Vec<PathBuf>,
        /// Apply each build as soon as it is ready, as hot reload did
        /// before the update prompt: desktop hosts then show no "Update
        /// ready · Reload" and a change to the app's Rust code restarts the
        /// app at once. Off by default, so typing in a form or editing
        /// alongside an agent is not interrupted; Cmd+R (Ctrl+R) applies a
        /// waiting build either way.
        #[arg(
            long,
            env = "NSH_AUTO_RELOAD",
            value_parser = clap::builder::BoolishValueParser::new()
        )]
        auto_reload: bool,
    },
    /// Create a signing key: `<name>.secret` (keep it offline for a root)
    /// and `<name>.pub` (what apps trust, for a root).
    Keygen {
        /// Path and name of the key files, e.g. `keys/root`.
        name: PathBuf,
    },
    /// Upgrade this nsh itself to the latest release, or to the latest
    /// nightly build of `main` (`nsh upgrade nightly`), as `bun upgrade`
    /// upgrades Bun; it stays on the channel it was installed from unless
    /// one is named.
    Upgrade {
        /// `stable` (the releases) or `nightly` (every night `main` changes);
        /// default: the channel this nsh is on.
        #[arg(value_enum)]
        channel: Option<self_update::Channel>,
    },
    /// Add an nshm (NSH module) to the app in this directory (or the nearest
    /// one above it with `nsh.json`): a package of components, modules and
    /// classes for its Rust and TSX code, from crates.io (`nsh add
    /// acme-ui[@1.2]`), GitHub (`nsh add github:acme/ui[@^1.4]`), any Git
    /// URL or a directory (`nsh add --path ../ui`). Listed in `nsh.json`
    /// `"dependencies"` by package name, installed once in `~/.nsh/nshms`,
    /// the version it resolved to pinned in `nsh.lock`; `--features` turns
    /// on the modules of a crate that keeps them behind Cargo features (`nsh
    /// add nsh-extra --features camera`).
    Add {
        /// A crate name (with `@<version>`), `github:<owner>/<repo>` (with
        /// `@<version>`) or a Git repository URL.
        #[arg(required_unless_present = "path", conflicts_with = "path")]
        source: Option<String>,
        /// A local directory with the nshm.
        #[arg(long)]
        path: Option<String>,
        /// The tag to take from Git (default: its newest version tag, else
        /// its default branch).
        #[arg(long, conflicts_with_all = ["rev", "path"])]
        tag: Option<String>,
        /// The commit or branch to take from Git.
        #[arg(long, conflicts_with = "path")]
        rev: Option<String>,
        /// The crate's Cargo features to turn on, comma-separated or
        /// repeated (`--features camera,push`), besides those listed
        /// already.
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,
    },
    /// Download the crates the app's Rust builds take from crates.io and
    /// Git into `<app>/.nsh/vendor`, so later builds work with no network
    /// (`--offline`), as `cargo vendor` does.
    Vendor {
        /// The app's directory.
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Build, for `nsh run` on this machine, the app whose Rust is
    /// installed nshm only (what `nsh add` and `nsh upgrade` start in the
    /// background).
    #[command(hide = true)]
    Prebuild {
        /// The app's directory.
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Remove nshm from the app in this directory (or the nearest one above
    /// it): from `nsh.json` `"dependencies"`, `nsh.lock` and its crate's
    /// `[dependencies]`. Their installed copies stay in `~/.nsh/nshms`.
    Remove {
        /// The nshm, by package name.
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Update the app's nshm to the newest versions their requirements in
    /// `nsh.json` accept, and lock them in `nsh.lock` (all of them, or
    /// those named), as `cargo update` does. A requirement on nsh's own
    /// nshm (such as nsh-extra) that this nsh has outgrown is first raised
    /// to this nsh's version, as that is the only one to take; so are the
    /// app's own crates' requirements on nsh's crates (`nsh-core = "0.8"`
    /// becomes `"0.9"` with nsh 0.9) when no nshm are named, and their Git
    /// dependencies on nsh are moved to the revision this nsh was built from.
    Update {
        /// The nshm to update, by package name (default: all).
        names: Vec<String>,
    },
    /// Add, remove or list the runtimes installed beside this nsh: those
    /// of other platforms than this machine's (`android`, `ios`, `web`,
    /// `gpui`, `tui`), which a command that needs one also adds itself.
    Component {
        #[command(subcommand)]
        action: ComponentAction,
    },
    /// Keep a Rust nshm's API compatible across its releases: `record`
    /// writes its API record (`nsh-api/`), which it commits and publishes
    /// with the crate; `check` compares it with its last release's.
    Compat {
        #[command(subcommand)]
        action: CompatAction,
    },
    /// Write an app's update manifest (`latest.json`, signed with `--key`)
    /// from the archives `nsh package` made for each platform; publish them
    /// together.
    UpdateManifest {
        /// The archives named `<name>-<version>-<os>-<arch>.<ext>`.
        #[arg(required_unless_present_any = ["package", "links"])]
        archives: Vec<PathBuf>,
        /// A signed package of the app's code (`nsh publish`'s `.nshpkg`),
        /// which apps trusting its root (`updater.packages.roots`) run
        /// without a new app.
        #[arg(long)]
        package: Option<PathBuf>,
        /// The app's directory or entry, whose `nsh.json` has the id and version.
        #[arg(long, default_value = ".")]
        entry: PathBuf,
        /// The secret key (`nsh keygen`'s `.secret`) of the app's `updater.publicKey`.
        #[arg(long)]
        key: Option<PathBuf>,
        /// A text file with what changed; `<tag>=<file>` for another
        /// language, a BCP 47 tag such as `en`, `zh-TW` or `ja`, written
        /// beside the manifest as `notes.<tag>.md` (repeatable; the
        /// untagged one is needed with tagged ones).
        #[arg(long)]
        notes: Vec<String>,
        /// Where iOS or Android users get it: `ios=<url>`, `android=<url>` (repeatable).
        #[arg(long = "link")]
        links: Vec<String>,
        /// The previous release's archive of a platform (repeatable):
        /// writes a patch from it beside the manifest, which apps running
        /// that version download instead of the whole archive.
        #[arg(long)]
        previous: Vec<PathBuf>,
        /// An earlier signed package of the app (repeatable, with
        /// `--package`): writes a patch from it beside the manifest, which
        /// apps that have that package download instead of the whole one.
        #[arg(long, requires = "package")]
        previous_package: Vec<PathBuf>,
        /// Prefix of the archives' URLs (default: next to the manifest).
        /// On GitHub, the release's own `releases/download/<tag>`, so a
        /// newer release cannot move them.
        #[arg(long)]
        base_url: Option<String>,
        /// The directory the manifest is written to.
        #[arg(short, long, default_value = ".")]
        out: PathBuf,
    },
    /// Certify a release key with a root key, for some app ids and a time
    /// window; packages carry the certificate.
    Certify {
        /// The root's secret key (`.secret`).
        #[arg(long)]
        root: PathBuf,
        /// The release key's public key (`.pub`).
        #[arg(long)]
        key: PathBuf,
        /// App ids it may sign for: `*`, `com.example.*` or an id (repeatable).
        #[arg(long = "apps", required = true)]
        apps: Vec<String>,
        /// How long it may sign, from now.
        #[arg(long, default_value_t = 365)]
        days: u64,
        /// The certificate to write.
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Upload to a store, or build and sign a package (`.nshpkg`)
    /// for apps that embed nsh to verify and run. Metadata comes from
    /// `nsh.json` next to the entry, overridden by the flags below. Given a
    /// package instead of an app, signs it again with this key: only its
    /// certificate, signing time and signature change. `nsh publish ios` / `nsh publish android`
    /// uploads to a store instead.
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Publish {
        #[command(subcommand)]
        store: Option<PublishStore>,
        /// The entry module, the app's directory (default: the current one),
        /// whose `nsh.json` `"entry"` is the entry (default: its `App.tsx`),
        /// or a package (`.nshpkg`) to sign again.
        #[arg(default_value = ".")]
        entry: PathBuf,
        /// The release key's secret key (`.secret`).
        #[arg(long, required = true)]
        key: Option<PathBuf>,
        /// Its certificate (`nsh certify`).
        #[arg(long, required = true)]
        cert: Option<PathBuf>,
        /// The package to write (default: `.nsh/out/<id>-<build>.nshpkg`); a
        /// package signed again may name the one read.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// App id, e.g. `com.example.app`.
        #[arg(long)]
        id: Option<String>,
        /// Version, e.g. `1.2.0`.
        #[arg(long = "app-version")]
        version: Option<String>,
        /// Build number: must grow with every release.
        #[arg(long)]
        build: Option<u32>,
        /// Where the source map goes: into the package (devices report
        /// errors at app source positions), into a file next to it
        /// (`<package>.map`, for `nsh symbolicate`), or nowhere (default:
        /// into the package).
        #[arg(long, value_enum)]
        source_map: Option<sign::SourceMapOut>,
        /// Leave the line and column tables out of the bytecode: a smaller
        /// package whose error stacks have no positions.
        #[arg(long)]
        strip_debug: bool,
        /// The lowest runtime that runs the package, e.g. `0.2.0` (default:
        /// this CLI's version); older runtimes refuse it.
        #[arg(long, value_name = "VERSION")]
        min_runtime: Option<String>,
        /// Build an extension package of a host app instead of an app's
        /// package: the entry's default export is the `activate` the host
        /// calls with its API (`docs/dev/extensions.md`).
        #[arg(long)]
        extension: bool,
        /// The host app's id (default: `--app`'s).
        #[arg(long, requires = "extension", value_name = "APP_ID")]
        host: Option<String>,
        /// The host API the extension is built for, `MAJOR.MINOR` (default:
        /// what `--app` offers, its `nsh.json` `"extensions": { "api" }`).
        #[arg(long, requires = "extension", value_name = "MAJOR.MINOR")]
        api: Option<String>,
        /// The host app's directory: its crates' native modules stay
        /// imports of the extension, and it gives `--host` and `--api`.
        #[arg(long, requires = "extension", value_name = "DIR")]
        app: Option<PathBuf>,
    },
    /// Map the positions in a reported error stack (`bundle.js:LINE:COL`)
    /// to the app's sources, with a package's source map.
    Symbolicate {
        /// The source map (`<package>.map`, `bundle.js.map`) or a package
        /// (`.nshpkg`) that holds one.
        map: PathBuf,
        /// The error text (default: standard input).
        input: Option<PathBuf>,
    },
    /// Verify a package as an app trusting the given roots would (without
    /// roots: only its signature).
    Verify {
        /// The package (`.nshpkg`).
        package: PathBuf,
        /// A trusted root's public key (`.pub`; repeatable).
        #[arg(long)]
        root: Vec<PathBuf>,
        /// A revocation list to apply.
        #[arg(long)]
        revocations: Option<PathBuf>,
    },
    /// Sign a revocation list: release keys and packages that must not load
    /// any more.
    Revoke {
        /// The root's secret key (`.secret`).
        #[arg(long)]
        root: PathBuf,
        /// Keep the entries of this list (the last one published).
        #[arg(long)]
        extend: Option<PathBuf>,
        /// The list's number: higher than any published before (default
        /// with `--extend`: that list's plus one).
        #[arg(long)]
        sequence: Option<u64>,
        /// A release key id to revoke (repeatable; 16 hex digits, as `nsh
        /// keygen` prints it).
        #[arg(long = "key")]
        keys: Vec<String>,
        /// A package SHA-256 to revoke (repeatable; 64 hex digits, as `nsh
        /// verify` prints it).
        #[arg(long = "package")]
        packages: Vec<String>,
        /// The list to write.
        #[arg(short, long)]
        out: PathBuf,
    },
}

/// The stores `nsh publish` uploads to.
#[derive(Subcommand, Clone)]
enum PublishStore {
    /// Upload an App Store-signed IPA to App Store Connect, wait for
    /// processing, give it to TestFlight groups, prepare the App Store
    /// version and listing, and submit it for review with `--submit`.
    Ios(publish_ios::Args),
    /// Upload a Mac App Store package (`nsh package --target macos --format
    /// pkg`) to App Store Connect, wait for processing, give it to
    /// TestFlight groups, prepare the App Store version and listing, and
    /// submit it for review with `--submit`.
    Macos(publish_ios::Args),
    /// Report where a store has the app's newest release. Exits 0 live,
    /// 10 pending (processing or in review), 11 draft, 12 action needed.
    Status {
        #[command(subcommand)]
        store: StatusStore,
    },
    /// Check a store's credentials and the app's store config, read-only.
    Doctor {
        #[command(subcommand)]
        store: DoctorStore,
    },
    /// Upload an Android App Bundle (`.aab`) to a Google Play track
    /// (default: internal testing), or promote a release between tracks,
    /// with a service account's JSON key.
    Android(play::PublishArgs),
    /// Write or update the app's Flathub manifest for a release archive.
    Linux(linux_store::Args),
    /// Submit an MSIX package to the Microsoft Store.
    Windows(publish_windows::Args),
}

/// The stores `nsh publish status` reports on.
#[derive(Subcommand, Clone)]
enum StatusStore {
    /// App Store Connect.
    Ios(publish_ios::StatusArgs),
    /// App Store Connect, the Mac App Store.
    Macos(publish_ios::StatusArgs),
    /// Every Google Play track's releases, status and rollout.
    Android {
        #[command(flatten)]
        app: play::AppArgs,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// The app's version on Flathub against `nsh.json`'s. Exits 1 when
    /// they differ.
    Linux {
        /// The app's directory or entry.
        #[arg(long, default_value = ".")]
        entry: PathBuf,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// The app's latest Microsoft Store submission. Exits 0 published, 2
    /// in progress, 1 failed.
    Windows(publish_windows::StatusArgs),
}

/// The stores `nsh publish doctor` checks.
#[derive(Subcommand, Clone)]
enum DoctorStore {
    /// App Store Connect.
    Ios(publish_ios::DoctorArgs),
    /// App Store Connect, the Mac App Store.
    Macos(publish_ios::DoctorArgs),
    /// Google Play.
    Android {
        #[command(flatten)]
        app: play::AppArgs,
        /// The store directory (default: `store` in the app's directory).
        #[arg(long)]
        store: Option<PathBuf>,
    },
    /// Flathub: the metadata Flathub asks for, read-only.
    Linux {
        /// The app's directory or entry.
        #[arg(long, default_value = ".")]
        entry: PathBuf,
    },
    /// Microsoft Store: the package identity, the Store ID and the
    /// credentials.
    Windows(publish_windows::AppArgs),
}

/// Arguments of `nsh package`.
#[derive(Args, Clone)]
struct PackageArgs {
    /// The entry module, or the app's directory (default: the current one),
    /// whose `nsh.json` `"entry"` is the entry (default: its `App.tsx`).
    #[arg(default_value = ".")]
    entry: PathBuf,
    /// What to build for.
    #[arg(long, value_enum)]
    target: package::PackageTarget,
    /// Output directory.
    #[arg(short, long, default_value = ".nsh/out")]
    out: PathBuf,
    /// Display name.
    #[arg(long)]
    name: Option<String>,
    /// Bundle identifier or Android application ID, e.g. `com.example.app`.
    #[arg(long)]
    id: Option<String>,
    /// Version, e.g. `1.2.0`.
    #[arg(long = "app-version")]
    version: Option<String>,
    /// Build number.
    #[arg(long)]
    build: Option<u32>,
    /// App icon: an SVG, a square PNG (ideally 1024×1024), or an Icon Composer .icon on iOS and macOS.
    #[arg(long)]
    icon: Option<PathBuf>,
    /// Code signing identity for iOS devices or macOS packages, e.g.
    /// "Apple Development: …" or "Developer ID Application: …", or `-` to
    /// sign a macOS package ad hoc; without it iOS and macOS packages are
    /// unsigned (and a macOS one has no update archive). For a
    /// Windows MSIX package, a certificate (`.pfx`, its password in
    /// `NSH_WINDOWS_CERT_PASSWORD`) to sign it for installing outside the
    /// Store.
    #[arg(long)]
    sign: Option<String>,
    /// Provisioning profile for devices (`.mobileprovision`). Repeat it to
    /// give each app extension (`nsh.json` `ios.extensions`) its own: every
    /// bundle takes the profile for its identifier. macOS: the app's
    /// profile (`.provisionprofile`), embedded and granting the
    /// entitlements only a profile can, such as a Mac App Store profile for
    /// `--format pkg`.
    #[arg(long)]
    profile: Vec<PathBuf>,
    /// macOS `--format pkg`: the identity that signs the installer package,
    /// e.g. "3rd Party Mac Developer Installer: …".
    #[arg(long)]
    installer_sign: Option<String>,
    /// Android release keystore (default: the debug key).
    #[arg(long, requires = "key_alias")]
    keystore: Option<PathBuf>,
    /// Key alias in the keystore.
    #[arg(long)]
    key_alias: Option<String>,
    /// Keystore password (also `NSH_KEYSTORE_PASSWORD`).
    #[arg(long, env = "NSH_KEYSTORE_PASSWORD", hide_env_values = true)]
    keystore_password: Option<String>,
    /// Android ABIs of the APK, repeated or separated by commas (default:
    /// arm64-v8a and armeabi-v7a; with --run also the device's).
    #[arg(long, value_delimiter = ',', value_parser = crate::android::ABIS)]
    abi: Vec<String>,
    /// What to write: on Android an APK (installed directly) or an Android
    /// App Bundle (`aab`, uploaded to Google Play); on Linux also an
    /// AppImage (`appimage`), a Flatpak (`flatpak`), a Debian package
    /// (`deb`) or an RPM package (`rpm`); on Windows also an
    /// MSIX package (`msix`, the Microsoft Store), signed with `--sign
    /// <cert.pfx>` when given; on macOS also an installer package for the
    /// Mac App Store (`pkg`), which needs `--sign`, `--profile` and
    /// `--installer-sign`.
    #[arg(long, value_enum, default_value_t)]
    format: crate::android::Format,
    /// macOS: the processors the app runs on, `arm64` (Apple silicon),
    /// `x86_64` (Intel) or `universal` (both, in one executable). Default:
    /// this Mac's.
    #[arg(long, value_enum)]
    arch: Option<package::Arch>,
    /// Install and launch the app in the simulator or on the Android device
    /// afterwards (Linux, macOS, Windows: launch it; web: serve it on this
    /// machine at the address it prints).
    #[arg(long)]
    run: bool,
    /// With --run: the iOS simulator to run the app in (`ios-simulator`;
    /// name or UDID; default: a booted one, else the newest iPhone) or the
    /// Android device to install it on (its serial, as `adb devices` lists
    /// it; default: the one `ANDROID_SERIAL` names, else the first one).
    #[arg(long, value_name = "DEVICE")]
    device: Option<String>,
    /// Web: the http(s) URL the site's files are served from, a CDN
    /// (`https://cdn.example.com/app/`), as the page names them; `index.html`
    /// stays at the page's address. Default: next to the page, named
    /// relatively, so the site runs from any directory.
    #[arg(long, value_name = "URL", conflicts_with = "run")]
    asset_url: Option<String>,
    /// Web only (ignored for other targets): package nsh's runtime in its shared form, the same files for
    /// every app on this NSH version, so a site embedding several apps
    /// downloads it once. Each app can be packaged on its own (separate CI
    /// jobs); serve the runtime files from one place (`--asset-url`).
    /// Not for an app with Rust components or wasm-bindgen glue.
    #[arg(long)]
    shared_runtime: bool,
}

/// `nsh compat`'s actions.
#[derive(Subcommand, Clone)]
enum CompatAction {
    /// Write the API record of the Rust nshm in `dir` (`nsh-api/`): the
    /// TypeScript declarations apps build against, and the version that
    /// first offered each declaration and member (`nsh-api/since.txt`).
    Record {
        /// The nshm's crate (default: the current directory).
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// The Cargo features to describe it with, comma separated
        /// (default: all of its features, the API any app can link).
        #[arg(long, value_delimiter = ',')]
        features: Option<Vec<String>>,
    },
    /// Check the API record of the Rust nshm in `dir`: it is fresh (what
    /// `record` writes now), the published crate ships it, and it keeps
    /// the API of the last published version by NSH's compatibility rules
    /// within a compatible version line. Exits 0 when it does (or there is
    /// nothing to compare), 1 when it does not, 2 when no published version
    /// could be read.
    Check {
        /// The nshm's crate (default: the current directory).
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// The Cargo features to describe it with, as for `record`.
        #[arg(long, value_delimiter = ',')]
        features: Option<Vec<String>>,
        /// What to compare with: a published version (default: the
        /// highest at or below the crate's), or the directory of a crate.
        #[arg(long, value_name = "VERSION|PATH")]
        baseline: Option<String>,
        /// `json`: print the result as one JSON document on stdout, with
        /// stable codes, for CI.
        #[arg(long, value_enum, default_value_t)]
        format: check::Format,
    },
}

/// `nsh component`'s actions.
#[derive(Subcommand, Clone)]
enum ComponentAction {
    /// The components of this machine's release, installed or not.
    List,
    /// Download and install components of this nsh's release.
    Add {
        /// Their names (`nsh component list`).
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Remove installed components.
    Remove {
        /// Their names.
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Move each component out of this distribution into its release
    /// archive (the release workflow's).
    #[command(hide = true)]
    Pack {
        /// The directory the archives are written to.
        #[arg(long)]
        out: PathBuf,
    },
}

impl Command {
    /// Whether the command builds or runs an app, whose components are
    /// this executable's own ([`Self::entry_mut`]).
    fn runs_an_app(&self) -> bool {
        matches!(
            self,
            Command::Build { .. }
                | Command::Test { .. }
                | Command::Check { .. }
                | Command::Dev { .. }
                | Command::Run { .. }
                | Command::Publish { .. }
                | Command::Package(_)
        )
    }

    /// The entry argument of the commands that build an app.
    fn entry_mut(&mut self) -> Option<&mut PathBuf> {
        match self {
            Command::Build { entry, .. }
            | Command::Test { entry, .. }
            | Command::Check { entry, .. }
            | Command::Dev { entry, .. }
            | Command::Run { entry, .. }
            | Command::Publish { entry, .. } => Some(entry),
            Command::Package(args) => Some(&mut args.entry),
            Command::Init { .. }
            | Command::Keygen { .. }
            | Command::Upgrade { .. }
            | Command::Update { .. }
            | Command::Component { .. }
            | Command::Compat { .. }
            | Command::Add { .. }
            | Command::Prebuild { .. }
            | Command::Vendor { .. }
            | Command::Remove { .. }
            | Command::UpdateManifest { .. }
            | Command::Certify { .. }
            | Command::Verify { .. }
            | Command::Symbolicate { .. }
            | Command::Revoke { .. } => None,
        }
    }
}

/// Runs the command line; errors are printed.
fn main() -> ExitCode {
    #[cfg(unix)]
    raise_open_file_limit();
    // `--target` naming a platform outside NSH: its executable runs the
    // command (`platforms.rs`).
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(result) = platforms::dispatch(&args) {
        return result.unwrap_or_else(|e| {
            ui::init(false);
            ui::report(&e);
            ExitCode::FAILURE
        });
    }
    let cli = Cli::parse_from(args);
    ui::init(cli.verbose);
    logger::init();
    if cli.command.runs_an_app() {
        warn_of_stale_checkout();
    }
    let json_check = matches!(
        cli.command,
        Command::Check {
            format: check::Format::Json,
            ..
        }
    );
    if json_check {
        check::collect();
    }
    let mut command = cli.command;
    if cli.offline {
        let entry = command
            .entry_mut()
            .map(|e| e.clone())
            .unwrap_or_else(|| ".".into());
        let entry = entry::resolve(&entry).unwrap_or(entry);
        if let Err(e) = rust_app::go_offline(&nsh_bundler::app_dir::app_dir_of(&entry)) {
            ui::report(&e);
            return ExitCode::FAILURE;
        }
    }
    let result = run(command);
    // What a thread still holds (a test that timed out) is not dropped.
    headless::stop_all();
    if json_check {
        ui::exit_if_stopped();
        return check::finish(&result);
    }
    // A signal stopped the command (`ui::Stoppable`): it ends as the signal
    // would have, and what failed as it stopped (a tool it interrupted) is
    // no news.
    ui::exit_if_stopped();
    match result {
        Ok(code) => code,
        Err(e) => {
            ui::report(&e);
            ExitCode::FAILURE
        }
    }
}

/// Raises the soft limit on open files to the hard one, as far as the
/// system lets one process go. Bundling opens an app's modules in parallel
/// (thousands of them behind an icon package's barrel file), and the soft
/// limit a shell hands down can be as low as 256 (on macOS, for anything
/// started from a GUI terminal): with enough files open at once the bundle
/// fails with "Too many open files". The processes the command starts
/// inherit the raised limit. Where it cannot be raised, the command runs
/// with the limit it was given.
#[cfg(unix)]
fn raise_open_file_limit() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `getrlimit` only writes the limits into `limit`.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return;
    }
    let target = match max_files_per_process() {
        Some(max) => limit.rlim_max.min(max),
        None => limit.rlim_max,
    };
    if target > limit.rlim_cur {
        limit.rlim_cur = target;
        // SAFETY: `limit` is a valid `rlimit` whose soft limit is at most
        // its hard one.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) };
    }
}

/// What one process may open on macOS (`kern.maxfilesperproc`): its hard
/// limit is unlimited by default, and `setrlimit` refuses a soft limit above
/// this.
#[cfg(target_os = "macos")]
fn max_files_per_process() -> Option<libc::rlim_t> {
    let mut max: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is NUL-terminated, and `max` and `size` describe a
    // buffer of one `c_int`, the type of this value.
    let read = unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&raw mut max).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return None;
    }
    libc::rlim_t::try_from(max).ok().filter(|&max| max > 0)
}

/// Elsewhere the hard limit is what one process may open.
#[cfg(all(unix, not(target_os = "macos")))]
fn max_files_per_process() -> Option<libc::rlim_t> {
    None
}

/// Warns when the executable is older than the checkout it was built from:
/// the components of a TSX app are the CLI's own (`nsh/base` and the rest
/// of `nsh-*`), and an app that has none builds no crate, so a command
/// left behind runs the sources as they were built and nothing says so.
/// Only a build from a checkout knows a revision (the build script's
/// stamp), and only a checkout answers for its current one; anything else
/// (an installed build, no git) stays silent. The comparison is of the
/// committed revisions: sources edited without a commit leave `HEAD` where
/// it was, and the stamp cannot carry a worktree's dirt (it refreshes only
/// when cargo rebuilds the crate), so those stay silent too.
fn warn_of_stale_checkout() {
    const BUILT: &str = env!("NSH_GIT_SHA_FULL");
    let exe = std::env::current_exe().ok();
    let Some(dir) = exe.as_deref().and_then(checkout_of) else {
        return;
    };
    let Ok(output) = std::process::Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "HEAD"])
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let now = String::from_utf8_lossy(&output.stdout);
    let now = now.trim();
    if stale(BUILT, now) {
        ui::warn(format!(
            "this nsh was built from {} but its checkout is at {}: a TSX app's components are the CLI's own, so this command runs them as they were built; rebuild nsh-cli",
            &BUILT[..7],
            &now[..7]
        ));
    }
}

/// The checkout an executable was built from, when it runs out of a
/// `target` directory of one: the nearest ancestor holding `.git` and
/// `crates/nsh-cli`, as the build script judged its checkout.
fn checkout_of(exe: &Path) -> Option<&Path> {
    exe.ancestors()
        .skip(1)
        .find(|dir| dir.join(".git").exists() && dir.join("crates/nsh-cli").is_dir())
}

/// Whether a build of the revision `built` is behind the checkout at `now`:
/// both revisions name one (`unknown` is a build without a revision, as a
/// release archive's) and they differ.
fn stale(built: &str, now: &str) -> bool {
    let names_a_revision =
        |sha: &str| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit());
    !built.eq_ignore_ascii_case(now) && names_a_revision(built) && names_a_revision(now)
}

/// `--limits`' value ([`nsh_core::js::HostLimits::parse`]).
fn parse_limits(spec: &str) -> Result<nsh_core::js::HostLimits, String> {
    nsh_core::js::HostLimits::parse(spec)
}

/// Where the dev server of `nsh run` and `nsh dev` listens. `--server-only`
/// serves hosts started elsewhere, on other machines too; a host `nsh dev`
/// starts is on the network only as `nsh run` starts it; `--host` replaces
/// the address.
fn dev_listen(
    port: Option<u16>,
    target: run::Target,
    server_only: bool,
    host: Option<Ipv4Addr>,
) -> dev::Listen {
    let mut listen = dev::Listen::new(
        port.unwrap_or_default(),
        server_only || target.uses_network(),
    );
    if let Some(host) = host {
        listen.host = host;
    }
    listen
}

/// Owns the dev server's `port` for `entry`, or the first free one at
/// `host` (the address the server will listen on) when none was given.
fn acquire_port(
    entry: &Path,
    port: &mut Option<u16>,
    host: Ipv4Addr,
) -> anyhow::Result<Option<dev_port::Session>> {
    match port {
        Some(port) => dev_port::Session::acquire(*port, entry),
        None => {
            let (session, free) = dev_port::Session::acquire_free(entry, host)?;
            *port = Some(free);
            Ok(session)
        }
    }
}

/// Refuses `--limits` for an app of Rust only: they are its JS VM's, and it
/// runs no JS.
fn no_limits_for_rust(
    entry: &std::path::Path,
    limits: Option<nsh_core::js::HostLimits>,
) -> anyhow::Result<()> {
    if limits.is_some() && rust_app::is_root(entry) {
        anyhow::bail!(
            "--limits sets the limits of an app's JS VM, and an app of Rust only runs no JS"
        );
    }
    Ok(())
}

fn run(mut command: Command) -> anyhow::Result<ExitCode> {
    if let Command::Publish {
        store: Some(store), ..
    } = command
    {
        return match store {
            PublishStore::Ios(args) => publish_ios::publish(&args, apple::ApplePlatform::Ios),
            PublishStore::Macos(args) => publish_ios::publish(&args, apple::ApplePlatform::Macos),
            PublishStore::Status {
                store: StatusStore::Ios(args),
            } => {
                let code = publish_ios::print_status(&args, apple::ApplePlatform::Ios)?;
                std::process::exit(code)
            }
            PublishStore::Status {
                store: StatusStore::Macos(args),
            } => {
                let code = publish_ios::print_status(&args, apple::ApplePlatform::Macos)?;
                std::process::exit(code)
            }
            PublishStore::Status {
                store: StatusStore::Android { app, json },
            } => play::print_status(&app, json),
            PublishStore::Doctor {
                store: DoctorStore::Ios(args),
            } => publish_ios::doctor(&args, apple::ApplePlatform::Ios),
            PublishStore::Doctor {
                store: DoctorStore::Macos(args),
            } => publish_ios::doctor(&args, apple::ApplePlatform::Macos),
            PublishStore::Doctor {
                store: DoctorStore::Android { app, store },
            } => play::doctor(&app, store.as_deref()),
            PublishStore::Android(args) => play::publish(&args),
            PublishStore::Linux(args) => linux_store::publish(&args),
            PublishStore::Status {
                store: StatusStore::Linux { entry, json },
            } => linux_store::status(&entry, json),
            PublishStore::Doctor {
                store: DoctorStore::Linux { entry },
            } => linux_store::doctor(&entry),
            PublishStore::Windows(args) => publish_windows::publish(&args),
            PublishStore::Status {
                store: StatusStore::Windows(args),
            } => publish_windows::status(&args),
            PublishStore::Doctor {
                store: DoctorStore::Windows(app),
            } => publish_windows::doctor(&app),
        }
        .map(|()| ExitCode::SUCCESS);
    }
    // A package given to `nsh publish` has no app to resolve or build.
    if let Command::Publish {
        store: _,
        entry,
        key: Some(key),
        cert: Some(cert),
        out,
        id,
        version,
        build,
        source_map,
        strip_debug,
        min_runtime,
        extension,
        ..
    } = &command
        && sign::is_package(entry)
    {
        let build_flags = [
            ("--extension", *extension),
            ("--id", id.is_some()),
            ("--app-version", version.is_some()),
            ("--build", build.is_some()),
            ("--source-map", source_map.is_some()),
            ("--strip-debug", *strip_debug),
            ("--min-runtime", min_runtime.is_some()),
        ];
        if let Some((flag, _)) = build_flags.iter().find(|(_, given)| *given) {
            anyhow::bail!(
                "{flag} applies to a build: a package signed again keeps its contents as they are"
            );
        }
        return sign::resign(entry, key, cert, out.clone()).map(|()| ExitCode::SUCCESS);
    }
    let mut types = true;
    // The app a test's paths are part of.
    if let Command::Test {
        paths,
        entry,
        coverage,
        release,
        target,
        attach,
        ..
    } = &mut command
    {
        if *coverage {
            let conflicts = [
                ("--release", *release),
                ("--target", target.is_some()),
                ("--attach", attach.is_some()),
            ];
            if let Some((flag, _)) = conflicts.iter().find(|(_, set)| *set) {
                anyhow::bail!("--coverage cannot be used with {flag}");
            }
        }
        if paths.is_empty() {
            paths.push(PathBuf::from("."));
        }
        for path in paths.iter_mut() {
            *path = dunce::canonicalize(&*path).with_context(|| format!("{}", path.display()))?;
        }
        *entry = test::app_entry_for_paths(paths)?;
    }
    if let Some(entry) = command.entry_mut() {
        *entry = entry::resolve(entry)?;
        // A Rust app has no TypeScript to declare things for, unless it
        // keeps TypeScript tests (a `tsconfig.json` for them).
        types &= check::has_typescript(entry);
    }
    // Own the port across builds and restarts, until every host and forwarding
    // rule from this command has been cleaned up.
    let _port = match &mut command {
        Command::Dev {
            entry,
            port,
            server_only: true,
            ..
        } => {
            // Apps embedding the SDK keep a server's address in their code.
            let port = port.get_or_insert(nsh_dev::protocol::DEFAULT_PORT);
            dev_port::Session::acquire(*port, entry)?
        }
        // Without `--port`, the first port free where the server will listen.
        Command::Run {
            entry,
            port,
            target,
            ..
        } => {
            let host = dev_listen(None, *target, false, None).host;
            acquire_port(entry, port, host)?
        }
        Command::Dev {
            entry,
            port,
            target,
            host,
            server_only,
            ..
        } => {
            let host = dev_listen(None, *target, *server_only, *host).host;
            acquire_port(entry, port, host)?
        }
        _ => None,
    };
    // A Rust app (`nsh.json` "root") has no bundle: it is built, checked,
    // tested, run and packaged.
    let rust_command = matches!(
        command,
        Command::Build { .. }
            | Command::Check { .. }
            | Command::Test { .. }
            | Command::Package(_)
            | Command::Run { .. }
            | Command::Dev {
                server_only: false,
                ..
            }
    );
    // An app written for other NSH versions says so before anything else
    // fails on what this one lacks.
    if let Some(entry) = command.entry_mut() {
        package::check_nsh_version(entry)?;
    }
    // `nsh check` runs no bundle, host or runner, so nothing else it does
    // reads the manifest: what the other commands warn of as they read it
    // (`read_config`), it says before the type check calls the app fine.
    // A Rust app's manifest is its describing's (`root_config`), which
    // refuses what it does not know.
    if let Command::Check { entry, .. } = &command {
        if !rust_app::is_root(entry) {
            package::read_config(entry)?;
        }
        check::warn_locales(entry);
        check::warn_fs_roots(entry);
        check::warn_jsx(entry);
    }
    if let Some(entry) = command.entry_mut()
        && rust_app::is_root(entry)
        && !rust_command
    {
        anyhow::bail!(
            "{} declares a Rust app (\"root\"): it is built with `nsh build`, checked with `nsh check`, \
             tested with `nsh test`, run with `nsh run` and packaged with `nsh package`; the other \
             commands take a TSX entry",
            ui::path(entry)
        );
    }
    // Only commands that also build a `dev` program for this machine
    // (the headless runner, this machine's development host, or a Rust
    // app's debug runner) share one build with the describing program;
    // the others (`nsh build`, `nsh check`, `nsh package`, whose runners
    // use `runner` rather than `dev`, or a host for another target)
    // build only the describing program (with `DESCRIBE_PROFILE`).
    let unify = shares_dev_build(&command);
    // A Rust app's root reports what the package names and versions it.
    if let Command::Package(args) = &command {
        rust_app::set_package_identity(rust_app::PackageIdentity {
            id: args.id.clone(),
            name: args.name.clone(),
            version: args.version.clone(),
            build: args.build,
        });
    }
    // The target whose hosts or runtime the command builds: an nshm the
    // app lists for other targets only (`"targets"`) is not linked. A
    // command for every target (a check, a bundle, an over-the-air
    // package, a dev server for hosts started elsewhere) links every one.
    let target = match &command {
        Command::Test { target, .. } => Some(target.unwrap_or_else(run::Target::native).os()),
        Command::Run { target, .. }
        | Command::Dev {
            target,
            server_only: false,
            ..
        } => Some(target.os()),
        Command::Package(args) => args.target.asset_target(),
        _ => None,
    };
    // An extension's native modules are its host's: the crates of the app
    // `--app` names describe them.
    let host = match &command {
        Command::Publish {
            extension: true,
            app: Some(dir),
            ..
        } => Some(entry::resolve(dir).with_context(|| format!("--app {}", dir.display()))?),
        _ => None,
    };
    let app = match command.entry_mut() {
        Some(entry) => rust_app::of(host.as_deref().unwrap_or(entry), unify, target)?,
        None => None,
    };
    // `.nsh/types` declare the app's modules as every target has them: a
    // command that leaves some out keeps the ones written before.
    if types && let Some(entry) = command.entry_mut() {
        types = nshm::left_out(entry, target)?.is_empty();
    }
    let Some(app) = app else {
        if let Some(entry) = command.entry_mut() {
            if rust_app::is_root(entry) {
                anyhow::bail!("nsh.json: \"root\" needs \"rust\", the path of the app's crate");
            }
            if types {
                init::write_types_for(entry);
            }
        }
        return dispatch(command);
    };
    // An app with Rust crates of its own: described by the program built
    // from them, its hosts built with them. A development session ends
    // when its Rust code changes, and starts again with it built anew.
    rust_app::set_current(app.clone());
    // Its crates are checked with cargo before anything is described from
    // them: their errors are cargo's own. A Rust app without TypeScript
    // has nothing else to check.
    if let Command::Check { entry, .. } = &command {
        check::cargo_check(&app)?;
        if !check::has_typescript(entry) {
            return Ok(ExitCode::SUCCESS);
        }
    }
    let mut restarted = false;
    loop {
        if ui::stop_requested() {
            return Ok(ExitCode::SUCCESS);
        }
        // A restart follows a change to the app's Rust, its `Cargo.toml`
        // among what a session watches: what its crates declare is read
        // anew, `ios.linkerArgs` and the `Info.plist` keys with it.
        module_meta::clear_cache();
        match app.describe() {
            Ok((sets, splits)) => set_app_sets(sets, splits),
            // Its build failed and waited for the next change already.
            Err(e) if e.downcast_ref::<rust_app::Restart>().is_some() => continue,
            // The code just saved does not describe: wait for the fix.
            Err(e) if restarted => {
                app.wait_after(&e)?;
                continue;
            }
            Err(e) => return Err(e),
        }
        if types && let Some(entry) = command.entry_mut() {
            init::write_types_for(entry);
        }
        match dispatch(command.clone()) {
            Err(e) if e.downcast_ref::<rust_app::Restart>().is_some() && !ui::stop_requested() => {
                restarted = true;
                rust_app::set_restarted();
                ui::note("the app's Rust code changed: building it again");
            }
            result => return result,
        }
    }
}

fn shares_dev_build(command: &Command) -> bool {
    let here = |target: run::Target| target == run::Target::native() && target != run::Target::Web;
    match command {
        Command::Test { .. } => true,
        Command::Run { target, .. } => here(*target),
        Command::Dev {
            target,
            server_only: false,
            ..
        } => here(*target),
        _ => false,
    }
}

fn dispatch(command: Command) -> anyhow::Result<ExitCode> {
    match command {
        Command::Init {
            dir,
            name,
            template,
            nsh_source,
        } => {
            let template = match template {
                Some(template) => template,
                None => init::Template::ask()?,
            };
            init::init(&dir, name, template, nsh_source.as_deref())
        }
        Command::Build {
            entry,
            out,
            release,
            split,
        } => {
            check::advise(&entry);
            build::build(&entry, &out, release, split)
        }
        Command::Check {
            entry, tsc, args, ..
        } => {
            check::warn_nshm_api(&entry)?;
            check::check(&entry, tsc.as_deref(), &args)
        }
        Command::Test {
            paths,
            entry,
            filter,
            only_failed,
            bail,
            retry,
            changed,
            release,
            coverage,
            trace,
            fps,
            reporter,
            junit,
            jobs,
            target,
            browser,
            web_host,
            device,
            sign,
            profile,
            display,
            foreground,
            headless,
            attach,
        } => {
            ios_device::set_signing(sign, profile);
            return test::test(
                &paths,
                &entry,
                filter,
                only_failed,
                bail,
                retry,
                changed,
                release,
                coverage,
                trace,
                fps,
                reporter,
                junit.as_deref(),
                jobs,
                target,
                browser.as_deref(),
                web_host,
                device.as_deref(),
                display.map(|n| n as usize),
                foreground,
                headless,
                attach,
            );
        }
        Command::Dev {
            entry,
            port,
            host,
            release,
            limits,
            target,
            device,
            server_only,
            auto_reload,
        } => {
            no_limits_for_rust(&entry, limits)?;
            dev::set_auto_reload(auto_reload);
            let listen = dev_listen(port, target, server_only, host);
            if server_only {
                let session = dev::DevSession::start(&entry, listen, release, limits, None)?;
                session.print_urls();
                session.watch(|| Ok(false))
            } else {
                run::run(
                    &entry,
                    listen,
                    release,
                    run::HostFlags {
                        app_args: Vec::new(),
                        limits,
                        trace: false,
                        fps: false,
                        points_per_cell: None,
                        sign: None,
                    },
                    target,
                    device.as_deref(),
                    run::HostWindow::default(),
                )
            }
        }
        Command::Package(args) => {
            let PackageArgs {
                entry,
                target,
                out,
                name,
                id,
                version,
                build,
                icon,
                sign,
                profile,
                installer_sign,
                keystore,
                key_alias,
                keystore_password,
                abi,
                format,
                arch,
                run,
                device,
                asset_url,
                shared_runtime,
            } = *args;
            check::advise(&entry);
            let mut config = package::read_config(&entry)?;
            config.name = name.or(config.name);
            config.version = version.or(config.version);
            config.build = build.or(config.build);
            config.icon = icon.map(package::AppIcon::All).or(config.icon);
            package::package(package::PackageOptions {
                entry: &entry,
                target,
                out: &out,
                config,
                id: id.as_deref(),
                sign: sign.as_deref(),
                profiles: &profile,
                installer_sign: installer_sign.as_deref(),
                keystore: keystore.as_deref().map(|k| {
                    (
                        k,
                        key_alias.as_deref().unwrap_or_default(),
                        keystore_password.as_deref().unwrap_or_default(),
                    )
                }),
                abis: &abi,
                format,
                arch,
                run,
                device: device.as_deref(),
                asset_url: asset_url.as_deref(),
                shared_runtime,
                development: false,
            })
        }
        Command::Run {
            app_args,
            entry,
            port,
            release,
            limits,
            trace,
            fps,
            target,
            device,
            name,
            size,
            display,
            background,
            headless,
            points_per_cell,
            sign,
            profile,
            extensions,
            auto_reload,
        } => {
            no_limits_for_rust(&entry, limits)?;
            if target == run::Target::Ios {
                ios_device::set_signing(sign.clone(), profile);
            }
            dev::set_auto_reload(auto_reload);
            extension::set_dev_entries(
                extensions
                    .iter()
                    .map(|e| entry::resolve(e))
                    .collect::<anyhow::Result<_>>()?,
            );
            run::run(
                &entry,
                dev_listen(port, target, false, None),
                release,
                run::HostFlags {
                    app_args,
                    limits,
                    trace,
                    fps,
                    points_per_cell,
                    sign,
                },
                target,
                device.as_deref(),
                run::HostWindow {
                    name: name.as_deref(),
                    size: size.as_deref(),
                    display: display.map(|n| n as usize),
                    background,
                    headless,
                },
            )
        }
        Command::Keygen { name } => sign::keygen(&name),
        Command::Upgrade { channel } => self_update::update(channel),
        Command::Add {
            source,
            path,
            tag,
            rev,
            features,
        } => nshm::add(
            &std::env::current_dir()?,
            nshm::Added::parse(source, path, tag, rev, features)?,
        ),
        Command::Prebuild { dir } => rust_app::prebuild_shared(&dir),
        Command::Vendor { dir } => match rust_app::of(&entry::resolve(&dir)?, false, None)? {
            Some(app) => app.vendor().map(drop),
            None => {
                ui::done("the app has no Rust crates: nothing to vendor");
                Ok(())
            }
        },
        Command::Remove { names } => nshm::remove(&std::env::current_dir()?, &names),
        Command::Update { names } => nshm::update(&std::env::current_dir()?, &names),
        Command::Component { action } => match action {
            ComponentAction::List => component::list(),
            ComponentAction::Add { names } => component::add_named(&names),
            ComponentAction::Remove { names } => component::remove_named(&names),
            ComponentAction::Pack { out } => component::pack(&out),
        },
        Command::Compat { action } => match action {
            CompatAction::Record { dir, features } => compat::record(&dir, features),
            CompatAction::Check {
                dir,
                features,
                baseline,
                format,
            } => return compat::check(&dir, features, baseline.as_deref(), format),
        },
        Command::UpdateManifest {
            archives,
            package,
            entry,
            key,
            notes,
            links,
            previous,
            previous_package,
            base_url,
            out,
        } => updater::manifest(updater::ManifestOptions {
            archives: &archives,
            package: package.as_deref(),
            entry: &entry,
            key: key.as_deref(),
            notes: &notes,
            links: &links,
            previous: &previous,
            previous_packages: &previous_package,
            base_url: base_url.as_deref(),
            out: &out,
        }),
        Command::Certify {
            root,
            key,
            apps,
            days,
            out,
        } => sign::certify_key(&root, &key, &apps, days, &out),
        Command::Publish {
            store: _,
            entry,
            key,
            cert,
            out,
            id,
            version,
            build,
            source_map,
            strip_debug,
            min_runtime,
            extension,
            host,
            api,
            app,
        } => {
            let mut config = package::read_config(&entry)?;
            config.id = id.or(config.id);
            config.version = version.or(config.version);
            config.build = build.or(config.build);
            config.min_runtime = min_runtime.or(config.min_runtime);
            let (Some(key), Some(cert)) = (key, cert) else {
                anyhow::bail!("nsh publish needs --key and --cert");
            };
            sign::publish(sign::PublishOptions {
                entry: &entry,
                key: &key,
                cert: &cert,
                out,
                config,
                source_map: source_map.unwrap_or(sign::SourceMapOut::Package),
                strip_debug,
                extension: extension.then_some(extension::HostArgs { host, api, app }),
            })
        }
        Command::Symbolicate { map, input } => sign::symbolicate(&map, input.as_deref()),
        Command::Verify {
            package,
            root,
            revocations,
        } => sign::verify(&package, &root, revocations.as_deref()),
        Command::Revoke {
            root,
            extend,
            sequence,
            keys,
            packages,
            out,
        } => sign::revoke_list(&root, extend.as_deref(), sequence, &keys, &packages, &out),
    }?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod command_tests {
    use std::net::Ipv4Addr;

    use clap::Parser as _;

    use super::{Cli, Command, checkout_of, run::Target, stale};

    #[test]
    fn run_keeps_app_arguments_separate_from_host_options() {
        let cli = Cli::try_parse_from(["nsh", "run", "--", "--port", "a b", "", "--"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Run { app_args, port: None, entry, .. }
                if app_args == ["--port", "a b", "", "--"] && entry == std::path::Path::new(".")
        ));
    }

    #[test]
    fn extensions_publish_and_run_parse() {
        let signing = ["--key", "k.secret", "--cert", "k.cert"];
        let publish = |flags: &[&str]| {
            Cli::try_parse_from(
                ["nsh", "publish", "Tools.tsx"]
                    .iter()
                    .chain(&signing)
                    .chain(flags),
            )
        };
        let cli = publish(&["--extension", "--host", "com.example.app", "--api", "1.2"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Publish {
                extension: true,
                host: Some(ref host),
                api: Some(ref api),
                app: None,
                ..
            } if host == "com.example.app" && api == "1.2"
        ));
        assert!(matches!(
            publish(&["--extension", "--app", "../app"])
                .unwrap()
                .command,
            Command::Publish {
                app: Some(_),
                host: None,
                ..
            }
        ));
        // The host's flags are an extension's.
        for flags in [
            &["--host", "com.example.app"][..],
            &["--api", "1.2"],
            &["--app", "."],
        ] {
            assert!(publish(flags).is_err(), "{flags:?}");
        }
        let cli = Cli::try_parse_from([
            "nsh",
            "run",
            "--extension",
            "../tools",
            "--extension",
            "../report/Report.tsx",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::Run { ref extensions, .. } if extensions.len() == 2
        ));
    }

    #[test]
    fn auto_reload_is_off_unless_asked_for() {
        let auto_reload = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Command::Run { auto_reload, .. } | Command::Dev { auto_reload, .. } => auto_reload,
            _ => unreachable!(),
        };
        // `NSH_AUTO_RELOAD` (read by clap) takes 1/0 as well as true/false.
        let from_env = std::env::var("NSH_AUTO_RELOAD").ok();
        let expected = matches!(from_env.as_deref(), Some("1" | "true" | "yes" | "on"));
        assert_eq!(auto_reload(&["nsh", "run"]), expected);
        assert_eq!(auto_reload(&["nsh", "dev"]), expected);
        assert!(auto_reload(&["nsh", "run", "--auto-reload"]));
        assert!(auto_reload(&[
            "nsh",
            "dev",
            "--auto-reload",
            "--server-only"
        ]));
    }

    #[test]
    fn publish_macos_and_the_mac_app_store_package_parse() {
        let cli = Cli::try_parse_from(["nsh", "publish", "macos", "App.pkg", "--submit"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Publish {
                store: Some(super::PublishStore::Macos(_)),
                ..
            }
        ));
        let cli = Cli::try_parse_from(["nsh", "publish", "status", "macos"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Publish {
                store: Some(super::PublishStore::Status {
                    store: super::StatusStore::Macos(_)
                }),
                ..
            }
        ));
        let cli = Cli::try_parse_from(["nsh", "publish", "doctor", "macos"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Publish {
                store: Some(super::PublishStore::Doctor {
                    store: super::DoctorStore::Macos(_)
                }),
                ..
            }
        ));
        // An entry directory named `macos` is told apart by its path.
        let cli = Cli::try_parse_from([
            "nsh",
            "publish",
            "./macos",
            "--key",
            "key.secret",
            "--cert",
            "key.cert",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::Publish { store: None, .. }));
        assert!(
            Cli::try_parse_from([
                "nsh",
                "package",
                "--target",
                "macos",
                "--format",
                "pkg",
                "--sign",
                "Apple Distribution: Example",
                "--profile",
                "App.provisionprofile",
                "--installer-sign",
                "3rd Party Mac Developer Installer: Example",
            ])
            .is_ok()
        );
    }

    #[test]
    fn publish_ios_and_package_signing_have_separate_arguments() {
        let cli = Cli::try_parse_from([
            "nsh",
            "publish",
            "ios",
            "app.ipa",
            "--app-id",
            "123",
            "--issuer-id",
            "issuer",
            "--key-id",
            "KEY123",
            "--private-key",
            "key.p8",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::Publish {
                store: Some(super::PublishStore::Ios(_)),
                ..
            }
        ));
        assert!(Cli::try_parse_from(["nsh", "publish"]).is_err());
        for entry in [".", "./ios", "app.nshpkg"] {
            let cli = Cli::try_parse_from([
                "nsh",
                "publish",
                entry,
                "--key",
                "key.secret",
                "--cert",
                "key.cert",
            ])
            .unwrap();
            assert!(matches!(cli.command, Command::Publish { store: None, .. }));
        }
        assert!(
            Cli::try_parse_from([
                "nsh",
                "publish",
                "ios",
                "app.ipa",
                "--key",
                "key.secret",
                "--cert",
                "key.cert"
            ])
            .is_err()
        );
    }

    /// An iOS package takes a profile for the app and one for each of its
    /// extensions.
    #[test]
    fn ios_packages_take_several_profiles() {
        let cli = Cli::try_parse_from([
            "nsh",
            "package",
            "--target",
            "ios",
            "--profile",
            "app.mobileprovision",
            "--profile",
            "widget.mobileprovision",
        ])
        .unwrap();
        let Command::Package(args) = cli.command else {
            panic!("not a package command");
        };
        assert_eq!(
            args.profile,
            [
                std::path::PathBuf::from("app.mobileprovision"),
                "widget.mobileprovision".into()
            ]
        );
    }

    /// Signing a package again changes no contents, so a flag that shapes a
    /// build is refused rather than ignored, before any file is read.
    #[test]
    fn publishing_a_package_refuses_the_flags_of_a_build() {
        for (flag, args) in [
            ("--id", &["--id", "a.b"][..]),
            ("--app-version", &["--app-version", "2.0.0"]),
            ("--build", &["--build", "2"]),
            ("--source-map", &["--source-map", "package"]),
            ("--strip-debug", &["--strip-debug"]),
            ("--min-runtime", &["--min-runtime", "0.2.0"]),
        ] {
            let mut line = vec!["nsh", "publish", "a.nshpkg", "--key", "k", "--cert", "c"];
            line.extend_from_slice(args);
            let error = super::run(Cli::try_parse_from(line).unwrap().command).unwrap_err();
            assert!(error.to_string().starts_with(flag), "{flag}: {error}");
        }
    }

    /// `nsh publish android` is a store upload and needs no signing key;
    /// `nsh publish` of an app still does.
    #[test]
    fn publish_android_is_a_store_upload() {
        let cli = Cli::try_parse_from(["nsh", "publish", "android", "app.aab", "--draft"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Publish { store: Some(super::PublishStore::Android(ref args)), .. }
                if args.draft && args.bundle.as_deref() == Some(std::path::Path::new("app.aab"))
                    && args.track == "internal"
        ));
        let cli = Cli::try_parse_from([
            "nsh",
            "publish",
            "android",
            "--from",
            "beta",
            "--track",
            "production",
            "--rollout",
            "0.1",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::Publish { store: Some(super::PublishStore::Android(ref args)), .. }
                if args.bundle.is_none() && args.from.as_deref() == Some("beta")
                    && args.rollout == Some(0.1)
        ));
        assert!(Cli::try_parse_from(["nsh", "publish", "android"]).is_err());
        assert!(
            Cli::try_parse_from(["nsh", "publish", "android", "a.aab", "--from", "beta"]).is_err()
        );
        assert!(
            Cli::try_parse_from([
                "nsh", "publish", "android", "a.aab", "--draft", "--status", "halted"
            ])
            .is_err()
        );
        let cli = Cli::try_parse_from(["nsh", "publish", "status", "android", "--json"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Publish {
                store: Some(super::PublishStore::Status {
                    store: super::StatusStore::Android { json: true, .. },
                }),
                ..
            }
        ));
        assert!(Cli::try_parse_from(["nsh", "publish", "doctor", "android"]).is_ok());
        assert!(Cli::try_parse_from(["nsh", "publish", "status", "linux", "--json"]).is_ok());
        assert!(Cli::try_parse_from(["nsh", "publish", "doctor", "linux"]).is_ok());
        assert!(Cli::try_parse_from(["nsh", "publish", "linux", "a.tar.gz"]).is_ok());
        assert!(Cli::try_parse_from(["nsh", "publish", "windows", "a.msix"]).is_ok());
        assert!(Cli::try_parse_from(["nsh", "publish", "status", "windows", "--json"]).is_ok());
        assert!(Cli::try_parse_from(["nsh", "publish", "doctor", "windows"]).is_ok());
        assert!(Cli::try_parse_from(["nsh", "publish", "."]).is_err());
        assert!(Cli::try_parse_from(["nsh", "publish", "android", "a.aab", "--key", "k"]).is_err());
    }

    #[test]
    fn version_includes_the_source_revision() {
        for flag in ["-V", "--version"] {
            let error = Cli::try_parse_from(["nsh", flag])
                .err()
                .expect("version exits");
            assert_eq!(error.kind(), clap::error::ErrorKind::DisplayVersion);
            let text = error.to_string();
            let prefix = format!("nsh {} ({}", env!("CARGO_PKG_VERSION"), env!("NSH_GIT_SHA"));
            let rest = text.strip_prefix(&prefix).expect("version and revision");
            if env!("NSH_CHANNEL") == "nightly" {
                // ` nightly YYYY-MM-DD)`: the date it was built.
                let date = rest
                    .strip_prefix(" nightly ")
                    .and_then(|r| r.strip_suffix(")\n"))
                    .expect("nightly build date");
                assert!(
                    date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-'
                );
            } else {
                assert_eq!(rest, ")\n");
            }
        }
    }

    #[test]
    fn generated_outputs_default_to_the_project_cache() {
        let cli = Cli::try_parse_from(["nsh", "build"]).unwrap();
        assert!(
            matches!(cli.command, Command::Build { out, .. } if out == std::path::Path::new(".nsh/out"))
        );
        let cli = Cli::try_parse_from(["nsh", "package", "--target", "web"]).unwrap();
        assert!(
            matches!(cli.command, Command::Package(args) if args.out == std::path::Path::new(".nsh/out"))
        );
        let cli = Cli::try_parse_from(["nsh", "build", "--out", "custom"]).unwrap();
        assert!(
            matches!(cli.command, Command::Build { out, .. } if out == std::path::Path::new("custom"))
        );
    }

    #[test]
    fn macos_packages_name_their_processors() {
        use super::package::Arch;
        let arch = |args: &[&str]| {
            let mut line = vec!["nsh", "package", "--target", "macos"];
            line.extend_from_slice(args);
            match Cli::try_parse_from(line).map(|cli| cli.command) {
                Ok(Command::Package(args)) => Ok(args.arch),
                Ok(_) => panic!("expected nsh package"),
                Err(e) => Err(e),
            }
        };
        assert_eq!(arch(&[]).unwrap(), None);
        for (value, expected) in [
            ("arm64", Arch::Arm64),
            ("aarch64", Arch::Arm64),
            ("x86_64", Arch::X86_64),
            ("universal", Arch::Universal),
        ] {
            assert_eq!(arch(&["--arch", value]).unwrap(), Some(expected), "{value}");
        }
        for value in ["x86-64", "i386", "x86_64-apple-darwin"] {
            assert!(arch(&["--arch", value]).is_err(), "{value}");
        }
        let cli = Cli::try_parse_from([
            "nsh",
            "package",
            "--target",
            "macos",
            "--sign",
            "Developer ID Application: Example Inc (ABCDE12345)",
        ])
        .unwrap();
        let Command::Package(args) = cli.command else {
            panic!("expected nsh package");
        };
        assert_eq!(
            args.sign.as_deref(),
            Some("Developer ID Application: Example Inc (ABCDE12345)")
        );
    }

    #[test]
    fn dev_and_run_default_to_this_systems_desktop_host() {
        let expected = if cfg!(target_os = "macos") {
            Target::Macos
        } else if cfg!(target_os = "linux") {
            Target::Linux
        } else if cfg!(windows) {
            Target::Windows
        } else {
            Target::Web
        };
        for command in ["dev", "run"] {
            let cli = Cli::try_parse_from(["nsh", command]).unwrap();
            let target = match cli.command {
                Command::Dev {
                    target,
                    server_only: false,
                    ..
                }
                | Command::Run { target, .. } => target,
                _ => panic!("expected a host command"),
            };
            assert_eq!(target, expected);
        }
    }

    #[test]
    fn run_and_package_take_the_same_signing_identity() {
        let identity = "Apple Development: Jane Doe (ABCDE12345)";
        let cli = Cli::try_parse_from(["nsh", "run", "--sign", identity]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Run { sign: Some(ref sign), .. } if sign == identity
        ));
        let cli = Cli::try_parse_from(["nsh", "run"]).unwrap();
        assert!(matches!(cli.command, Command::Run { sign: None, .. }));
        let cli = Cli::try_parse_from(["nsh", "package", "--target", "macos", "--sign", identity])
            .unwrap();
        assert!(matches!(
            cli.command,
            Command::Package(ref args) if args.sign.as_deref() == Some(identity)
        ));
    }

    #[test]
    fn mobile_hosts_are_selected_explicitly() {
        for command in ["dev", "run"] {
            for (value, expected) in [("ios", Target::Ios), ("android", Target::Android)] {
                let cli = Cli::try_parse_from(["nsh", command, "--target", value]).unwrap();
                let target = match cli.command {
                    Command::Dev { target, .. } | Command::Run { target, .. } => target,
                    _ => panic!("expected a host command"),
                };
                assert_eq!(target, expected);
            }
        }
    }

    #[test]
    fn dev_accepts_an_explicit_bind_address() {
        let cli =
            Cli::try_parse_from(["nsh", "dev", "--server-only", "--host", "127.0.0.1"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Dev {
                host: Some(Ipv4Addr::LOCALHOST),
                ..
            }
        ));
    }

    #[test]
    fn dev_can_serve_hosts_started_separately() {
        let cli = Cli::try_parse_from(["nsh", "dev", "--server-only"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Dev {
                server_only: true,
                ..
            }
        ));
        assert!(Cli::try_parse_from(["nsh", "dev", "--server-only", "--target", "ios"]).is_err());
    }

    #[test]
    fn test_accepts_changed_flag() {
        let bare = Cli::try_parse_from(["nsh", "test", "--changed"]).unwrap();
        assert!(matches!(
            bare.command,
            Command::Test {
                changed: Some(None),
                ..
            }
        ));
        let with_base = Cli::try_parse_from(["nsh", "test", "--changed", "origin/main"]).unwrap();
        assert!(matches!(
            with_base.command,
            Command::Test {
                changed: Some(Some(ref base)),
                ..
            } if base == "origin/main"
        ));
        let with_path_and_base =
            Cli::try_parse_from(["nsh", "test", "examples/gallery", "--changed=HEAD~1"]).unwrap();
        assert!(matches!(
            with_path_and_base.command,
            Command::Test {
                ref paths,
                changed: Some(Some(ref base)),
                ..
            } if paths == &[std::path::PathBuf::from("examples/gallery")] && base == "HEAD~1"
        ));
    }

    #[test]
    fn test_accepts_multi_path_filter_bail_retry_and_only_failed() {
        use std::path::PathBuf;

        let default = Cli::try_parse_from(["nsh", "test"]).unwrap();
        assert!(matches!(
            default.command,
            Command::Test {
                ref paths,
                ref filter,
                only_failed: false,
                bail: None,
                retry: 0,
                ..
            } if paths == &[PathBuf::from(".")] && filter.is_empty()
        ));

        let multi =
            Cli::try_parse_from(["nsh", "test", "a.test.tsx", "b.test.ts", "tests"]).unwrap();
        assert!(matches!(
            multi.command,
            Command::Test { ref paths, .. }
                if paths == &[
                    PathBuf::from("a.test.tsx"),
                    PathBuf::from("b.test.ts"),
                    PathBuf::from("tests"),
                ]
        ));

        let filters = Cli::try_parse_from([
            "nsh",
            "test",
            "--filter",
            "cart",
            "--filter",
            "/^checkout/i",
            "a.test.ts",
            "b.test.ts",
        ])
        .unwrap();
        assert!(matches!(
            filters.command,
            Command::Test {
                ref paths,
                ref filter,
                ..
            } if filter == &["cart", "/^checkout/i"]
                && paths == &[PathBuf::from("a.test.ts"), PathBuf::from("b.test.ts")]
        ));

        let bare_bail = Cli::try_parse_from(["nsh", "test", "--bail"]).unwrap();
        assert!(matches!(
            bare_bail.command,
            Command::Test { bail: Some(n), .. } if n.get() == 1
        ));

        let bail_n_with_paths =
            Cli::try_parse_from(["nsh", "test", "--bail", "3", "a.test.ts", "b.test.ts"]).unwrap();
        assert!(matches!(
            bail_n_with_paths.command,
            Command::Test {
                ref paths,
                bail: Some(n),
                ..
            } if n.get() == 3
                && paths == &[PathBuf::from("a.test.ts"), PathBuf::from("b.test.ts")]
        ));

        let bail_eq = Cli::try_parse_from(["nsh", "test", "--bail=2", "a.test.ts"]).unwrap();
        assert!(matches!(
            bail_eq.command,
            Command::Test {
                ref paths,
                bail: Some(n),
                ..
            } if n.get() == 2 && paths == &[PathBuf::from("a.test.ts")]
        ));

        let paths_then_bail =
            Cli::try_parse_from(["nsh", "test", "a.test.ts", "b.test.ts", "--bail"]).unwrap();
        assert!(matches!(
            paths_then_bail.command,
            Command::Test {
                ref paths,
                bail: Some(n),
                ..
            } if n.get() == 1
                && paths == &[PathBuf::from("a.test.ts"), PathBuf::from("b.test.ts")]
        ));

        let bail_double_dash =
            Cli::try_parse_from(["nsh", "test", "--bail", "--", "a.test.ts"]).unwrap();
        assert!(matches!(
            bail_double_dash.command,
            Command::Test {
                ref paths,
                bail: Some(n),
                ..
            } if n.get() == 1 && paths == &[PathBuf::from("a.test.ts")]
        ));

        assert!(Cli::try_parse_from(["nsh", "test", "--bail", "0"]).is_err());

        let combined = Cli::try_parse_from([
            "nsh",
            "test",
            "tests/a.test.ts",
            "tests/b.test.ts",
            "--filter",
            "adds",
            "--filter",
            "removes",
            "--only-failed",
            "--retry",
            "2",
            "--bail=2",
            "--changed=origin/main",
        ])
        .unwrap();
        assert!(matches!(
            combined.command,
            Command::Test {
                ref paths,
                ref filter,
                only_failed: true,
                bail: Some(n),
                retry: 2,
                changed: Some(Some(ref base)),
                ..
            } if paths == &[PathBuf::from("tests/a.test.ts"), PathBuf::from("tests/b.test.ts")]
                && filter == &["adds", "removes"]
                && n.get() == 2
                && base == "origin/main"
        ));
    }

    #[test]
    fn test_accepts_reporter_flag() {
        let default = Cli::try_parse_from(["nsh", "test"]).unwrap();
        assert!(matches!(
            default.command,
            Command::Test {
                reporter: crate::test::Reporter::Default,
                ..
            }
        ));
        let json = Cli::try_parse_from(["nsh", "test", "--reporter", "json"]).unwrap();
        assert!(matches!(
            json.command,
            Command::Test {
                reporter: crate::test::Reporter::Json,
                ..
            }
        ));
        assert!(Cli::try_parse_from(["nsh", "test", "--reporter", "unknown"]).is_err());
    }

    #[test]
    fn test_accepts_release_flag() {
        let default = Cli::try_parse_from(["nsh", "test"]).unwrap();
        assert!(matches!(
            default.command,
            Command::Test { release: false, .. }
        ));
        let release = Cli::try_parse_from(["nsh", "test", "--release"]).unwrap();
        assert!(matches!(
            release.command,
            Command::Test { release: true, .. }
        ));
        let targeted = Cli::try_parse_from([
            "nsh",
            "test",
            "App.test.tsx",
            "--release",
            "--target",
            "windows",
        ])
        .unwrap();
        assert!(matches!(
            targeted.command,
            Command::Test {
                release: true,
                target: Some(Target::Windows),
                ..
            }
        ));
    }

    #[test]
    fn packages_do_not_share_a_dev_build_with_describe() {
        for target in ["macos", "linux", "windows", "ios", "android", "web"] {
            let cli = Cli::try_parse_from(["nsh", "package", "--target", target]).unwrap();
            assert!(
                !super::shares_dev_build(&cli.command),
                "nsh package --target {target} builds with --profile runner, not dev"
            );
        }
        let test = Cli::try_parse_from(["nsh", "test"]).unwrap();
        assert!(super::shares_dev_build(&test.command));
        let dev = Cli::try_parse_from(["nsh", "dev"]).unwrap();
        assert!(super::shares_dev_build(&dev.command));
        let run = Cli::try_parse_from(["nsh", "run"]).unwrap();
        assert!(super::shares_dev_build(&run.command));
        let run_web = Cli::try_parse_from(["nsh", "run", "--target", "web"]).unwrap();
        assert!(!super::shares_dev_build(&run_web.command));
        let server_only = Cli::try_parse_from(["nsh", "dev", "--server-only"]).unwrap();
        assert!(!super::shares_dev_build(&server_only.command));
    }

    #[test]
    fn an_app_command_is_one_that_runs_the_components() {
        // The arguments each parse requires (`package` a target, `publish`
        // its signing key and certificate).
        let runs: [(&str, &[&str]); 7] = [
            ("build", &[]),
            ("test", &[]),
            ("check", &[]),
            ("dev", &[]),
            ("run", &[]),
            ("package", &["--target", "windows"]),
            (
                "publish",
                &["Tools.tsx", "--key", "k.secret", "--cert", "k.cert"],
            ),
        ];
        for (name, args) in runs {
            let cli = Cli::try_parse_from(["nsh", name].iter().chain(args)).unwrap();
            assert!(cli.command.runs_an_app(), "nsh {name} runs an app");
        }
        // The arguments each parse requires (`keygen` a key's name,
        // `component` one of its subcommands; the rest parse bare).
        let none: [(&str, &[&str]); 4] = [
            ("init", &[]),
            ("keygen", &["my-key"]),
            ("component", &["list"]),
            ("update", &[]),
        ];
        for (name, args) in none {
            let cli = Cli::try_parse_from(["nsh", name].iter().chain(args)).unwrap();
            assert!(!cli.command.runs_an_app(), "nsh {name} runs none");
        }
    }

    #[test]
    fn checkout_discovery_distinguishes_vendored_sources_from_a_git_checkout() {
        use std::fs;

        let root = std::env::temp_dir().join(format!("nsh-checkout-{}", std::process::id()));
        let tree = root.join("vendor/nsh");
        let exe = tree.join("target/debug/nsh-under-test.exe");
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir_all(tree.join("crates/nsh-cli")).unwrap();
        assert_eq!(checkout_of(&exe), None);

        let git = tree.join(".git");
        fs::write(&git, "gitdir: ../../.git/worktrees/nsh").unwrap();
        assert_eq!(checkout_of(&exe), Some(tree.as_path()));
        fs::remove_file(&git).unwrap();
        fs::create_dir(git).unwrap();
        assert_eq!(checkout_of(&exe), Some(tree.as_path()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_checkout_is_behind_only_when_both_revisions_name_one_and_differ() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        assert!(stale(a.as_str(), b.as_str()));
        assert!(!stale(a.as_str(), a.as_str()));
        // Same revision, whatever case an answer spelled it in.
        assert!(!stale(a.to_ascii_uppercase().as_str(), a.as_str()));
        // `unknown` is a build without a revision (a release archive's).
        assert!(!stale("unknown", b.as_str()));
        assert!(!stale(a.as_str(), "unknown"));
        // A short answer is no revision to compare with.
        assert!(!stale("abc123", b.as_str()));
        assert!(!stale(a.as_str(), "def456"));
    }
}
