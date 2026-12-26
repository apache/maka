//! `nsh package`: builds an installable app from the prebuilt runtime, the
//! app bundle and its assets. Needs no Rust; iOS packaging uses Xcode's
//! command line tools (`codesign`, and `actool` for icons), macOS packaging
//! `codesign` and `sips` or `actool`, Linux packaging `tar`; Windows packaging needs
//! nothing (`windows.rs`), nor does the web's (`web.rs`). Each desktop OS
//! packages with its native backend's runner; GPUI is the backend for
//! embedding in GPUI apps and has no package of its own.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context as _, bail};
use serde::Deserialize;

use crate::{
    android,
    apple::{
        ActivationPolicy, AppleConfig, ApplePlatform, IOS_MINIMUM, MACOS_MINIMUM, MacosConfig,
    },
    provisioning::Profile,
    runtime::{self, Platform},
    ui,
};

/// Where the app runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum PackageTarget {
    /// iOS devices: a signed `.ipa` (or an unsigned `.app` without `--sign`).
    Ios,
    /// The iOS simulator: an ad hoc signed `.app`.
    IosSimulator,
    /// Android: a signed `.apk`.
    Android,
    /// Linux (GTK): a directory with the runner, the bundle, a `.desktop`
    /// file and AppStream metainfo, and the same as a `.tar.gz`; with
    /// `--format appimage` also an AppImage, with `--format flatpak` a
    /// Flatpak manifest (and bundle, with `flatpak-builder`), with
    /// `--format deb` or `rpm` a Debian or RPM package.
    Linux,
    /// macOS (AppKit): a signed `.app` and its update archive (an
    /// unsigned `.app` without `--sign`; `--sign -` signs it ad hoc).
    Macos,
    /// Windows: a directory with the runner as `<name>.exe` (the app's
    /// icon embedded) and the bundle, and the same as a `.zip`.
    Windows,
    /// The web: a static site (`index.html` and files named by their
    /// content) for any web server or CDN.
    Web,
    /// The terminal, on this machine's OS and processor: a directory with
    /// the terminal host as the app's executable (with the app's Rust
    /// crates, as `nsh run --target tui` runs it) and the bundle beside it,
    /// and the same as a `.tar.gz`.
    Tui,
    /// Packages made with the GPUI runner, which is gone: GPUI is the
    /// backend for embedding in GPUI apps. Refused with the OS's own target
    /// to use instead ([`PackageTarget::desktop`]).
    #[value(hide = true)]
    Gpui,
}

impl PackageTarget {
    fn supports_icon_composer(self) -> bool {
        matches!(self, Self::Ios | Self::IosSimulator | Self::Macos)
    }

    /// The platform [`crate::module_meta`] reads the app's dependency
    /// graph for, and the Rust targets it reads it for: iOS, macOS and
    /// Android, where crates declare package entries. A macOS package is
    /// read for each architecture it is built for (`arch`; `None`: the one
    /// Cargo builds for with no `--target`, [`Arch::native`]), so a crate
    /// only another architecture links counts.
    fn module_meta_triples(
        self,
        arch: Option<Arch>,
    ) -> Option<(&'static [&'static str], crate::module_meta::Platform)> {
        use crate::module_meta::Platform;
        match self {
            PackageTarget::Ios => Some((&["aarch64-apple-ios"], Platform::Ios)),
            PackageTarget::IosSimulator => Some((&[runtime::IOS_SIMULATOR_TRIPLE], Platform::Ios)),
            PackageTarget::Macos => Some((
                arch.unwrap_or_else(Arch::native).macos_triples(),
                Platform::Macos,
            )),
            PackageTarget::Android => Some((&["aarch64-linux-android"], Platform::Android)),
            _ => None,
        }
    }

    /// The target a crate's files are scoped to
    /// (`Registry::assets_for`); `None` for the removed GPUI packages.
    pub(crate) fn asset_target(self) -> Option<nsh_core::platform::Os> {
        use nsh_core::platform::Os;
        match self {
            PackageTarget::Ios | PackageTarget::IosSimulator => Some(Os::Ios),
            PackageTarget::Android => Some(Os::Android),
            PackageTarget::Linux => Some(Os::Linux),
            PackageTarget::Macos => Some(Os::MacOs),
            PackageTarget::Windows => Some(Os::Windows),
            PackageTarget::Web => Some(Os::Web),
            PackageTarget::Tui => Some(crate::run::Target::native().os()),
            PackageTarget::Gpui => None,
        }
    }

    /// This machine's desktop target (`None` off macOS, Windows and
    /// Linux): where `--target gpui` points.
    pub(crate) fn desktop() -> Option<PackageTarget> {
        if cfg!(target_os = "macos") {
            Some(PackageTarget::Macos)
        } else if cfg!(windows) {
            Some(PackageTarget::Windows)
        } else if cfg!(target_os = "linux") {
            Some(PackageTarget::Linux)
        } else {
            None
        }
    }
}

/// The processors a macOS package runs on (`--arch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Arch {
    /// Apple silicon.
    #[value(name = "arm64", alias = "aarch64")]
    Arm64,
    /// Intel.
    #[value(name = "x86_64")]
    X86_64,
    /// Apple silicon and Intel: one universal executable of both builds.
    Universal,
}

/// The Rust target of macOS on Apple silicon.
const MACOS_ARM64: &str = "aarch64-apple-darwin";
/// The Rust target of macOS on Intel.
const MACOS_X86_64: &str = "x86_64-apple-darwin";

impl Arch {
    /// The processor a package with no `--arch` is built for: the one a
    /// Cargo build with no `--target` is for, the host of the toolchain
    /// ([`runtime::rustc_host`]), which is the Mac's own even when this nsh
    /// runs translated (an Intel nsh under Rosetta); without a toolchain,
    /// this nsh's own, whose prebuilt runner the package then has.
    fn native() -> Self {
        Self::of_host(runtime::rustc_host(None).as_deref())
    }

    /// The processor of the Rust target `host` (`None`: unknown, this
    /// nsh's own).
    fn of_host(host: Option<&str>) -> Self {
        match host.and_then(|host| host.split('-').next()) {
            Some("aarch64") => Arch::Arm64,
            Some("x86_64") => Arch::X86_64,
            _ if cfg!(target_arch = "aarch64") => Arch::Arm64,
            _ => Arch::X86_64,
        }
    }

    /// The Rust targets of its builds, one per architecture.
    fn macos_triples(self) -> &'static [&'static str] {
        match self {
            Arch::Arm64 => &[MACOS_ARM64],
            Arch::X86_64 => &[MACOS_X86_64],
            Arch::Universal => &[MACOS_ARM64, MACOS_X86_64],
        }
    }
}

/// The architecture of a macOS `triple` as `lipo` names it.
fn lipo_arch(triple: &str) -> &str {
    match triple.split('-').next() {
        Some("aarch64") => "arm64",
        Some(arch) => arch,
        None => triple,
    }
}

/// The updater's names of the platforms a macOS executable of the
/// architectures `archs` (as `lipo` names them) runs on, which its
/// package's update archives are named after: a universal package is the
/// archive of either.
fn macos_update_platforms(archs: &[String]) -> Vec<String> {
    let mut platforms: Vec<String> = archs
        .iter()
        .map(|arch| match arch.as_str() {
            "arm64" => "macos-aarch64".to_owned(),
            arch => format!("macos-{arch}"),
        })
        .collect();
    platforms.sort();
    platforms.dedup();
    platforms
}

/// App metadata: `nsh.json` next to the entry, overridden by flags.
///
/// Keys it does not know, here or in its sections, are warned of and
/// ignored ([`read_config`]), never refused: an app written for a newer
/// NSH still builds with this one, and one for an older NSH keeps building
/// after a key it set is retired.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppConfig {
    /// Display name.
    pub(crate) name: Option<String>,
    /// The display name in other languages (`"localizedNames": { "zh-Hans":
    /// "示例" }`), by language as Xcode names them
    /// ([`crate::apple::check_language`]); `name` stays the name of every
    /// other language. iOS and macOS packages translate it in
    /// `InfoPlist.strings`, through `<platform>.infoPlistStrings`, whose own
    /// `CFBundleDisplayName` and `CFBundleName` win ([`add_localized_names`]);
    /// Android packages in string resources
    /// ([`android::Apk::localized_labels`]); Linux packages in the `.desktop`
    /// entry and the AppStream metainfo ([`desktop_names`]). [`read_config`]
    /// leaves out (warning) an entry it cannot use.
    #[serde(default)]
    pub(crate) localized_names: std::collections::BTreeMap<String, String>,
    /// Bundle identifier (`com.example.app`).
    pub(crate) id: Option<String>,
    /// User-visible version (`1.2.0`).
    pub(crate) version: Option<String>,
    /// Build number.
    pub(crate) build: Option<u32>,
    /// App icon: a square PNG, SVG or Apple `.icon`, relative to `nsh.json`;
    /// one for every target or one per platform ([`AppIcon`]).
    pub(crate) icon: Option<AppIcon>,
    /// The files and directories a desktop app ships besides those it
    /// imports, relative to `nsh.json`; `macos`, `windows` and `linux` add
    /// their own ([`crate::app_assets`]).
    #[serde(default)]
    pub(crate) assets: Vec<PathBuf>,
    /// The lowest runtime that runs a signed package (`nsh publish`).
    pub(crate) min_runtime: Option<String>,
    /// The NSH versions the app is written for (`">=0.5"`), which every
    /// command checks this CLI against first ([`check_nsh_version`]).
    #[serde(default, rename = "nsh")]
    _nsh: Option<serde_json::Value>,
    /// Read and checked by the bundler.
    #[serde(default, rename = "tailwind")]
    _tailwind: Option<serde_json::Value>,
    /// Read and checked by the bundler; packages read only what the
    /// system must be told ahead (`webview.media`'s usage descriptions,
    /// `notifications`).
    #[serde(default)]
    pub(crate) capabilities: Option<serde_json::Value>,
    /// `"light"` / `"dark"` / `"system"`: the app's appearance (checked by
    /// the bundler, which hands it to the runtime); packages also start in
    /// it (the launch screen, the window's theme).
    pub(crate) appearance: Option<String>,
    /// `"statusBar"`: the status bar's default (checked by the bundler,
    /// which hands it to the runtime); iOS packages also show it from the
    /// launch screen on (Info.plist).
    pub(crate) status_bar: Option<serde_json::Value>,
    /// Read and checked by the bundler.
    #[serde(default, rename = "theme")]
    _theme: Option<serde_json::Value>,
    /// The languages whose data the app ships (checked by the bundler).
    #[serde(default)]
    locales: Option<serde_json::Value>,
    /// The named time zones whose rules the app ships (checked by the
    /// bundler).
    #[serde(default, rename = "timeZones")]
    _time_zones: Option<serde_json::Value>,
    /// The store listing, read by `nsh publish <store>` (`store.rs`).
    #[serde(default)]
    pub(crate) store: Option<serde_json::Value>,
    /// The locales the app ships (`locales`, else its translations'
    /// languages: `nsh_i18n::app_locales`), which Apple packages declare
    /// (`CFBundleLocalizations`) so that system UI shows in them.
    #[serde(skip)]
    pub(crate) localizations: Vec<String>,
    /// Read and checked by the bundler.
    #[serde(default, rename = "resolve")]
    _resolve: Option<serde_json::Value>,
    /// The entry module, relative to `nsh.json` (`"app/App.tsx"`; `App.tsx`
    /// beside it by default): read by `entry::resolve`, checked by
    /// `nsh_bundler::app_dir::config_entry`.
    #[serde(default, rename = "entry")]
    _entry: Option<String>,
    /// The app's Rust crate: its builds are the app's own (`rust_app.rs`).
    #[serde(default, rename = "rust")]
    _rust: Option<serde_json::Value>,
    /// The app's nshm, resolved and linked by `nshm/`.
    #[serde(default, rename = "dependencies")]
    _dependencies: Option<serde_json::Value>,
    /// An nshm's TSX entry points (`nshm/manifest.rs`).
    #[serde(default, rename = "exports")]
    _exports: Option<serde_json::Value>,
    /// A platform nshm's target name (`nshm/manifest.rs`).
    #[serde(default, rename = "platform")]
    _platform: Option<serde_json::Value>,
    /// A Rust app's root component in its crate (`rust_app::RootConfig`).
    #[serde(default, rename = "root")]
    _root: Option<serde_json::Value>,
    /// What the web's packages add to the page (`web.rs`).
    #[serde(default)]
    pub(crate) web: WebConfig,
    /// Where the app finds its updates (`update.rs`).
    pub(crate) updater: Option<crate::updater::UpdaterConfig>,
    /// The extension API the app offers its extension packages, and the
    /// roots it trusts for them (`updater.rs`).
    pub(crate) extensions: Option<crate::updater::ExtensionsConfig>,
    /// Terminal layout options.
    #[serde(default)]
    pub(crate) tui: TuiConfig,
    /// What the development watcher skips.
    #[serde(default)]
    pub(crate) watch: WatchConfig,
    /// URL schemes that open the app (`"myapp"`: `myapp://...`), which
    /// packages register with the system; the app hears them through
    /// `UrlScheme.on("open", ...)`. [`read_config`] checks them and lowers
    /// their case ([`AppConfig::app_links`]).
    #[serde(default)]
    pub(crate) schemes: Vec<String>,
    /// Web links that open the app (`[{ "host": "example.com", "paths":
    /// ["/orders/*"] }]`: Universal Links on iOS, App Links on Android),
    /// which packages claim with the system; the app hears them through
    /// `UrlScheme.on("open", ...)` as it does its schemes' links.
    /// [`read_config`] checks them, and leaves out (warning) each one it
    /// cannot read whole ([`AppConfig::app_links`]).
    #[serde(default)]
    pub(crate) links: Option<serde_json::Value>,
    /// The app runs once (`"singleInstance": true`, Windows and Linux): a
    /// second launch hands its arguments and working directory to the
    /// running instance (`Application.on("secondInstance", ...)`) and exits
    /// before it opens a window. Written into `app.json`, where the
    /// release runner reads it; macOS runs one instance of an app already.
    #[serde(default)]
    pub(crate) single_instance: bool,
    /// The packaged app's data directory (`"dataDir": "${homeDir}/.myapp"`),
    /// in place of the one under its id in the system's directory for apps'
    /// data: its storage (`nsh/storage`), logs, `process.dataDir` and
    /// `${dataDir}`. An absolute path, or `${homeDir}` followed by one under
    /// the user's home ([`nsh_engine::resolve_data_dir`]); it stays put when
    /// the app's id changes. Written into `app.json`, where the desktop
    /// release runners (macOS, Windows, Linux) read it; [`read_config`]
    /// drops a value they would refuse.
    pub(crate) data_dir: Option<String>,
    /// The directory of the packaged app's log files (`"logDir":
    /// "${homeDir}/.myapp/logs/ui"`), in place of `logs` in its data
    /// directory. Spelled and checked like [`Self::data_dir`]; written into
    /// `app.json` for the desktop release runners, and [`read_config`] drops
    /// a value they would refuse.
    pub(crate) log_dir: Option<String>,
    /// Gives the app's address (`UrlScheme.setUrl`) to the system on iOS
    /// and macOS (`"handoff": true`), so Handoff continues it on the user's
    /// other devices. iOS and macOS
    /// packages declare `<id>.url` in `NSUserActivityTypes`
    /// ([`activity_types`]), which the release runners read.
    #[serde(default)]
    pub(crate) handoff: bool,
    /// Native features a package always includes (`"features": ["plot"]`),
    /// which nothing in the bundle shows it uses: what its Rust code or a
    /// computed import needs (`native_features`).
    #[serde(default)]
    pub(crate) features: Vec<String>,
    /// The file types the app opens (`"fileTypes"`: `[{ "name": "Video",
    /// "extensions": ["mp4"] }]`), which packages declare to the system;
    /// the app hears the files through `Application.on("openFiles", ...)`
    /// (`nsh_core::file_type`). [`read_config`]
    /// checks them ([`AppConfig::file_types`]).
    #[serde(default)]
    pub(crate) file_types: Option<serde_json::Value>,
    /// The main window's launch-time options (`"window"`, checked by
    /// [`read_config`]): written into `app.json` and the dev server's app
    /// info, where the runners read them before the app's code runs.
    pub(crate) window: Option<serde_json::Value>,
    /// The app's lifecycle (`"application"`, checked by [`read_config`]):
    /// `{ "quitMode": "platform" | "lastWindowClosed" | "explicit" }`.
    /// Written into `app.json` and the dev server's app info, where the
    /// engine sets the quit mode before the app's code runs.
    pub(crate) application: Option<serde_json::Value>,
    /// What iOS packages add to their `Info.plist` and entitlements.
    #[serde(default)]
    pub(crate) ios: AppleConfig,
    /// What macOS packages add to their `Info.plist` and entitlements, and
    /// how the app takes part in the system's UI.
    #[serde(default)]
    pub(crate) macos: MacosConfig,
    /// What Android packages set in their manifest.
    #[serde(default)]
    pub(crate) android: AndroidConfig,
    /// What Linux packages set (`"linux"`): the Flatpak manifest's runtime
    /// and permissions.
    #[serde(default)]
    pub(crate) linux: crate::linux_store::LinuxConfig,
    /// The identity of Windows' MSIX packages (`msix.rs`) and the app's
    /// Microsoft Store id (`nsh publish windows`).
    #[serde(default)]
    pub(crate) windows: crate::msix::WindowsConfig,
}

/// The file name of a desktop package's executable: the app's name
/// without what file names and `Exec=` lines trip on.
pub(crate) fn executable_name(name: &str) -> String {
    let executable: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if executable.is_empty() {
        "App".to_owned()
    } else {
        executable
    }
}

/// Where [`package`] writes the source map of the bundle it packages for
/// `target`: named by the target too, as packages of several share `out`
/// and their bundles differ (each has its target's id).
fn source_map_path(out: &Path, name: &str, target: PackageTarget) -> PathBuf {
    let target = clap::ValueEnum::to_possible_value(&target).expect("a target has a name");
    out.join(format!("{}-{}.map", output_stem(name), target.get_name()))
}

/// The stem a package's output files are named with: the app's name
/// without what Windows does not allow in file names. A package is written
/// wherever `nsh package` runs, Windows included, and copied to wherever it
/// is installed or served from, so the same name makes the same files on
/// every host; the name as written stays the app's display name
/// (`CFBundleDisplayName`, `android:label`, the window's title).
pub(crate) fn output_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect();
    // Nor may a name end in a dot or a space.
    let stem = stem.trim_end_matches(['.', ' ']).trim_start();
    if stem.is_empty() {
        "App".to_owned()
    } else if is_reserved_device(stem) {
        format!("_{stem}")
    } else {
        stem.to_owned()
    }
}

/// Whether Windows treats `stem` as a device (`CON`, `NUL`, `COM1`, ...):
/// the part before the first dot, ignoring case and trailing spaces, names
/// the device whatever extension follows, so `NUL.exe` cannot be created.
fn is_reserved_device(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem).trim_end_matches(' ');
    let base = base.to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    ["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|digit| {
            matches!(
                digit,
                "1" | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        })
    })
}

/// The directory `<out>/<stem>` a packaged site (the web) is written in.
pub(crate) fn output_dir(out: &Path, name: &str) -> PathBuf {
    out.join(output_stem(name))
}

/// The package `<out>/<stem>.<extension>` (`apk` or `aab`) Android
/// packaging writes and `nsh run --target android` installs: one path the
/// two agree on.
pub(crate) fn android_output_path(out: &Path, name: &str, extension: &str) -> PathBuf {
    out.join(format!("{}.{}", output_stem(name), extension))
}

/// The directory `<out>/<stem>` a `.tar.gz` package (Linux, terminal) is
/// written in, the archive `<out>/<stem>.tar.gz` of it, and the stem the
/// archive's entries are under.
pub(crate) fn tar_output_paths(out: &Path, name: &str) -> (String, PathBuf, PathBuf) {
    let stem = output_stem(name);
    let dir = out.join(&stem);
    let archive = out.join(format!("{stem}.tar.gz"));
    (stem, dir, archive)
}

/// Whether `text` is one component of a path, as the name of a file or
/// directory to create: not empty, `.` or `..`, and no separator of either
/// system or control character.
fn is_file_name(text: &str) -> bool {
    !matches!(text, "" | "." | "..")
        && !text.contains(['/', '\\'])
        && !text.chars().any(char::is_control)
}

/// The directory of the app's `nsh.json`.
pub(crate) fn config_dir(entry: &Path) -> PathBuf {
    nsh_bundler::app_dir::config_dir_of(entry)
}

/// The app's Linux `.desktop` entry, with its store categories.
pub(crate) fn linux_desktop_entry(
    config: &AppConfig,
    store: &crate::linux_store::StoreConfig,
    name: &str,
    id: &str,
    executable: &str,
    icon: bool,
) -> String {
    let localized: String = desktop_names(&config.localized_names)
        .iter()
        .map(|(locale, name)| format!("Name[{locale}]={}\n", desktop_entry_string(name)))
        .collect();
    let line = format!("\nName={}\n", desktop_entry_string(name));
    desktop_entry(
        name,
        id,
        executable,
        icon,
        &config.schemes,
        &file_mime_types(&config.file_types()),
    )
    .replace(
        "Categories=Utility;",
        &crate::linux_store::desktop_categories(store),
    )
    .replacen(&line, &format!("{line}{localized}"), 1)
}

/// `nsh.json` `"android"`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AndroidConfig {
    /// The API level the app targets (`targetSdkVersion`; default
    /// [`android::DEFAULT_TARGET_SDK`]), which it also compiles against:
    /// the SDK must have its platform.
    ///
    /// [`android::DEFAULT_TARGET_SDK`]: crate::android::DEFAULT_TARGET_SDK
    pub(crate) target_sdk: Option<u32>,
    /// The oldest API level the app runs on (`minSdkVersion`; default
    /// [`android::MIN_SDK`], the runtime's): an app raises it for Java
    /// libraries that need a later Android, never lowers it below the
    /// runtime's. Read through [`AndroidConfig::min_sdk`].
    ///
    /// [`android::MIN_SDK`]: crate::android::MIN_SDK
    min_sdk: Option<u32>,
    /// Screen orientation declared on the app's main `<activity>`
    /// (`android:screenOrientation`). None leaves the attribute off, so
    /// Android follows the system default (`unspecified`). Read through
    /// [`AndroidConfig::screen_orientation`].
    screen_orientation: Option<String>,
    /// The app may make plain HTTP requests
    /// (`android:usesCleartextTraffic`): servers on a local network without
    /// TLS. Off by default, as Android has it from API 28 on.
    #[serde(default)]
    pub(crate) uses_cleartext_traffic: bool,
    /// The app's data may leave the device in backups and device-to-device
    /// transfers. On by default, as Android has it; off writes
    /// `android:allowBackup="false"` and data extraction rules that leave
    /// out everything (see [`crate::android::Apk::backup`]). Read through
    /// [`AndroidConfig::allow_backup`].
    allow_backup: Option<bool>,
    /// Whether Android extracts native libraries to disk on install
    /// (`android:extractNativeLibs`): `None` keeps the package format's
    /// default (compressed in release APKs, stored uncompressed in
    /// development APKs and App Bundles); `Some(true)` compresses and
    /// extracts them in development builds, release APKs and App Bundles
    /// (for apps that run bundled executables from `nativeLibraryDir`);
    /// `Some(false)` stores them uncompressed with 16 KB alignment in
    /// release APKs too.
    pub(crate) extract_native_libs: Option<bool>,
    /// Java libraries the app ships (`"libraries"`: jar, AAR and dex files,
    /// relative to `nsh.json`), before the ones its crates list
    /// ([`crate::module_meta`]): packaged after the runtime's
    /// `classes.dex`, so the app's class loader finds their classes as it
    /// finds NSH's. An AAR listed here is the version of its library the
    /// package takes, whichever its crates list.
    #[serde(default)]
    pub(crate) libraries: Vec<crate::android::Library>,
    /// The values of the placeholders (`${name}`) the libraries' manifests
    /// and the crates' manifest entries use: a service's key, for one.
    /// Only the app sets them; `${applicationId}` is its package.
    #[serde(default)]
    pub(crate) manifest_placeholders: std::collections::BTreeMap<String, String>,
    /// Permissions the manifest declares besides the ones NSH declares
    /// itself (`<uses-permission>`): each entry is either a permission name
    /// (a bare name like `ACCESS_NETWORK_STATE` expands to
    /// `android.permission.<name>`, a dotted one is written as it is) or an
    /// object `{ name, maxSdkVersion?, usesPermissionFlags? }`. Declaring a
    /// runtime permission does not grant it.
    #[serde(default)]
    pub(crate) permissions: Vec<AndroidPermission>,
    /// Canonical names of permissions in `permissions` that came from crates'
    /// `[package.metadata.nsh.android]` rather than the app's own `nsh.json`,
    /// mapped to the first crate that declared each one. Entries absent from
    /// this map have explicit app provenance and take precedence over crates
    /// and AAR libraries.
    #[serde(skip)]
    pub(crate) crate_permission_owners: std::collections::BTreeMap<String, String>,
    /// Hardware and software features the manifest declares
    /// (`<uses-feature>`): each entry is either a feature's full name, which
    /// the app then requires, or an object `{ name, required? }`. The app's
    /// crates add theirs after the app's ([`crate::module_meta`]).
    #[serde(default)]
    pub(crate) features: Vec<AndroidFeature>,
    /// Elements of the manifest's `<queries>`: `<intent>`, `<package>` and
    /// `<provider>`, one balanced element each. The app's crates add theirs
    /// after the app's ([`crate::module_meta`]).
    #[serde(default)]
    pub(crate) queries: Vec<String>,
    /// Elements of the manifest's `<application>`: `<service>`,
    /// `<receiver>`, `<provider>`, `<activity>` and `<meta-data>`, one
    /// balanced element each; `${applicationId}` in them is the app's
    /// package. The app's crates add theirs after the app's
    /// ([`crate::module_meta`]).
    #[serde(default)]
    pub(crate) application: Vec<String>,
    /// What the app's window shows from the tap on its icon until its first
    /// frame, the same keys as `ios.launchScreen`: the window's background
    /// and, on Android 12+, the splash screen's color and image. Without it
    /// the platform theme's background and the launcher icon.
    pub(crate) launch_screen: Option<crate::apple::LaunchScreen>,
}

impl AndroidConfig {
    /// `allowBackup`: `true` unless the app turns it off.
    pub(crate) fn allow_backup(&self) -> bool {
        self.allow_backup.unwrap_or(true)
    }

    /// `permissions`, checked, spelled out in full and deduplicated by name.
    pub(crate) fn permissions(&self) -> anyhow::Result<Vec<AndroidPermission>> {
        let mut out: Vec<AndroidPermission> = Vec::with_capacity(self.permissions.len());
        for entry in &self.permissions {
            let perm = entry.checked("nsh.json android.permissions")?;
            if let Some(warning) =
                lower_case_android_warning(&entry.name, "nsh.json android.permissions")
            {
                ui::warn(warning);
            }
            if let Some(existing) = out.iter_mut().find(|have| have.name == perm.name) {
                if existing.uses_permission_flags != perm.uses_permission_flags {
                    bail!(
                        "nsh.json android.permissions: `{}` is declared twice with different \
                         `usesPermissionFlags` ({} and {})",
                        perm.name,
                        describe_android_permission_flags(
                            existing.uses_permission_flags.as_deref()
                        ),
                        describe_android_permission_flags(perm.uses_permission_flags.as_deref()),
                    );
                }
                existing.max_sdk_version =
                    widen_android_max_sdk(existing.max_sdk_version, perm.max_sdk_version);
            } else {
                out.push(perm);
            }
        }
        Ok(out)
    }

    /// `features`, checked, each name once: required when any entry of it is.
    pub(crate) fn features(&self) -> anyhow::Result<Vec<AndroidFeature>> {
        let mut out = Vec::with_capacity(self.features.len());
        for entry in &self.features {
            entry.check("nsh.json android.features")?;
            merge_android_feature(&mut out, entry.clone());
        }
        Ok(out)
    }

    /// `targetSdk`, checked: no lower than the runtime's minimum.
    pub(crate) fn target_sdk(&self) -> anyhow::Result<u32> {
        use crate::android::{DEFAULT_TARGET_SDK, MIN_SDK};
        let level = self.target_sdk.unwrap_or(DEFAULT_TARGET_SDK);
        if level < MIN_SDK {
            bail!(
                "nsh.json android.targetSdk {level} is below the minimum, {MIN_SDK} (Android 8.0)"
            );
        }
        Ok(level)
    }

    /// `minSdk`, checked: no lower than the runtime's minimum, no higher
    /// than the level the app targets.
    pub(crate) fn min_sdk(&self) -> anyhow::Result<u32> {
        use crate::android::MIN_SDK;
        let level = self.min_sdk.unwrap_or(MIN_SDK);
        if level < MIN_SDK {
            bail!("nsh.json android.minSdk {level} is below the minimum, {MIN_SDK} (Android 8.0)");
        }
        let target = self.target_sdk()?;
        if level > target {
            bail!(
                "nsh.json android.minSdk {level} is above the level the app targets, {target}: \
                 set android.targetSdk to {level} or more"
            );
        }
        Ok(level)
    }

    /// `screenOrientation`, checked against Android's `<activity
    /// android:screenOrientation>` values.
    pub(crate) fn screen_orientation(&self) -> anyhow::Result<Option<&str>> {
        let Some(value) = self.screen_orientation.as_deref() else {
            return Ok(None);
        };
        if !ANDROID_SCREEN_ORIENTATIONS.contains(&value) {
            bail!(
                "nsh.json android.screenOrientation `{value}` is not a valid Android \
                 screenOrientation (expected one of: {})",
                ANDROID_SCREEN_ORIENTATIONS.join(", ")
            );
        }
        Ok(Some(value))
    }
}

/// Valid values of Android's `<activity android:screenOrientation>`
/// attribute (AOSP `attrs_manifest.xml`, API 18+).
const ANDROID_SCREEN_ORIENTATIONS: &[&str] = &[
    "unspecified",
    "behind",
    "landscape",
    "portrait",
    "reverseLandscape",
    "reversePortrait",
    "sensorLandscape",
    "sensorPortrait",
    "userLandscape",
    "userPortrait",
    "sensor",
    "fullSensor",
    "nosensor",
    "user",
    "fullUser",
    "locked",
];

/// Whether `name` is a bare name (one of Android's own) with a lower case
/// letter, which no permission of Android's has: most likely a typo.
fn lower_case_android_name(name: &str) -> bool {
    !name.contains('.') && name.chars().any(|c| c.is_ascii_lowercase())
}

/// The warning about the `android.permissions` entry `name` written at
/// `at`, when it is a bare name in lower case.
pub(crate) fn lower_case_android_warning(name: &str, at: &str) -> Option<String> {
    lower_case_android_name(name).then(|| {
        format!(
            "{at}: `{name}` is not upper case, as Android's own permission names are \
             (`ACCESS_NETWORK_STATE`): Android ignores a name it does not know"
        )
    })
}

/// One `<uses-permission>` entry of `android.permissions` (`nsh.json` or
/// `[package.metadata.nsh.android]`).
///
/// Accepts either a plain permission name string (`"CAMERA"` or
/// `"android.permission.CAMERA"`) or an object carrying optional
/// `<uses-permission>` XML attributes:
/// `{ "name": "BLUETOOTH_SCAN", "usesPermissionFlags": "neverForLocation", "maxSdkVersion": 30 }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AndroidPermission {
    /// Permission name (bare `CAMERA` before normalization, or full
    /// `android.permission.CAMERA`).
    pub(crate) name: String,
    /// Optional `android:maxSdkVersion` attribute (`>= 1`).
    pub(crate) max_sdk_version: Option<u32>,
    /// Optional `android:usesPermissionFlags` attribute (for example
    /// `"neverForLocation"`).
    pub(crate) uses_permission_flags: Option<String>,
}

impl AndroidPermission {
    /// A plain permission with no extra XML attributes.
    pub(crate) fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            max_sdk_version: None,
            uses_permission_flags: None,
        }
    }

    /// Validates and spells out this permission entry (`name`,
    /// `maxSdkVersion`, `usesPermissionFlags`).
    pub(crate) fn checked(&self, at: &str) -> anyhow::Result<Self> {
        let name = android_permission(&self.name, at)?;
        if let Some(0) = self.max_sdk_version {
            bail!("{at}: `{name}` `maxSdkVersion` must be at least 1");
        }
        let uses_permission_flags = match self.uses_permission_flags.as_deref() {
            Some(flags) => Some(android_uses_permission_flags(flags, &name, at)?),
            None => None,
        };
        Ok(Self {
            name,
            max_sdk_version: self.max_sdk_version,
            uses_permission_flags,
        })
    }

    /// Stable string representation for build stamps: identical to `name`
    /// when no optional attributes are set.
    pub(crate) fn stamp(&self) -> String {
        let mut out = self.name.clone();
        if let Some(max_sdk) = self.max_sdk_version {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!(" maxSdkVersion={max_sdk}"));
        }
        if let Some(flags) = &self.uses_permission_flags {
            let _ =
                std::fmt::Write::write_fmt(&mut out, format_args!(" usesPermissionFlags={flags}"));
        }
        out
    }
}

impl From<&str> for AndroidPermission {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

impl From<String> for AndroidPermission {
    fn from(name: String) -> Self {
        Self::new(name)
    }
}

impl<'de> Deserialize<'de> for AndroidPermission {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = AndroidPermission;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a permission name string or an object with `name`")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(AndroidPermission::new(value))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(AndroidPermission::new(value))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut name: Option<String> = None;
                let mut max_sdk_version: Option<Option<u32>> = None;
                let mut uses_permission_flags: Option<Option<String>> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "name" => {
                            if name.is_some() {
                                return Err(serde::de::Error::duplicate_field("name"));
                            }
                            let value: serde_json::Value = map.next_value()?;
                            let s = value.as_str().ok_or_else(|| {
                                serde::de::Error::custom("invalid `name`: expected a string")
                            })?;
                            name = Some(s.to_owned());
                        }
                        "maxSdkVersion" => {
                            if max_sdk_version.is_some() {
                                return Err(serde::de::Error::duplicate_field("maxSdkVersion"));
                            }
                            // Read as `Value` first so a malformed cap fails at the
                            // permission entry level rather than stripping only
                            // `maxSdkVersion` and silently widening the permission.
                            let value: serde_json::Value = map.next_value()?;
                            let parsed = match value {
                                serde_json::Value::Null => None,
                                serde_json::Value::Number(n) => {
                                    let level = n
                                        .as_u64()
                                        .and_then(|v| u32::try_from(v).ok())
                                        .filter(|&v| v >= 1)
                                        .ok_or_else(|| {
                                            serde::de::Error::custom(
                                                "invalid `maxSdkVersion`: expected a positive integer",
                                            )
                                        })?;
                                    Some(level)
                                }
                                _ => {
                                    return Err(serde::de::Error::custom(
                                        "invalid `maxSdkVersion`: expected a positive integer",
                                    ));
                                }
                            };
                            max_sdk_version = Some(parsed);
                        }
                        "usesPermissionFlags" => {
                            if uses_permission_flags.is_some() {
                                return Err(serde::de::Error::duplicate_field(
                                    "usesPermissionFlags",
                                ));
                            }
                            // Read as `Value` first so a malformed flag attribute drops
                            // the whole entry instead of silently clearing the flags.
                            let value: serde_json::Value = map.next_value()?;
                            let parsed = match value {
                                serde_json::Value::Null => None,
                                serde_json::Value::String(s) => Some(s),
                                _ => {
                                    return Err(serde::de::Error::custom(
                                        "invalid `usesPermissionFlags`: expected a string",
                                    ));
                                }
                            };
                            uses_permission_flags = Some(parsed);
                        }
                        _ => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                let name = name.ok_or_else(|| serde::de::Error::missing_field("name"))?;
                Ok(AndroidPermission {
                    name,
                    max_sdk_version: max_sdk_version.flatten(),
                    uses_permission_flags: uses_permission_flags.flatten(),
                })
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

/// One `<uses-feature>` entry of `android.features` (`nsh.json` or
/// `[package.metadata.nsh.android]`): a plain name
/// (`"android.hardware.camera.any"`), which is required, or
/// `{ "name": "android.hardware.camera.any", "required": false }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AndroidFeature {
    /// The full name.
    pub(crate) name: String,
    /// `android:required`: stores offer the app only to devices with the
    /// feature. `true` when the entry leaves it out, as in a manifest.
    pub(crate) required: bool,
    /// The crate that declared it; `None` for the app's own `nsh.json`,
    /// whose word on a feature is final.
    pub(crate) owner: Option<String>,
}

impl AndroidFeature {
    /// Refuses a name that is not a feature's full one. Unlike a
    /// permission's, a bare name has no one meaning: Android's features are
    /// under `android.hardware` and `android.software` both.
    pub(crate) fn check(&self, at: &str) -> anyhow::Result<()> {
        let part = |part: &str| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        if !self.name.contains('.') || !self.name.split('.').all(part) {
            bail!(
                "{at}: `{}` is not a feature's full name (`android.hardware.camera.any`)",
                self.name
            );
        }
        Ok(())
    }
}

/// Adds `incoming` to `list`: a feature that is there already becomes
/// required when `incoming` requires it, as Android's manifest merger has it.
pub(crate) fn merge_android_feature(list: &mut Vec<AndroidFeature>, incoming: AndroidFeature) {
    match list.iter_mut().find(|have| have.name == incoming.name) {
        Some(have) if incoming.required && !have.required => *have = incoming,
        Some(_) => {}
        None => list.push(incoming),
    }
}

impl<'de> Deserialize<'de> for AndroidFeature {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        /// The fields as they are written: one of a wrong type fails the
        /// entry, not the field alone, which would turn an optional feature
        /// into a required one.
        #[derive(Deserialize)]
        struct Entry {
            #[serde(default)]
            name: serde_json::Value,
            #[serde(default)]
            required: serde_json::Value,
        }

        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = AndroidFeature;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a feature name string or an object with `name`")
            }

            fn visit_str<E>(self, name: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(AndroidFeature {
                    name: name.to_owned(),
                    required: true,
                    owner: None,
                })
            }

            fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                use serde::de::Error;
                let entry = Entry::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                let name = entry
                    .name
                    .as_str()
                    .ok_or_else(|| A::Error::custom("a feature has a string `name`"))?;
                let required = match entry.required {
                    serde_json::Value::Null => true,
                    serde_json::Value::Bool(required) => required,
                    _ => {
                        return Err(A::Error::custom(format!(
                            "`{name}`: `required` is `true` or `false`"
                        )));
                    }
                };
                Ok(AndroidFeature {
                    name: name.to_owned(),
                    required,
                    owner: None,
                })
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

/// Canonical permission name for matching bare and full spellings before
/// validation (`CAMERA` -> `android.permission.CAMERA`).
pub(crate) fn canonical_android_permission(name: &str) -> std::borrow::Cow<'_, str> {
    if name.contains('.') {
        std::borrow::Cow::Borrowed(name)
    } else {
        std::borrow::Cow::Owned(format!("android.permission.{name}"))
    }
}

/// Widens two `android:maxSdkVersion` bounds: omitting the attribute means
/// all API levels (the widest), otherwise the higher API level wins (matching
/// Gradle and [`crate::android::library_manifest`]).
pub(crate) fn widen_android_max_sdk(a: Option<u32>, b: Option<u32>) -> Option<u32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        _ => None,
    }
}

/// Human-readable description of an optional `usesPermissionFlags` value for
/// conflict errors.
pub(crate) fn describe_android_permission_flags(flags: Option<&str>) -> String {
    match flags {
        Some(flags) => format!("`{flags}`"),
        None => "none".to_owned(),
    }
}

/// Validates the structural syntax of an `android:usesPermissionFlags` value:
/// one or more ASCII identifier flag tokens separated by `|` (for example
/// `"neverForLocation"`). Rejects empty strings, empty segments, whitespace
/// and XML metacharacters; `aapt2` validates the flag names themselves against
/// the target Android SDK's `android.jar` when compiling the manifest.
pub(crate) fn android_uses_permission_flags(
    flags: &str,
    permission: &str,
    at: &str,
) -> anyhow::Result<String> {
    let token = |part: &str| {
        let mut chars = part.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if flags.is_empty() || !flags.split('|').all(token) {
        bail!(
            "{at}: `{permission}` `usesPermissionFlags` `{flags}` is not a valid Android \
             usesPermissionFlags token list (for example `neverForLocation`)"
        );
    }
    Ok(flags.to_owned())
}

/// An `android.permissions` entry in full: a bare name is one of
/// Android's own (`android.permission.<name>`). Each part of the name is a
/// Java identifier, so nothing but the name reaches the manifest. `at`
/// names where the entry was written, for the error.
pub(crate) fn android_permission(name: &str, at: &str) -> anyhow::Result<String> {
    let identifier = |part: &str| {
        let mut chars = part.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if !name.split('.').all(identifier) {
        bail!(
            "{at}: `{name}` is not a permission name \
             (`ACCESS_NETWORK_STATE`, or `com.example.permission.NAME`)"
        );
    }
    Ok(if name.contains('.') {
        name.to_owned()
    } else {
        format!("android.permission.{name}")
    })
}

/// `nsh.json` `"tui"`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TuiConfig {
    /// Width and height of one Cell in points (`8x16` by default).
    pub(crate) points_per_cell: Option<String>,
}

/// `nsh.json` `"watch"`: what `nsh run` and `nsh dev` leave out of the
/// watcher ([`crate::dev`], [`crate::rust_app`]).
#[derive(Debug, Default, Deserialize)]
pub(crate) struct WatchConfig {
    /// Directories whose file events the watcher skips: paths relative to
    /// `nsh.json` (`"vendor"`, `"third/jpeg-turbo"`), absolute ones as they
    /// are. One inside the watch (the app's directory, a crate's) that
    /// holds generated code or another checkout is the usual one.
    #[serde(default)]
    pub(crate) ignore: Vec<String>,
}

impl AppConfig {
    /// The first key that gives the app Rust code of its own (`"rust"`,
    /// `"root"`): what an extension, which runs in its host's binary,
    /// cannot have. (Its nshm's Rust modules are refused as imports the
    /// host does not serve.)
    pub(crate) fn native_code_key(&self) -> Option<&'static str> {
        [
            ("rust", self._rust.is_some()),
            ("root", self._root.is_some()),
        ]
        .into_iter()
        .find_map(|(key, set)| set.then_some(key))
    }

    /// Whether the app may show notifications: it declares no capabilities
    /// (it gets them all) or grants `notifications`.
    pub(crate) fn notifications(&self) -> bool {
        match &self.capabilities {
            None => true,
            Some(capabilities) => {
                capabilities.get("notifications") == Some(&serde_json::Value::Bool(true))
            }
        }
    }

    /// The links the app claims: its URL schemes (`"schemes": [...]`)
    /// and web links (`"links": [...]`), checked; those it cannot claim are
    /// left out ([`read_config`] warns of them).
    pub(crate) fn app_links(&self) -> nsh_core::url_scheme::AppLinks {
        let mut config = serde_json::json!({ "schemes": self.schemes });
        if let Some(links) = &self.links {
            config["links"] = links.clone();
        }
        nsh_core::url_scheme::AppLinks::from_json(&config)
    }

    /// Claims the web links' hosts in iOS `entitlements`:
    /// `applinks:<host>` in `com.apple.developer.associated-domains`, after
    /// what `ios.entitlements` lists there. Their paths are the host's to
    /// confirm (`apple-app-site-association`); the core keeps only the
    /// claimed ones.
    pub(crate) fn add_links_to_entitlements(
        &self,
        entitlements: &mut plist::Dictionary,
    ) -> anyhow::Result<()> {
        const KEY: &str = "com.apple.developer.associated-domains";
        let links = self.app_links();
        if links.web().is_empty() {
            return Ok(());
        }
        let mut entries = match entitlements.remove(KEY) {
            Some(plist::Value::Array(entries)) => entries,
            None => Vec::new(),
            Some(_) => anyhow::bail!(
                "ios.entitlements: `{KEY}` is not an array of domains (`[\"applinks:example.com\"]`), so the web links of nsh.json `links` cannot be added to it"
            ),
        };
        for link in links.web() {
            let entry = plist::Value::String(format!("applinks:{}", link.host()));
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
        entitlements.insert(KEY.into(), plist::Value::Array(entries));
        Ok(())
    }

    /// The file types the app opens (`"fileTypes"`), checked; those it
    /// cannot take are left out ([`read_config`] warns of them).
    pub(crate) fn file_types(&self) -> Vec<nsh_core::file_type::FileType> {
        self.file_types
            .as_ref()
            .map(nsh_core::file_type::file_types_from_json)
            .unwrap_or_default()
    }

    /// Adds the file types to a package's `app.json` `info`, where the
    /// runner reads them (the core then lets the files' `file:` URLs
    /// through).
    pub(crate) fn add_file_types_to_app_json(&self, info: &mut serde_json::Value) {
        if let Some(types) = self.file_types_json() {
            info["fileTypes"] = types;
        }
    }

    /// Adds `"dataDir"` to a package's `app.json` `info`, where the desktop
    /// release runners read it (their `setup`).
    pub(crate) fn add_data_dir_to_app_json(&self, info: &mut serde_json::Value) {
        if let Some(dir) = &self.data_dir {
            info["dataDir"] = dir.as_str().into();
        }
        if let Some(dir) = &self.log_dir {
            info["logDir"] = dir.as_str().into();
        }
    }

    /// The checked file types as JSON, for `app.json`; `None` without any.
    pub(crate) fn file_types_json(&self) -> Option<serde_json::Value> {
        let types = self.file_types();
        (!types.is_empty()).then(|| types.iter().map(|t| t.to_json()).collect())
    }

    /// What `capabilities.webview.media` lets web pages capture
    /// (`"microphone"`, `"camera"`): never granted without a declaration.
    pub(crate) fn web_media(&self, kind: &str) -> bool {
        self.capabilities
            .as_ref()
            .and_then(|c| c.pointer("/webview/media"))
            .and_then(|m| m.as_array())
            .is_some_and(|m| m.iter().any(|k| k.as_str() == Some(kind)))
    }

    /// Adds what the system shows when the app's web pages first ask for
    /// the microphone or the camera (`webview.media`), which it requires
    /// (it ends an app that asks without them). The app's `infoPlist` may
    /// word them its own way. Native modules that use them (`nsh-extra`'s
    /// `speech`) declare theirs in their crate's metadata
    /// ([`crate::module_meta`]).
    fn usage_descriptions(&self, info: &mut plist::Dictionary) {
        for (kind, key, text) in WEB_MEDIA_USAGE_DESCRIPTIONS {
            if self.web_media(kind) && !info.contains_key(key) {
                info.insert(key.into(), plist::Value::String(text.to_owned()));
            }
        }
    }

    /// The macOS entitlements web pages' media capture needs under the
    /// hardened runtime and the sandbox (`webview.media`).
    fn web_media_entitlements(&self, entitlements: &mut plist::Dictionary) {
        for (kind, key) in [
            ("microphone", "com.apple.security.device.audio-input"),
            ("camera", "com.apple.security.device.camera"),
        ] {
            if self.web_media(kind) && !entitlements.contains_key(key) {
                entitlements.insert(key.into(), true.into());
            }
        }
    }
}

/// The usage descriptions of an app whose web pages capture media
/// (`webview.media`), by kind.
pub(crate) const WEB_MEDIA_USAGE_DESCRIPTIONS: [(&str, &str, &str); 2] = [
    (
        "microphone",
        "NSMicrophoneUsageDescription",
        "The app's web pages use the microphone.",
    ),
    (
        "camera",
        "NSCameraUsageDescription",
        "The app's web pages use the camera.",
    ),
];

/// The `app.json` of a package: `info` (the app's id, ...) with the
/// links it claims (`"schemes"`, `"links"`), which its runner hands the
/// core so other links are dropped (`nsh_engine::Bundle::links`).
pub(crate) fn app_json(
    mut info: serde_json::Value,
    links: &nsh_core::url_scheme::AppLinks,
    window: Option<&serde_json::Value>,
) -> String {
    if let Some(info) = info.as_object_mut() {
        links.add_to_json(info);
    }
    if let Some(window) = window {
        info["window"] = window.clone();
    }
    info.to_string()
}

/// The `app.json` of a desktop package (Linux, Windows), which its runner
/// reads before the app runs: the app's name (the window's title), id and
/// version, the appearance its window opens in, `nsh.json` `"window"`,
/// the main window's options (`Bundle::read_trusted`), and the links it
/// claims (`"schemes"`, `"links"`), which the runner registers and hands
/// `UrlScheme.on("open", ...)`.
pub(crate) fn desktop_app_json(
    config: &AppConfig,
    name: &str,
    id: &str,
    version: &str,
) -> serde_json::Value {
    let mut info = serde_json::json!({ "name": name, "id": id, "version": version });
    if let Some(appearance) = &config.appearance {
        info["appearance"] = appearance.as_str().into();
    }
    if let Some(window) = &config.window {
        info["window"] = window.clone();
    }
    if let Some(application) = &config.application {
        info["application"] = application.clone();
    }
    if config.single_instance {
        info["singleInstance"] = true.into();
    }
    config.add_file_types_to_app_json(&mut info);
    config.add_data_dir_to_app_json(&mut info);
    if let Some(object) = info.as_object_mut() {
        config.app_links().add_to_json(object);
    }
    info
}

/// Set by `nsh run --window-size`: the size, in points, the developer asked
/// the window to open at. It takes the place of `nsh.json`
/// `window.defaultSize`, which would otherwise resize the window once the
/// app loads ([`window_json`]).
static WINDOW_SIZE: std::sync::Mutex<Option<(f64, f64)>> = std::sync::Mutex::new(None);

/// Opens this command's main window at `size` (`WxH` in points, as
/// `--window-size` gives it) whatever `nsh.json` `window.defaultSize` says
/// ([`WINDOW_SIZE`]). A size that is not two positive numbers is left to
/// the host, which reads the same argument.
pub(crate) fn set_window_size(size: &str) {
    let parsed = size.split_once('x').and_then(|(width, height)| {
        let (width, height) = (
            width.trim().parse::<f64>().ok()?,
            height.trim().parse::<f64>().ok()?,
        );
        (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
            .then_some((width, height))
    });
    *WINDOW_SIZE.lock().unwrap_or_else(|e| e.into_inner()) = parsed;
}

/// `nsh.json` `"window"` of the app at `entry` (checked), as JSON: the
/// dev server's app info carries it. Its `defaultSize` is the size
/// `--window-size` asked for, when it did ([`set_window_size`]).
pub(crate) fn window_json(entry: &Path) -> Option<String> {
    let entry = dunce::canonicalize(entry).ok()?;
    let size = *WINDOW_SIZE.lock().unwrap_or_else(|e| e.into_inner());
    // The build whose app info this is read and checked the manifest; a
    // race here only leaves the host's own window behavior in place.
    let window = read_config(&entry).ok()?.window?;
    Some(sized_window(window, size).to_string())
}

/// `window` (`nsh.json` `"window"`) with `size`, when there is one, as its
/// `defaultSize` in place of its own.
fn sized_window(mut window: serde_json::Value, size: Option<(f64, f64)>) -> serde_json::Value {
    if let (Some((width, height)), Some(object)) = (size, window.as_object_mut())
        && object.contains_key("defaultSize")
    {
        object.insert(
            "defaultSize".to_owned(),
            serde_json::json!({ "width": width, "height": height }),
        );
    }
    window
}

/// `nsh.json` `"application"` of the app at `entry` (checked), as JSON: the
/// dev server's app info carries it.
pub(crate) fn application_json(entry: &Path) -> Option<String> {
    let entry = dunce::canonicalize(entry).ok()?;
    // Best-effort as above: the build has already reported a manifest it
    // cannot read.
    read_config(&entry).ok()?.application.map(|a| a.to_string())
}

/// Says, once per app, that `nsh.json` `window.defaultVisible: false` has no
/// effect in window model v2: the app host never shows, and the app opens the
/// windows it declares with `<Window>`.
pub(crate) fn note_hidden_main_window(entry: &Path) {
    static NOTED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    let Ok(entry) = dunce::canonicalize(entry) else {
        return;
    };
    // Advisory only; the command's build or manifest read reports the file.
    let hidden = read_config(&entry)
        .ok()
        .and_then(|config| config.window)
        .and_then(|window| window.get("defaultVisible").and_then(|v| v.as_bool()))
        == Some(false);
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    if hidden && !noted.contains(&entry) {
        noted.push(entry);
        crate::ui::note(
            "nsh.json window.defaultVisible has no effect in window model v2: the app host never shows; the app opens its <Window> when ready",
        );
    }
}

/// Declares the file types the app opens in an Apple `Info.plist`
/// (`CFBundleDocumentTypes`), so the system lists the app in Open With and
/// hands it the files (`application:openURLs:`).
fn document_types(info: &mut plist::Dictionary, types: &[nsh_core::file_type::FileType]) {
    use plist::Value;
    if types.is_empty() {
        return;
    }
    let strings =
        |items: &[String]| Value::Array(items.iter().cloned().map(Value::String).collect());
    let list = types
        .iter()
        .map(|t| {
            let mut d = plist::Dictionary::new();
            d.insert("CFBundleTypeName".into(), Value::String(t.name.clone()));
            d.insert(
                "CFBundleTypeRole".into(),
                Value::String(t.role.apple().into()),
            );
            if !t.extensions.is_empty() {
                d.insert("CFBundleTypeExtensions".into(), strings(&t.extensions));
            }
            if !t.mime_types.is_empty() {
                d.insert("CFBundleTypeMIMETypes".into(), strings(&t.mime_types));
            }
            if !t.content_types.is_empty() {
                d.insert("LSItemContentTypes".into(), strings(&t.content_types));
            }
            d.insert("LSHandlerRank".into(), Value::String("Alternate".into()));
            Value::Dictionary(d)
        })
        .collect();
    info.insert("CFBundleDocumentTypes".into(), Value::Array(list));
}

/// Declares the URL schemes the app claims in an Apple `Info.plist`
/// (`CFBundleURLTypes`), so the system opens the app for their links.
fn url_types(info: &mut plist::Dictionary, id: &str, schemes: &[String]) {
    use plist::Value;
    if schemes.is_empty() {
        return;
    }
    let mut url_type = plist::Dictionary::new();
    url_type.insert("CFBundleURLName".into(), Value::String(id.to_owned()));
    url_type.insert(
        "CFBundleURLSchemes".into(),
        Value::Array(schemes.iter().cloned().map(Value::String).collect()),
    );
    info.insert(
        "CFBundleURLTypes".into(),
        Value::Array(vec![Value::Dictionary(url_type)]),
    );
}

/// Declares the activity type of the app's addresses that are no web pages
/// (`<id>.url`, `nsh_platform_apple::handoff`) in an Apple `Info.plist`
/// (`NSUserActivityTypes`, after those `infoPlist` gives) for `nsh.json`
/// `"handoff": true`.
fn activity_types(info: &mut plist::Dictionary, id: &str, handoff: bool) {
    use plist::Value;
    if !handoff {
        return;
    }
    let kind = Value::String(format!("{id}.url"));
    match info.get_mut("NSUserActivityTypes") {
        Some(Value::Array(types)) if types.contains(&kind) => {}
        Some(Value::Array(types)) => types.push(kind),
        _ => {
            info.insert("NSUserActivityTypes".into(), Value::Array(vec![kind]));
        }
    }
}

/// `nsh.json` `"web"`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebConfig {
    /// The page's host: a JS module, relative to `nsh.json`, whose
    /// `createHost(player)` returns what `nsh/host` calls reach
    /// (`createPlayer`'s `host`).
    pub(crate) host: Option<PathBuf>,
    /// The hosts the page's host module reaches (patterns, as
    /// `capabilities.network.hosts`): the page's `connect-src` allows them
    /// too, while the app's own requests stay checked against its
    /// `capabilities`.
    #[serde(default)]
    pub(crate) connect: Vec<String>,
    /// The path the site is served under (`/`, `/apps/counter/`): the page
    /// gets a `<base href>`, so it loads at any of the app's own paths
    /// (`/apps/counter/sports/football`). Without it the page's URLs are
    /// relative to the page.
    pub(crate) base: Option<String>,
    /// Whether pushed pages and open dialogs are entries of the browser's
    /// history (`createPlayer`'s `history`), on the packaged page and the
    /// dev server's; by default only where the app is the whole page, not
    /// in an iframe.
    pub(crate) history: Option<bool>,
}

/// Options of `nsh package`.
pub(crate) struct PackageOptions<'a> {
    pub(crate) entry: &'a Path,
    pub(crate) target: PackageTarget,
    pub(crate) out: &'a Path,
    pub(crate) config: AppConfig,
    /// `--id`, which takes precedence over the ID in `nsh.json`.
    pub(crate) id: Option<&'a str>,
    /// Code signing identity (iOS device builds and macOS packages).
    pub(crate) sign: Option<&'a str>,
    /// Provisioning profiles (device builds): the app's, and one for each of
    /// its app extensions (`ios.extensions`), found by bundle identifier; on
    /// macOS the app's.
    pub(crate) profiles: &'a [PathBuf],
    /// macOS `--format pkg`: the installer signing identity
    /// ("3rd Party Mac Developer Installer: …").
    pub(crate) installer_sign: Option<&'a str>,
    /// Android release keystore, key alias and password.
    pub(crate) keystore: Option<(&'a Path, &'a str, &'a str)>,
    /// Android: the ABIs of the APK (empty: [`android::DEFAULT_ABIS`], plus
    /// the device's with `run`).
    ///
    /// [`android::DEFAULT_ABIS`]: crate::android::DEFAULT_ABIS
    pub(crate) abis: &'a [String],
    /// Android: an APK or an App Bundle.
    pub(crate) format: crate::android::Format,
    /// macOS: the processors the app runs on (`None`: this Mac's).
    pub(crate) arch: Option<Arch>,
    /// Install and launch in the simulator or on the device afterwards
    /// (Linux, macOS, Windows: launch it; the web: serve it and open it in
    /// the browser).
    pub(crate) run: bool,
    /// With `run`: the simulator (name or UDID, `ios-simulator`) or the
    /// Android device (serial) to run in; `None`: the default one
    /// ([`crate::run::simulator`], [`crate::android::device`]).
    pub(crate) device: Option<&'a str>,
    /// The web: the URL the site's files are served from (`--asset-url`).
    pub(crate) asset_url: Option<&'a str>,
    /// The web: package the shared runtime (`--shared-runtime`).
    pub(crate) shared_runtime: bool,
    /// A development build for `nsh run`. Android: the APK is debuggable,
    /// so `AppActivity` takes the environment `nsh run` passes it.
    pub(crate) development: bool,
}

/// `nsh.json` `"icon"`: one PNG or SVG for every target, or one per platform
/// (`{ "macos": "icon-mac.png", "windows": "icon-win.png" }`) since their
/// conventions differ (macOS draws its artwork inset on a transparent
/// canvas, Windows edge to edge). A platform left out gets no icon.
/// Apple packages also take an Icon Composer `.icon` directory.
/// Android's may also be an adaptive icon ([`PlatformIcon::Adaptive`]).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(crate) enum AppIcon {
    /// The icon of every target.
    All(PathBuf),
    /// The icons by platform: `macos`, `windows`, `linux`, `ios`, `android`,
    /// `web` ([`AppIcon::PLATFORMS`]).
    Platforms(std::collections::BTreeMap<String, PlatformIcon>),
}

/// One platform's icon in [`AppIcon::Platforms`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "serde_json::Value")]
pub(crate) enum PlatformIcon {
    /// A PNG, SVG or Apple `.icon`.
    Image(PathBuf),
    /// Android: the layers of an adaptive icon (`{ "foreground": ..,
    /// "background": .., "monochrome": .. }`).
    Adaptive(android::AdaptiveIcon),
    /// A value that is neither, with why: [`read_config`] warns of it and
    /// leaves the platform without an icon, as it does an adaptive icon
    /// given for another platform than Android. Read here rather than
    /// failing, which would drop the whole `icon`.
    Invalid(String),
}

impl From<serde_json::Value> for PlatformIcon {
    fn from(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::String(path) => PlatformIcon::Image(path.into()),
            serde_json::Value::Object(_) => {
                let mut unknown = Vec::new();
                match serde_ignored::deserialize::<_, _, android::AdaptiveIcon>(&value, |key| {
                    unknown.push(key.to_string())
                }) {
                    Ok(icon) => PlatformIcon::Adaptive(android::AdaptiveIcon { unknown, ..icon }),
                    Err(e) => PlatformIcon::Invalid(e.to_string()),
                }
            }
            _ => PlatformIcon::Invalid(
                "expected the path of a PNG or SVG, or (Android) an adaptive icon's layers".into(),
            ),
        }
    }
}

impl AppIcon {
    /// The keys of [`AppIcon::Platforms`].
    const PLATFORMS: [&str; 6] = ["macos", "windows", "linux", "ios", "android", "web"];

    /// The icon of `target`'s platform.
    pub(crate) fn of(&self, target: PackageTarget) -> Option<android::Icon<'_>> {
        let platform = match target {
            PackageTarget::Ios | PackageTarget::IosSimulator => "ios",
            PackageTarget::Android => "android",
            PackageTarget::Linux => "linux",
            PackageTarget::Macos => "macos",
            PackageTarget::Windows => "windows",
            PackageTarget::Web => "web",
            PackageTarget::Tui | PackageTarget::Gpui => return None,
        };
        match self {
            AppIcon::All(icon) => Some(android::Icon::Image(icon)),
            AppIcon::Platforms(icons) => match icons.get(platform)? {
                PlatformIcon::Image(icon) => Some(android::Icon::Image(icon)),
                PlatformIcon::Adaptive(icon) => Some(android::Icon::Adaptive(icon)),
                PlatformIcon::Invalid(_) => None,
            },
        }
    }
}

impl AppConfig {
    /// The app's icon for `target` (`nsh.json` `"icon"`, or `--icon`): a
    /// PNG, SVG or Apple `.icon`. See [`AppConfig::android_icon`] for adaptive icons.
    pub(crate) fn icon(&self, target: PackageTarget) -> Option<&Path> {
        match self.icon.as_ref()?.of(target)? {
            android::Icon::Image(icon) => Some(icon),
            android::Icon::Adaptive(_) => None,
        }
    }

    /// A PNG as it is, an SVG rasterized into `dir` (`.nsh`), or an Icon
    /// Composer document: an `.icns` for AppKit, the document itself for iOS.
    /// Every reader of `nsh.json` `"icon"` goes through this (or
    /// [`AppConfig::svg_icon_png`]), so an SVG works wherever a PNG does.
    pub(crate) fn icon_file(
        &self,
        target: PackageTarget,
        dir: &Path,
    ) -> anyhow::Result<Option<PathBuf>> {
        if target == PackageTarget::Macos
            && let Some(icon) = self.icon(target).filter(|path| is_composer_icon(path))
        {
            // The unbundled host needs the image, not the compiled catalog.
            fs::create_dir_all(dir)?;
            let out = dir.join(format!("icon-macos-{}", std::process::id()));
            fs::create_dir(&out)?;
            let image = dir.join("icon-macos.icns");
            let result = (|| {
                let resources = out.join("Resources");
                fs::create_dir(&resources)?;
                compile_host_icon(Some(icon), None, &resources, "macosx", MACOS_MINIMUM)?;
                fs::rename(resources.join("AppIcon.icns"), &image)
                    .context("install the host's icon")
            })();
            fs::remove_dir_all(&out)?;
            result?;
            return Ok(Some(image));
        }
        Ok(match self.svg_icon_png(target, dir)? {
            Some(png) => Some(png),
            None => self.icon(target).map(Path::to_path_buf),
        })
    }

    /// When `target`'s icon is an SVG: it drawn as a 1024-pixel PNG in
    /// `dir`, under a name of its own for the platform (overwritten on each
    /// call, so a stale file from an earlier run never gets in the way).
    pub(crate) fn svg_icon_png(
        &self,
        target: PackageTarget,
        dir: &Path,
    ) -> anyhow::Result<Option<PathBuf>> {
        let Some(source) = self.icon(target).filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
        }) else {
            return Ok(None);
        };
        let image = render_package_svg(
            &fs::read(source).with_context(|| format!("read {}", source.display()))?,
        )
        .with_context(|| format!("rasterize app icon {}", source.display()))?;
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("icon-{}.png", format!("{target:?}").to_lowercase()));
        let mut file =
            fs::File::create(&path).with_context(|| format!("create {}", path.display()))?;
        image
            .write_to(&mut file, image::ImageFormat::Png)
            .with_context(|| format!("write {}", path.display()))?;
        Ok(Some(path))
    }

    /// The app's Android launcher icon: a PNG, SVG or adaptive icon.
    pub(crate) fn android_icon(&self) -> Option<android::Icon<'_>> {
        self.icon.as_ref()?.of(PackageTarget::Android)
    }

    /// The macOS development host's arguments for the app (`nsh run`,
    /// `nsh test`): its activation policy ([`MacosConfig::host_args`]) and
    /// its icon. The host is an executable without an app bundle around it,
    /// so the Dock and the app switcher show the app's icon only when the
    /// host is given it.
    /// SVG and Icon Composer inputs become images in `work` (`.nsh`);
    /// a broken one warns and leaves the host's own icon.
    pub(crate) fn macos_host_args(&self, work: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = self.macos.host_args().into_iter().map(Into::into).collect();
        match self.icon_file(PackageTarget::Macos, work) {
            Ok(Some(icon)) => args.extend(["--icon".into(), icon.into()]),
            Ok(None) => {}
            Err(err) => ui::warn(format!("the app's icon: {err:#}")),
        }
        args
    }
}

/// Fails when the `nsh.json` of `entry` asks for NSH versions
/// (`"nsh": ">=0.5"`) this CLI is not one of, with one message that names
/// both, before a build fails on what the other version lacks.
pub(crate) fn check_nsh_version(entry: &Path) -> anyhow::Result<()> {
    let path = nsh_bundler::app_dir::config_dir_of(entry).join("nsh.json");
    let text = match nsh_bundler::app_dir::read_optional(&path) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(());
    };
    nsh_version_error(&value["nsh"], env!("CARGO_PKG_VERSION"))
        .map_or(Ok(()), |e| Err(anyhow::anyhow!("{}: {e}", path.display())))
}

/// Why `required` (`nsh.json` `"nsh"`) does not take NSH `version`, if it
/// does not.
fn nsh_version_error(required: &serde_json::Value, version: &str) -> Option<String> {
    if required.is_null() {
        return None;
    }
    let Some(text) = required.as_str() else {
        return Some("\"nsh\" must be a version requirement string, e.g. \">=0.5\"".into());
    };
    let req = match semver::VersionReq::parse(text) {
        Ok(req) => req,
        Err(e) => {
            return Some(format!(
                "\"nsh\": invalid version requirement {text:?}: {e}"
            ));
        }
    };
    // A nightly or other prerelease counts as its release.
    let mut this = semver::Version::parse(version).ok()?;
    this.pre = semver::Prerelease::EMPTY;
    (!req.matches(&this)).then(|| format!("this app requires nsh {text}; this is nsh {version}"))
}

/// The app's own iOS asset catalog, beside the `nsh.json` in `dir`.
fn ios_asset_catalog(dir: &Path) -> Option<PathBuf> {
    Some(dir.join("ios").join("Assets.xcassets")).filter(|catalog| catalog.is_dir())
}

/// Reads the `nsh.json` of `entry`, if any: beside it, or the one above
/// that names it (`"entry"`, `nsh_bundler::app_dir::config_dir_of`);
/// relative paths become absolute, from its directory.
pub(crate) fn read_config(entry: &Path) -> anyhow::Result<AppConfig> {
    let config_dir = nsh_bundler::app_dir::config_dir_of(entry);
    let dir = config_dir.as_path();
    let path = dir.join("nsh.json");
    let text = match nsh_bundler::app_dir::read_optional(&path) {
        Ok(Some(text)) => text,
        // An app without an `nsh.json` has the defaults.
        Ok(None) => {
            let mut config = AppConfig {
                localizations: app_localizations(dir, None),
                ..AppConfig::default()
            };
            config.ios.asset_catalog = ios_asset_catalog(dir);
            return Ok(config);
        }
        // One that exists but does not read (not UTF-8, no permission) is
        // not an absent one: its id, name and signing would silently be
        // the defaults'.
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let (mut config, fields) =
        parse_config_with_warnings(&text).with_context(|| format!("invalid {}", path.display()))?;
    let mut ignored = Vec::new();
    crate::module_meta::keep_app_android_elements(
        &mut config.android.queries,
        &mut config.android.application,
        &mut ignored,
    );
    if let Some(value) = &config.tui.points_per_cell
        && let Err(e) = crate::run::parse_points_per_cell(value)
    {
        ignored.push(format!("tui.pointsPerCell: {e}"));
        config.tui.points_per_cell = None;
    }
    let (schemes, schemes_ignored) =
        nsh_core::url_scheme::schemes_from_json_lenient(&serde_json::json!(config.schemes));
    config.schemes = schemes;
    ignored.extend(schemes_ignored);
    if let Some(links) = &config.links {
        let (_, links_ignored) = nsh_core::url_scheme::AppLinks::from_json_lenient(
            &serde_json::json!({ "links": links }),
        );
        ignored.extend(links_ignored);
    }
    if let Some(types) = &config.file_types {
        let (_, types_ignored) = nsh_core::file_type::parse_file_types(types);
        ignored.extend(types_ignored);
    }
    // The bundler warns of another value.
    if !matches!(
        config.appearance.as_deref(),
        None | Some("light" | "dark" | "system")
    ) {
        config.appearance = None;
    }
    if let Some(window) = &config.window
        && let Err(e) = nsh_core::desktop::MainWindowOptions::from_json(window)
    {
        ignored.push(format!("window: {e}"));
        config.window = None;
    }
    if let Some(application) = &config.application
        && let Err(e) = nsh_core::desktop::ApplicationOptions::from_json(application)
    {
        ignored.push(format!("application: {e}"));
        config.application = None;
    }
    // Both name the package's files (`<name>.app`, `<id>.desktop`) and the
    // directory a package replaces, so neither may reach out of it.
    for (key, value) in [("name", &mut config.name), ("id", &mut config.id)] {
        if let Some(text) = value.as_deref()
            && !is_file_name(text)
        {
            ignored.push(format!(
                "{key}: `{text}` is part of the packages' file names, so it is not empty, `.` or `..` and has no `/`, `\\` or control character"
            ));
            *value = None;
        }
    }
    config.localized_names.retain(|language, name| {
        let Err(why) = check_localized_name(language, name) else {
            return true;
        };
        ignored.push(format!("localizedNames.{language}: {why}"));
        false
    });
    // The runner resolves it again on the user's machine, with their home.
    if let Some(dir) = &config.data_dir
        && nsh_engine::resolve_data_dir(dir).is_none()
    {
        ignored.push(format!(
            "dataDir: `{dir}` is neither an absolute path nor `${{homeDir}}/...` (no `..`, no other `${{...}}`)"
        ));
        config.data_dir = None;
    }
    if let Some(dir) = &config.log_dir
        && nsh_engine::resolve_data_dir(dir).is_none()
    {
        ignored.push(format!(
            "logDir: `{dir}` is neither an absolute path nor `${{homeDir}}/...` (no `..`, no other `${{...}}`)"
        ));
        config.log_dir = None;
    }
    for library in &mut config.android.libraries {
        library.path = dir.join(&library.path);
    }
    config.ios.asset_catalog = ios_asset_catalog(dir);
    config.ios.extensions = crate::app_extensions::read(
        std::mem::take(&mut config.ios.extensions),
        dir,
        ApplePlatform::Ios,
        &mut ignored,
    );
    config.macos.extensions = crate::app_extensions::read(
        std::mem::take(&mut config.macos.extensions),
        dir,
        ApplePlatform::Macos,
        &mut ignored,
    );
    config.icon = match config.icon {
        Some(AppIcon::All(icon)) => Some(AppIcon::All(dir.join(icon))),
        Some(AppIcon::Platforms(icons)) => Some(AppIcon::Platforms(
            icons
                .into_iter()
                .filter_map(|(platform, icon)| {
                    if !AppIcon::PLATFORMS.contains(&platform.as_str()) {
                        ignored.push(format!("unknown key `icon.{platform}`"));
                        return None;
                    }
                    let icon = match icon {
                        PlatformIcon::Image(path) => PlatformIcon::Image(dir.join(path)),
                        PlatformIcon::Adaptive(icon) if platform == "android" => {
                            ignored.extend(
                                icon.unknown
                                    .iter()
                                    .map(|key| format!("unknown key `icon.android.{key}`")),
                            );
                            PlatformIcon::Adaptive(icon.relative_to(dir))
                        }
                        PlatformIcon::Adaptive(_) => {
                            ignored.push(format!(
                                "icon.{platform}: an adaptive icon is Android's only; give the path of a PNG or SVG"
                            ));
                            return None;
                        }
                        PlatformIcon::Invalid(why) => {
                            ignored.push(format!("icon.{platform}: {why}"));
                            return None;
                        }
                    };
                    Some((platform, icon))
                })
                .collect(),
        )),
        None => None,
    };
    crate::apple::keep_privacy_manifest(&mut config.ios.privacy_manifest, &mut ignored);
    warn_ignored(&path, fields, &ignored);
    config.ios.launch_screen = config
        .ios
        .launch_screen
        .map(|screen| screen.relative_to(dir));
    config.android.launch_screen = config
        .android
        .launch_screen
        .map(|screen| screen.relative_to(dir));
    add_localized_names(&mut config.ios.info_plist_strings, &config.localized_names);
    add_localized_names(
        &mut config.macos.info_plist_strings,
        &config.localized_names,
    );
    config.ios.check(ApplePlatform::Ios)?;
    config.macos.check()?;
    config.web.host = config.web.host.map(|host| dir.join(host));
    config.localizations = app_localizations(dir, config.locales.as_ref());
    Ok(config)
}

/// Checks an entry of `nsh.json` `localizedNames`: a language as Xcode
/// names it ([`crate::apple::check_language`]), the one spelling every
/// platform's form is made from, and a name of one line.
fn check_localized_name(language: &str, name: &str) -> Result<(), String> {
    crate::apple::check_language(language)?;
    if name.trim().is_empty() {
        return Err("the name is empty".into());
    }
    if name.chars().any(char::is_control) {
        return Err(format!(
            "{name:?} has a control character; the name is one line of text"
        ));
    }
    Ok(())
}

/// Adds `names` (`nsh.json` `localizedNames`) to an Apple platform's
/// `infoPlistStrings` as each language's `CFBundleDisplayName` and
/// `CFBundleName`, which the app's own translations of them replace. The
/// languages are then the bundle's as any of `infoPlistStrings`
/// ([`bundle_languages`]); an entry of another form stays as it is, for
/// the platform's check to report.
fn add_localized_names(
    strings: &mut serde_json::Map<String, serde_json::Value>,
    names: &std::collections::BTreeMap<String, String>,
) {
    for (language, name) in names {
        let texts = strings
            .entry(language.clone())
            .or_insert_with(|| serde_json::Value::Object(Default::default()));
        let Some(texts) = texts.as_object_mut() else {
            continue;
        };
        for key in ["CFBundleDisplayName", "CFBundleName"] {
            texts
                .entry(key)
                .or_insert_with(|| serde_json::Value::String(name.clone()));
        }
    }
}

/// The locales the localized keys of a `.desktop` entry (`Name[zh_CN]`)
/// and of AppStream metainfo name for a language as Xcode names it:
/// gettext's `lang_COUNTRY@MODIFIER`, each with whether its region only
/// stands for the language's script. A Chinese script without a region
/// stands for the regions that write it, as Apple and Android match it
/// (`zh-Hans` is `zh_CN` and `zh_SG`, `zh-Hant` `zh_TW`, `zh_HK` and
/// `zh_MO`); a region given beside it wins (`zh-Hant-HK` is `zh_HK`).
/// Latin and Cyrillic are modifiers (`sr-Latn` is `sr@latin`). Empty for a
/// language these locales do not name: another script, a numeric region
/// (`es-419`).
pub(crate) fn desktop_locales(language: &str) -> Vec<(String, bool)> {
    let mut parts = language.split('-');
    let Some(lang) = parts.next() else {
        return Vec::new();
    };
    let (mut script, mut region) = (None, None);
    for part in parts {
        if part.len() == 4 {
            script = Some(part);
        } else {
            region = Some(part);
        }
    }
    if region.is_some_and(|region| region.bytes().all(|b| b.is_ascii_digit())) {
        return Vec::new();
    }
    let modifier = match (lang, script) {
        (_, None) | ("zh", Some("Hans" | "Hant")) => None,
        (_, Some("Latn")) => Some("latin"),
        (_, Some("Cyrl")) => Some("cyrillic"),
        (_, Some(_)) => return Vec::new(),
    };
    let locale = |region: Option<&str>| {
        let mut locale = lang.to_owned();
        if let Some(region) = region {
            locale.push('_');
            locale.push_str(region);
        }
        if let Some(modifier) = modifier {
            locale.push('@');
            locale.push_str(modifier);
        }
        locale
    };
    let regions: &[&str] = match (lang, script, region) {
        ("zh", Some("Hans"), None) => &["CN", "SG"],
        ("zh", Some("Hant"), None) => &["TW", "HK", "MO"],
        _ => &[],
    };
    if regions.is_empty() {
        return vec![(locale(region), false)];
    }
    regions
        .iter()
        .map(|region| (locale(Some(region)), true))
        .collect()
}

/// `names` (`nsh.json` `localizedNames`) by the locales of a `.desktop`
/// entry ([`desktop_locales`]), sorted by locale: a language without one is
/// left out. Where two languages name one locale, a region given wins over
/// one a script stands for (`zh-HK` over `zh-Hant` for `zh_HK`); of two
/// alike (`zh-CN`, `zh-Hans-CN`), the first of the keys, sorted, is kept.
pub(crate) fn desktop_names(
    names: &std::collections::BTreeMap<String, String>,
) -> Vec<(String, &str)> {
    let mut out: std::collections::BTreeMap<String, (bool, &str)> = Default::default();
    for (language, name) in names {
        for (locale, implied) in desktop_locales(language) {
            match out.entry(locale) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert((implied, name));
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    if entry.get().0 && !implied {
                        entry.insert((implied, name));
                    }
                }
            }
        }
    }
    out.into_iter()
        .map(|(locale, (_, name))| (locale, name))
        .collect()
}

/// The locales of the app in `dir` ([`nsh_i18n::app_locales`]), from
/// `nsh.json`'s `locales` (its tags; the bundler warns of other values)
/// or `locales/`'s translations (the bundler reports one it cannot read).
fn app_localizations(dir: &Path, locales: Option<&serde_json::Value>) -> Vec<String> {
    let locales = locales.and_then(serde_json::Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    });
    let translations = match locales {
        Some(_) => Default::default(),
        None => nsh_i18n::read_translations(dir).unwrap_or_default(),
    };
    nsh_i18n::app_locales(&translations, locales.as_deref())
}

/// Declares the app's locales to Apple's systems (`CFBundleLocalizations`,
/// English, the development region, first): system UI, such as AppKit's and
/// UIKit's menus, shows in the language the app does, which without it is
/// English whatever the user's. The languages of the app's `Info.plist`
/// strings (`strings`, `<platform>.infoPlistStrings`) are among them
/// ([`bundle_languages`]).
fn bundle_localizations(
    d: &mut plist::Dictionary,
    config: &AppConfig,
    strings: &serde_json::Map<String, serde_json::Value>,
) {
    let list = bundle_languages(&config.localizations, strings);
    if !list.is_empty() {
        d.insert(
            "CFBundleLocalizations".into(),
            plist::Value::Array(list.into_iter().map(plist::Value::String).collect()),
        );
    }
}

/// The languages an Apple bundle declares (`CFBundleLocalizations`): none
/// for an app with neither `locales` nor `Info.plist` strings, else
/// English, the development region, first, then `locales` and the
/// languages `strings` (`<platform>.infoPlistStrings`) has text in, whose
/// `.lproj` directories the bundle carries; one without text has none. The
/// development region has no directory: listed, it stays the language of
/// every user whose language the app does not have.
pub(crate) fn bundle_languages(
    locales: &[String],
    strings: &serde_json::Map<String, serde_json::Value>,
) -> Vec<String> {
    let translated = strings
        .iter()
        .filter(|(_, texts)| texts.as_object().is_some_and(|texts| !texts.is_empty()))
        .map(|(language, _)| language);
    let mut list = Vec::new();
    for language in locales.iter().chain(translated) {
        if list.is_empty() {
            list.push("en".to_owned());
        }
        if !list.contains(language) {
            list.push(language.clone());
        }
    }
    list
}

struct IgnoredField {
    path: String,
    code: &'static str,
    message: String,
}

#[cfg(test)]
pub(crate) fn parse_config(text: &str) -> anyhow::Result<(AppConfig, Vec<String>)> {
    let (config, fields) = parse_config_with_warnings(text)?;
    Ok((config, fields.into_iter().map(|f| f.message).collect()))
}

/// `nsh.json`'s text as an [`AppConfig`], with what it left out: keys it
/// does not know (`unknown key `updater.channel``) and values of a form it
/// does not know (`build: invalid type: string "7", expected u32`), a newer
/// NSH's or typos. Only text that is no JSON object is an error.
fn parse_config_with_warnings(text: &str) -> anyhow::Result<(AppConfig, Vec<IgnoredField>)> {
    let mut value: serde_json::Value = serde_json::from_str(text)?;
    if !value.is_object() {
        bail!("expected an object");
    }
    // Give a missing appearance a path of its own. Do this only on the
    // original input: a value removed below must not be reported twice.
    for platform in ["ios", "android"] {
        let Some(screen) = value
            .get_mut(platform)
            .and_then(|v| v.get_mut("launchScreen"))
        else {
            continue;
        };
        for field in ["background", "image"] {
            if let Some(pair) = screen
                .get_mut(field)
                .and_then(serde_json::Value::as_object_mut)
            {
                pair.entry("light").or_insert(serde_json::Value::Null);
                pair.entry("dark").or_insert(serde_json::Value::Null);
            }
        }
    }
    let mut ignored = Vec::new();
    // Each round leaves out the value that failed, until the rest reads;
    // every value can fail once at most.
    loop {
        let mut unknown = Vec::new();
        let read = serde_path_to_error::deserialize::<_, AppConfig>(
            serde_ignored::Deserializer::new(&value, &mut |key: serde_ignored::Path<'_>| {
                let mut name = String::new();
                key_name(&key, &mut name);
                unknown.push(IgnoredField {
                    message: format!("unknown key `{name}`"),
                    path: name,
                    code: "nsh-unknown-key",
                });
            }),
        );
        match read {
            Ok(config) => {
                ignored.extend(unknown);
                return Ok((config, ignored));
            }
            Err(e) => {
                let at = e.path().clone();
                if !remove_at(&mut value, &at) {
                    return Err(e.into_inner().into());
                }
                let path = at.to_string();
                ignored.push(IgnoredField {
                    message: format!("{path}: {}", e.into_inner()),
                    path,
                    code: "nsh-invalid-value",
                });
            }
        }
    }
}

/// Removes the value at `path` from `value`; `false` when there is none
/// (the root).
fn remove_at(value: &mut serde_json::Value, path: &serde_path_to_error::Path) -> bool {
    use serde_path_to_error::Segment;
    let segments: Vec<&Segment> = path.iter().collect();
    let Some((last, parents)) = segments.split_last() else {
        return false;
    };
    let mut at = value;
    for segment in parents {
        let next = match (segment, at) {
            (Segment::Map { key }, serde_json::Value::Object(o)) => o.get_mut(key),
            (Segment::Seq { index }, serde_json::Value::Array(a)) => a.get_mut(*index),
            _ => None,
        };
        match next {
            Some(next) => at = next,
            None => return false,
        }
    }
    match (last, at) {
        (Segment::Map { key }, serde_json::Value::Object(o)) => o.remove(key).is_some(),
        (Segment::Seq { index }, serde_json::Value::Array(a)) if *index < a.len() => {
            a.remove(*index);
            true
        }
        _ => false,
    }
}

/// A key's path as `nsh.json` writes it (`updater.channel`): the steps
/// through `Option`s and newtypes are not keys.
fn key_name(path: &serde_ignored::Path<'_>, out: &mut String) {
    use serde_ignored::Path;
    let mut step = |parent: &Path<'_>, segment: &dyn std::fmt::Display| {
        key_name(parent, out);
        if !out.is_empty() {
            out.push('.');
        }
        out.push_str(&segment.to_string());
    };
    match path {
        Path::Root => {}
        Path::Map { parent, key } => step(parent, key),
        Path::Seq { parent, index } => step(parent, index),
        Path::Some { parent }
        | Path::NewtypeStruct { parent }
        | Path::NewtypeVariant { parent } => key_name(parent, out),
    }
}

/// Warns of what `nsh.json` left out, once per file: a command reads it
/// several times.
fn warn_ignored(path: &Path, fields: Vec<IgnoredField>, ignored: &[String]) {
    static WARNED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    if fields.is_empty() && ignored.is_empty() {
        return;
    }
    let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
    if warned.iter().any(|p| p == path) {
        return;
    }
    warned.push(path.to_owned());
    let warn = |what: &str, field| {
        crate::check::warn_manifest(
            format!("nsh.json: {what}, ignored (one of a newer NSH, or a typo)"),
            field,
        );
    };
    for field in fields {
        warn(&field.message, Some((field.path, field.code)));
    }
    for what in ignored {
        warn(what, None);
    }
}

/// `nsh.json` `web.host` (`read_config` made it absolute), canonical: the
/// file must be inside the app's directory, symbolic links resolved, as the
/// page ships it as it is.
pub(crate) fn web_host_module(entry: &Path, host: &Path) -> anyhow::Result<PathBuf> {
    let dir = dunce::canonicalize(nsh_bundler::app_dir::config_dir_of(entry))
        .with_context(|| format!("the app's directory of {}", entry.display()))?;
    let module = dunce::canonicalize(host)
        .with_context(|| format!("nsh.json web.host {}", host.display()))?;
    if !module.starts_with(&dir) {
        bail!(
            "nsh.json web.host {} must be inside the app's directory {}",
            host.display(),
            dir.display()
        );
    }
    Ok(module)
}

/// The app's display name and id: from the config, else the name of its
/// directory (`nsh.json`'s, else the entry's) and `com.example.<name>`.
pub(crate) fn name_and_id(entry: &Path, config: &AppConfig) -> (String, String) {
    let name = config.name.clone().unwrap_or_else(|| {
        nsh_bundler::app_dir::config_dir_of(entry)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "App".to_owned())
    });
    let id = config.id.clone().unwrap_or_else(|| {
        let slug: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_lowercase();
        // A name without ASCII letters or digits would leave an empty,
        // invalid last segment.
        let slug = if slug.is_empty() { "app" } else { &slug };
        format!("com.example.{slug}")
    });
    (name, id)
}

/// Reads `nsh.json` for development-host startup. A file that cannot be
/// read is still an error, but invalid JSON syntax is the default
/// configuration: the dev server must start so the build can publish that
/// parse error and the session can recover when the file is fixed.
pub(crate) fn read_config_or_default_on_parse_error(entry: &Path) -> anyhow::Result<AppConfig> {
    match read_config(entry) {
        Ok(config) => Ok(config),
        Err(error)
            if error
                .chain()
                .any(|cause| cause.downcast_ref::<serde_json::Error>().is_some()) =>
        {
            Ok(AppConfig::default())
        }
        Err(error) => Err(error),
    }
}

/// The ID for `target`, using `--id` verbatim or adapting the app ID for Android.
pub(crate) fn configured_id(
    config_id: Option<&str>,
    target: Option<nsh_core::platform::Os>,
    cli_id: Option<&str>,
) -> anyhow::Result<Option<String>> {
    if target != Some(nsh_core::platform::Os::Android) {
        return Ok(cli_id.or(config_id).map(str::to_owned));
    }
    if let Some(id) = cli_id {
        android::check_application_id(id, "--id")?;
        return Ok(Some(id.to_owned()));
    }
    config_id.map(android::derive_application_id).transpose()
}

/// The app's id (`nsh.json` `"id"`, else made up from its name as
/// [`name_and_id`] does): it travels with the bundle (`app.json`, the dev
/// server's messages) and names where the app keeps its data.
pub(crate) fn app_id(entry: &Path) -> anyhow::Result<String> {
    let entry = dunce::canonicalize(entry)?;
    let config = read_config_or_default_on_parse_error(&entry)?;
    Ok(name_and_id(&entry, &config).1)
}

/// [`name_and_id`] for a release (`nsh package`, `nsh publish`): the id
/// must be the app's own, written in `nsh.json`, since it also names where
/// the app keeps its data (`nsh/storage`) and two apps with one id share it.
pub(crate) fn release_name_and_id(
    entry: &Path,
    config: &AppConfig,
) -> anyhow::Result<(String, String)> {
    let Some(id) = &config.id else {
        bail!(
            "nsh.json needs an `id` for a release, in reverse-DNS form (`com.yourcompany.app`): it names the app and where it keeps its data, so no other app may use it"
        );
    };
    if id.starts_with("com.example.") {
        ui::warn(format!(
            "app id `{id}` is a placeholder: give the app an id under a domain you own before releasing it, as apps with one id share their data"
        ));
    }
    Ok(name_and_id(entry, config))
}

/// Whether the TSX app at `entry` builds its own release runner for
/// `target` (`rust_app::runner_only`): this machine's desktop, with cargo
/// here and no prebuilt runtime asked for (`NSH_RUNTIME`). It is then the
/// app of this command ([`crate::rust_app::current`]). Another OS's
/// package keeps the prebuilt runner, which needs no cross toolchain.
fn trimmed_runner(entry: &Path, target: PackageTarget) -> bool {
    let this_machine = match target {
        PackageTarget::Linux => cfg!(target_os = "linux"),
        PackageTarget::Macos => cfg!(target_os = "macos"),
        PackageTarget::Windows => cfg!(windows),
        // iOS's runner builds with Xcode's SDK, so only on macOS.
        PackageTarget::Ios | PackageTarget::IosSimulator => cfg!(target_os = "macos"),
        // Android's library is cross-compiled with the NDK on any OS;
        // without it (or the Rust target) the build fails and the package
        // gets the prebuilt library.
        PackageTarget::Android => true,
        _ => false,
    };
    if !this_machine || std::env::var_os("NSH_RUNTIME").is_some() {
        return false;
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let has_cargo = std::process::Command::new(cargo)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !has_cargo {
        ui::note(
            "no cargo here: the package has the prebuilt runner, with every native feature; \
             install Rust (rustup.rs) to build one with only those the app uses",
        );
        return false;
    }
    match crate::rust_app::runner_only(entry) {
        Ok(app) => {
            crate::rust_app::set_current(app);
            true
        }
        Err(e) => {
            ui::warn(format!(
                "the prebuilt runner it is, with every native feature: {e:#}"
            ));
            false
        }
    }
}

struct PackageIconPng(PathBuf);

impl Drop for PackageIconPng {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// Draw on the square canvas the packagers expect, without stretching the
// artwork. The renderer returns premultiplied RGBA, but PNG stores straight
// alpha; don't darken translucent edges when the platform reads it back.
fn render_package_svg(bytes: &[u8]) -> anyhow::Result<image::RgbaImage> {
    const SIDE: u32 = 1024;
    let mut raster = nsh_core::svg::rasterize(bytes, SIDE)?;
    for pixel in raster.pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    let pixels = image::RgbaImage::from_raw(raster.width, raster.height, raster.pixels)
        .context("read rasterized app icon pixels")?;
    if raster.width == SIDE && raster.height == SIDE {
        return Ok(pixels);
    }
    let mut canvas = image::RgbaImage::new(SIDE, SIDE);
    image::imageops::replace(
        &mut canvas,
        &pixels,
        i64::from((SIDE - raster.width) / 2),
        i64::from((SIDE - raster.height) / 2),
    );
    Ok(canvas)
}

/// Checks the selected target's icon and rasterizes SVGs. Existing PNGs
/// and Android adaptive layers still go to their original packagers.
fn prepare_package_icon(
    config: &mut AppConfig,
    target: PackageTarget,
    dir: &Path,
) -> anyhow::Result<Option<PackageIconPng>> {
    if !target.supports_icon_composer()
        && let Some(icon) = config.icon(target).filter(|path| is_composer_icon(path))
    {
        bail!(
            "{}: .icon is only for iOS and macOS; set a per-platform icon in nsh.json or pass --icon with a PNG or SVG",
            icon.display()
        );
    }
    let Some(png) = config.svg_icon_png(target, dir)? else {
        return Ok(None);
    };
    config.icon = Some(AppIcon::All(png.clone()));
    Ok(Some(PackageIconPng(png)))
}

pub(crate) fn package(mut options: PackageOptions<'_>) -> anyhow::Result<()> {
    if options.asset_url.is_some() && options.target != PackageTarget::Web {
        bail!("--asset-url is where a web site's files are served from: package with --target web");
    }
    // `--shared-runtime` only means something for the web; other targets ignore it.
    if options.target != PackageTarget::Web {
        options.shared_runtime = false;
    }
    if let Some(url) = options.asset_url {
        crate::web::check_asset_url(url)?;
    }
    if options.target == PackageTarget::Gpui {
        let instead = PackageTarget::desktop()
            .and_then(|t| clap::ValueEnum::to_possible_value(&t))
            .map_or("macos, windows or linux".to_owned(), |v| {
                v.get_name().to_owned()
            });
        bail!(
            "GPUI is the backend for embedding in GPUI and GPUI Kit apps (`AppView`), not for packages: \
             package this app with --target {instead}"
        );
    }
    if !options.abis.is_empty() && options.target != PackageTarget::Android {
        bail!("--abi only applies to --target android");
    }
    if options.target == PackageTarget::Windows
        && options.sign.is_some()
        && options.format != crate::android::Format::Msix
    {
        bail!("--sign signs the MSIX package on Windows: add --format msix");
    }
    if options.arch.is_some() && options.target != PackageTarget::Macos {
        bail!("--arch only applies to --target macos");
    }
    if options.device.is_some() {
        if !matches!(
            options.target,
            PackageTarget::IosSimulator | PackageTarget::Android
        ) {
            bail!("--device only applies to --target ios-simulator or android");
        }
        if !options.run {
            bail!("--device is where --run installs the app: add --run");
        }
    }
    if options.format == crate::android::Format::Msix {
        if options.target != PackageTarget::Windows {
            bail!("--format msix only applies to --target windows");
        }
    } else if options.format.is_linux() {
        if options.target != PackageTarget::Linux {
            bail!("--format appimage, flatpak, deb and rpm only apply to --target linux");
        }
        if options.run {
            bail!(
                "--run launches the packaged directory: drop --format, or open the package itself"
            );
        }
    } else if options.format == crate::android::Format::Pkg {
        if options.target != PackageTarget::Macos {
            bail!("--format pkg only applies to --target macos");
        }
        check_mac_app_store_options(&options)?;
        if options.config.updater.is_some() {
            ui::note(
                "the Mac App Store updates the app itself: the package leaves out nsh.json updater",
            );
            options.config.updater = None;
        }
    } else if options.format != crate::android::Format::Apk {
        if options.target != PackageTarget::Android {
            bail!("--format aab only applies to --target android");
        }
        if options.run {
            bail!(
                "--run installs an APK: drop --format aab, or install the bundle with bundletool"
            );
        }
    }
    if options.installer_sign.is_some() && options.format != crate::android::Format::Pkg {
        bail!("--installer-sign signs a Mac App Store package: add --target macos --format pkg");
    }
    if !options.profiles.is_empty() && options.target == PackageTarget::Macos {
        if options.sign.is_none() {
            bail!("--profile is embedded in a signed app: add --sign <identity>");
        }
        if options.profiles.len() > 1 {
            bail!("a macOS package takes one --profile, the app's");
        }
    }
    // The bundle's appInfo(), updater metadata and platform package all
    // use the identity selected for this build.
    options.config.id = configured_id(
        options.config.id.as_deref(),
        options.target.asset_target(),
        options.id,
    )?;
    let entry = dunce::canonicalize(options.entry)?;
    // What the app's crates and nshm declare for the package (an
    // `Info.plist` key, a manifest entry), under what `nsh.json` sets.
    if let Some((triples, platform)) = options.target.module_meta_triples(options.arch)
        && let Some(app) = crate::rust_app::current()
    {
        crate::module_meta::ModuleMeta::of_workspace(&app.workspace().join("Cargo.toml"), triples)?
            .apply(&mut options.config, platform)?;
        match platform {
            crate::module_meta::Platform::Ios => options.config.ios.check(ApplePlatform::Ios)?,
            crate::module_meta::Platform::Macos => options.config.macos.check()?,
            crate::module_meta::Platform::Android => {}
        }
    }
    // After the merge: a crate may declare the sandbox or the category.
    if options.format == crate::android::Format::Pkg {
        check_mac_app_store_app(&options)?;
    }
    let _icon_png = prepare_package_icon(
        &mut options.config,
        options.target,
        &config_dir(&entry).join(".nsh"),
    )?;
    let config = &options.config;
    let (name, id) = release_name_and_id(&entry, config)?;
    let links = config.app_links();
    if options.target == PackageTarget::Web && !links.schemes().is_empty() {
        ui::warn(
            "nsh.json schemes: a web page opens from its address, so the schemes are left out",
        );
    }
    if options.target == PackageTarget::Web && !links.web().is_empty() {
        ui::warn("nsh.json links: a web page is its own link, so the links are left out");
    }
    if matches!(
        options.target,
        PackageTarget::Linux | PackageTarget::Windows
    ) && !links.web().is_empty()
    {
        ui::warn(
            "nsh.json links: Linux and Windows open web links in the browser, so the links are left out",
        );
    }
    // The profile is checked before the long build, not after it.
    if options.target == PackageTarget::Macos {
        macos_signing(&options, config, &id)?;
    }
    let executable = executable_name(&name);

    // Web apps load what `import()` brings in when it is used; native
    // packages are one bundle. A Rust app has none: its runner mounts its
    // root (`rust_app::RustApp::runtime`).
    let mut built = if crate::rust_app::is_root(&entry) {
        // Its runner keeps what its code spells and what `nsh.json` keeps
        // (`rust_app::rust_runner_features`).
        crate::rust_app::set_rust_kept_features(config.features.clone());
        crate::build::rust_root()
    } else {
        let split = matches!(options.target, PackageTarget::Web);
        let mut built = crate::build::compile_package(&entry, split, config)
            .map_err(|e| e.into_error(&entry))?;
        ui::done(format!("built {} {}", ui::path(&entry), built.summary("")));
        // Beside the package, never in it: it holds the app's sources. A
        // browser reports positions in the site's own files, not in this
        // bundle, so a web app gets none.
        if !split && let Some(map) = built.source_map.take() {
            crate::sign::write_source_map(
                &source_map_path(options.out, &name, options.target),
                &map,
            )?;
        }
        built
    };
    if let Ok(inputs_out) = std::env::var("NSH_BUNDLE_INPUTS_OUT") {
        let out_path = PathBuf::from(&inputs_out);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        }
        let mut inputs: Vec<String> = built
            .watch_files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        inputs.sort();
        inputs.dedup();
        let json = serde_json::to_string_pretty(&inputs)?;
        fs::write(&out_path, json).with_context(|| format!("write {}", out_path.display()))?;
    }
    // The terminal host does not update itself.
    if !matches!(options.target, PackageTarget::Web | PackageTarget::Tui) {
        crate::updater::add_config(config, &id, &config_dir(&entry), options.out, &mut built)?;
    }
    crate::app_assets::add(
        config,
        &config_dir(&entry),
        options.target.asset_target(),
        &mut built,
    )?;
    // An app builds its own release runner: with only the native features
    // its bundle can reach, and those `nsh.json` keeps. A TSX app does too
    // where cargo is, else it ships the prebuilt runner, which has all.
    let has_crates = crate::rust_app::current().is_some();
    // A TSX app's own runner registers only the parts of `nsh/base` its
    // bundle imports, as a prebuilt runner linked for it has
    // (`link_macos_runner`): set before `trimmed_runner` writes it. So does
    // an app with crates, whose workspace is written already: its Rust
    // code makes `nsh/base`'s components by type (`by_name` too, off the
    // web), which links them where used, not by the set. What that code
    // calls by name counts as well (`prompt_for_update`'s window).
    if !crate::rust_app::is_root(&entry)
        && let Some(uses) = built.native_use.as_ref()
    {
        crate::rust_app::set_runner_parts(&crate::native_features::part_gates(
            Some(uses),
            &config.features,
            crate::rust_app::current()
                .map(|app| crate::rust_app::rust_code_use(&app))
                .unwrap_or_default(),
            options.target,
        ));
        if let Some(app) = crate::rust_app::current() {
            app.write_release_runners()?;
        }
    }
    if options.target == PackageTarget::Tui {
        return package_tui(&options, config, &name, &id, &built);
    }
    let mut own_runner = false;
    if options.target != PackageTarget::Web
        && !crate::rust_app::is_root(&entry)
        && (has_crates || trimmed_runner(&entry, options.target))
    {
        own_runner = !has_crates;
        let choices = crate::native_features::choose(
            built.native_use.as_ref(),
            &config.features,
            crate::rust_app::current()
                .map(|app| crate::rust_app::rust_code_use(&app))
                .unwrap_or_default(),
        );
        // Why each feature is in or out is detail: only verbose runs
        // (`-v`) show it, a normal build stays quiet.
        for c in &choices {
            let mark = if c.keep { "keep" } else { "leave out" };
            ui::debug(format!("{mark} `{}`: {}", c.feature, c.why));
        }
        crate::rust_app::set_runner_features(
            choices
                .into_iter()
                .filter(|c| c.keep)
                .map(|c| c.feature.to_owned())
                .collect(),
        );
        // A TSX app's own runner is a saving, never a requirement: built
        // now, so a failure (system libraries, a Rust target, crates.io)
        // leaves it the prebuilt runner as before, not a failed package.
        // The packaging below finds the runner built.
        // Android's is built when packaging, for the APK's ABIs
        // (`package_android`), which falls back the same way.
        if !has_crates && options.target != PackageTarget::Android {
            let built = match options.target {
                PackageTarget::Macos => macos_runners(options.arch).map(drop),
                PackageTarget::Linux => runtime::file(Platform::Linux, true).map(drop),
                PackageTarget::Ios => runtime::file(Platform::IphoneOs, true).map(drop),
                PackageTarget::IosSimulator => {
                    runtime::file(Platform::IphoneSimulator, true).map(drop)
                }
                _ => runtime::file(Platform::Windows, true).map(drop),
            };
            if let Err(e) = built {
                crate::rust_app::clear_current();
                ui::warn(format!(
                    "the app's own runner did not build, so it has the prebuilt one, with every native feature: {e:#}"
                ));
            }
        }
    }
    let platform = match options.target {
        PackageTarget::Ios => Platform::IphoneOs,
        PackageTarget::IosSimulator => Platform::IphoneSimulator,
        PackageTarget::Android => {
            return package_android(&options, config, &name, &id, &built, own_runner);
        }
        PackageTarget::Linux => {
            let app = App {
                name: &name,
                id: &id,
                executable: &executable,
            };
            return package_linux(&options, config, &app, &built);
        }
        PackageTarget::Macos => {
            let app = App {
                name: &name,
                id: &id,
                executable: &executable,
            };
            return package_macos(&options, config, &app, &built);
        }
        PackageTarget::Windows => {
            return crate::windows::package(&options, config, &name, &id, &built);
        }
        PackageTarget::Web => {
            return crate::web::package(&options, config, &name, &id, &built);
        }
        PackageTarget::Tui => unreachable!("packaged above"),
        PackageTarget::Gpui => unreachable!("refused above"),
    };
    let runner = runtime::file(platform, true)?;
    if options.target == PackageTarget::Ios && !lipo_archs(&runner)?.iter().any(|a| a == "arm64") {
        bail!("iOS device runner must contain arm64: {}", runner.display());
    }

    fs::create_dir_all(options.out)?;
    let app = options.out.join(format!("{name}.app"));
    if app.exists() {
        fs::remove_dir_all(&app)?;
    }
    let resources = app.join("nsh");
    fs::create_dir_all(&resources)?;
    fs::copy(&runner, app.join(&executable))
        .with_context(|| format!("copy {}", runner.display()))?;
    // A Rust app has no bundle: the runner mounts its root.
    if !built.rust_root {
        fs::write(resources.join("bundle.nshc"), &built.bytecode)?;
    }
    if let Some(json) = built.capabilities_json() {
        fs::write(resources.join("capabilities.json"), json)?;
    }
    // The app's id, which names where it keeps its data, and the links it
    // claims (`Bundle::read`).
    fs::write(
        resources.join("app.json"),
        app_json(
            {
                let mut info = serde_json::json!({ "id": id, "name": name });
                config.add_file_types_to_app_json(&mut info);
                config.add_data_dir_to_app_json(&mut info);
                if let Some(application) = &config.application {
                    info["application"] = application.clone();
                }
                info
            },
            &links,
            config.window.as_ref(),
        ),
    )?;
    for asset in built.assets_for(options.target.asset_target()) {
        let dest = resources.join("assets").join(&asset.path);
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::copy(&asset.source, &dest).with_context(|| format!("copy {}", asset.path))?;
    }
    copy_apple_sounds(config, &built, &app)?;

    let sdk = match options.target {
        PackageTarget::Ios => "iphoneos",
        PackageTarget::IosSimulator
        | PackageTarget::Android
        | PackageTarget::Linux
        | PackageTarget::Macos
        | PackageTarget::Windows
        | PackageTarget::Web
        | PackageTarget::Tui
        | PackageTarget::Gpui => "iphonesimulator",
    };
    let mut info = info_plist(&name, &id, &executable, config, sdk)?;
    if sdk == "iphoneos" {
        info.extend(ios_toolchain_info()?);
    }
    url_types(&mut info, &id, links.schemes());
    activity_types(&mut info, &id, config.handoff);
    document_types(&mut info, &config.file_types());
    let icon = config.icon(PackageTarget::Ios);
    let launch_screen = config.ios.launch_screen.as_ref();
    let app_catalog = config.ios.asset_catalog.as_deref();
    if icon.is_some() || launch_screen.is_some() || app_catalog.is_some() {
        let partial = compile_assets(
            icon,
            launch_screen,
            app_catalog,
            &app,
            sdk,
            minimum_os(&info),
        )?;
        for (key, value) in partial {
            info.insert(key, value);
        }
    }
    let extensions = crate::app_extensions::embed(
        &config.ios.extensions,
        &app,
        &info,
        options.target == PackageTarget::IosSimulator,
    )?;
    let localized = config.ios.localized_info(ApplePlatform::Ios, &info)?;
    crate::apple::write_localized_info(&app, &localized)?;
    plist::Value::Dictionary(info).to_file_xml(app.join("Info.plist"))?;
    crate::apple::write_privacy_manifest(&config.ios.privacy_manifest, &app)?;

    match options.target {
        PackageTarget::IosSimulator => {
            // The app's signature seals its extensions': they are signed
            // first.
            crate::app_extensions::sign_ad_hoc(&extensions, options.out)?;
            // Binaries linked through `RustApp` already embed the unified
            // simulated entitlements in Mach-O `__TEXT,__entitlements`.
            // Passing `--entitlements` to ad-hoc `codesign` would cause Apple
            // Silicon AMFI to reject restricted keys (`keychain-access-groups`,
            // `com.apple.developer.associated-domains`, `aps-environment`).
            // Prebuilt pure-TSX runners keep signing with `--entitlements`.
            let path = if crate::rust_app::current().is_some() {
                None
            } else {
                let mut entitlements = config.ios.entitlements(ApplePlatform::Ios)?;
                config.add_links_to_entitlements(&mut entitlements)?;
                if entitlements.is_empty() {
                    None
                } else {
                    let file = options.out.join(format!("{executable}.entitlements"));
                    plist::Value::Dictionary(entitlements).to_file_xml(&file)?;
                    Some(file)
                }
            };
            codesign(&app, "-", path.as_deref())?;
            ui::done(format!("packaged {}", ui::path(&app)));
            if options.run {
                let udid =
                    crate::run::simulator(options.device, crate::run::SimulatorWindow::Front)?;
                let step = ui::Step::start(format!("installing {id} in the simulator"));
                crate::run::simctl(&["install", &udid, &app.to_string_lossy()])?;
                crate::run::simctl_with_env(
                    &["launch", "--terminate-running-process", &udid, &id],
                    &crate::run::simctl_app_env(config),
                )?;
                step.done(format!("launched {id} in the simulator"));
            }
        }
        PackageTarget::Android
        | PackageTarget::Linux
        | PackageTarget::Macos
        | PackageTarget::Windows
        | PackageTarget::Web
        | PackageTarget::Tui
        | PackageTarget::Gpui => {
            unreachable!("packaged above")
        }
        PackageTarget::Ios => {
            if options.run {
                bail!("--run only applies to the simulator and Android");
            }
            let (Some(identity), false) = (options.sign, options.profiles.is_empty()) else {
                ui::warn(format!(
                    "{} is unsigned: pass --sign <identity> and --profile <file.mobileprovision> to install it on devices",
                    ui::path(&app)
                ));
                return Ok(());
            };
            let profiles = options
                .profiles
                .iter()
                .map(|path| {
                    let profile = Profile::read(path)?;
                    if !profile.is_ios() {
                        bail!("the provisioning profile {} is not for iOS", path.display());
                    }
                    Ok(profile)
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            // The app's signature seals its extensions': they are signed
            // first.
            crate::app_extensions::sign_device(&extensions, identity, &profiles, options.out)?;
            let profile = Profile::choose(&profiles, &id, false)?;
            crate::provisioning::warn_unused(&profiles);
            fs::copy(&profile.path, app.join("embedded.mobileprovision"))
                .with_context(|| format!("copy {}", profile.path.display()))?;
            let mut requested = config.ios.entitlements(ApplePlatform::Ios)?;
            // The profile grants Associated Domains for the web links'.
            config.add_links_to_entitlements(&mut requested)?;
            let entitlements = profile.entitlements(&id, requested, "ios.entitlements")?;
            let path = options.out.join(format!("{executable}.entitlements"));
            entitlements.to_file_xml(&path)?;
            codesign(&app, identity, Some(&path))?;
            let ipa = options.out.join(format!("{name}.ipa"));
            make_ipa(&app, &ipa)?;
            ui::done(format!("packaged {}", ui::path(&ipa)));
        }
    }
    Ok(())
}

/// A desktop app to package: its name, id and executable file name.
#[derive(Clone, Copy)]
struct App<'a> {
    name: &'a str,
    id: &'a str,
    executable: &'a str,
}

/// The ABIs of an APK: `requested`, else [`android::DEFAULT_ABIS`] and the
/// preferred ABI of the device it is installed on (`device`: its ABIs,
/// preferred first), when the runtime is built for it: an emulator's
/// `x86_64`.
///
/// [`android::DEFAULT_ABIS`]: crate::android::DEFAULT_ABIS
fn apk_abis(requested: &[String], device: Option<&[String]>) -> anyhow::Result<Vec<String>> {
    use crate::android::{ABIS, DEFAULT_ABIS};
    if !requested.is_empty() {
        let mut abis = Vec::new();
        for abi in requested {
            if !abis.contains(abi) {
                abis.push(abi.clone());
            }
        }
        if let Some(device) = device
            && !device.iter().any(|abi| abis.contains(abi))
        {
            bail!(
                "the device runs {}, which --abi leaves out",
                device.join(", ")
            );
        }
        return Ok(abis);
    }
    let mut abis: Vec<String> = DEFAULT_ABIS.iter().map(|abi| abi.to_string()).collect();
    if let Some(abi) = device
        .unwrap_or_default()
        .iter()
        .find(|abi| ABIS.contains(&abi.as_str()))
        && !abis.contains(abi)
    {
        abis.push(abi.clone());
    }
    Ok(abis)
}

/// An APK with the release runtime: `AppActivity` runs `assets/nsh/bundle.nshc`.
fn package_android(
    options: &PackageOptions<'_>,
    config: &AppConfig,
    name: &str,
    id: &str,
    built: &crate::build::Built,
    own_runner: bool,
) -> anyhow::Result<()> {
    use crate::android::{self, Apk, Signing};
    let sdk = android::Sdk::find()?;
    let serial = if options.run {
        Some(android::device(&sdk, options.device)?)
    } else {
        None
    };
    let device = match &serial {
        Some(serial) => Some(android::device_abis(&sdk, serial)?),
        None => None,
    };
    let abis = apk_abis(options.abis, device.as_deref())?;
    // A TSX app's own library is a saving, never a requirement
    // (`trimmed_runner`): a failure (no NDK, a Rust target, crates.io)
    // leaves it the prebuilt library, with every native feature.
    let runtime = match runtime::android(false, options.development, &abis) {
        Err(e) if own_runner => {
            crate::rust_app::clear_current();
            // Said once there is a prebuilt one: without it, its error is all.
            let prebuilt = runtime::android(false, options.development, &abis)?;
            ui::warn(format!(
                "the app's own library did not build, so it has the prebuilt one, with every native feature: {e:#}"
            ));
            prebuilt
        }
        runtime => runtime?,
    };
    // A Rust app has no bundle: `AppActivity` runs its root (the
    // manifest's `com.longbridge.nsh.RUST`).
    let mut assets = Vec::new();
    if !built.rust_root {
        assets.push(("nsh/bundle.nshc".to_owned(), built.bytecode.clone()));
    }
    if let Some(json) = built.capabilities_json() {
        assets.push(("nsh/capabilities.json".to_owned(), json.into_bytes()));
    }
    // The app's id, which names where it keeps its data.
    assets.push((
        "nsh/app.json".to_owned(),
        app_json(
            {
                let mut info = serde_json::json!({ "id": id });
                if let Some(application) = &config.application {
                    info["application"] = application.clone();
                }
                config.add_file_types_to_app_json(&mut info);
                info
            },
            &config.app_links(),
            config.window.as_ref(),
        )
        .into_bytes(),
    ));
    for asset in built.assets_for(options.target.asset_target()) {
        let bytes = fs::read(&asset.source).with_context(|| format!("read {}", asset.path))?;
        assets.push((format!("nsh/assets/{}", asset.path), bytes));
    }
    let signing = match options.keystore {
        Some((path, alias, password)) => Signing::Keystore {
            path: path.to_path_buf(),
            alias: alias.to_owned(),
            password: password.to_owned(),
        },
        None => {
            ui::warn("signing with the debug key: pass --keystore for store releases");
            Signing::Debug
        }
    };
    fs::create_dir_all(options.out)?;
    let target_sdk = config.android.target_sdk()?;
    let min_sdk = config.android.min_sdk()?;
    let screen_orientation = config.android.screen_orientation()?;
    let permissions = config.android.permissions()?;
    let features = config.android.features()?;
    let apk_path = android_output_path(options.out, name, options.format.extension());
    let version = config.version.as_deref().unwrap_or("1.0.0");
    // `android/res/` next to `nsh.json`: the app's own resources.
    let config_dir = nsh_bundler::app_dir::config_dir_of(options.entry);
    let app_dir = config_dir.as_path();
    let res = Some(app_dir.join("android").join("res")).filter(|dir| dir.is_dir());
    let library_cache = app_dir.join(".nsh/android/libraries");
    let android_app_updater =
        options.format == crate::android::Format::Apk && crate::updater::has_app_updater(config);
    let step = ui::Step::start(format!("packaging {}", ui::path(&apk_path)));
    android::build(
        &sdk,
        &Apk {
            package: id,
            label: name,
            localized_labels: &config.localized_names,
            version_name: version,
            version_code: config.build.unwrap_or(1),
            target_sdk,
            min_sdk,
            screen_orientation,
            activity: "com.longbridge.nsh.AppActivity",
            dev: options.development,
            cleartext: if config.android.uses_cleartext_traffic {
                android::Cleartext::Any
            } else {
                android::Cleartext::Default
            },
            backup: config.android.allow_backup(),
            extract_native_libs: config.android.extract_native_libs,
            notifications: config.notifications(),
            microphone: config.web_media("microphone"),
            camera: config.web_media("camera"),
            request_install_packages: android_app_updater,
            libraries: &config.android.libraries,
            library_cache: &library_cache,
            manifest_placeholders: Some(&config.android.manifest_placeholders),
            permissions: &permissions,
            permission_owners: Some(&config.android.crate_permission_owners),
            features: &features,
            queries: &config.android.queries,
            application: &config.android.application,
            schemes: &config.schemes,
            share_mime_types: &file_mime_types(&config.file_types()),
            links: config.app_links().web(),
            rust: built.rust_root,
            dark: config.appearance.as_deref() == Some("dark"),
            fixed_appearance: matches!(config.appearance.as_deref(), Some("light" | "dark")),
            runtime: &runtime,
            abis: &abis,
            icon: config.android_icon(),
            launch_screen: config.android.launch_screen.as_ref(),
            assets,
            sounds: android_sounds(config, built),
            res: res.as_deref(),
            signing,
        },
        options.format,
        &apk_path,
    )?;
    if android_app_updater {
        for platform in crate::updater::android_update_platforms(&abis) {
            crate::updater::copy_archive(config, name, platform, &apk_path, options.out)?;
        }
    }
    step.done(format!(
        "packaged {} {}",
        ui::path(&apk_path),
        ui::dim(format!("({})", abis.join(", ")))
    ));
    if let Some(serial) = serial {
        let step = ui::Step::start(format!("installing {id} on {serial}"));
        android::install(
            &sdk,
            &serial,
            &apk_path,
            id,
            &["-r"],
            android::AppData::Kept,
        )?;
        android::wake_for_run(&sdk, &serial)?;
        android::adb(
            &sdk,
            &serial,
            &[
                "shell",
                "am",
                "start",
                "-n",
                &format!("{id}/com.longbridge.nsh.AppActivity"),
            ],
        )?;
        step.done(format!("launched {id} on {serial}"));
    }
    Ok(())
}

/// Whether a Linux app may make a web view, so its Debian and RPM packages
/// depend on WebKitGTK. Any of these says so, as a dependency too many only
/// installs more and one missed breaks the view:
///
/// - What its package is built by: the bundle, the app's own Rust code and
///   `nsh.json`'s `features` ([`crate::native_features::choose`]).
/// - Its `nsh.json` grants web views (`granted`): an update over the air may
///   bring the first one.
/// - The runner of an app with Rust code opens WebKitGTK: a crate it uses
///   turned `webview` on. The prebuilt runner always can and says nothing
///   about the app.
fn linux_web_view(
    built: &crate::build::Built,
    config: &AppConfig,
    runner: &Path,
) -> anyhow::Result<bool> {
    let granted = built
        .capabilities
        .as_ref()
        .is_some_and(|c| c.webview.is_some());
    let Some(app) = crate::rust_app::current() else {
        return Ok(granted || may_make_web_view(built, config, Default::default()));
    };
    let code = crate::rust_app::rust_code_use(&app);
    let may = if built.rust_root {
        code.web_view
    } else {
        may_make_web_view(built, config, code)
    };
    if granted || may {
        return Ok(true);
    }
    let runner = fs::read(runner).with_context(|| format!("read {}", runner.display()))?;
    Ok(opens_webkit(&runner))
}

/// Whether a TSX app's package keeps the runner's `webview`.
fn may_make_web_view(
    built: &crate::build::Built,
    config: &AppConfig,
    code: crate::native_features::RustCodeUse,
) -> bool {
    crate::native_features::choose(built.native_use.as_ref(), &config.features, code)
        .iter()
        .any(|c| c.feature == "webview" && c.keep)
}

/// Whether a Linux runner names WebKitGTK's library, which it opens for its
/// first web view (`nsh-platform-linux`'s `native::webkit`).
fn opens_webkit(runner: &[u8]) -> bool {
    const LIBRARY: &[u8] = b"libwebkitgtk-6.0.so";
    runner.windows(LIBRARY.len()).any(|w| w == LIBRARY)
}

/// A directory `<out>/<stem>` ([`output_stem`]): the release runner as
/// `<executable>`, the bundle and assets in `nsh/` (where the runner
/// looks, next to itself), `nsh/app.json` (the window's title, the
/// application id, the app's appearance, which the window opens in, and
/// the main window's options), a `<id>.desktop` entry and the icon; then
/// the same as `<stem>.tar.gz`.
fn package_linux(
    options: &PackageOptions<'_>,
    config: &AppConfig,
    app: &App<'_>,
    built: &crate::build::Built,
) -> anyhow::Result<()> {
    let App {
        name,
        id,
        executable,
    } = *app;
    let mut runner = runtime::file(Platform::Linux, true)?;
    // A prebuilt runner with a link kit is linked again with only the
    // parts the app imports; a failure leaves the prebuilt one, with all.
    if crate::rust_app::current().is_none()
        && let Some(uses) = built.native_use.as_ref()
        && let Some(kit) = crate::runner_link::kit_for(&runner)
    {
        let gates = crate::native_features::part_gates(
            Some(uses),
            &config.features,
            Default::default(),
            PackageTarget::Linux,
        );
        if let Err(e) = crate::runner_link::ensure_linker(crate::runner_link::Os::Linux, &kit) {
            ui::warn(format!("could not add the runner's linker: {e:#}"));
        }
        fs::create_dir_all(options.out)?;
        let linked = options.out.join("nsh-linux-app.linked");
        let step = ui::Step::start("linking the runner with the parts the app imports");
        match crate::runner_link::link(crate::runner_link::Os::Linux, &kit, &gates, &linked) {
            Ok(left_out) => {
                step.done(format!(
                    "linked the runner without {} parts",
                    left_out.len()
                ));
                ui::debug(format!("left out: {}", left_out.join(", ")));
                runner = linked;
            }
            Err(e) => {
                step.done("kept the prebuilt runner");
                ui::warn(format!(
                    "the app's own runner did not link, so it has the prebuilt one, with every part: {e:#}"
                ));
            }
        }
    }
    let (stem, dir, archive) = tar_output_paths(options.out, name);
    let step = ui::Step::start(format!("packaging {}", ui::path(&dir)));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    let resources = dir.join("nsh");
    fs::create_dir_all(&resources)?;
    copy_linux_program(&runner, &dir.join(executable))?;
    if runner.starts_with(options.out) {
        let _ = fs::remove_file(&runner);
    }
    // A Rust app has no bundle: the runner mounts its root.
    if !built.rust_root {
        fs::write(resources.join("bundle.nshc"), &built.bytecode)?;
    }
    if let Some(json) = built.capabilities_json() {
        fs::write(resources.join("capabilities.json"), json)?;
    }
    let target = options.target.asset_target();
    crate::app_assets::copy(built.assets_for(target), &resources.join("assets"), target)?;
    let version = config.version.as_deref().unwrap_or("1.0.0");
    let info = desktop_app_json(config, name, id, version);
    fs::write(resources.join("app.json"), info.to_string())?;
    let store = crate::linux_store::StoreConfig::read(options.entry)?;
    let icon = config.icon(PackageTarget::Linux);
    if let Some(icon) = icon {
        crate::linux_store::write_icon(icon, &dir.join(format!("{id}.png")))?;
    }
    fs::write(
        dir.join(format!("{id}.desktop")),
        linux_desktop_entry(config, &store, name, id, executable, icon.is_some()),
    )?;
    let store_app = crate::linux_store::LinuxApp {
        name,
        localized_names: &config.localized_names,
        id,
        executable,
        version,
        store: &store,
    };
    fs::write(
        dir.join(format!("{id}.metainfo.xml")),
        crate::linux_store::metainfo(&store_app),
    )?;
    let _ = fs::remove_file(&archive);
    let output = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(options.out)
        .arg(&stem)
        .output()
        .context("run tar")?;
    if !output.status.success() {
        bail!(
            "creating {} failed: {}",
            archive.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    crate::updater::copy_archive(
        config,
        name,
        &nsh_updater::platform(),
        &archive,
        options.out,
    )?;
    step.done(format!(
        "packaged {} and {}",
        ui::path(&dir),
        ui::path(&archive)
    ));
    let web_view = || linux_web_view(built, config, &dir.join(executable));
    match options.format {
        crate::android::Format::Appimage => {
            let step = ui::Step::start(format!("making the AppImage of {name}"));
            let image = crate::linux_store::appimage(&dir, options.out, &store_app)?;
            step.done(format!("packaged {}", ui::path(&image)));
        }
        crate::android::Format::Flatpak => {
            let step = ui::Step::start(format!("making the Flatpak of {name}"));
            match crate::linux_store::flatpak(
                &archive,
                options.out,
                &store_app,
                &config.linux.flatpak,
                icon.is_some(),
            )? {
                Some(bundle) => step.done(format!("packaged {}", ui::path(&bundle))),
                None => step.done(format!(
                    "wrote {}",
                    ui::path(&options.out.join("flatpak").join(format!("{id}.yml")))
                )),
            }
        }
        crate::android::Format::Deb => {
            let step = ui::Step::start(format!("making the Debian package of {name}"));
            let deb = crate::linux_pkg::deb(&dir, options.out, &store_app, web_view()?)?;
            step.done(format!("packaged {}", ui::path(&deb)));
        }
        crate::android::Format::Rpm => {
            let step = ui::Step::start(format!("making the RPM package of {name}"));
            let rpm = crate::linux_pkg::rpm(&dir, options.out, &store_app, web_view()?)?;
            step.done(format!("packaged {}", ui::path(&rpm)));
        }
        _ => {}
    }
    if options.run {
        let exe = dir.join(executable);
        Command::new(&exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("launch {}", exe.display()))?;
        ui::done(format!("launched {name}"));
    }
    Ok(())
}

/// Copies the executable `from` to `to`, where it starts without the versions
/// of its libraries it can do without
/// ([`crate::elf::weaken_optional_versions`]); one that is not Linux's as it
/// is.
fn copy_linux_program(from: &Path, to: &Path) -> anyhow::Result<()> {
    let copy = || format!("copy {}", from.display());
    let mut exe = fs::read(from).with_context(copy)?;
    if !crate::elf::weaken_optional_versions(&mut exe) {
        fs::copy(from, to).with_context(copy)?;
        return Ok(());
    }
    fs::write(to, exe).with_context(copy)?;
    // Not the mode of a read-only one, which could not be written over.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(to, fs::Permissions::from_mode(0o755)).with_context(copy)?;
    }
    Ok(())
}

/// `<out>/<stem>/` ([`output_stem`]), a terminal app: the terminal host
/// as the app's executable (lower case, as commands are typed) and the
/// bundle and assets in `nsh/` beside it, where the host looks;
/// `nsh/app.json` gives it the app's id, `"dataDir"` and `nsh.json`
/// `tui.pointsPerCell`. The same as `<out>/<stem>.tar.gz`. An app with
/// Rust crates gets its own host, built optimized with them (as `nsh run
/// --target tui` builds it); a TSX app gets the prebuilt one.
fn package_tui(
    options: &PackageOptions<'_>,
    config: &AppConfig,
    name: &str,
    id: &str,
    built: &crate::build::Built,
) -> anyhow::Result<()> {
    if options.sign.is_some() {
        bail!("--sign does not apply to --target tui");
    }
    let host = match crate::rust_app::current() {
        Some(app) => {
            crate::rust_app::set_release_hosts();
            app.test_host(Platform::Tui)?
        }
        None => runtime::file(Platform::Tui, false)?,
    };
    let executable = format!(
        "{}{}",
        executable_name(name).to_ascii_lowercase(),
        std::env::consts::EXE_SUFFIX
    );
    let (stem, dir, archive) = tar_output_paths(options.out, name);
    let step = ui::Step::start(format!("packaging {}", ui::path(&dir)));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    let resources = dir.join("nsh");
    fs::create_dir_all(&resources)?;
    copy_linux_program(&host, &dir.join(&executable))?;
    // A Rust app has no bundle: the host runs its root.
    if !built.rust_root {
        fs::write(resources.join("bundle.nshc"), &built.bytecode)?;
    }
    if let Some(json) = built.capabilities_json() {
        fs::write(resources.join("capabilities.json"), json)?;
    }
    let target = options.target.asset_target();
    crate::app_assets::copy(built.assets_for(target), &resources.join("assets"), target)?;
    let version = config.version.as_deref().unwrap_or("1.0.0");
    fs::write(
        resources.join("app.json"),
        tui_app_json(config, name, id, version).to_string(),
    )?;
    let _ = fs::remove_file(&archive);
    let output = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(options.out)
        .arg(&stem)
        .output()
        .context("run tar")?;
    if !output.status.success() {
        bail!(
            "creating {} failed: {}",
            archive.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    step.done(format!(
        "packaged {} and {}",
        ui::path(&dir),
        ui::path(&archive)
    ));
    if options.run {
        // In this terminal, until the app exits.
        let exe = dir.join(&executable);
        let status = Command::new(&exe)
            .status()
            .with_context(|| format!("launch {}", exe.display()))?;
        if !status.success() {
            bail!("{name} exited with {status}");
        }
    }
    Ok(())
}

/// A terminal package's `nsh/app.json`: the app's name, id and version,
/// `"dataDir"` and `"logDir"`, and `nsh.json` `tui.pointsPerCell`.
fn tui_app_json(config: &AppConfig, name: &str, id: &str, version: &str) -> serde_json::Value {
    let mut info = serde_json::json!({ "name": name, "id": id, "version": version });
    config.add_data_dir_to_app_json(&mut info);
    if let Some(cells) = &config.tui.points_per_cell {
        info["tui"] = serde_json::json!({ "pointsPerCell": cells });
    }
    info
}

/// The file types Apple platforms play as a notification's sound.
const APPLE_SOUNDS: &[&str] = &["caf", "aiff", "aif", "wav"];
/// The file types Android plays as a notification channel's sound.
const ANDROID_SOUNDS: &[&str] = &["ogg", "mp3", "wav"];

/// The app's sounds a notification can play (`Notifications.show`'s
/// `sound`), of the file types in `extensions`: none without the
/// `notifications` capability.
fn notification_sounds<'a>(
    config: &AppConfig,
    built: &'a crate::build::Built,
    extensions: &'static [&'static str],
) -> impl Iterator<Item = &'a crate::build::Asset> {
    let on = config.notifications();
    built.assets.iter().filter(move |asset| {
        on && Path::new(&asset.path)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| extensions.contains(&e.to_ascii_lowercase().as_str()))
    })
}

/// Copies the app's notification sounds into `dir`, the app's main bundle
/// on Apple platforms, where the system finds them by file name.
fn copy_apple_sounds(
    config: &AppConfig,
    built: &crate::build::Built,
    dir: &Path,
) -> anyhow::Result<()> {
    let mut names = std::collections::HashMap::new();
    for asset in notification_sounds(config, built, APPLE_SOUNDS) {
        let name = nsh_core::notifications::Notification::sound_file_name(&asset.path);
        if let Some(other) = names.insert(name.to_owned(), asset.path.clone()) {
            ui::warn(format!(
                "notification sounds {other} and {} share the file name {name}: only the last plays",
                asset.path
            ));
        }
        fs::copy(&asset.source, dir.join(name)).with_context(|| format!("copy {}", asset.path))?;
    }
    Ok(())
}

/// The app's notification sounds as Android raw resources: (resource
/// name, file).
fn android_sounds(config: &AppConfig, built: &crate::build::Built) -> Vec<(String, PathBuf)> {
    let mut sounds: Vec<(String, PathBuf)> = Vec::new();
    for asset in notification_sounds(config, built, ANDROID_SOUNDS) {
        let name = nsh_core::notifications::Notification::sound_resource_name(&asset.path);
        if sounds.iter().any(|(n, _)| *n == name) {
            ui::warn(format!(
                "notification sound {} has the resource name {name} of another: only the first plays",
                asset.path
            ));
            continue;
        }
        sounds.push((name, asset.source.clone()));
    }
    sounds
}

/// `<out>/<name>.app`, a macOS app bundle: the release runner as
/// `Contents/MacOS/<executable>`, the bundle and assets in
/// `Contents/Resources/nsh/` (where the runner looks), `nsh/app.json` (the
/// window's title and the app's appearance, which the window opens in),
/// the icon as `.icns` and optionally `Assets.car`, and any `macos.extensions` in
/// `Contents/PlugIns/`. Signed only with `--sign` (`seal_macos_app`), as
/// an iOS package is; the update archive is made of a signed app only.
fn package_macos(
    options: &PackageOptions<'_>,
    config: &AppConfig,
    app: &App<'_>,
    built: &crate::build::Built,
) -> anyhow::Result<()> {
    let App {
        name,
        id,
        executable,
    } = *app;
    let mut runners = macos_runners(options.arch)?;
    let linked = link_macos_runner(options, config, built, &mut runners);
    let app = options.out.join(format!("{name}.app"));
    let step = ui::Step::start(format!("packaging {}", ui::path(&app)));
    if app.exists() {
        fs::remove_dir_all(&app)?;
    }
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    let nsh = resources.join("nsh");
    fs::create_dir_all(&macos)?;
    fs::create_dir_all(&nsh)?;
    install_macos_runner(&runners, &macos.join(executable))?;
    if let Some(linked) = linked {
        let _ = fs::remove_file(linked);
    }
    // A Rust app has no bundle: the runner mounts its root.
    if !built.rust_root {
        fs::write(nsh.join("bundle.nshc"), &built.bytecode)?;
    }
    if let Some(json) = built.capabilities_json() {
        fs::write(nsh.join("capabilities.json"), json)?;
    }
    let target = options.target.asset_target();
    crate::app_assets::copy(built.assets_for(target), &nsh.join("assets"), target)?;
    copy_apple_sounds(config, built, &resources)?;
    let version = config.version.as_deref().unwrap_or("1.0.0");
    let mut info = serde_json::json!({ "name": name, "id": id, "version": version });
    if let Some(appearance) = &config.appearance {
        info["appearance"] = appearance.as_str().into();
    }
    config.macos.add_to_app_json(&mut info);
    config.add_file_types_to_app_json(&mut info);
    config.add_data_dir_to_app_json(&mut info);
    if let Some(application) = &config.application {
        info["application"] = application.clone();
    }
    // macOS opens web links in the app only under a profile that grants
    // Associated Domains, which an ad hoc package has not: the links are
    // there for an app signed so.
    fs::write(
        nsh.join("app.json"),
        app_json(info, &config.app_links(), config.window.as_ref()),
    )?;
    let icon = config.icon(PackageTarget::Macos);
    let mut plist = macos_info_plist(name, id, executable, config, icon.is_some())?;
    if let Some(icon) = icon {
        if is_composer_icon(icon) {
            let minimum = plist["LSMinimumSystemVersion"]
                .as_string()
                .unwrap_or(MACOS_MINIMUM);
            let keys = compile_assets(Some(icon), None, None, &resources, "macosx", minimum)?;
            plist.extend(keys);
        } else {
            macos_icns(icon, &resources.join("AppIcon.icns"))?;
        }
    }
    let links = config.app_links();
    url_types(&mut plist, id, links.schemes());
    activity_types(&mut plist, id, config.handoff);
    document_types(&mut plist, &config.file_types());
    let localized = config.macos.localized_info(&plist)?;
    crate::apple::write_localized_info(&resources, &localized)?;
    let extensions = crate::app_extensions::embed_macos(&config.macos.extensions, &app, &plist)?;
    plist::Value::Dictionary(plist)
        .to_file_xml(contents.join("Info.plist"))
        .context("write Info.plist")?;
    let store = options.format == crate::android::Format::Pkg;
    let (profile, entitlements) = macos_signing(options, config, id)?;
    let signing = MacosSigning {
        extensions: &extensions,
        profile: profile.as_ref(),
        entitlements,
        store,
    };
    seal_macos_app(&app, options.sign, signing, options.out, executable)?;
    if store {
        let installer = options
            .installer_sign
            .expect("checked by check_mac_app_store");
        let pkg = options.out.join(format!("{name}.pkg"));
        productbuild(&app, installer, &pkg)?;
        step.done(format!("packaged {}", ui::path(&pkg)));
        return Ok(());
    }
    // Named after what the executable holds: with no `--arch`, the runner
    // as it was built or came.
    let archs = lipo_archs(&macos.join(executable))?;
    let platforms = macos_update_platforms(&archs);
    // An update archive is what installed apps replace themselves with:
    // one of an unsigned bundle would install an app macOS does not trust,
    // so a pipeline that signs the app itself archives it after signing.
    if options.sign.is_some() {
        crate::updater::archive_macos_app(config, name, &app, options.out, &platforms)?;
    } else if config.updater.is_some() && !platforms.is_empty() {
        let archives: Vec<String> = platforms
            .iter()
            .map(|platform| {
                crate::updater::platform_archive_name(
                    name,
                    crate::updater::version(config),
                    platform,
                    "tar.gz",
                )
            })
            .collect();
        ui::note(format!(
            "no update archive of the unsigned {}: sign it, then archive it as {}",
            ui::path(&app),
            archives.join(" and ")
        ));
    }
    step.done(format!("packaged {}", ui::path(&app)));
    if options.run {
        let status = Command::new("open")
            .arg(&app)
            .status()
            .context("run open")?;
        if !status.success() {
            bail!("cannot open {}", app.display());
        }
        ui::done(format!("launched {name}"));
    }
    Ok(())
}

/// What a macOS app bundle is signed with, besides the identity.
struct MacosSigning<'a> {
    /// The embedded extensions, signed inside-out before the app.
    extensions: &'a [crate::app_extensions::Embedded],
    /// The app's provisioning profile, embedded before signing.
    profile: Option<&'a Profile>,
    /// The app's entitlements (`macos_signing`).
    entitlements: plist::Dictionary,
    /// A Mac App Store package (`--format pkg`).
    store: bool,
}

/// Signs the assembled macOS `app` with `identity` (`-` is ad hoc; a
/// certificate adds Hardened Runtime and a secure timestamp), its
/// extensions first, and verifies it with `codesign --verify --deep
/// --strict`. With no identity (no `--sign`) the bundle stays unsigned, as
/// an iOS package without `--sign` does, for a pipeline that signs it
/// elsewhere; its entitlements are written next to it for that signing.
fn seal_macos_app(
    app: &Path,
    identity: Option<&str>,
    signing: MacosSigning<'_>,
    out: &Path,
    executable: &str,
) -> anyhow::Result<()> {
    let MacosSigning {
        extensions,
        profile,
        entitlements,
        store,
    } = signing;
    let mut entitlements_path = None;
    let path = out.join(format!("{executable}.entitlements"));
    if entitlements.is_empty() {
        // Not one an earlier package left: the signing would apply it.
        let _ = fs::remove_file(&path);
    } else {
        plist::Value::Dictionary(entitlements.clone()).to_file_xml(&path)?;
        entitlements_path = Some(path);
    }
    let Some(identity) = identity else {
        // The extensions' entitlements files, for that signing.
        crate::app_extensions::sign_macos(extensions, None, out)?;
        let with = match &entitlements_path {
            Some(path) => format!(" with the entitlements {}", ui::path(path)),
            None => String::new(),
        };
        ui::warn(format!(
            "{} is unsigned: sign it{with} before distributing it, or pass --sign <identity> (`--sign -` signs it ad hoc)",
            ui::path(app)
        ));
        return Ok(());
    };
    for key in entitlements.keys() {
        if profile.is_none() && crate::apple::needs_profile(key) {
            if identity == "-" {
                ui::warn(format!(
                    "macOS launches an app signed with `{key}` (nsh.json macos.entitlements) only under a provisioning profile that grants it: \
                     sign {} again with your Developer ID and such a profile before running it",
                    ui::path(app)
                ));
            } else {
                ui::warn(format!(
                    "macOS launches {} signed with `{key}` (nsh.json macos.entitlements) only under a provisioning profile that grants it: \
                     pass such a profile with --profile <file.provisionprofile>",
                    ui::path(app)
                ));
            }
        }
    }
    let contents = app.join("Contents");
    let assets = contents.join("Resources/nsh/assets");
    if let Some(profile) = profile {
        // Embedded before signing: the signature seals it.
        fs::copy(&profile.path, contents.join("embedded.provisionprofile"))
            .with_context(|| format!("copy {}", profile.path.display()))?;
    }
    // Copies keep their extended attributes. `codesign` refuses a file with
    // Finder information, which any asset may have, and App Store Connect a
    // package with one still marked as downloaded (ITMS-91109), as a profile
    // or an asset from a browser is.
    if store {
        clear_extended_attributes(app)?;
    } else if assets.is_dir() {
        clear_extended_attributes(&assets)?;
    }
    // The app's signature seals what is inside: sign that first.
    crate::app_extensions::sign_macos(extensions, Some(identity), out)?;
    crate::app_assets::sign_macos(&assets, identity)?;
    codesign_macos(app, identity, entitlements_path.as_deref())?;
    codesign_verify(app)
}

/// The macOS app's provisioning profile (`--profile`), read and checked,
/// and the entitlements the app is signed with: its own (`nsh.json`
/// `macos.entitlements`), under the profile its identity and the
/// entitlements only a profile grants, checked against it.
fn macos_signing(
    options: &PackageOptions<'_>,
    config: &AppConfig,
    id: &str,
) -> anyhow::Result<(Option<Profile>, plist::Dictionary)> {
    let mut entitlements = config.macos.entitlements()?;
    config.web_media_entitlements(&mut entitlements);
    let Some(path) = options.profiles.first() else {
        return Ok((None, entitlements));
    };
    let profile = Profile::read(path)?;
    if !profile.is_macos() {
        bail!(
            "the provisioning profile {} is not for macOS",
            profile.path.display()
        );
    }
    if options.format == crate::android::Format::Pkg && !profile.store {
        bail!(
            "the provisioning profile {} is not a Mac App Store profile: create one of the Mac App Store Connect type for {id}",
            profile.path.display()
        );
    }
    let entitlements = profile.macos_entitlements(id, entitlements)?;
    Ok((Some(profile), entitlements))
}

/// Removes the extended attributes of `app` and everything in it, but the
/// signatures of scripts, which are attributes (`com.apple.cs.…`).
///
/// Walks the bundle and removes each attribute through the system calls,
/// rather than running `xattr -cr`: the `xattr` first on `PATH` need not be
/// the system's, and the one Python's `xattr` package installs refuses `-r`.
/// Symbolic links are cleared themselves and never followed.
#[cfg(target_os = "macos")]
fn clear_extended_attributes(app: &Path) -> anyhow::Result<()> {
    clear_path_attributes(app)?;
    let metadata = fs::symlink_metadata(app).with_context(|| format!("read {}", app.display()))?;
    if metadata.is_dir() {
        for entry in fs::read_dir(app).with_context(|| format!("read {}", app.display()))? {
            let entry = entry.with_context(|| format!("read {}", app.display()))?;
            clear_extended_attributes(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn clear_extended_attributes(app: &Path) -> anyhow::Result<()> {
    bail!(
        "cannot clear the extended attributes of {}: a macOS package is signed on macOS",
        app.display()
    );
}

/// Removes the extended attributes of `path` itself
/// ([`clear_extended_attributes`]).
#[cfg(target_os = "macos")]
fn clear_path_attributes(path: &Path) -> anyhow::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _};

    let error = |action: &str| {
        anyhow::anyhow!(
            "cannot {action} the extended attributes of {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        )
    };
    let c_path = CString::new(path.as_os_str().as_bytes())
        .with_context(|| format!("{} has a NUL byte", path.display()))?;
    let options = libc::XATTR_NOFOLLOW;
    // SAFETY: `c_path` is a NUL-terminated path; a null buffer asks for the
    // size of the names.
    let size = unsafe { libc::listxattr(c_path.as_ptr(), std::ptr::null_mut(), 0, options) };
    if size < 0 {
        return Err(error("list"));
    }
    if size == 0 {
        return Ok(());
    }
    let mut names = vec![0u8; size as usize];
    // SAFETY: `names` holds `names.len()` bytes.
    let size = unsafe {
        libc::listxattr(
            c_path.as_ptr(),
            names.as_mut_ptr().cast(),
            names.len(),
            options,
        )
    };
    if size < 0 {
        return Err(error("list"));
    }
    names.truncate(size as usize);
    for name in names
        .split(|&byte| byte == 0)
        .filter(|name| !name.is_empty() && !name.starts_with(b"com.apple.cs."))
    {
        let c_name = CString::new(name).expect("split at NUL bytes");
        // SAFETY: both are NUL-terminated strings.
        if unsafe { libc::removexattr(c_path.as_ptr(), c_name.as_ptr(), options) } != 0 {
            let removed = std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOATTR);
            if !removed {
                return Err(error("remove"));
            }
        }
    }
    Ok(())
}

/// What the command line of a Mac App Store package (`--format pkg`) needs:
/// the signing identities and the profile. Checked first, so a long build
/// does not end in an error the command line could have reported.
fn check_mac_app_store_options(options: &PackageOptions<'_>) -> anyhow::Result<()> {
    if options.sign.is_none_or(|sign| sign == "-") {
        bail!(
            "--format pkg signs the app for the Mac App Store: add --sign \"Apple Distribution: …\""
        );
    }
    if options.profiles.is_empty() {
        bail!(
            "--format pkg embeds the app's Mac App Store provisioning profile: add --profile <file.provisionprofile>"
        );
    }
    if options.installer_sign.is_none() {
        bail!(
            "--format pkg signs the installer package: add --installer-sign \"3rd Party Mac Developer Installer: …\""
        );
    }
    if options.run {
        bail!("--run launches the packaged directory: drop --format pkg");
    }
    Ok(())
}

/// What the app of a Mac App Store package needs: what the store takes
/// ([`mac_app_store_app`]), an icon and no app extensions yet. Checked
/// before the build, once the app's crates have added what they declare.
fn check_mac_app_store_app(options: &PackageOptions<'_>) -> anyhow::Result<()> {
    mac_app_store_app(&options.config)?;
    let macos = &options.config.macos;
    if options.config.icon(PackageTarget::Macos).is_none() {
        bail!(
            "the Mac App Store needs the app's icon: set nsh.json icon or pass --icon <1024×1024 PNG, SVG or Icon Composer .icon>"
        );
    }
    if !macos.extensions.is_empty() {
        bail!(
            "--format pkg does not sign macos.extensions with their own provisioning profiles yet: package the app without them"
        );
    }
    Ok(())
}

/// Whether the Mac App Store takes the app `config` describes: sandboxed
/// and with a category, which its crates may declare as well
/// (`[package.metadata.nsh.macos]`, merged into `config` when packaging).
pub(crate) fn mac_app_store_app(config: &AppConfig) -> anyhow::Result<()> {
    let macos = &config.macos;
    if macos.entitlements.get("com.apple.security.app-sandbox")
        != Some(&serde_json::Value::Bool(true))
    {
        bail!(
            "the Mac App Store only takes sandboxed apps: set \"com.apple.security.app-sandbox\": true in nsh.json macos.entitlements"
        );
    }
    if !macos.info_plist.contains_key("LSApplicationCategoryType") {
        bail!(
            "the Mac App Store needs the app's category: set nsh.json macos.infoPlist.LSApplicationCategoryType (e.g. \"public.app-category.productivity\")"
        );
    }
    Ok(())
}

/// The arguments of `productbuild` making Mac App Store package `pkg` of
/// `app`, installed in `/Applications` and signed with `installer`.
fn productbuild_args(app: &Path, installer: &str, pkg: &Path) -> Vec<OsString> {
    vec![
        "--component".into(),
        app.as_os_str().to_os_string(),
        "/Applications".into(),
        "--sign".into(),
        installer.into(),
        pkg.as_os_str().to_os_string(),
    ]
}

/// Builds Mac App Store package `pkg` of the signed `app`.
fn productbuild(app: &Path, installer: &str, pkg: &Path) -> anyhow::Result<()> {
    if pkg.exists() {
        fs::remove_file(pkg)?;
    }
    let output = Command::new("productbuild")
        .args(productbuild_args(app, installer, pkg))
        .output()
        .context("run productbuild")?;
    if !output.status.success() {
        bail!(
            "productbuild failed for {}: {}",
            app.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// A macOS release runner a package is made of.
struct MacRunner {
    path: PathBuf,
    /// The architecture taken from it (`None`: the file as it is).
    arch: Option<&'static str>,
    /// Whether the file holds other architectures besides.
    fat: bool,
}

/// The macOS release runners of a package for `arch` (`None`: the runner
/// as Cargo builds it with no `--target`, or as it comes prebuilt): one per
/// architecture, each built for its Rust target ([`runtime::build_target`]).
fn macos_runners(arch: Option<Arch>) -> anyhow::Result<Vec<MacRunner>> {
    let Some(arch) = arch else {
        let path = runtime::file(Platform::MacOs, true)?;
        return Ok(vec![MacRunner {
            path,
            arch: None,
            fat: false,
        }]);
    };
    let mut runners = Vec::new();
    for &triple in arch.macos_triples() {
        let runtime::RuntimeFile { path, built } =
            runtime::locate(Platform::MacOs, true, Some(triple))?;
        let wanted = lipo_arch(triple);
        let archs = lipo_archs(&path)?;
        if !archs.iter().any(|arch| arch == wanted) {
            let source = if built {
                RunnerSource::Built
            } else if std::env::var_os("NSH_RUNTIME").is_some() {
                RunnerSource::NshRuntime
            } else {
                RunnerSource::Installed
            };
            bail!("{}", wrong_runner_arch(&path, source, &archs, triple));
        }
        runners.push(MacRunner {
            path,
            arch: Some(wanted),
            fat: archs.len() > 1,
        });
    }
    Ok(runners)
}

/// Links the app's own runner when `runners` is one prebuilt runner with a
/// link kit (macOS arm64, [`crate::runner_link`]): only the parts the app
/// imports, in place of the prebuilt runner, which has them all. Returns
/// the linked runner, to remove once it is installed; a failure keeps the
/// prebuilt one, with a warning.
fn link_macos_runner(
    options: &PackageOptions<'_>,
    config: &AppConfig,
    built: &crate::build::Built,
    runners: &mut [MacRunner],
) -> Option<PathBuf> {
    use crate::runner_link::Os;
    let [runner] = runners else { return None };
    if runner.fat || crate::rust_app::current().is_some() {
        return None;
    }
    let uses = built.native_use.as_ref()?;
    let kit = crate::runner_link::kit_for(&runner.path)?;
    let gates = crate::native_features::part_gates(
        Some(uses),
        &config.features,
        Default::default(),
        PackageTarget::Macos,
    );
    if let Err(e) = crate::runner_link::ensure_linker(Os::Macos, &kit) {
        ui::warn(format!("could not add the runner's linker: {e:#}"));
    }
    if let Err(e) = fs::create_dir_all(options.out) {
        ui::warn(format!("kept the prebuilt runner: {e}"));
        return None;
    }
    let linked = options.out.join("nsh-macos-app.linked");
    let step = ui::Step::start("linking the runner with the parts the app imports");
    match crate::runner_link::link(Os::Macos, &kit, &gates, &linked) {
        Ok(left_out) => {
            step.done(format!(
                "linked the runner without {} parts",
                left_out.len()
            ));
            ui::debug(format!("left out: {}", left_out.join(", ")));
            runner.path = linked.clone();
            Some(linked)
        }
        Err(e) => {
            step.done("kept the prebuilt runner");
            ui::warn(format!(
                "the app's own runner did not link, so it has the prebuilt one, with every part: {e:#}"
            ));
            let _ = fs::remove_file(&linked);
            None
        }
    }
}

/// Where a macOS release runner comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunnerSource {
    /// Built by Cargo for this package (an app's crates, a checkout).
    Built,
    /// An installed nsh's prebuilt runner.
    Installed,
    /// The prebuilt runner of the runtime `NSH_RUNTIME` names.
    NshRuntime,
}

/// Why the macOS release runner at `path`, from `source`, which holds
/// `archs`, cannot be the one for `triple`. A prebuilt runner is built for
/// the processor of the machine that built it.
fn wrong_runner_arch(path: &Path, source: RunnerSource, archs: &[String], triple: &str) -> String {
    let wanted = lipo_arch(triple);
    let held = archs.join(" and ");
    let path = path.display();
    match source {
        // Cargo was told the target, or it was the toolchain's host.
        RunnerSource::Built => format!(
            "the macOS release runner {path} came out built for {held}, not {wanted}, though Cargo built it for {triple}: \
             a Cargo configuration (`build.target`, a wrapper) or a `RUSTC` other than Cargo's builds it for another target"
        ),
        RunnerSource::Installed => format!(
            "the prebuilt macOS release runner {path} is built for {held}, not {wanted}: an installed nsh has the runner of its \
             own processor, so package for {wanted} with the nsh of that processor, or where nsh can build the runner with \
             Cargo (rustup.rs), which builds it for any"
        ),
        RunnerSource::NshRuntime => format!(
            "the macOS release runner {path} of NSH_RUNTIME is built for {held}, not {wanted}: set NSH_RUNTIME to a runtime \
             built for {wanted}, or unset it where Cargo is, with which nsh builds the runner for any"
        ),
    }
}

/// The architectures of the executable `path` (`lipo -archs`): `arm64`,
/// `x86_64`.
fn lipo_archs(path: &Path) -> anyhow::Result<Vec<String>> {
    // Read from the file's header: packaging a TSX app needs no Xcode
    // (`lipo` is one of its tools); `lipo` for a header this doesn't know.
    if let Some(archs) = fs::read(path).ok().and_then(|bytes| macho_archs(&bytes)) {
        return Ok(archs);
    }
    let output = Command::new("lipo")
        .arg("-archs")
        .arg(path)
        .output()
        .context("run lipo")?;
    if !output.status.success() {
        bail!(
            "lipo -archs {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .map(str::to_owned)
        .collect())
}

/// The architectures of a Mach-O file, as `lipo -archs` names them: those
/// of a universal file's slices, or the one of a thin 64-bit file. `None`
/// for any other file, or an architecture this doesn't name.
fn macho_archs(bytes: &[u8]) -> Option<Vec<String>> {
    let be = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let le = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let name = |cpu: u32, sub: u32| match (cpu, sub & 0xff) {
        (0x0100_000c, 2) => Some("arm64e"),
        (0x0100_000c, _) => Some("arm64"),
        (0x0100_0007, _) => Some("x86_64"),
        _ => None,
    };
    match be(0)? {
        // A universal file: its slices' headers, 20 bytes each (32 in the
        // 64-bit form), after the magic and their count.
        magic @ (0xcafe_babe | 0xcafe_babf) => {
            let size = if magic == 0xcafe_babf { 32 } else { 20 };
            let count = be(4)? as usize;
            (0..count)
                .map(|i| {
                    let at = 8 + i * size;
                    name(be(at)?, be(at + 4)?).map(str::to_owned)
                })
                .collect()
        }
        // A thin 64-bit file, little-endian.
        0xcffa_edfe => Some(vec![name(le(4)?, le(8)?)?.to_owned()]),
        _ => None,
    }
}

/// Runs `lipo` with `args`.
fn lipo(args: &[&std::ffi::OsStr]) -> anyhow::Result<()> {
    let output = Command::new("lipo")
        .args(args)
        .output()
        .context("run lipo")?;
    if !output.status.success() {
        bail!(
            "lipo failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Writes the package's executable `to` from `runners`: one runner's file,
/// its architecture taken out of a universal file, or the runners of
/// several architectures in one universal file.
fn install_macos_runner(runners: &[MacRunner], to: &Path) -> anyhow::Result<()> {
    let mut thin = Vec::new();
    let mut extracted = Vec::new();
    for runner in runners {
        match runner.arch {
            Some(arch) if runner.fat => {
                let part = to.with_extension(arch);
                lipo(&[
                    runner.path.as_os_str(),
                    "-thin".as_ref(),
                    arch.as_ref(),
                    "-output".as_ref(),
                    part.as_os_str(),
                ])?;
                extracted.push(part.clone());
                thin.push(part);
            }
            _ => thin.push(runner.path.clone()),
        }
    }
    let result = match thin.as_slice() {
        [one] => fs::copy(one, to)
            .map(|_| ())
            .with_context(|| format!("copy {}", one.display())),
        several => {
            let mut args: Vec<&std::ffi::OsStr> = vec!["-create".as_ref(), "-output".as_ref()];
            args.push(to.as_os_str());
            args.extend(several.iter().map(|path| path.as_os_str()));
            lipo(&args)
        }
    };
    for part in extracted {
        let _ = fs::remove_file(part);
    }
    result
}

/// Converts `icon` (a PNG) to `icns`: an iconset of every size macOS
/// uses, scaled by `sips`, packed by `iconutil`. `sips -s format icns`
/// alone fails on 1024-pixel images, the size app icons are drawn at.
fn macos_icns(icon: &Path, icns: &Path) -> anyhow::Result<()> {
    let set = icns.with_extension("iconset");
    fs::create_dir_all(&set)?;
    let run = |cmd: &mut Command, what: &str| -> anyhow::Result<()> {
        let output = cmd.output().with_context(|| format!("run {what}"))?;
        if !output.status.success() {
            bail!(
                "converting {} to an icon failed ({what}): {}",
                icon.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(())
    };
    let result = (|| {
        for size in [16u32, 32, 128, 256, 512] {
            for (scale, suffix) in [(1, ""), (2, "@2x")] {
                let px = (size * scale).to_string();
                run(
                    Command::new("sips")
                        .args(["-s", "format", "png", "-z", &px, &px])
                        .arg(icon)
                        .arg("--out")
                        .arg(set.join(format!("icon_{size}x{size}{suffix}.png"))),
                    "sips",
                )?;
            }
        }
        run(
            Command::new("iconutil")
                .args(["-c", "icns"])
                .arg(&set)
                .arg("-o")
                .arg(icns),
            "iconutil",
        )
    })();
    let _ = fs::remove_dir_all(&set);
    result
}

/// The `Info.plist` of a macOS app.
fn macos_info_plist(
    name: &str,
    id: &str,
    executable: &str,
    config: &AppConfig,
    icon: bool,
) -> anyhow::Result<plist::Dictionary> {
    use plist::Value;
    let mut d = plist::Dictionary::new();
    let s = |v: &str| Value::String(v.to_owned());
    d.insert("CFBundleDevelopmentRegion".into(), s("en"));
    d.insert("CFBundleExecutable".into(), s(executable));
    d.insert("CFBundleIdentifier".into(), s(id));
    d.insert("CFBundleName".into(), s(name));
    d.insert("CFBundleDisplayName".into(), s(name));
    d.insert("CFBundlePackageType".into(), s("APPL"));
    d.insert(
        "CFBundleShortVersionString".into(),
        s(config.version.as_deref().unwrap_or("1.0.0")),
    );
    d.insert(
        "CFBundleVersion".into(),
        s(&config.build.unwrap_or(1).to_string()),
    );
    d.insert(
        "CFBundleSupportedPlatforms".into(),
        Value::Array(vec![s("MacOSX")]),
    );
    // The runtime's, unless the app raises it (`macos.infoPlist`).
    d.insert("LSMinimumSystemVersion".into(), s(MACOS_MINIMUM));
    d.insert("NSHighResolutionCapable".into(), true.into());
    d.insert("NSPrincipalClass".into(), s("NSApplication"));
    if icon {
        d.insert("CFBundleIconFile".into(), s("AppIcon"));
    }
    // A menu bar app is one from launch: the Dock never shows it.
    if config.macos.activation_policy == ActivationPolicy::Accessory {
        d.insert("LSUIElement".into(), true.into());
    }
    config.usage_descriptions(&mut d);
    bundle_localizations(&mut d, config, &config.macos.info_plist_strings);
    // Finder shows a translated name of the app only with it.
    if config
        .macos
        .info_plist_strings
        .values()
        .any(|texts| texts.get("CFBundleDisplayName").is_some())
    {
        d.insert("LSHasLocalizedDisplayName".into(), true.into());
    }
    // The app's own keys, over NSH's defaults (never over its reserved ones).
    d.extend(config.macos.info_plist()?);
    Ok(d)
}

/// The MIME types of `types`, each once, for a Linux desktop entry and
/// Android's share sheet (a type with only extensions has none).
pub(crate) fn file_mime_types(types: &[nsh_core::file_type::FileType]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for mime in types.iter().flat_map(|t| &t.mime_types) {
        if !out.contains(mime) {
            out.push(mime.clone());
        }
    }
    out
}

/// The app's desktop entry. Desktops match windows to it by the file's
/// name and `StartupWMClass`, which GTK sets from the application id.
/// `Exec` names the executable on the `PATH` (install the package
/// directory, or a link to the executable, there).
/// `schemes` are the URL schemes it opens (`MimeType=x-scheme-handler/…`):
/// the URL is `Exec`'s `%u`. `mime_types` are those of the files it opens
/// (nsh.json `fileTypes`), which make it `%U`: the files' URLs, several.
pub(crate) fn desktop_entry(
    name: &str,
    id: &str,
    executable: &str,
    icon: bool,
    schemes: &[String],
    mime_types: &[String],
) -> String {
    let icon = if icon {
        format!("Icon={id}\n")
    } else {
        String::new()
    };
    let types: String = schemes
        .iter()
        .map(|s| format!("x-scheme-handler/{s};"))
        .chain(mime_types.iter().map(|m| format!("{m};")))
        .collect();
    let (url, mime) = if types.is_empty() {
        ("", String::new())
    } else if mime_types.is_empty() {
        (" %u", format!("MimeType={types}\n"))
    } else {
        (" %U", format!("MimeType={types}\n"))
    };
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={executable}{url}\n{icon}StartupWMClass={id}\nTerminal=false\nCategories=Utility;\n{mime}",
        desktop_entry_string(name)
    )
}

/// `value` as a string value of a Desktop Entry key (`Name=`), escaped as
/// the Desktop Entry Specification says: a backslash, a tab, a line break
/// and spaces at either end, which the reader would otherwise drop.
pub(crate) fn desktop_entry_string(value: &str) -> String {
    let start = value.len() - value.trim_start_matches(' ').len();
    let end = value.trim_end_matches(' ').len().max(start);
    let mut out = String::with_capacity(value.len());
    for (i, c) in value.char_indices() {
        let edge = i < start || i >= end;
        match c {
            '\\' => out.push_str("\\\\"),
            ' ' if edge => out.push_str("\\s"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

/// Build metadata for device packages, from the active Xcode installation.
/// Keep tool discovery outside `info_plist` so its defaults stay testable on every OS.
pub(crate) fn ios_toolchain_info() -> anyhow::Result<plist::Dictionary> {
    fn read(program: &str, args: &[&str]) -> anyhow::Result<String> {
        let output = Command::new(program)
            .args(args)
            .output()
            .with_context(|| format!("run {program} {}", args.join(" ")))?;
        if !output.status.success() {
            bail!(
                "{program} {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let value = String::from_utf8(output.stdout)?.trim().to_owned();
        if value.is_empty() {
            bail!("{program} {} returned no build metadata", args.join(" "));
        }
        Ok(value)
    }
    let version = read("xcrun", &["--sdk", "iphoneos", "--show-sdk-version"])?;
    let sdk_build = read("xcrun", &["--sdk", "iphoneos", "--show-sdk-build-version"])?;
    let xcode = read("xcodebuild", &["-version"])?;
    let (xcode_version, xcode_build) = xcode_info(&xcode)?;
    let os_build = read("sw_vers", &["-buildVersion"])?;
    Ok([
        ("DTPlatformName", "iphoneos".to_owned()),
        ("DTPlatformVersion", version.clone()),
        ("DTPlatformBuild", sdk_build.clone()),
        ("DTSDKName", format!("iphoneos{version}")),
        ("DTSDKBuild", sdk_build),
        ("DTXcode", xcode_version),
        ("DTXcodeBuild", xcode_build),
        (
            "DTCompiler",
            "com.apple.compilers.llvm.clang.1_0".to_owned(),
        ),
        ("BuildMachineOSBuild", os_build),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), plist::Value::String(v)))
    .collect())
}

fn xcode_info(output: &str) -> anyhow::Result<(String, String)> {
    let version = output
        .lines()
        .find_map(|l| l.strip_prefix("Xcode "))
        .context("xcodebuild -version did not report an Xcode version")?;
    let parts = version
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()?;
    if parts.is_empty() || parts.len() > 3 || parts.iter().skip(1).any(|v| *v > 9) {
        bail!("unsupported Xcode version: {version}");
    }
    let encoded = format!(
        "{:02}{}{}",
        parts[0],
        parts.get(1).unwrap_or(&0),
        parts.get(2).unwrap_or(&0)
    );
    let build = output
        .lines()
        .find_map(|l| l.strip_prefix("Build version "))
        .filter(|v| !v.trim().is_empty())
        .context("xcodebuild -version did not report a build version")?;
    Ok((encoded, build.trim().to_owned()))
}

fn info_plist(
    name: &str,
    id: &str,
    executable: &str,
    config: &AppConfig,
    sdk: &str,
) -> anyhow::Result<plist::Dictionary> {
    use plist::Value;
    let mut d = plist::Dictionary::new();
    let s = |v: &str| Value::String(v.to_owned());
    d.insert("CFBundleDevelopmentRegion".into(), s("en"));
    d.insert("CFBundleExecutable".into(), s(executable));
    d.insert("CFBundleIdentifier".into(), s(id));
    d.insert("CFBundleName".into(), s(name));
    d.insert("CFBundleDisplayName".into(), s(name));
    d.insert("CFBundlePackageType".into(), s("APPL"));
    d.insert(
        "CFBundleShortVersionString".into(),
        s(config.version.as_deref().unwrap_or("1.0.0")),
    );
    d.insert(
        "CFBundleVersion".into(),
        s(&config.build.unwrap_or(1).to_string()),
    );
    d.insert(
        "CFBundleSupportedPlatforms".into(),
        Value::Array(vec![s(if sdk == "iphoneos" {
            "iPhoneOS"
        } else {
            "iPhoneSimulator"
        })]),
    );
    if sdk == "iphoneos" {
        d.insert(
            "UIRequiredDeviceCapabilities".into(),
            Value::Array(vec![s("arm64")]),
        );
    }
    // The runtime's, unless the app raises it (`ios.infoPlist`).
    d.insert("MinimumOSVersion".into(), s(IOS_MINIMUM));
    d.insert(
        "UIDeviceFamily".into(),
        Value::Array(vec![1.into(), 2.into()]),
    );
    d.insert("LSRequiresIPhoneOS".into(), true.into());
    config.usage_descriptions(&mut d);
    bundle_localizations(&mut d, config, &config.ios.info_plist_strings);
    // A launch screen entry opts into the full screen (no letterboxing);
    // the app's color and image are in its asset catalog
    // ([`launch_screen_sets`]).
    d.insert(
        "UILaunchScreen".into(),
        Value::Dictionary(launch_screen_info(config.ios.launch_screen.as_ref())),
    );
    d.insert("UIApplicationSupportsMultipleScenes".into(), false.into());
    // ProMotion iPhones run display links above 60 Hz only with this:
    // animations move at the rate scrolling does.
    d.insert("CADisableMinimumFrameDurationOnPhone".into(), true.into());
    // The app's own appearance, from the launch screen on.
    match config.appearance.as_deref() {
        Some("light") => d.insert("UIUserInterfaceStyle".into(), s("Light")),
        Some("dark") => d.insert("UIUserInterfaceStyle".into(), s("Dark")),
        _ => None,
    };
    // The status bar's default, for the launch screen (pages and dialogs
    // decide it afterwards, as view controllers).
    if let Some(setting) = config
        .status_bar
        .as_ref()
        .map(nsh_core::StatusBarSetting::from_json)
    {
        if let Some(style) = setting.style {
            let style = match style {
                nsh_core::StatusBarStyle::Default => "UIStatusBarStyleDefault",
                nsh_core::StatusBarStyle::Light => "UIStatusBarStyleLightContent",
                nsh_core::StatusBarStyle::Dark => "UIStatusBarStyleDarkContent",
            };
            d.insert("UIStatusBarStyle".into(), s(style));
        }
        if let Some(hidden) = setting.hidden {
            d.insert("UIStatusBarHidden".into(), hidden.into());
        }
    }
    d.insert(
        "UISupportedInterfaceOrientations".into(),
        Value::Array(vec![
            s("UIInterfaceOrientationPortrait"),
            s("UIInterfaceOrientationLandscapeLeft"),
            s("UIInterfaceOrientationLandscapeRight"),
        ]),
    );
    d.insert(
        "UISupportedInterfaceOrientations~ipad".into(),
        Value::Array(vec![
            s("UIInterfaceOrientationPortrait"),
            s("UIInterfaceOrientationPortraitUpsideDown"),
            s("UIInterfaceOrientationLandscapeLeft"),
            s("UIInterfaceOrientationLandscapeRight"),
        ]),
    );
    // The app's own keys, over NSH's defaults (never over its reserved ones).
    d.extend(config.ios.info_plist(ApplePlatform::Ios)?);
    Ok(d)
}

/// The oldest iOS an app's `Info.plist` (`info`) declares: the app's own
/// `MinimumOSVersion`, or the runtime's.
pub(crate) fn minimum_os(info: &plist::Dictionary) -> &str {
    info.get("MinimumOSVersion")
        .and_then(plist::Value::as_string)
        .unwrap_or(IOS_MINIMUM)
}

/// The asset catalog's name of the launch screen's color.
const LAUNCH_BACKGROUND: &str = "LaunchBackground";
/// The asset catalog's name of the launch screen's image.
const LAUNCH_IMAGE: &str = "LaunchImage";

/// `UILaunchScreen`: the names of the app's launch screen color and image
/// in its asset catalog, none for the system's background.
fn launch_screen_info(screen: Option<&crate::apple::LaunchScreen>) -> plist::Dictionary {
    let mut d = plist::Dictionary::new();
    if let Some(screen) = screen {
        if screen.background.is_some() {
            d.insert("UIColorName".into(), LAUNCH_BACKGROUND.into());
        }
        if screen.image.is_some() {
            d.insert("UIImageName".into(), LAUNCH_IMAGE.into());
        }
    }
    d
}

/// A set of an asset catalog, as [`compile_assets`] writes it.
#[derive(Debug)]
struct CatalogSet {
    /// Its directory in the catalog (`LaunchImage.imageset`).
    dir: String,
    /// Its `Contents.json`.
    contents: serde_json::Value,
    /// The images it copies in: the source and its file name in the set.
    files: Vec<(PathBuf, String)>,
}

/// The asset catalog sets of a launch screen.
fn launch_screen_sets(screen: &crate::apple::LaunchScreen) -> Vec<CatalogSet> {
    use serde_json::json;
    let info = json!({ "author": "nsh", "version": 1 });
    let dark = json!([{ "appearance": "luminosity", "value": "dark" }]);
    let mut sets = Vec::new();
    if let Some(background) = &screen.background {
        let color = |color: &crate::apple::Color| {
            let [r, g, b, a] = color.0;
            json!({
                "color-space": "srgb",
                "components": {
                    "red": format!("0x{r:02X}"),
                    "green": format!("0x{g:02X}"),
                    "blue": format!("0x{b:02X}"),
                    "alpha": format!("{:.3}", f32::from(a) / 255.0),
                },
            })
        };
        let (light, dark_color) = background.variants();
        let mut colors = vec![json!({ "idiom": "universal", "color": color(light) })];
        if let Some(dark_color) = dark_color {
            colors.push(json!({
                "idiom": "universal",
                "appearances": dark,
                "color": color(dark_color),
            }));
        }
        sets.push(CatalogSet {
            dir: format!("{LAUNCH_BACKGROUND}.colorset"),
            contents: json!({ "colors": colors, "info": info }),
            files: Vec::new(),
        });
    }
    if let Some(image) = &screen.image {
        let (light, dark_image) = image.variants();
        let mut images =
            vec![json!({ "idiom": "universal", "filename": "light.png", "scale": "3x" })];
        let mut files = vec![(light.clone(), "light.png".to_owned())];
        if let Some(dark_image) = dark_image {
            images.push(json!({
                "idiom": "universal",
                "filename": "dark.png",
                "scale": "3x",
                "appearances": dark,
            }));
            files.push((dark_image.clone(), "dark.png".to_owned()));
        }
        sets.push(CatalogSet {
            dir: format!("{LAUNCH_IMAGE}.imageset"),
            contents: json!({ "images": images, "info": info }),
            files,
        });
    }
    sets
}

pub(crate) fn is_composer_icon(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("icon"))
}

/// actool requires a lowercase extension and does not follow a symlink.
fn stage_composer_icon(path: &Path, work: &Path, name: &Path) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(work)?;
    let source = dunce::canonicalize(path).with_context(|| format!("read {}", path.display()))?;
    let scratch = dunce::canonicalize(work)?;
    if scratch.starts_with(&source) || source.starts_with(&scratch) {
        bail!(
            "{} overlaps the asset catalog work directory",
            path.display()
        );
    }
    let staged = work.join(name);
    if staged.exists() {
        fs::remove_dir_all(&staged)?;
    }
    let status = Command::new("ditto")
        .arg(source)
        .arg(&staged)
        .status()
        .context("run ditto")?;
    if !status.success() {
        bail!("copying {} for actool failed", path.display());
    }
    Ok(staged)
}

/// Give every host the same output names, so switching apps or removing an
/// icon leaves no document-specific fallback PNGs in the signed iOS bundle.
pub(crate) fn compile_host_icon(
    icon: Option<&Path>,
    app_catalog: Option<&Path>,
    app: &Path,
    sdk: &str,
    minimum: &str,
) -> anyhow::Result<plist::Dictionary> {
    let Some(composer) = icon.filter(|icon| is_composer_icon(icon)) else {
        return compile_assets(icon, None, app_catalog, app, sdk, minimum);
    };
    if let Some(catalog) = app_catalog {
        // Under the document's own name, which a package gives the icon.
        app_catalog_icons(catalog, icon)?;
    }
    let work = app.with_extension("xcassets-work");
    let staged = stage_composer_icon(composer, &work, Path::new("AppIcon.icon"))?;
    compile_assets(Some(&staged), None, app_catalog, app, sdk, minimum)
}

/// The icon sets of the app's own asset catalog (`ios/Assets.xcassets`), in
/// its groups too: the app's alternate icons, by name. Refuses the sets NSH
/// writes itself, whichever of them this app has, and alternates of no
/// `icon`.
fn app_catalog_icons(catalog: &Path, icon: Option<&Path>) -> anyhow::Result<Vec<String>> {
    let mut reserved = vec![
        ("AppIcon.appiconset".to_owned(), "icon"),
        (
            format!("{LAUNCH_BACKGROUND}.colorset"),
            "ios.launchScreen.background",
        ),
        (format!("{LAUNCH_IMAGE}.imageset"), "ios.launchScreen.image"),
    ];
    if let Some(name) = icon
        .filter(|icon| is_composer_icon(icon))
        .and_then(Path::file_stem)
    {
        reserved.push((format!("{}.appiconset", name.to_string_lossy()), "icon"));
    }
    let mut icons = Vec::new();
    let mut dirs = vec![catalog.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
            let path = entry?.path();
            if !path.is_dir() {
                continue;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if let Some((_, key)) = reserved
                .iter()
                .find(|(own, _)| own.to_lowercase() == name.to_lowercase())
            {
                bail!(
                    "{} has the name of a set NSH writes: set nsh.json `{key}` instead, or rename it",
                    path.display()
                );
            }
            if let Some(name) = name.strip_suffix(".appiconset") {
                icons.push(name.to_owned());
            } else {
                dirs.push(path);
            }
        }
    }
    icons.sort();
    if icon.is_none()
        && let Some(name) = icons.first()
    {
        bail!(
            "{}: `{name}` is an alternate of the app's own icon: set nsh.json `icon` for iOS too",
            catalog.display()
        );
    }
    Ok(icons)
}

/// Compiles the app's icon, iOS launch screen and own iOS asset catalog
/// (`app_catalog`, only read) together into `Assets.car` for its deployment
/// target, returning the Info.plist keys `actool` produces.
fn compile_assets(
    icon: Option<&Path>,
    launch_screen: Option<&crate::apple::LaunchScreen>,
    app_catalog: Option<&Path>,
    app: &Path,
    sdk: &str,
    minimum: &str,
) -> anyhow::Result<plist::Dictionary> {
    let alternates = match app_catalog {
        Some(catalog) => app_catalog_icons(catalog, icon)?,
        None => Vec::new(),
    };
    let work = app.with_extension("xcassets-work");
    let catalog = work.join("Assets.xcassets");
    fs::create_dir_all(&catalog)?;
    fs::write(
        catalog.join("Contents.json"),
        r#"{"info":{"author":"nsh","version":1}}"#,
    )?;
    let composer = icon.filter(|path| is_composer_icon(path));
    if let Some(icon) = icon
        && composer.is_none()
    {
        let set = catalog.join("AppIcon.appiconset");
        fs::create_dir_all(&set)?;
        fs::copy(icon, set.join("icon.png")).with_context(|| format!("copy {}", icon.display()))?;
        // One 1024 pt image; actool derives every size (Xcode 14+ catalogs).
        fs::write(
            set.join("Contents.json"),
            r#"{"images":[{"filename":"icon.png","idiom":"universal","platform":"ios","size":"1024x1024"}],"info":{"author":"nsh","version":1}}"#,
        )?;
    }
    for CatalogSet {
        dir,
        contents,
        files,
    } in launch_screen.map(launch_screen_sets).unwrap_or_default()
    {
        let set = catalog.join(dir);
        fs::create_dir_all(&set)?;
        fs::write(set.join("Contents.json"), contents.to_string())?;
        for (source, file) in files {
            fs::copy(&source, set.join(file)).with_context(|| {
                format!(
                    "copy {} (nsh.json ios.launchScreen.image)",
                    source.display()
                )
            })?;
        }
    }
    let partial = work.join("partial.plist");
    let mut command = Command::new("xcrun");
    command.args(["actool", "--compile"]).arg(app).args([
        "--platform",
        sdk,
        "--minimum-deployment-target",
        minimum,
    ]);
    if let Some(path) = composer {
        // A .icon is a separate input, named after the document, not an appiconset.
        command
            .arg("--app-icon")
            .arg(path.file_stem().context("missing icon name")?);
        if path.extension().is_some_and(|ext| ext != "icon") {
            let name =
                Path::new(path.file_name().context("missing icon name")?).with_extension("icon");
            let staged = stage_composer_icon(path, &work, &name)?;
            command.arg(staged);
        } else {
            command.arg(path);
        }
    } else if icon.is_some() {
        command.args(["--app-icon", "AppIcon"]);
    }
    if sdk == "macosx" {
        command.args(["--target-device", "mac"]);
    } else {
        command.args(["--target-device", "iphone", "--target-device", "ipad"]);
    }
    command
        .arg("--output-partial-info-plist")
        .arg(&partial)
        .args(["--output-format", "human-readable-text"])
        .arg(&catalog);
    if let Some(catalog) = app_catalog {
        if !alternates.is_empty() {
            command.arg("--include-all-app-icons");
        }
        // actool passes over a symlinked catalog without a word.
        let catalog =
            dunce::canonicalize(catalog).with_context(|| format!("read {}", catalog.display()))?;
        command.arg("--warnings").arg(catalog);
    }
    let output = command
        .output()
        .context("run xcrun actool (is Xcode installed?)")?;
    if !output.status.success() || !partial.exists() {
        bail!(
            "actool failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let keys = plist::Value::from_file(&partial)?
        .into_dictionary()
        .unwrap_or_default();
    fs::remove_dir_all(&work)?;
    if let Some(catalog) = app_catalog {
        // actool succeeds all the same: a set in a group with a namespace is
        // an error it prints, one without its images a warning.
        let printed = String::from_utf8_lossy(&output.stdout);
        if printed.contains("/* com.apple.actool.document.errors */") {
            bail!("actool did not compile {}: {printed}", catalog.display());
        }
        let compiled = keys
            .get("CFBundleIcons")
            .and_then(|icons| icons.as_dictionary()?.get("CFBundleAlternateIcons"))
            .and_then(plist::Value::as_dictionary);
        if let Some(name) = alternates
            .iter()
            .find(|name| !compiled.is_some_and(|icons| icons.contains_key(name)))
        {
            bail!(
                "actool left the icon `{name}` out of {}: {printed}",
                catalog.display()
            );
        }
    }
    // A successful catalog build alone does not guarantee an icon.
    let icon_key = if sdk == "macosx" {
        "CFBundleIconName"
    } else {
        "CFBundleIcons"
    };
    if let Some(path) = composer
        && !keys.contains_key(icon_key)
    {
        bail!(
            "actool did not compile {} (Icon Composer requires Xcode 26 or later)",
            path.display()
        );
    }
    Ok(keys)
}

pub(crate) fn codesign(
    app: &Path,
    identity: &str,
    entitlements: Option<&Path>,
) -> anyhow::Result<()> {
    let mut cmd = Command::new("codesign");
    cmd.args(["--force", "--sign", identity]);
    if identity == "-" {
        cmd.arg("--timestamp=none");
    }
    if let Some(e) = entitlements {
        cmd.arg("--entitlements").arg(e);
    }
    let output = cmd
        .arg(app)
        .stdout(Stdio::null())
        .output()
        .context("run codesign")?;
    if !output.status.success() {
        bail!(
            "codesign failed for {}: {}",
            app.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// The arguments passed to `codesign` for a macOS bundle or nested binary.
/// Certificate-signed builds enable Hardened Runtime (`--options runtime`)
/// and a secure timestamp (`--timestamp`), as notarization and Developer ID
/// distribution require; ad-hoc builds (`"-"`) disable timestamping.
pub(crate) fn codesign_macos_args(
    bundle: &Path,
    identity: &str,
    entitlements: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["--force".into(), "--sign".into(), identity.into()];
    if identity == "-" {
        args.push("--timestamp=none".into());
    } else {
        args.push("--options".into());
        args.push("runtime".into());
        args.push("--timestamp".into());
    }
    if let Some(e) = entitlements {
        args.push("--entitlements".into());
        args.push(e.as_os_str().to_os_string());
    }
    args.push(bundle.as_os_str().to_os_string());
    args
}

/// Signs a macOS bundle or nested code item with `identity` (enabling
/// Hardened Runtime and secure timestamping when signed with a certificate).
pub(crate) fn codesign_macos(
    bundle: &Path,
    identity: &str,
    entitlements: Option<&Path>,
) -> anyhow::Result<()> {
    run_codesign(bundle, codesign_macos_args(bundle, identity, entitlements))
}

/// Signs code the app ships ready-made as [`codesign_macos`] does, keeping
/// the entitlements of the signature it has.
pub(crate) fn codesign_nested(code: &Path, identity: &str) -> anyhow::Result<()> {
    let mut args = vec!["--preserve-metadata=entitlements".into()];
    args.extend(codesign_macos_args(code, identity, None));
    run_codesign(code, args)
}

fn run_codesign(bundle: &Path, args: Vec<OsString>) -> anyhow::Result<()> {
    let output = Command::new("codesign")
        .args(args)
        .stdout(Stdio::null())
        .output()
        .context("run codesign")?;
    if !output.status.success() {
        bail!(
            "codesign failed for {}: {}",
            bundle.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Verifies a signed macOS app bundle and all nested extensions/code with
/// `codesign --verify --deep --strict`.
pub(crate) fn codesign_verify(app: &Path) -> anyhow::Result<()> {
    let output = Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app)
        .stdout(Stdio::null())
        .output()
        .context("run codesign --verify")?;
    if !output.status.success() {
        bail!(
            "codesign verification failed for {}: {}",
            app.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// `Payload/<App>.app` zipped, keeping permissions and symlinks.
fn make_ipa(app: &Path, ipa: &Path) -> anyhow::Result<()> {
    let staging = ipa.with_extension("payload");
    let payload = staging.join("Payload");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&payload)?;
    let status = Command::new("ditto")
        .arg(app)
        .arg(payload.join(app.file_name().context("app name")?))
        .status()?;
    if !status.success() {
        bail!("copying the app failed");
    }
    let _ = fs::remove_file(ipa);
    // `--keepParent`: entries start with `Payload/`; `--norsrc`: no
    // `__MACOSX/` resource forks.
    let status = Command::new("ditto")
        .args(["-c", "-k", "--norsrc", "--keepParent"])
        .arg(&payload)
        .arg(ipa)
        .status()?;
    fs::remove_dir_all(&staging)?;
    if !status.success() {
        bail!("creating {} failed", ipa.display());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    /// `nsh run --window-size` opens the window at its size, not at
    /// `nsh.json` `window.defaultSize`, which the host would otherwise
    /// resize the window to once the app loads (#3670).
    /// Debian and RPM packages depend on WebKitGTK when a bundle makes a web
    /// view, was not analyzed, or `nsh.json` names or grants web views, which
    /// an update may bring (#7525).
    #[test]
    fn a_linux_package_depends_on_webkit_when_web_views_may_come() {
        let needs = |edit: fn(&mut crate::build::Built, &mut AppConfig)| {
            let mut built = crate::build::rust_root();
            built.rust_root = false;
            built.native_use = Some(Default::default());
            let mut config = AppConfig::default();
            edit(&mut built, &mut config);
            linux_web_view(&built, &config, Path::new("none")).unwrap()
        };
        assert!(!needs(|_, _| {}));
        assert!(needs(|b, _| b.native_use.as_mut().unwrap().web_view = true));
        assert!(needs(|b, _| b.native_use = None));
        assert!(needs(|_, c| c.features = vec!["webview".into()]));
        assert!(needs(|b, _| {
            let mut granted = nsh_core::access::Capabilities::default();
            granted.webview = Some(Vec::new());
            b.capabilities = Some(granted);
        }));
        assert!(!needs(|b, _| b.capabilities = Some(Default::default())));
        assert!(opens_webkit(b"\0libwebkitgtk-6.0.so.4\0"));
        assert!(!opens_webkit(b"\0libgtk-4.so.1\0"));
    }

    #[test]
    fn the_window_size_argument_replaces_default_size() {
        let window = serde_json::json!({
            "defaultSize": { "width": 1280, "height": 820 },
            "title": "Sizes",
        });
        let sized = super::sized_window(window.clone(), Some((420.0, 760.0)));
        assert_eq!(
            sized,
            serde_json::json!({
                "defaultSize": { "width": 420.0, "height": 760.0 },
                "title": "Sizes",
            })
        );
        // Without the argument, or without a `defaultSize` to give way, the
        // window is as `nsh.json` says.
        assert_eq!(super::sized_window(window.clone(), None), window);
        let plain = serde_json::json!({ "title": "Sizes" });
        assert_eq!(
            super::sized_window(plain.clone(), Some((420.0, 760.0))),
            plain
        );
    }

    use super::*;

    /// An `nsh.json` that is not text is an error, not an app without one.
    #[test]
    fn unreadable_nsh_json_is_an_error() {
        let dir =
            std::env::temp_dir().join(format!("nsh-config-unreadable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        assert!(read_config(&entry).unwrap().id.is_none());
        // Latin-1: `"name": "Café"` saved by an editor that is not UTF-8.
        fs::write(dir.join("nsh.json"), b"{ \"name\": \"Caf\xe9\" }").unwrap();
        let error = read_config(&entry).unwrap_err();
        assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unreadable_nsh_json_is_an_error_to_config_readers() {
        let dir = std::env::temp_dir().join(format!("nsh-config-readers-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        fs::write(&entry, "").unwrap();
        fs::write(dir.join("nsh.json"), b"{ \"name\": \"Caf\xe9\" }").unwrap();
        for error in [
            check_nsh_version(&entry).unwrap_err(),
            app_id(&entry).unwrap_err(),
        ] {
            assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_json_syntax_is_default_only_at_dev_startup() {
        let dir = std::env::temp_dir().join(format!("nsh-config-syntax-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        fs::write(&entry, "").unwrap();
        fs::write(dir.join("nsh.json"), "{ broken").unwrap();
        assert!(read_config(&entry).is_err());
        let config = read_config_or_default_on_parse_error(&entry).unwrap();
        assert!(config.name.is_none());
        assert!(app_id(&entry).unwrap().starts_with("com.example."));
        fs::write(dir.join("nsh.json"), b"{ \"name\": \"Caf\xe9\" }").unwrap();
        let error = read_config_or_default_on_parse_error(&entry).unwrap_err();
        assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `watch.ignore` reads as the watcher's skip list; without it there
    /// is nothing to skip.
    #[test]
    fn watch_ignore_is_read_from_nsh_json() {
        let (config, ignored) = parse_config(
            r#"{
                "watch": { "ignore": ["vendor", "third/jpeg-turbo"] }
            }"#,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(config.watch.ignore, ["vendor", "third/jpeg-turbo"]);
        let (config, ignored) = parse_config("{}").unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert!(config.watch.ignore.is_empty());
    }

    /// Without `ios.launchScreen` the launch screen is the system's
    /// background; with it `UILaunchScreen` names the catalog's color and
    /// image, which are sets for both appearances or one for each.
    #[test]
    fn launch_screens_become_named_colors_and_images() {
        let info = info_plist("A", "com.a", "a", &AppConfig::default(), "iphoneos").unwrap();
        assert_eq!(
            info["UILaunchScreen"],
            plist::Value::Dictionary(Default::default())
        );

        let (config, ignored) = parse_config(
            r##"{ "ios": { "launchScreen": {
                "background": { "light": "#ffffff", "dark": "#13131280" },
                "image": "launch.png"
            } } }"##,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        let info = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        let screen = info["UILaunchScreen"].as_dictionary().unwrap();
        assert_eq!(
            screen["UIColorName"],
            plist::Value::String(LAUNCH_BACKGROUND.into())
        );
        assert_eq!(
            screen["UIImageName"],
            plist::Value::String(LAUNCH_IMAGE.into())
        );

        let sets = launch_screen_sets(config.ios.launch_screen.as_ref().unwrap());
        let CatalogSet {
            dir,
            contents: color,
            files,
        } = &sets[0];
        assert_eq!(dir, "LaunchBackground.colorset");
        assert!(files.is_empty());
        assert_eq!(color["colors"][0]["color"]["components"]["red"], "0xFF");
        assert_eq!(color["colors"][0].get("appearances"), None);
        assert_eq!(color["colors"][1]["appearances"][0]["value"], "dark");
        assert_eq!(color["colors"][1]["color"]["components"]["blue"], "0x12");
        assert_eq!(color["colors"][1]["color"]["components"]["alpha"], "0.502");
        let CatalogSet {
            dir,
            contents: image,
            files,
        } = &sets[1];
        assert_eq!(dir, "LaunchImage.imageset");
        assert_eq!(image["images"].as_array().unwrap().len(), 1);
        assert_eq!(image["images"][0]["scale"], "3x");
        assert_eq!(
            files,
            &[(PathBuf::from("launch.png"), "light.png".to_owned())]
        );

        // A color that does not read is left out with a warning, as other
        // values are.
        let (config, ignored) =
            parse_config(r#"{ "ios": { "launchScreen": { "background": "white" } } }"#).unwrap();
        assert_eq!(config.ios.launch_screen.unwrap().background, None);
        assert_eq!(ignored.len(), 1, "{ignored:?}");
    }

    #[test]
    fn launch_screen_warnings_name_the_appearance_and_keep_valid_pairs() {
        let (config, mut ignored) = parse_config(
            r##"{
                "ios": { "launchScreen": {
                    "background": { "light": "#ffffff", "dark": "#181818", "drak": "#252525" },
                    "image": { "light": "a.png", "dark": "b.png", "future": true }
                } },
                "android": { "launchScreen": {
                    "background": { "light": "#ffffff", "drak": "#181818" },
                    "image": "launch.png"
                } }
            }"##,
        )
        .unwrap();
        let ios = config.ios.launch_screen.unwrap();
        assert_eq!(
            ios.background.unwrap().variants().1.unwrap().0,
            [0x18, 0x18, 0x18, 255]
        );
        assert_eq!(ios.image.unwrap().variants().1.unwrap(), Path::new("b.png"));
        let android = config.android.launch_screen.unwrap();
        assert!(android.background.is_none());
        assert!(android.image.is_some());
        ignored.sort();
        assert_eq!(
            ignored,
            [
                "android.launchScreen.background.dark: missing value",
                "unknown key `android.launchScreen.background.drak`",
                "unknown key `ios.launchScreen.background.drak`",
                "unknown key `ios.launchScreen.image.future`",
            ]
        );
    }

    #[test]
    fn launch_screen_invalid_values_keep_their_own_errors() {
        let (config, ignored) = parse_config(
            r##"{ "ios": { "launchScreen": {
                "background": { "light": "#ffffff", "dark": "not-a-color" },
                "image": { "light": false, "dark": "b.png" }
            } } }"##,
        )
        .unwrap();
        assert_eq!(config.ios.launch_screen.unwrap(), Default::default());
        assert_eq!(ignored.len(), 2, "{ignored:?}");
        assert!(
            ignored.iter().any(
                |s| s.starts_with("ios.launchScreen.background.dark:") && s.contains("#rrggbb")
            ),
            "{ignored:?}"
        );
        assert!(
            ignored
                .iter()
                .any(|s| s.starts_with("ios.launchScreen.image.light: invalid type")),
            "{ignored:?}"
        );
    }

    #[test]
    fn ios_device_capabilities_and_overrides() {
        let config = AppConfig::default();
        let device = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        assert_eq!(
            device["UIRequiredDeviceCapabilities"].as_array().unwrap(),
            &[plist::Value::String("arm64".into())]
        );
        let simulator = info_plist("A", "com.a", "a", &config, "iphonesimulator").unwrap();
        assert!(!simulator.contains_key("UIRequiredDeviceCapabilities"));
        let config: AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {"infoPlist": {"UIRequiredDeviceCapabilities": ["arm64", "gps"]}}
        }))
        .unwrap();
        let device = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        assert_eq!(
            device["UIRequiredDeviceCapabilities"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn xcode_build_metadata() {
        for (version, encoded) in [
            ("27.2", "2720"),
            ("16.4.1", "1641"),
            ("9.3", "0930"),
            ("27", "2700"),
        ] {
            assert_eq!(
                xcode_info(&format!("Xcode {version}\nBuild version 27B52\n")).unwrap(),
                (encoded.into(), "27B52".into())
            );
        }
        for output in [
            "",
            "Xcode 27.2",
            "Xcode nope\nBuild version A",
            "Xcode 27.10\nBuild version A",
        ] {
            assert!(xcode_info(output).is_err());
        }
    }

    #[test]
    fn nsh_json_names_the_nsh_versions_it_needs() {
        let ok = |r: serde_json::Value, v| nsh_version_error(&r, v);
        assert_eq!(ok(serde_json::Value::Null, "0.4.0"), None);
        assert_eq!(ok(serde_json::json!(">=0.5"), "0.5.0"), None);
        assert_eq!(ok(serde_json::json!(">=0.5, <0.7"), "0.6.3"), None);
        assert_eq!(ok(serde_json::json!("0.5"), "0.5.2"), None);
        // A prerelease counts as its release.
        assert_eq!(ok(serde_json::json!(">=0.5"), "0.5.0-nightly.1"), None);
        assert_eq!(
            ok(serde_json::json!(">=0.5"), "0.4.0").as_deref(),
            Some("this app requires nsh >=0.5; this is nsh 0.4.0")
        );
        assert!(
            ok(serde_json::json!("latest"), "0.5.0")
                .unwrap()
                .contains("invalid")
        );
        assert!(
            ok(serde_json::json!(5), "0.5.0")
                .unwrap()
                .contains("must be")
        );
        // The key is known: no "unknown key" warning.
        let (_, ignored) = parse_config(r#"{ "nsh": ">=0.5" }"#).unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
    }

    /// Each processor is a build for its Rust target, this Mac's own
    /// without `--target` (the build `nsh run` shares), named as `lipo`
    /// and the updater name it.
    #[test]
    fn macos_packages_build_a_runner_per_processor() {
        assert_eq!(Arch::Arm64.macos_triples(), ["aarch64-apple-darwin"]);
        assert_eq!(Arch::X86_64.macos_triples(), ["x86_64-apple-darwin"]);
        assert_eq!(
            Arch::Universal.macos_triples(),
            ["aarch64-apple-darwin", "x86_64-apple-darwin"]
        );
        assert_eq!(lipo_arch("aarch64-apple-darwin"), "arm64");
        assert_eq!(lipo_arch("x86_64-apple-darwin"), "x86_64");
        let archs = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(
            macos_update_platforms(&archs(&["arm64"])),
            ["macos-aarch64"]
        );
        assert_eq!(
            macos_update_platforms(&archs(&["x86_64"])),
            ["macos-x86_64"]
        );
        assert_eq!(
            macos_update_platforms(&archs(&["x86_64", "arm64"])),
            ["macos-aarch64", "macos-x86_64"]
        );
    }

    /// A package with no `--arch` is for the processor of the Rust
    /// toolchain, not of this nsh: an Intel nsh under Rosetta with an Apple
    /// silicon toolchain builds and names an Apple silicon package.
    #[test]
    fn the_default_arch_is_the_toolchains() {
        assert_eq!(Arch::of_host(Some("aarch64-apple-darwin")), Arch::Arm64);
        assert_eq!(Arch::of_host(Some("x86_64-apple-darwin")), Arch::X86_64);
        let own = if cfg!(target_arch = "aarch64") {
            Arch::Arm64
        } else {
            Arch::X86_64
        };
        assert_eq!(Arch::of_host(None), own);
    }

    /// The error of a runner for the wrong processor says where it came
    /// from: a runner Cargo built is not an installed nsh's.
    #[test]
    fn a_runner_for_another_processor_says_where_it_came_from() {
        let path = Path::new("/tmp/nsh-macos-app");
        let archs = ["arm64".to_owned()];
        let built = wrong_runner_arch(path, RunnerSource::Built, &archs, MACOS_X86_64);
        assert!(built.contains("built for arm64, not x86_64"), "{built}");
        assert!(
            built.contains("Cargo built it for x86_64-apple-darwin"),
            "{built}"
        );
        assert!(!built.contains("installed"), "{built}");
        let installed = wrong_runner_arch(path, RunnerSource::Installed, &archs, MACOS_X86_64);
        assert!(
            installed.starts_with("the prebuilt macOS release runner"),
            "{installed}"
        );
        assert!(installed.contains("an installed nsh"), "{installed}");
        let env = wrong_runner_arch(path, RunnerSource::NshRuntime, &archs, MACOS_X86_64);
        assert!(env.contains("NSH_RUNTIME"), "{env}");
        assert!(!env.contains("installed"), "{env}");
    }

    #[test]
    fn only_macos_packages_take_an_arch() {
        for target in [
            PackageTarget::Linux,
            PackageTarget::Windows,
            PackageTarget::Ios,
            PackageTarget::Android,
            PackageTarget::Web,
        ] {
            let error = package(PackageOptions {
                entry: Path::new("App.tsx"),
                target,
                out: Path::new(".nsh/out"),
                config: AppConfig::default(),
                id: None,
                sign: None,
                profiles: &[],
                installer_sign: None,
                keystore: None,
                abis: &[],
                format: crate::android::Format::Apk,
                arch: Some(Arch::X86_64),
                run: false,
                device: None,
                asset_url: None,
                shared_runtime: false,
                development: false,
            })
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                "--arch only applies to --target macos",
                "{target:?}"
            );
        }
    }

    /// A Mac App Store package (`--format pkg`) refuses what the store or
    /// the signing would refuse, before anything is built.
    #[test]
    fn mac_app_store_packages_check_their_options_first() {
        let profile = [PathBuf::from("Silkboard.provisionprofile")];
        let store_config = || AppConfig {
            macos: serde_json::from_value(serde_json::json!({
                "entitlements": { "com.apple.security.app-sandbox": true },
                "infoPlist": { "LSApplicationCategoryType": "public.app-category.productivity" }
            }))
            .unwrap(),
            icon: Some(AppIcon::All(PathBuf::from("icon.png"))),
            ..AppConfig::default()
        };
        let options = |config, sign, profiles, installer_sign| PackageOptions {
            entry: Path::new("App.tsx"),
            target: PackageTarget::Macos,
            out: Path::new(".nsh/out"),
            config,
            id: None,
            sign,
            profiles,
            installer_sign,
            keystore: None,
            abis: &[],
            format: crate::android::Format::Pkg,
            arch: None,
            run: false,
            device: None,
            asset_url: None,
            shared_runtime: false,
            development: false,
        };
        let error = |options| package(options).unwrap_err().to_string();
        let dist = Some("Apple Distribution: Acme (TEAMID)");
        let installer = Some("3rd Party Mac Developer Installer: Acme (TEAMID)");
        assert!(error(options(store_config(), None, &profile, installer)).contains("add --sign"));
        assert!(error(options(store_config(), dist, &[], installer)).contains("add --profile"));
        assert!(
            error(options(store_config(), dist, &profile, None)).contains("add --installer-sign")
        );
        assert!(
            error(options(store_config(), Some("-"), &profile, installer)).contains("add --sign")
        );
        // What the app needs is checked once its crates have added theirs.
        let app_error = |options: PackageOptions<'_>| {
            check_mac_app_store_app(&options).unwrap_err().to_string()
        };
        assert!(
            app_error(options(AppConfig::default(), dist, &profile, installer))
                .contains("only takes sandboxed apps")
        );
        let mut uncategorized = store_config();
        uncategorized.macos.info_plist.clear();
        assert!(
            app_error(options(uncategorized, dist, &profile, installer))
                .contains("LSApplicationCategoryType")
        );
        let mut iconless = store_config();
        iconless.icon = None;
        let message = app_error(options(iconless, dist, &profile, installer));
        assert!(message.contains("needs the app's icon") && message.contains(".icon"));
        check_mac_app_store_app(&options(store_config(), dist, &profile, installer)).unwrap();
        let mut linux = options(store_config(), None, &[], installer);
        linux.target = PackageTarget::Linux;
        assert_eq!(error(linux), "--format pkg only applies to --target macos");
        let mut app = options(store_config(), dist, &[], installer);
        app.format = crate::android::Format::Apk;
        assert_eq!(
            error(app),
            "--installer-sign signs a Mac App Store package: add --target macos --format pkg"
        );
    }

    #[test]
    fn productbuild_installs_the_app_in_applications() {
        let args: Vec<String> = productbuild_args(
            Path::new("/tmp/Silkboard.app"),
            "3rd Party Mac Developer Installer: Acme (TEAMID)",
            Path::new("/tmp/Silkboard.pkg"),
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert_eq!(
            args,
            [
                "--component",
                "/tmp/Silkboard.app",
                "/Applications",
                "--sign",
                "3rd Party Mac Developer Installer: Acme (TEAMID)",
                "/tmp/Silkboard.pkg"
            ]
        );
    }

    /// `--device` names where `--run` installs the app: a simulator or an
    /// Android device. Other targets, and a package not run, refuse it
    /// before anything is built.
    #[test]
    fn only_runs_on_a_simulator_or_android_device_take_a_device() {
        let options = |target, run| PackageOptions {
            entry: Path::new("App.tsx"),
            target,
            out: Path::new(".nsh/out"),
            config: AppConfig::default(),
            id: None,
            sign: None,
            profiles: &[],
            installer_sign: None,
            keystore: None,
            abis: &[],
            format: crate::android::Format::Apk,
            arch: None,
            run,
            device: Some("emulator-5554"),
            asset_url: None,
            shared_runtime: false,
            development: false,
        };
        for target in [
            PackageTarget::Macos,
            PackageTarget::Linux,
            PackageTarget::Windows,
            PackageTarget::Ios,
            PackageTarget::Web,
        ] {
            assert_eq!(
                package(options(target, true)).unwrap_err().to_string(),
                "--device only applies to --target ios-simulator or android",
                "{target:?}"
            );
        }
        for target in [PackageTarget::IosSimulator, PackageTarget::Android] {
            assert_eq!(
                package(options(target, false)).unwrap_err().to_string(),
                "--device is where --run installs the app: add --run",
                "{target:?}"
            );
        }
    }

    /// A universal package's executable is one file of both runners; an
    /// architecture is taken out of a universal runner.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_runners_merge_into_one_universal_executable() {
        let dir = std::env::temp_dir().join(format!("nsh-macos-runner-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("main.c");
        fs::write(&source, "int main(void) { return 0; }\n").unwrap();
        let compile = |arch: &str| {
            let out = dir.join(format!("runner-{arch}"));
            let status = Command::new("cc")
                .args(["-arch", arch, "-o"])
                .arg(&out)
                .arg(&source)
                .status()
                .unwrap();
            assert!(status.success());
            out
        };
        let (arm, intel) = (compile("arm64"), compile("x86_64"));
        let runner = |path: &Path, arch: &'static str| MacRunner {
            path: path.to_owned(),
            arch: Some(arch),
            fat: lipo_archs(path).unwrap().len() > 1,
        };

        let universal = dir.join("App");
        install_macos_runner(
            &[runner(&arm, "arm64"), runner(&intel, "x86_64")],
            &universal,
        )
        .unwrap();
        let mut archs = lipo_archs(&universal).unwrap();
        archs.sort();
        assert_eq!(archs, ["arm64", "x86_64"]);

        let thin = dir.join("Thin");
        install_macos_runner(&[runner(&universal, "x86_64")], &thin).unwrap();
        assert_eq!(lipo_archs(&thin).unwrap(), ["x86_64"]);
        // The header says what `lipo` does.
        for file in [&universal, &thin] {
            let lipo = Command::new("lipo")
                .arg("-archs")
                .arg(file)
                .output()
                .unwrap();
            let lipo: Vec<String> = String::from_utf8_lossy(&lipo.stdout)
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            assert_eq!(macho_archs(&fs::read(file).unwrap()), Some(lipo));
        }
        // The part taken out is not left beside the executable.
        assert!(!dir.join("Thin.x86_64").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_apk_takes_the_phones_abis_and_the_devices() {
        let abis = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let phones = abis(&["arm64-v8a", "armeabi-v7a"]);
        assert_eq!(apk_abis(&[], None).unwrap(), phones);
        // A phone: nothing more.
        assert_eq!(
            apk_abis(&[], Some(&abis(&["arm64-v8a", "armeabi-v7a", "armeabi"]))).unwrap(),
            phones
        );
        // An emulator: its own, first of those the runtime has.
        assert_eq!(
            apk_abis(&[], Some(&abis(&["x86_64", "arm64-v8a"]))).unwrap(),
            abis(&["arm64-v8a", "armeabi-v7a", "x86_64"])
        );
        // --abi, once each.
        let only = abis(&["arm64-v8a", "arm64-v8a"]);
        assert_eq!(apk_abis(&only, None).unwrap(), abis(&["arm64-v8a"]));
        let error = apk_abis(&only, Some(&abis(&["x86_64"])))
            .unwrap_err()
            .to_string();
        assert!(error.contains("x86_64"), "{error}");
    }

    #[test]
    fn android_target_sdk_defaults_and_is_checked() {
        let target = |json: serde_json::Value| {
            serde_json::from_value::<AppConfig>(json)
                .unwrap()
                .android
                .target_sdk()
        };
        assert_eq!(
            target(serde_json::json!({})).unwrap(),
            crate::android::DEFAULT_TARGET_SDK
        );
        assert_eq!(
            target(serde_json::json!({ "android": { "targetSdk": 36 } })).unwrap(),
            36
        );
        assert!(target(serde_json::json!({ "android": { "targetSdk": 21 } })).is_err());
    }

    #[test]
    fn android_min_sdk_defaults_and_is_checked() {
        let min = |json: serde_json::Value| {
            serde_json::from_value::<AppConfig>(json)
                .unwrap()
                .android
                .min_sdk()
                .map_err(|e| e.to_string())
        };
        assert_eq!(min(serde_json::json!({})), Ok(crate::android::MIN_SDK));
        assert_eq!(
            min(serde_json::json!({ "android": { "minSdk": 28 } })),
            Ok(28)
        );
        let error = min(serde_json::json!({ "android": { "minSdk": 21 } })).unwrap_err();
        assert!(error.contains("below the minimum, 26"), "{error}");
        // No higher than the level the app targets, the default one too.
        let error = min(serde_json::json!({ "android": { "minSdk": 37 } })).unwrap_err();
        assert!(
            error.contains("above the level the app targets, 36: set android.targetSdk to 37"),
            "{error}"
        );
        assert_eq!(
            min(serde_json::json!({ "android": { "minSdk": 36, "targetSdk": 36 } })),
            Ok(36)
        );
    }

    #[test]
    fn android_screen_orientation_defaults_and_is_checked() {
        let orientation = |json: serde_json::Value| {
            let config = serde_json::from_value::<AppConfig>(json).unwrap();
            config
                .android
                .screen_orientation()
                .map(|v| v.map(str::to_owned))
                .map_err(|e| e.to_string())
        };
        assert_eq!(orientation(serde_json::json!({})), Ok(None));
        for &valid in ANDROID_SCREEN_ORIENTATIONS {
            assert_eq!(
                orientation(serde_json::json!({ "android": { "screenOrientation": valid } })),
                Ok(Some(valid.to_owned())),
                "{valid}"
            );
        }
        for invalid in [
            "horizontal",
            "Landscape",
            "",
            r#"landscape" android:exported="false""#,
        ] {
            let error =
                orientation(serde_json::json!({ "android": { "screenOrientation": invalid } }))
                    .unwrap_err();
            assert!(error.contains(invalid), "{error}");
            assert!(
                error.contains("landscape") && error.contains("sensorLandscape"),
                "{error}"
            );
        }
        // Values of another JSON type are leniently ignored with a warning.
        for wrong_type in [
            r#"{ "android": { "screenOrientation": 123 } }"#,
            r#"{ "android": { "screenOrientation": true } }"#,
            r#"{ "android": { "screenOrientation": ["landscape"] } }"#,
        ] {
            let (config, ignored) = parse_config(wrong_type).unwrap();
            assert_eq!(config.android.screen_orientation().unwrap(), None);
            assert!(
                ignored.len() == 1 && ignored[0].starts_with("android.screenOrientation:"),
                "{wrong_type}: {ignored:?}"
            );
        }
    }

    #[test]
    fn only_android_derives_an_application_id_and_the_flag_wins() {
        let id = Some("com.my-app.1x");
        for target in <PackageTarget as clap::ValueEnum>::value_variants() {
            let expected = if *target == PackageTarget::Android {
                "com.my_app.a1x"
            } else {
                "com.my-app.1x"
            };
            assert_eq!(
                configured_id(id, target.asset_target(), None)
                    .unwrap()
                    .as_deref(),
                Some(expected)
            );
            assert_eq!(
                configured_id(id, target.asset_target(), Some("com.acme.Flag_2"))
                    .unwrap()
                    .as_deref(),
                Some("com.acme.Flag_2"),
            );
        }
    }

    #[test]
    fn android_ids_map_hyphens_and_prefix_every_digit_leading_segment() {
        let target = PackageTarget::Android.asset_target();
        for (id, expected) in [
            (
                "io.github.duskriver.nsh-music",
                "io.github.duskriver.nsh_music",
            ),
            ("1x.my-app.20-beta.3", "a1x.my_app.a20_beta.a3"),
            ("com.acme.App_2", "com.acme.App_2"),
        ] {
            assert_eq!(
                configured_id(Some(id), target, None).unwrap().as_deref(),
                Some(expected)
            );
        }
        assert_eq!(configured_id(None, target, None).unwrap(), None);
    }

    #[test]
    fn invalid_android_ids_are_rejected_with_their_source() {
        let target = PackageTarget::Android.asset_target();
        for (id, derived) in [
            ("", ""),
            ("app", "app"),
            (".app", ".app"),
            ("com.", "com."),
            ("com..app", "com..app"),
            ("com._app", "com._app"),
            ("com.-app", "com._app"),
            ("com.é", "com.é"),
            ("com.app ", "com.app "),
            ("com.app\n", "com.app\n"),
            ("com.app/other", "com.app/other"),
        ] {
            let error = configured_id(Some(id), target, None)
                .unwrap_err()
                .to_string();
            assert!(error.contains(&format!("nsh.json id {id:?}")), "{error}");
            assert!(
                error.contains(&format!(
                    "{derived:?} is not a valid Android application ID"
                )),
                "{error}"
            );
            assert_eq!(
                configured_id(Some(id), target, Some("com.acme.flag"))
                    .unwrap()
                    .as_deref(),
                Some("com.acme.flag"),
            );
        }
        let error = configured_id(Some("com.acme.app"), target, Some("com.my-app.1x"))
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("--id: \"com.my-app.1x\" is not a valid Android application ID"),
            "{error}"
        );
    }

    /// `ios.privacyManifest` is read with the rest of `nsh.json`; what is
    /// not a privacy manifest's is left out there, never an error.
    #[test]
    fn the_privacy_manifest_is_read_from_nsh_json() {
        let dir =
            std::env::temp_dir().join(format!("nsh-cli-privacy-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "ios": { "privacyManifest": {
                "NSPrivacyTracking": false,
                "NSPrivacyAccessedAPIType": []
            } } }"#,
        )
        .unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        assert_eq!(
            config.ios.privacy_manifest,
            *serde_json::json!({ "NSPrivacyTracking": false })
                .as_object()
                .unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `android.queries` and `android.application` are the app's to write
    /// too; a value of another form is left out with a warning, as any
    /// `nsh.json` value is.
    #[test]
    fn the_app_writes_android_queries_and_components() {
        let (config, ignored) = parse_config(
            r#"{ "android": {
                "queries": ["<package android:name=\"com.singular.sdk\"/>"],
                "application": ["<service android:name=\"${applicationId}.Sync\" android:exported=\"false\"/>"]
            } }"#,
        )
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(
            config.android.queries,
            [r#"<package android:name="com.singular.sdk"/>"#]
        );
        assert_eq!(config.android.application.len(), 1);
        let (config, ignored) =
            parse_config(r#"{ "android": { "queries": "<package android:name=\"a\"/>" } }"#)
                .unwrap();
        assert!(config.android.queries.is_empty());
        assert!(
            ignored.len() == 1 && ignored[0].starts_with("android.queries"),
            "{ignored:?}"
        );
        // Read from the app: an entry that is not one element of those
        // allowed is left out, never an error, and the rest is kept.
        let dir = std::env::temp_dir().join(format!(
            "nsh-cli-android-elements-config-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "android": {
                "queries": ["<service android:name=\"a.B\"/>", "<package android:name=\"com.example.wallet\"/>"],
                "application": ["<receiver android:name=\"a.Boot\" android:exported=\"false\"/></application><application>"]
            } }"#,
        )
        .unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        assert_eq!(
            config.android.queries,
            [r#"<package android:name="com.example.wallet"/>"#]
        );
        assert!(config.android.application.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn android_cleartext_traffic_is_off_unless_asked_for() {
        let cleartext = |json: serde_json::Value| {
            serde_json::from_value::<AppConfig>(json)
                .unwrap()
                .android
                .uses_cleartext_traffic
        };
        assert!(!cleartext(serde_json::json!({})));
        assert!(!cleartext(
            serde_json::json!({ "android": { "targetSdk": 36 } })
        ));
        assert!(cleartext(
            serde_json::json!({ "android": { "usesCleartextTraffic": true } })
        ));
    }

    #[test]
    fn android_backup_is_allowed_unless_turned_off() {
        let backup = |json: serde_json::Value| {
            serde_json::from_value::<AppConfig>(json)
                .unwrap()
                .android
                .allow_backup()
        };
        assert!(backup(serde_json::json!({})));
        assert!(AppConfig::default().android.allow_backup());
        assert!(backup(
            serde_json::json!({ "android": { "targetSdk": 36 } })
        ));
        assert!(backup(
            serde_json::json!({ "android": { "allowBackup": true } })
        ));
        assert!(!backup(
            serde_json::json!({ "android": { "allowBackup": false } })
        ));
    }

    #[test]
    fn android_extract_native_libs_defaults_to_none_and_parses_bool() {
        let extract = |json: serde_json::Value| {
            serde_json::from_value::<AppConfig>(json)
                .unwrap()
                .android
                .extract_native_libs
        };
        assert_eq!(AppConfig::default().android.extract_native_libs, None);
        assert_eq!(extract(serde_json::json!({})), None);
        assert_eq!(
            extract(serde_json::json!({ "android": { "targetSdk": 36 } })),
            None
        );
        assert_eq!(
            extract(serde_json::json!({ "android": { "extractNativeLibs": true } })),
            Some(true)
        );
        assert_eq!(
            extract(serde_json::json!({ "android": { "extractNativeLibs": false } })),
            Some(false)
        );
        // Non-boolean values are left out with a warning, like other nsh.json keys.
        let (config, ignored) =
            parse_config(r#"{ "android": { "extractNativeLibs": "true" } }"#).unwrap();
        assert_eq!(config.android.extract_native_libs, None);
        assert!(
            ignored.len() == 1 && ignored[0].starts_with("android.extractNativeLibs"),
            "{ignored:?}"
        );
    }

    #[test]
    fn android_libraries_are_relative_to_nsh_json() {
        let dir = std::env::temp_dir().join(format!(
            "nsh-cli-android-libraries-config-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "android": { "libraries": ["android/libs/sdk.jar", "java/out/classes.dex"] } }"#,
        )
        .unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        let libraries: Vec<(PathBuf, &str)> = config
            .android
            .libraries
            .iter()
            .map(|l| (l.path.clone(), l.listed.as_str()))
            .collect();
        assert_eq!(
            libraries,
            [
                (
                    dir.join("android/libs/sdk.jar"),
                    "nsh.json `android.libraries`"
                ),
                (
                    dir.join("java/out/classes.dex"),
                    "nsh.json `android.libraries`"
                ),
            ]
        );
        assert!(
            serde_json::from_value::<AppConfig>(serde_json::json!({}))
                .unwrap()
                .android
                .libraries
                .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ios_extensions_are_relative_to_nsh_json() {
        let dir = std::env::temp_dir().join(format!(
            "nsh-cli-ios-extensions-config-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "ios": { "extensions": [
                { "path": "ios/Widget.appex", "simulatorPath": "ios/sim/Widget.appex",
                  "entitlements": { "com.apple.security.application-groups": ["group.com.example"] } },
                { "path": "ios/Service.appex" }
            ] } }"#,
        )
        .unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        let extensions = &config.ios.extensions;
        assert_eq!(extensions.len(), 2);
        assert_eq!(extensions[0].path, dir.join("ios/Widget.appex"));
        assert_eq!(
            extensions[0].simulator_path.as_deref(),
            Some(dir.join("ios/sim/Widget.appex").as_path())
        );
        assert_eq!(extensions[1].simulator_path, None);
        let (entitlements, section) =
            crate::apple::extension_entitlements(&extensions[0], ApplePlatform::Ios).unwrap();
        assert_eq!(section, "ios.extensions[0].entitlements");
        assert!(entitlements.contains_key("com.apple.security.application-groups"));
        assert!(
            crate::apple::extension_entitlements(&extensions[1], ApplePlatform::Ios)
                .unwrap()
                .0
                .is_empty()
        );

        // An extension's identity is NSH's to sign, as the app's is.
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "ios": { "extensions": [
                { "path": "Widget.appex", "entitlements": { "application-identifier": "T.x" } }
            ] } }"#,
        )
        .unwrap();
        let error = read_config(&dir.join("App.tsx")).unwrap_err().to_string();
        assert!(
            error.contains("ios.extensions[0].entitlements: `application-identifier`"),
            "{error}"
        );

        // An entry left out keeps the next one's index as the app wrote it.
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "ios": { "extensions": [
                { "simulatorPath": "sim/A.appex" },
                { "path": "B.appex", "entitlements": { "application-identifier": "T.x" } }
            ] } }"#,
        )
        .unwrap();
        let error = read_config(&dir.join("App.tsx")).unwrap_err().to_string();
        assert!(
            error.contains("ios.extensions[1].entitlements: `application-identifier`"),
            "{error}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn macos_extensions_are_relative_to_nsh_json() {
        let dir = std::env::temp_dir().join(format!(
            "nsh-cli-macos-extensions-config-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "macos": { "extensions": [
                { "path": "macos/Widgets.appex", "simulatorPath": "macos/sim/Widgets.appex",
                  "entitlements": {
                    "com.apple.security.app-sandbox": true,
                    "com.apple.security.application-groups": ["TEAM123456.com.example.widgets"]
                  } },
                { "path": "macos/Share.appex" }
            ] } }"#,
        )
        .unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        let extensions = &config.macos.extensions;
        assert_eq!(extensions.len(), 2);
        assert_eq!(extensions[0].path, dir.join("macos/Widgets.appex"));
        assert_eq!(extensions[0].simulator_path, None);
        let (entitlements, section) =
            crate::apple::extension_entitlements(&extensions[0], ApplePlatform::Macos).unwrap();
        assert_eq!(section, "macos.extensions[0].entitlements");
        assert!(entitlements.contains_key("com.apple.security.app-sandbox"));
        assert!(entitlements.contains_key("com.apple.security.application-groups"));
        assert!(
            crate::apple::extension_entitlements(&extensions[1], ApplePlatform::Macos)
                .unwrap()
                .0
                .is_empty()
        );

        // An extension's identity is NSH's to sign, as the app's is.
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "macos": { "extensions": [
                { "path": "Widgets.appex", "entitlements": { "application-identifier": "T.x" } }
            ] } }"#,
        )
        .unwrap();
        let error = read_config(&dir.join("App.tsx")).unwrap_err().to_string();
        assert!(
            error.contains("macos.extensions[0].entitlements: `application-identifier`"),
            "{error}"
        );

        // An entry left out keeps the next one's index as the app wrote it.
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "macos": { "extensions": [
                { "simulatorPath": "sim/A.appex" },
                { "path": "B.appex", "entitlements": { "application-identifier": "T.x" } }
            ] } }"#,
        )
        .unwrap();
        let error = read_config(&dir.join("App.tsx")).unwrap_err().to_string();
        assert!(
            error.contains("macos.extensions[1].entitlements: `application-identifier`"),
            "{error}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `<dir>/<name>.app`, whose main executable is a script.
    #[cfg(target_os = "macos")]
    fn script_app(dir: &Path, name: &str) -> PathBuf {
        let app = dir.join(format!("{name}.app"));
        let macos = app.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        let executable = macos.join(name);
        fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let mut plist = plist::Dictionary::new();
        plist.insert("CFBundleExecutable".into(), name.into());
        plist.insert(
            "CFBundleIdentifier".into(),
            format!("dev.nsh.{name}").into(),
        );
        plist.insert("CFBundlePackageType".into(), "APPL".into());
        plist::Value::Dictionary(plist)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        app
    }

    /// A macOS package is signed only with `--sign`, as an iOS package is:
    /// without it the bundle stays unsigned, its entitlements written next
    /// to it for the signing that follows; `--sign -` signs it ad hoc and
    /// verifies it.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_apps_are_signed_only_with_an_identity() {
        let dir = std::env::temp_dir().join(format!("nsh-macos-seal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let signature = |app: &Path| {
            let output = Command::new("codesign")
                .arg("-dv")
                .arg(app)
                .output()
                .unwrap();
            (
                output.status.success(),
                String::from_utf8_lossy(&output.stderr).into_owned(),
            )
        };
        let signing = |entitlements| MacosSigning {
            extensions: &[],
            profile: None,
            entitlements,
            store: false,
        };

        let unsigned = script_app(&dir, "Unsigned");
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert("com.apple.security.app-sandbox".into(), true.into());
        seal_macos_app(&unsigned, None, signing(entitlements), &dir, "Unsigned").unwrap();
        let (signed, info) = signature(&unsigned);
        assert!(!signed, "{info}");
        assert!(info.contains("not signed"), "{info}");
        let written = plist::Value::from_file(dir.join("Unsigned.entitlements")).unwrap();
        assert_eq!(
            written
                .as_dictionary()
                .and_then(|e| e.get("com.apple.security.app-sandbox"))
                .and_then(plist::Value::as_boolean),
            Some(true)
        );

        let ad_hoc = script_app(&dir, "AdHoc");
        seal_macos_app(
            &ad_hoc,
            Some("-"),
            signing(plist::Dictionary::new()),
            &dir,
            "AdHoc",
        )
        .unwrap();
        let (signed, info) = signature(&ad_hoc);
        assert!(signed, "{info}");
        assert!(info.contains("Signature=adhoc"), "{info}");
        assert!(!dir.join("AdHoc.entitlements").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    /// The programs an app ships are signed with it, whatever attributes
    /// their files came with: `codesign` refuses Finder information, and a
    /// script's signature is an attribute.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_apps_sign_the_programs_they_ship() {
        let dir = std::env::temp_dir().join(format!("nsh-macos-assets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let run = |program: &str, args: &[&str], path: &Path| {
            let output = Command::new(program).args(args).arg(path).output().unwrap();
            let text = String::from_utf8_lossy(&output.stdout).into_owned()
                + &String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{program} {args:?}: {text}");
            text
        };
        for (name, store) in [("Direct", false), ("Store", true)] {
            let app = script_app(&dir, name);
            let assets = app.join("Contents/Resources/nsh/assets");
            fs::create_dir_all(&assets).unwrap();

            let program = assets.join("program");
            fs::copy("/usr/bin/true", &program).unwrap();
            let mut jit = plist::Dictionary::new();
            jit.insert("com.apple.security.cs.allow-jit".into(), true.into());
            let entitlements = dir.join("jit.entitlements");
            plist::Value::Dictionary(jit)
                .to_file_xml(&entitlements)
                .unwrap();
            let sign = ["--force", "--sign", "-"];
            let entitlements = entitlements.to_str().unwrap();
            let with = [&sign[..], &["--entitlements", entitlements]].concat();
            run("codesign", &with, &program);
            // Finder information, and what a browser leaves.
            let finder = format!("{}4{}", "0".repeat(17), "0".repeat(46));
            let finder = ["-wx", "com.apple.FinderInfo", &finder];
            run("/usr/bin/xattr", &finder, &program);
            let quarantine = ["-w", "com.apple.quarantine", "0081;0;Safari;"];
            run("/usr/bin/xattr", &quarantine, &program);

            // A helper app with a script beside its main executable.
            let helper = script_app(&assets, "Helper");
            let script = helper.join("Contents/MacOS/script.sh");
            fs::write(&script, "#!/bin/sh\n").unwrap();
            run("codesign", &sign, &script);

            let signing = MacosSigning {
                extensions: &[],
                profile: None,
                entitlements: plist::Dictionary::new(),
                store,
            };
            seal_macos_app(&app, Some("-"), signing, &dir, name).unwrap();
            for code in [&program, &helper, &app] {
                run("codesign", &["--verify", "--deep", "--strict"], code);
            }
            let kept = run("codesign", &["-d", "--entitlements", "-"], &program);
            assert!(kept.contains("com.apple.security.cs.allow-jit"), "{kept}");
            let attributes = run("/usr/bin/xattr", &[], &program);
            assert!(!attributes.contains("quarantine"), "{attributes}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn codesign_macos_args_enables_hardened_runtime_for_certificates() {
        let app = Path::new("/tmp/Pulse.app");
        let ent = Path::new("/tmp/Pulse.entitlements");
        let to_strings = |args: Vec<OsString>| -> Vec<String> {
            args.into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            to_strings(codesign_macos_args(app, "-", None)),
            [
                "--force",
                "--sign",
                "-",
                "--timestamp=none",
                "/tmp/Pulse.app"
            ]
        );
        assert_eq!(
            to_strings(codesign_macos_args(app, "-", Some(ent))),
            [
                "--force",
                "--sign",
                "-",
                "--timestamp=none",
                "--entitlements",
                "/tmp/Pulse.entitlements",
                "/tmp/Pulse.app",
            ]
        );
        let id = "Developer ID Application: Example (TEAM123456)";
        assert_eq!(
            to_strings(codesign_macos_args(app, id, None)),
            [
                "--force",
                "--sign",
                id,
                "--options",
                "runtime",
                "--timestamp",
                "/tmp/Pulse.app",
            ]
        );
        assert_eq!(
            to_strings(codesign_macos_args(app, id, Some(ent))),
            [
                "--force",
                "--sign",
                id,
                "--options",
                "runtime",
                "--timestamp",
                "--entitlements",
                "/tmp/Pulse.entitlements",
                "/tmp/Pulse.app",
            ]
        );
    }

    #[test]
    fn android_permissions_are_spelled_out_and_checked() {
        let permissions = |json: serde_json::Value| {
            serde_json::from_value::<AppConfig>(json)
                .unwrap()
                .android
                .permissions()
        };
        assert!(permissions(serde_json::json!({})).unwrap().is_empty());
        assert_eq!(
            permissions(serde_json::json!({ "android": { "permissions": [
                "ACCESS_NETWORK_STATE",
                "com.example.permission.READ_ORDERS"
            ] } }))
            .unwrap(),
            [
                AndroidPermission::new("android.permission.ACCESS_NETWORK_STATE"),
                AndroidPermission::new("com.example.permission.READ_ORDERS"),
            ]
        );
        // Only a name reaches the manifest: no markup, no empty part.
        for bad in [
            "",
            "ACCESS NETWORK",
            "A\" /><uses-permission android:name=\"B",
            "com..example",
            "com.example.",
            "1PERMISSION",
        ] {
            let err = permissions(serde_json::json!({ "android": { "permissions": [bad] } }))
                .unwrap_err()
                .to_string();
            assert!(err.contains("android.permissions"), "{bad}: {err}");
        }
        // A bare name in lower case is warned of; a dotted one is the app's.
        assert!(lower_case_android_name("access_network_state"));
        assert!(!lower_case_android_name("ACCESS_NETWORK_STATE"));
        assert!(!lower_case_android_name("com.example.permission.read"));
    }

    #[test]
    fn android_permissions_support_structured_xml_attributes() {
        let permissions = |json: serde_json::Value| {
            serde_json::from_value::<AppConfig>(json)
                .unwrap()
                .android
                .permissions()
        };
        assert_eq!(
            permissions(serde_json::json!({ "android": { "permissions": [
                { "name": "BLUETOOTH", "maxSdkVersion": 30 },
                { "name": "BLUETOOTH_SCAN", "usesPermissionFlags": "neverForLocation" },
                "BLUETOOTH_CONNECT",
                {
                    "name": "android.permission.NEARBY_WIFI_DEVICES",
                    "maxSdkVersion": 34,
                    "usesPermissionFlags": "neverForLocation|futureFlag"
                },
                { "name": "CAMERA", "maxSdkVersion": null, "usesPermissionFlags": null }
            ] } }))
            .unwrap(),
            [
                AndroidPermission {
                    name: "android.permission.BLUETOOTH".into(),
                    max_sdk_version: Some(30),
                    uses_permission_flags: None,
                },
                AndroidPermission {
                    name: "android.permission.BLUETOOTH_SCAN".into(),
                    max_sdk_version: None,
                    uses_permission_flags: Some("neverForLocation".into()),
                },
                AndroidPermission::new("android.permission.BLUETOOTH_CONNECT"),
                AndroidPermission {
                    name: "android.permission.NEARBY_WIFI_DEVICES".into(),
                    max_sdk_version: Some(34),
                    uses_permission_flags: Some("neverForLocation|futureFlag".into()),
                },
                AndroidPermission::new("android.permission.CAMERA"),
            ]
        );

        // Deduplicating inside nsh.json widens maxSdkVersion (unrestricted wins).
        assert_eq!(
            permissions(serde_json::json!({ "android": { "permissions": [
                { "name": "BLUETOOTH", "maxSdkVersion": 30 },
                { "name": "android.permission.BLUETOOTH", "maxSdkVersion": 32 },
                { "name": "ACCESS_FINE_LOCATION", "maxSdkVersion": 30 },
                "android.permission.ACCESS_FINE_LOCATION"
            ] } }))
            .unwrap(),
            [
                AndroidPermission {
                    name: "android.permission.BLUETOOTH".into(),
                    max_sdk_version: Some(32),
                    uses_permission_flags: None,
                },
                AndroidPermission::new("android.permission.ACCESS_FINE_LOCATION"),
            ]
        );

        // Conflicting usesPermissionFlags for the same permission in nsh.json fail.
        let err = permissions(serde_json::json!({ "android": { "permissions": [
            { "name": "BLUETOOTH_SCAN", "usesPermissionFlags": "neverForLocation" },
            "BLUETOOTH_SCAN"
        ] } }))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("android.permission.BLUETOOTH_SCAN")
                && err.contains("usesPermissionFlags"),
            "{err}"
        );

        // Invalid attribute values are rejected cleanly.
        let err = AndroidPermission {
            name: "BLUETOOTH".into(),
            max_sdk_version: Some(0),
            uses_permission_flags: None,
        }
        .checked("nsh.json android.permissions")
        .unwrap_err()
        .to_string();
        assert!(err.contains("maxSdkVersion"), "{err}");

        for bad_flags in [
            "",
            "   ",
            "never For Location",
            "neverForLocation\" /><evil",
            "|neverForLocation",
            "neverForLocation|",
            "a||b",
            "123bad",
            "never-for-location",
        ] {
            let err = permissions(serde_json::json!({ "android": { "permissions": [
                { "name": "BLUETOOTH_SCAN", "usesPermissionFlags": bad_flags }
            ] } }))
            .unwrap_err()
            .to_string();
            assert!(err.contains("usesPermissionFlags"), "{bad_flags:?}: {err}");
        }

        // `parse_config` fails safe on malformed caps/flags: drops the entire
        // invalid permission entry (never silently stripping `maxSdkVersion`
        // or `usesPermissionFlags` and widening the permission), while still
        // warning on unknown keys and keeping valid entries intact.
        let (config, ignored) = parse_config(
            r#"{
                "android": {
                    "permissions": [
                        { "name": "BLUETOOTH_SCAN", "usesPermissionFlags": "neverForLocation", "max_sdk_version": 30 },
                        { "name": "ACCESS_FINE_LOCATION", "maxSdkVersion": "30" },
                        { "name": "ACCESS_COARSE_LOCATION", "maxSdkVersion": -1 },
                        { "name": "BLUETOOTH", "maxSdkVersion": 0 },
                        { "name": "NEARBY_WIFI_DEVICES", "usesPermissionFlags": true },
                        { "name": 123 },
                        { "maxSdkVersion": 30 },
                        123,
                        "BLUETOOTH_CONNECT"
                    ]
                }
            }"#,
        )
        .unwrap();
        assert!(
            ignored
                .iter()
                .any(|w| w.contains("unknown key `android.permissions.0.max_sdk_version`")),
            "{ignored:?}"
        );
        assert!(
            ignored
                .iter()
                .any(|w| w.contains("invalid `maxSdkVersion`")),
            "{ignored:?}"
        );
        assert!(
            ignored
                .iter()
                .any(|w| w.contains("invalid `usesPermissionFlags`")),
            "{ignored:?}"
        );
        let resolved = config.android.permissions().unwrap();
        assert_eq!(
            resolved,
            [
                AndroidPermission {
                    name: "android.permission.BLUETOOTH_SCAN".into(),
                    max_sdk_version: None,
                    uses_permission_flags: Some("neverForLocation".into()),
                },
                AndroidPermission::new("android.permission.BLUETOOTH_CONNECT"),
            ]
        );
    }

    #[test]
    fn android_features_are_required_unless_an_entry_says_otherwise() {
        let feature = |name: &str, required| AndroidFeature {
            name: name.into(),
            required,
            owner: None,
        };
        // A malformed entry goes whole: without its `required`, an optional
        // feature would become a required one.
        let (config, ignored) = parse_config(
            r#"{ "android": { "features": [
                "android.hardware.nfc",
                { "name": "android.hardware.camera.any", "required": false, "version": 3 },
                { "name": "android.hardware.camera", "required": "false" },
                { "name": "android.hardware.bluetooth_le", "required": null },
                { "required": false },
                7,
                { "name": "android.hardware.location", "required": false },
                "android.hardware.location"
            ] } }"#,
        )
        .unwrap();
        assert_eq!(
            config.android.features().unwrap(),
            [
                feature("android.hardware.nfc", true),
                feature("android.hardware.camera.any", false),
                feature("android.hardware.bluetooth_le", true),
                // Declared twice: required by one of them.
                feature("android.hardware.location", true),
            ]
        );
        for part in [
            "unknown key `android.features.1.version`",
            "`android.hardware.camera`: `required` is `true` or `false`",
            "a feature has a string `name`",
            "expected a feature name string or an object with `name`",
        ] {
            assert!(
                ignored.iter().any(|w| w.contains(part)),
                "{part}: {ignored:?}"
            );
        }
        assert_eq!(ignored.len(), 4, "{ignored:?}");

        // Only a full name reaches the manifest.
        for bad in [
            "",
            "camera",
            "android..camera",
            "android.hardware.camera ",
            "android.hardware.camera\"/><application",
        ] {
            let config = crate::package::AndroidConfig {
                features: vec![feature(bad, true)],
                ..Default::default()
            };
            let err = config.features().unwrap_err().to_string();
            assert!(err.contains("nsh.json android.features"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn the_speech_capability_adds_no_usage_description() {
        // Recognizing speech is `nsh-extra`'s `speech`, whose crate
        // declares its usage descriptions: the capability alone (or no
        // declaration) adds none.
        for capabilities in [None, Some(serde_json::json!({ "speech": true }))] {
            let config = AppConfig {
                capabilities,
                ..AppConfig::default()
            };
            for info in [
                macos_info_plist("A", "com.a", "a", &config, false).unwrap(),
                info_plist("A", "com.a", "a", &config, "iphoneos").unwrap(),
            ] {
                assert!(!info.contains_key("NSSpeechRecognitionUsageDescription"));
                assert!(!info.contains_key("NSMicrophoneUsageDescription"));
            }
        }
    }

    #[test]
    fn web_pages_that_capture_media_explain_it() {
        let config = AppConfig {
            capabilities: Some(serde_json::json!({
                "webview": { "hosts": ["*"], "media": ["microphone", "camera"] }
            })),
            ..AppConfig::default()
        };
        for info in [
            macos_info_plist("A", "com.a", "a", &config, false).unwrap(),
            info_plist("A", "com.a", "a", &config, "iphoneos").unwrap(),
        ] {
            assert!(info.contains_key("NSMicrophoneUsageDescription"));
            assert!(info.contains_key("NSCameraUsageDescription"));
            assert!(!info.contains_key("NSSpeechRecognitionUsageDescription"));
        }
        let mut entitlements = plist::Dictionary::new();
        config.web_media_entitlements(&mut entitlements);
        assert!(entitlements.contains_key("com.apple.security.device.audio-input"));
        assert!(entitlements.contains_key("com.apple.security.device.camera"));
        // Not declared: nothing, even for an app that declares no capabilities.
        for capabilities in [
            None,
            Some(serde_json::json!({ "webview": { "hosts": ["*"] } })),
        ] {
            let config = AppConfig {
                capabilities,
                ..AppConfig::default()
            };
            let info = macos_info_plist("A", "com.a", "a", &config, false).unwrap();
            assert!(!info.contains_key("NSCameraUsageDescription"));
        }
    }

    #[test]
    fn apple_packages_declare_the_apps_languages() {
        let dir = std::env::temp_dir().join(format!("nsh-localizations-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("locales")).unwrap();
        fs::write(dir.join("App.tsx"), "").unwrap();
        fs::write(dir.join("locales/en.yml"), "hello: Hello\n").unwrap();
        fs::write(dir.join("locales/zh-CN.yml"), "hello: 你好\n").unwrap();
        let declared = |config: &AppConfig| {
            let macos = macos_info_plist("A", "com.a", "a", config, false).unwrap();
            let ios = info_plist("A", "com.a", "a", config, "iphoneos").unwrap();
            assert_eq!(
                macos.get("CFBundleLocalizations"),
                ios.get("CFBundleLocalizations")
            );
            macos.get("CFBundleLocalizations").map(|list| {
                list.as_array()
                    .unwrap()
                    .iter()
                    .filter_map(plist::Value::as_string)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
        };
        // The translations' languages, English (the development region) first...
        let config = read_config(&dir.join("App.tsx")).unwrap();
        assert_eq!(declared(&config).unwrap(), ["en", "zh-CN"]);
        // ...or exactly those `locales` lists, as the bundle carries them.
        fs::write(dir.join("nsh.json"), r#"{ "locales": ["ja", "zh-TW", 7] }"#).unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        assert_eq!(declared(&config).unwrap(), ["en", "ja", "zh-TW"]);
        // An app without either declares nothing: English, as before.
        assert_eq!(declared(&AppConfig::default()), None);
        // The languages the `Info.plist` strings have text in join them:
        // English stays the language of the users the app has no strings
        // for. A language without text has no `.lproj`: not declared.
        let strings = r#"{ "zh-Hans": { "CFBundleDisplayName": "甲" }, "ja": {}, "ko": {} }"#;
        fs::write(
            dir.join("nsh.json"),
            format!(
                r#"{{
                    "locales": ["ja"],
                    "ios": {{ "infoPlistStrings": {strings} }},
                    "macos": {{ "infoPlistStrings": {strings} }}
                }}"#
            ),
        )
        .unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        assert_eq!(declared(&config).unwrap(), ["en", "ja", "zh-Hans"]);
        // Without translations or `locales`, an empty language alone
        // declares nothing.
        fs::remove_dir_all(dir.join("locales")).unwrap();
        fs::write(
            dir.join("nsh.json"),
            r#"{ "ios": { "infoPlistStrings": { "ko": {} } }, "macos": { "infoPlistStrings": { "ko": {} } } }"#,
        )
        .unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        assert_eq!(declared(&config), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `ios.infoPlistStrings` translates the `Info.plist` packages write,
    /// NSH's keys among them (the app's name, the usage descriptions NSH
    /// adds), and only those it has as strings.
    #[test]
    fn apps_translate_their_info_plist() {
        let config: AppConfig = serde_json::from_value(serde_json::json!({
            "capabilities": { "webview": { "hosts": ["*"], "media": ["camera"] } },
            "ios": {
                "infoPlist": { "NSLocationWhenInUseUsageDescription": "Shows nearby stores." },
                "infoPlistStrings": { "zh-Hans": {
                    "CFBundleDisplayName": "示例",
                    "NSCameraUsageDescription": "网页使用相机。",
                    "NSLocationWhenInUseUsageDescription": "显示附近的门店。"
                } }
            },
            "macos": { "infoPlistStrings": { "de": { "NSCameraUsageDescription": "Kamera." } } }
        }))
        .unwrap();
        let ios = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        let files = config.ios.localized_info(ApplePlatform::Ios, &ios).unwrap();
        assert_eq!(
            files["zh-Hans"],
            "\"CFBundleDisplayName\" = \"示例\";\n\
             \"NSCameraUsageDescription\" = \"网页使用相机。\";\n\
             \"NSLocationWhenInUseUsageDescription\" = \"显示附近的门店。\";\n"
        );
        let macos = macos_info_plist("A", "com.a", "a", &config, false).unwrap();
        assert_eq!(
            config.macos.localized_info(&macos).unwrap()["de"],
            "\"NSCameraUsageDescription\" = \"Kamera.\";\n"
        );
        // Finder shows a translated name only with `LSHasLocalizedDisplayName`,
        // written when the app's name is translated.
        assert!(!macos.contains_key("LSHasLocalizedDisplayName"));
        let named: AppConfig = serde_json::from_value(serde_json::json!({
            "macos": { "infoPlistStrings": { "de": { "CFBundleDisplayName": "Beispiel" } } }
        }))
        .unwrap();
        let macos = macos_info_plist("A", "com.a", "a", &named, false).unwrap();
        assert_eq!(
            macos.get("LSHasLocalizedDisplayName"),
            Some(&plist::Value::Boolean(true))
        );
        // Without the media capture, the package has no camera usage
        // description to translate.
        let config = AppConfig {
            capabilities: None,
            ..config
        };
        let ios = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        let error = config
            .ios
            .localized_info(ApplePlatform::Ios, &ios)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "ios.infoPlistStrings.zh-Hans.NSCameraUsageDescription: the app's Info.plist has no"
            ),
            "{error}"
        );
    }

    /// `localizedNames` translates the app's name on every platform with a
    /// way to: Apple's through `infoPlistStrings`, whose own translation of
    /// the name wins; an entry no platform could use is left out.
    #[test]
    fn localized_names_translate_the_apps_name() {
        let dir =
            std::env::temp_dir().join(format!("nsh-cli-localized-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nsh.json"),
            r#"{
                "name": "Example",
                "localizedNames": {
                    "zh-Hans": "示例",
                    "zh-HK": "示例港",
                    "zh_TW": "示例台",
                    "ja": " ",
                    "ko": "예\n시"
                },
                "ios": { "infoPlistStrings": { "zh-HK": { "CFBundleDisplayName": "自訂" } } }
            }"#,
        )
        .unwrap();
        let config = read_config(&dir.join("App.tsx")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            config.localized_names,
            [
                ("zh-HK".into(), "示例港".into()),
                ("zh-Hans".into(), "示例".into())
            ]
            .into()
        );
        let ios = info_plist("Example", "com.a", "a", &config, "iphoneos").unwrap();
        let files = config.ios.localized_info(ApplePlatform::Ios, &ios).unwrap();
        assert_eq!(
            files["zh-Hans"],
            "\"CFBundleDisplayName\" = \"示例\";\n\"CFBundleName\" = \"示例\";\n"
        );
        // The app's own translation of a key wins over the name.
        assert_eq!(
            files["zh-HK"],
            "\"CFBundleDisplayName\" = \"自訂\";\n\"CFBundleName\" = \"示例港\";\n"
        );
        let macos = macos_info_plist("Example", "com.a", "a", &config, false).unwrap();
        assert_eq!(
            config.macos.localized_info(&macos).unwrap()["zh-Hans"],
            files["zh-Hans"]
        );
        assert_eq!(
            macos.get("LSHasLocalizedDisplayName"),
            Some(&plist::Value::Boolean(true))
        );
        // The languages are the bundle's, as any of `infoPlistStrings`.
        assert_eq!(
            bundle_languages(&[], &config.ios.info_plist_strings),
            ["en", "zh-HK", "zh-Hans"]
        );
        // Linux names them by gettext's locales.
        let entry = linux_desktop_entry(
            &config,
            &crate::linux_store::StoreConfig::default(),
            "Example",
            "com.a",
            "Example",
            false,
        );
        assert!(
            entry.contains(
                "\nName=Example\nName[zh_CN]=示例\nName[zh_HK]=示例港\nName[zh_SG]=示例\nExec="
            ),
            "{entry}"
        );
    }

    #[test]
    fn desktop_locales_follow_gettext() {
        let given = |locale: &str| vec![(locale.to_owned(), false)];
        let implied = |locales: &[&str]| -> Vec<(String, bool)> {
            locales.iter().map(|l| (l.to_string(), true)).collect()
        };
        for (language, locales) in [
            ("en", given("en")),
            ("pt-BR", given("pt_BR")),
            ("zh-Hans", implied(&["zh_CN", "zh_SG"])),
            ("zh-Hant", implied(&["zh_TW", "zh_HK", "zh_MO"])),
            ("zh-HK", given("zh_HK")),
            ("zh-Hant-HK", given("zh_HK")),
            ("sr-Latn", given("sr@latin")),
            ("sr-Cyrl-RS", given("sr_RS@cyrillic")),
            ("es-419", vec![]),
            ("ja-Jpan", vec![]),
        ] {
            assert_eq!(desktop_locales(language), locales, "{language}");
        }
        // A region given wins over one a script stands for, whatever the
        // order of the keys; of two alike, the first (sorted) is kept.
        let names = [
            ("zh-CN".to_owned(), "a".to_owned()),
            ("zh-HK".to_owned(), "c".to_owned()),
            ("zh-Hans".to_owned(), "b".to_owned()),
            ("zh-Hans-CN".to_owned(), "d".to_owned()),
            ("zh-Hant".to_owned(), "e".to_owned()),
            ("zh-MO".to_owned(), "f".to_owned()),
        ]
        .into();
        assert_eq!(
            desktop_names(&names),
            [
                ("zh_CN".to_owned(), "a"),
                ("zh_HK".to_owned(), "c"),
                ("zh_MO".to_owned(), "f"),
                ("zh_SG".to_owned(), "b"),
                ("zh_TW".to_owned(), "e"),
            ]
        );
    }

    /// Names in a `.desktop` entry keep a backslash and spaces at either
    /// end, which the Desktop Entry Specification's readers would take as
    /// an escape or drop.
    #[test]
    fn desktop_entry_names_are_escaped() {
        let config: AppConfig =
            serde_json::from_str(r#"{ "localizedNames": { "zh-HK": " 示例\\港" } }"#).unwrap();
        let entry = linux_desktop_entry(
            &config,
            &crate::linux_store::StoreConfig::default(),
            "A\\B",
            "com.a",
            "A",
            false,
        );
        assert!(
            entry.contains("\nName=A\\\\B\nName[zh_HK]=\\s示例\\\\港\nExec="),
            "{entry}"
        );
    }

    #[test]
    fn desktop_packages_carry_their_url_schemes() {
        // The Windows and Linux runners register the schemes and hand their
        // links to `UrlScheme.on("open", ...)` only when app.json has them
        // (#5217).
        let config: AppConfig =
            serde_json::from_str(r#"{ "schemes": ["nshrepro"], "singleInstance": true }"#).unwrap();
        let info = desktop_app_json(&config, "Repro", "com.example.repro", "1.0.0");
        assert_eq!(info["schemes"], serde_json::json!(["nshrepro"]));
        assert_eq!(info["singleInstance"], serde_json::json!(true));
    }

    #[test]
    fn apps_claim_their_url_schemes_in_the_package() {
        let config: AppConfig =
            serde_json::from_str(r#"{ "schemes": ["MyApp", "myapp-dev"] }"#).unwrap();
        let schemes = config.app_links().schemes().to_vec();
        assert_eq!(schemes, ["myapp", "myapp-dev"]);
        // The system opens the app for their links...
        let mut info = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        url_types(&mut info, "com.a", &schemes);
        let types = info["CFBundleURLTypes"].as_array().unwrap();
        let url_type = types[0].as_dictionary().unwrap();
        assert_eq!(url_type["CFBundleURLName"].as_string(), Some("com.a"));
        let listed: Vec<_> = url_type["CFBundleURLSchemes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(plist::Value::as_string)
            .collect();
        assert_eq!(listed, ["myapp", "myapp-dev"]);
        // ...and the runner lets them through.
        let json: serde_json::Value = serde_json::from_str(&app_json(
            serde_json::json!({ "id": "com.a" }),
            &config.app_links(),
            None,
        ))
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "id": "com.a", "schemes": ["myapp", "myapp-dev"] })
        );
        // An app that claims none declares none.
        let mut info = macos_info_plist("A", "com.a", "a", &AppConfig::default(), false).unwrap();
        url_types(&mut info, "com.a", &[]);
        assert!(!info.contains_key("CFBundleURLTypes"));
        assert_eq!(
            app_json(
                serde_json::json!({ "id": "com.a" }),
                &Default::default(),
                None
            ),
            r#"{"id":"com.a"}"#
        );
        // Schemes of the system and other apps are left out.
        let config: AppConfig =
            serde_json::from_str(r#"{ "schemes": ["https", "myapp"] }"#).unwrap();
        assert_eq!(config.app_links().schemes(), ["myapp"]);
    }

    #[test]
    fn apps_claim_their_web_links_in_the_package() {
        let config: AppConfig = serde_json::from_str(
            r#"{
                "schemes": ["MyApp"],
                "links": [
                    { "host": "Example.com", "paths": ["/orders/*"] },
                    { "host": "*.shop.example" },
                    { "host": "new.example", "exclude": ["/admin/*"] },
                    { "host": "https://x.test" }
                ]
            }"#,
        )
        .unwrap();
        // Checked, lower case, those it cannot read whole left out.
        let links = config.app_links();
        assert_eq!(links.schemes(), ["myapp"]);
        let hosts: Vec<_> = links.web().iter().map(|l| l.host()).collect();
        assert_eq!(hosts, ["example.com", "*.shop.example"]);
        // iOS claims their hosts after the app's own associated domains...
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert(
            "com.apple.developer.associated-domains".into(),
            plist::Value::Array(vec![
                "webcredentials:example.com".into(),
                "applinks:example.com".into(),
            ]),
        );
        config.add_links_to_entitlements(&mut entitlements).unwrap();
        let claimed: Vec<_> = entitlements["com.apple.developer.associated-domains"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(plist::Value::as_string)
            .collect();
        assert_eq!(
            claimed,
            [
                "webcredentials:example.com",
                "applinks:example.com",
                "applinks:*.shop.example"
            ]
        );
        // ...refuses to guess at a value of another form...
        let mut wrong = plist::Dictionary::new();
        wrong.insert(
            "com.apple.developer.associated-domains".into(),
            "applinks:example.com".into(),
        );
        assert!(config.add_links_to_entitlements(&mut wrong).is_err());
        // ...and the runner lets them through, paths and all.
        let json: serde_json::Value = serde_json::from_str(&app_json(
            serde_json::json!({ "id": "com.a" }),
            &links,
            None,
        ))
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "id": "com.a",
                "schemes": ["myapp"],
                "links": [
                    { "host": "example.com", "paths": ["/orders/*"] },
                    { "host": "*.shop.example" }
                ]
            })
        );
        assert_eq!(nsh_core::url_scheme::AppLinks::from_json(&json), links);
        // An app that claims none adds nothing.
        let mut entitlements = plist::Dictionary::new();
        AppConfig::default()
            .add_links_to_entitlements(&mut entitlements)
            .unwrap();
        assert!(entitlements.is_empty());
    }

    #[test]
    fn handoff_declares_the_apps_activity_type() {
        let types = |json: &str| {
            let config: AppConfig = serde_json::from_str(json).unwrap();
            let mut info = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
            activity_types(&mut info, "com.a", config.handoff);
            info.get("NSUserActivityTypes").map(|types| {
                types
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(plist::Value::as_string)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
        };
        // Off by default: nothing declared, so the runner gives nothing.
        assert_eq!(types("{}"), None);
        assert_eq!(types(r#"{ "handoff": true }"#).unwrap(), ["com.a.url"]);
        // After the app's own types, once.
        let own = r#"{ "handoff": true, "ios": { "infoPlist": { "NSUserActivityTypes": ["com.a.edit", "com.a.url"] } } }"#;
        assert_eq!(types(own).unwrap(), ["com.a.edit", "com.a.url"]);
    }

    #[test]
    fn desktop_packages_carry_the_main_windows_options() {
        let config: AppConfig = serde_json::from_str(
            r#"{ "appearance": "dark", "window": { "title": "Focus", "closeOnPress": false }, "application": { "quitMode": "explicit" } }"#,
        )
        .unwrap();
        let info = desktop_app_json(&config, "Focus", "com.a", "1.0.0");
        assert_eq!(
            info,
            serde_json::json!({
                "name": "Focus",
                "id": "com.a",
                "version": "1.0.0",
                "appearance": "dark",
                "window": { "title": "Focus", "closeOnPress": false },
                "application": { "quitMode": "explicit" },
            })
        );
        // The runner opens the main window with them (`Bundle::read_trusted`).
        let window = nsh_core::desktop::MainWindowOptions::from_json(&info["window"]).unwrap();
        assert_eq!(window.attributes.title.as_deref(), Some("Focus"));
        // An app without them has none.
        let info = desktop_app_json(&AppConfig::default(), "A", "com.a", "1.0.0");
        assert!(info.get("window").is_none());
    }

    #[test]
    fn an_apps_data_dir_goes_into_app_json() {
        let config: AppConfig =
            serde_json::from_str(r#"{ "dataDir": "${homeDir}/.myapp" }"#).unwrap();
        let info = desktop_app_json(&config, "A", "com.a", "1.0.0");
        assert_eq!(info["dataDir"], serde_json::json!("${homeDir}/.myapp"));
        let info = desktop_app_json(&AppConfig::default(), "A", "com.a", "1.0.0");
        assert!(info.get("dataDir").is_none());
    }

    #[test]
    fn a_data_dir_the_runner_would_refuse_is_dropped() {
        let dir = std::env::temp_dir().join(format!("nsh-data-dir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        for (value, kept) in [
            ("${homeDir}/.myapp", true),
            (".myapp", false),
            ("${homeDir}/../elsewhere", false),
            ("${appId}/data", false),
        ] {
            std::fs::write(
                dir.join("nsh.json"),
                serde_json::json!({ "dataDir": value }).to_string(),
            )
            .unwrap();
            let config = read_config(&entry).unwrap();
            assert_eq!(config.data_dir.is_some(), kept, "{value}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_apps_log_dir_goes_into_app_json() {
        let config: AppConfig =
            serde_json::from_str(r#"{ "logDir": "${homeDir}/.myapp/logs/ui" }"#).unwrap();
        let info = desktop_app_json(&config, "A", "com.a", "1.0.0");
        assert_eq!(
            info["logDir"],
            serde_json::json!("${homeDir}/.myapp/logs/ui")
        );
        let info = desktop_app_json(&AppConfig::default(), "A", "com.a", "1.0.0");
        assert!(info.get("logDir").is_none());
    }

    #[test]
    fn a_log_dir_the_runner_would_refuse_is_dropped() {
        let dir = std::env::temp_dir().join(format!("nsh-log-dir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        for (value, kept) in [
            ("${homeDir}/.myapp/logs", true),
            ("logs", false),
            ("${homeDir}/../elsewhere", false),
            ("${appId}/logs", false),
        ] {
            std::fs::write(
                dir.join("nsh.json"),
                serde_json::json!({ "logDir": value }).to_string(),
            )
            .unwrap();
            let config = read_config(&entry).unwrap();
            assert_eq!(config.log_dir.is_some(), kept, "{value}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn single_instance_apps_say_so_in_app_json() {
        let config: AppConfig = serde_json::from_str(r#"{ "singleInstance": true }"#).unwrap();
        let info = desktop_app_json(&config, "A", "com.a", "1.0.0");
        assert_eq!(info["singleInstance"], serde_json::json!(true));
        let info = desktop_app_json(&AppConfig::default(), "A", "com.a", "1.0.0");
        assert!(info.get("singleInstance").is_none());
    }

    #[test]
    fn apps_add_their_own_info_plist_keys() {
        let config: AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {
                "infoPlist": {
                    "ITSAppUsesNonExemptEncryption": false,
                    "NSMicrophoneUsageDescription": "Voice notes.",
                    "UISupportedInterfaceOrientations": ["UIInterfaceOrientationPortrait"]
                }
            },
            "macos": {
                "infoPlist": { "LSApplicationCategoryType": "public.app-category.finance" }
            }
        }))
        .unwrap();
        let ios = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        assert_eq!(
            ios["ITSAppUsesNonExemptEncryption"],
            plist::Value::Boolean(false)
        );
        // The app's value replaces NSH's default.
        assert_eq!(
            ios["NSMicrophoneUsageDescription"],
            plist::Value::String("Voice notes.".into())
        );
        assert_eq!(
            ios["UISupportedInterfaceOrientations"],
            plist::Value::Array(vec!["UIInterfaceOrientationPortrait".into()])
        );
        // NSH's own keys stay.
        assert_eq!(
            ios["CFBundleIdentifier"],
            plist::Value::String("com.a".into())
        );
        assert!(!ios.contains_key("LSApplicationCategoryType"));
        let macos = macos_info_plist("A", "com.a", "a", &config, false).unwrap();
        assert_eq!(
            macos["LSApplicationCategoryType"],
            plist::Value::String("public.app-category.finance".into())
        );
        assert!(!macos.contains_key("ITSAppUsesNonExemptEncryption"));
        assert!(!macos.contains_key("LSUIElement"));
    }

    /// A package runs from the runtime's oldest system on, or from the
    /// later one the app names, which the iOS icon is compiled for too.
    #[test]
    fn apps_raise_the_minimum_system_version() {
        let string = |value: &str| plist::Value::String(value.into());
        let config = AppConfig::default();
        let macos = macos_info_plist("A", "com.a", "a", &config, false).unwrap();
        assert_eq!(macos["LSMinimumSystemVersion"], string(MACOS_MINIMUM));
        let ios = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        assert_eq!(ios["MinimumOSVersion"], string(IOS_MINIMUM));
        assert_eq!(minimum_os(&ios), IOS_MINIMUM);

        let config: AppConfig = serde_json::from_value(serde_json::json!({
            "ios": { "infoPlist": { "MinimumOSVersion": "16.4" } },
            "macos": { "infoPlist": { "LSMinimumSystemVersion": "15.2" } }
        }))
        .unwrap();
        let macos = macos_info_plist("A", "com.a", "a", &config, false).unwrap();
        assert_eq!(macos["LSMinimumSystemVersion"], string("15.2"));
        assert!(!macos.contains_key("MinimumOSVersion"));
        let ios = info_plist("A", "com.a", "a", &config, "iphonesimulator").unwrap();
        assert_eq!(ios["MinimumOSVersion"], string("16.4"));
        assert!(!ios.contains_key("LSMinimumSystemVersion"));
        assert_eq!(minimum_os(&ios), "16.4");

        // Reading nsh.json refuses one below the runtime's.
        let app = std::env::temp_dir().join(format!("nsh-minimum-{}", std::process::id()));
        fs::create_dir_all(&app).unwrap();
        fs::write(
            app.join("nsh.json"),
            serde_json::json!({ "macos": { "infoPlist": { "LSMinimumSystemVersion": "13.0" } } })
                .to_string(),
        )
        .unwrap();
        let error = read_config(&app.join("App.tsx")).unwrap_err().to_string();
        assert!(
            error.contains(
                "nsh.json macos.infoPlist.LSMinimumSystemVersion: \"13.0\" is below NSH's minimum"
            ),
            "{error}"
        );
        fs::write(
            app.join("nsh.json"),
            serde_json::json!({ "ios": { "infoPlist": { "MinimumOSVersion": 17 } } }).to_string(),
        )
        .unwrap();
        let error = read_config(&app.join("App.tsx")).unwrap_err().to_string();
        assert!(
            error.contains("nsh.json ios.infoPlist.MinimumOSVersion: 17 is no string"),
            "{error}"
        );
        fs::remove_dir_all(&app).unwrap();
    }

    /// A menu bar app's package launches as one (`LSUIElement`).
    #[test]
    fn menu_bar_apps_launch_as_one() {
        let config: AppConfig = serde_json::from_value(serde_json::json!({
            "macos": { "activationPolicy": "accessory" }
        }))
        .unwrap();
        let macos = macos_info_plist("A", "com.a", "a", &config, false).unwrap();
        assert_eq!(macos["LSUIElement"], plist::Value::Boolean(true));
        // iOS has no counterpart.
        let ios = info_plist("A", "com.a", "a", &config, "iphoneos").unwrap();
        assert!(!ios.contains_key("LSUIElement"));
    }

    #[test]
    fn package_svg_icon_is_centered_and_written_as_straight_alpha_png() {
        let dir = std::env::temp_dir().join(format!("nsh-svg-package-icon-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        let source = dir.join("logo.SVG");
        fs::write(&entry, "").unwrap();
        fs::write(
            &source,
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">
                <rect width="40" height="20" fill="red" opacity="0.5"/>
            </svg>"#,
        )
        .unwrap();
        fs::write(
            dir.join("nsh.json"),
            r#"{ "icon": { "web": "logo.SVG", "windows": "missing.svg", "linux": "icon.png" } }"#,
        )
        .unwrap();
        let mut config = read_config(&entry).unwrap();
        let scratch = dir.join(".nsh");
        // Other targets' icons are neither decoded nor rewritten.
        assert!(
            prepare_package_icon(&mut config, PackageTarget::Linux, &scratch)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            config.icon(PackageTarget::Linux),
            Some(dir.join("icon.png").as_path())
        );
        let generated = prepare_package_icon(&mut config, PackageTarget::Web, &scratch)
            .unwrap()
            .unwrap();
        let png = config.icon(PackageTarget::Web).unwrap().to_owned();
        let image = image::open(&png).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (1024, 1024));
        assert_eq!(image.get_pixel(512, 128).0, [0, 0, 0, 0]);
        assert_eq!(image.get_pixel(512, 512).0, [255, 0, 0, 128]);
        drop(generated);
        assert!(!png.exists());
        assert!(source.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nsh_json_icon_is_one_for_every_target_or_one_per_platform() {
        let dir = std::env::temp_dir().join(format!("nsh-icon-config-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("app.tsx");
        fs::write(dir.join("nsh.json"), r#"{ "icon": "icon.png" }"#).unwrap();
        let config = read_config(&entry).unwrap();
        for target in [
            PackageTarget::Macos,
            PackageTarget::Windows,
            PackageTarget::Web,
        ] {
            assert_eq!(config.icon(target), Some(dir.join("icon.png").as_path()));
        }
        fs::write(
            dir.join("nsh.json"),
            r#"{ "icon": { "macos": "mac.png", "windows": "win.png", "mac": "typo.png" } }"#,
        )
        .unwrap();
        let config = read_config(&entry).unwrap();
        assert_eq!(
            config.icon(PackageTarget::Macos),
            Some(dir.join("mac.png").as_path())
        );
        assert_eq!(
            config.icon(PackageTarget::Windows),
            Some(dir.join("win.png").as_path())
        );
        assert_eq!(config.icon(PackageTarget::Linux), None);
        assert_eq!(
            config.icon,
            Some(AppIcon::Platforms(
                [
                    ("macos".to_owned(), PlatformIcon::Image(dir.join("mac.png"))),
                    (
                        "windows".to_owned(),
                        PlatformIcon::Image(dir.join("win.png"))
                    ),
                ]
                .into()
            ))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn composer_icons_are_selected_per_platform() {
        let (config, _) = parse_config(
            r#"{"icon":{"ios":"Notes.icon","macos":"Notes.icon","windows":"notes.png"}}"#,
        )
        .unwrap();
        for target in [
            PackageTarget::Ios,
            PackageTarget::IosSimulator,
            PackageTarget::Macos,
        ] {
            assert_eq!(config.icon(target), Some(Path::new("Notes.icon")));
        }
        assert_eq!(
            config.icon(PackageTarget::Windows),
            Some(Path::new("notes.png"))
        );
    }

    #[test]
    fn a_shared_composer_icon_needs_an_override_on_other_platforms() {
        let (mut config, _) = parse_config(r#"{"icon":"Notes.ICON"}"#).unwrap();
        for target in [
            PackageTarget::Android,
            PackageTarget::Linux,
            PackageTarget::Windows,
            PackageTarget::Web,
        ] {
            let error = prepare_package_icon(&mut config, target, Path::new("."))
                .err()
                .unwrap();
            assert!(error.to_string().contains("set a per-platform icon"));
        }
    }

    #[test]
    fn nsh_json_android_icon_may_be_adaptive() {
        let dir =
            std::env::temp_dir().join(format!("nsh-adaptive-icon-config-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("app.tsx");
        fs::write(
            dir.join("nsh.json"),
            r##"{ "icon": {
                "ios": "ios.png",
                "android": { "foreground": "fg.png", "background": "#ffffff", "monochrome": "mono.png", "inset": 1 },
                "macos": { "foreground": "fg.png", "background": "#ffffff" }
            } }"##,
        )
        .unwrap();
        let config = read_config(&entry).unwrap();
        let Some(android::Icon::Adaptive(icon)) = config.android_icon() else {
            panic!("{:?}", config.icon);
        };
        assert_eq!(icon.foreground, dir.join("fg.png"));
        assert_eq!(
            icon.background,
            android::IconBackground::Color(crate::apple::Color([255, 255, 255, 255]))
        );
        assert_eq!(icon.monochrome, Some(dir.join("mono.png")));
        // No PNG for the targets that take one.
        assert_eq!(config.icon(PackageTarget::Android), None);
        // Android's only: macOS gets none, the other platforms keep theirs.
        assert_eq!(config.icon(PackageTarget::Macos), None);
        assert_eq!(
            config.icon(PackageTarget::Ios),
            Some(dir.join("ios.png").as_path())
        );

        // A background image is relative to `nsh.json`; a malformed color
        // leaves Android without an icon, the other platforms with theirs.
        fs::write(
            dir.join("nsh.json"),
            r##"{ "icon": { "android": { "foreground": "fg.png", "background": "bg.png" } } }"##,
        )
        .unwrap();
        let config = read_config(&entry).unwrap();
        let Some(android::Icon::Adaptive(icon)) = config.android_icon() else {
            panic!("{:?}", config.icon);
        };
        assert_eq!(
            icon.background,
            android::IconBackground::Image(dir.join("bg.png"))
        );
        fs::write(
            dir.join("nsh.json"),
            r##"{ "icon": { "ios": "ios.png", "android": { "foreground": "fg.png", "background": "#fff" } } }"##,
        )
        .unwrap();
        let config = read_config(&entry).unwrap();
        assert!(config.android_icon().is_none());
        assert_eq!(
            config.icon(PackageTarget::Ios),
            Some(dir.join("ios.png").as_path())
        );

        // One PNG for Android stays one.
        fs::write(
            dir.join("nsh.json"),
            r#"{ "icon": { "android": "icon.png" } }"#,
        )
        .unwrap();
        let config = read_config(&entry).unwrap();
        assert!(
            matches!(config.android_icon(), Some(android::Icon::Image(path)) if path == dir.join("icon.png"))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The macOS development host gets the app's macOS icon, after its
    /// activation policy; an app without one gets none.
    #[test]
    fn the_macos_host_gets_the_apps_icon() {
        let dir = std::env::temp_dir().join(format!("nsh-macos-host-icon-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("app.tsx");
        let args = |json: &str| {
            fs::write(dir.join("nsh.json"), json).unwrap();
            read_config(&entry)
                .unwrap()
                .macos_host_args(&dir.join(".nsh"))
        };
        let icon = |name: &str| OsString::from(dir.join(name));
        assert!(args("{}").is_empty());
        assert!(args(r#"{ "icon": { "windows": "win.png" } }"#).is_empty());
        assert_eq!(
            args(r#"{ "icon": "icon.png" }"#),
            [OsString::from("--icon"), icon("icon.png")]
        );
        assert_eq!(
            args(
                r#"{ "icon": { "macos": "mac.png", "windows": "win.png" },
                     "macos": { "activationPolicy": "accessory" } }"#
            ),
            [
                OsString::from("--activation-policy"),
                "accessory".into(),
                "--icon".into(),
                icon("mac.png"),
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn nsh_json_ignores_keys_it_does_not_know() {
        let (config, unknown) = parse_config(
            r#"{
                "name": "Orders",
                "futureKey": { "anything": [1, 2] },
                "web": { "base": "/orders/", "futureWebKey": true },
                "updater": { "github": "acme/orders", "channel": "beta" },
                "android": { "targetSdk": 35, "futureAndroidKey": 1 },
                "tui": { "futureTuiKey": "x" },
                "ios": { "futureIosKey": {}, "activationPolicy": "accessory" }
            }"#,
        )
        .unwrap();
        assert_eq!(config.name.as_deref(), Some("Orders"));
        assert_eq!(config.web.base.as_deref(), Some("/orders/"));
        assert_eq!(
            config.updater.unwrap().github.as_deref(),
            Some("acme/orders")
        );
        assert_eq!(config.android.target_sdk, Some(35));
        let mut unknown = unknown;
        unknown.sort();
        assert_eq!(
            unknown,
            [
                "unknown key `android.futureAndroidKey`",
                "unknown key `futureKey`",
                "unknown key `ios.activationPolicy`",
                "unknown key `ios.futureIosKey`",
                "unknown key `tui.futureTuiKey`",
                "unknown key `updater.channel`",
                "unknown key `web.futureWebKey`",
            ]
        );
    }

    #[test]
    fn nsh_json_accepts_nshm_exports_and_platform_keys() {
        for manifest in [
            r#"{
                "name": "acme-ui",
                "version": "1.4.0",
                "nsh": "^0.11",
                "exports": { "acme-ui": "src/index.tsx" },
                "dependencies": { "acme-icons": { "github": "acme/icons", "version": "^2" } }
            }"#,
            r#"{
                "name": "nsh-harmony",
                "version": "0.1.0",
                "platform": "harmony"
            }"#,
        ] {
            let (_, unknown) = parse_config(manifest).unwrap();
            assert!(unknown.is_empty(), "{manifest}: {unknown:?}");
        }
    }

    #[test]
    fn nsh_json_leaves_out_values_of_a_form_it_does_not_know() {
        let (config, ignored) = parse_config(
            r#"{
                "name": "Orders",
                "build": "7",
                "icon": ["a.png"],
                "schemes": ["orders", { "scheme": "x" }],
                "web": { "base": "/orders/", "connect": ["a.com", 1] },
                "android": { "targetSdk": "latest" },
                "macos": {
                    "activationPolicy": "dock",
                    "infoPlist": { "LSApplicationCategoryType": "public.app-category.finance" }
                }
            }"#,
        )
        .unwrap();
        assert_eq!(config.name.as_deref(), Some("Orders"));
        assert_eq!(config.build, None);
        assert_eq!(config.icon, None);
        assert_eq!(config.schemes, ["orders"]);
        assert_eq!(config.web.base.as_deref(), Some("/orders/"));
        assert_eq!(config.web.connect, ["a.com"]);
        assert_eq!(config.android.target_sdk, None);
        // The rest of a section applies without the value it left out.
        assert_eq!(config.macos.activation_policy, ActivationPolicy::Regular);
        assert!(
            config
                .macos
                .info_plist
                .contains_key("LSApplicationCategoryType")
        );
        let mut at: Vec<&str> = ignored
            .iter()
            .map(|m| m.split_once(':').unwrap().0)
            .collect();
        at.sort();
        assert_eq!(
            at,
            [
                "android.targetSdk",
                "build",
                "icon",
                "macos.activationPolicy",
                "schemes[1]",
                "web.connect[1]"
            ]
        );
        // Text that is no JSON object is still an error.
        assert!(parse_config("not json").is_err());
        assert!(parse_config("[]").is_err());
    }

    #[test]
    fn an_activation_policy_of_another_form_is_left_out() {
        // Objects are the form serde's own enums also take: one would pick
        // a policy, the other fail where the reader cannot leave it out.
        for policy in [
            serde_json::json!({ "accessory": null }),
            serde_json::json!({ "accessory": true }),
            serde_json::json!(1),
        ] {
            let text = serde_json::json!({
                "macos": {
                    "activationPolicy": policy,
                    "infoPlist": { "LSApplicationCategoryType": "public.app-category.finance" }
                }
            })
            .to_string();
            let (config, ignored) = parse_config(&text).unwrap();
            assert_eq!(
                config.macos.activation_policy,
                ActivationPolicy::Regular,
                "{policy}"
            );
            assert!(
                config
                    .macos
                    .info_plist
                    .contains_key("LSApplicationCategoryType"),
                "{policy}"
            );
            assert_eq!(ignored.len(), 1, "{policy}: {ignored:?}");
            assert!(
                ignored[0].starts_with("macos.activationPolicy: "),
                "{policy}: {ignored:?}"
            );
        }
    }

    #[test]
    fn reading_nsh_json_refuses_nshs_own_keys() {
        let app = std::env::temp_dir().join(format!("nsh-plist-{}", std::process::id()));
        fs::create_dir_all(&app).unwrap();
        fs::write(
            app.join("nsh.json"),
            serde_json::json!({ "macos": { "infoPlist": { "CFBundleVersion": "7" } } }).to_string(),
        )
        .unwrap();
        let error = read_config(&app.join("App.tsx")).unwrap_err().to_string();
        assert!(
            error.contains("macos.infoPlist: `CFBundleVersion` is set by NSH from `build`"),
            "{error}"
        );
        fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn a_release_needs_the_apps_own_id() {
        let entry = Path::new("apps/Orders/App.tsx");
        let config = |id: Option<&str>| AppConfig {
            id: id.map(str::to_owned),
            ..AppConfig::default()
        };
        // Development makes one up from the name.
        assert_eq!(
            name_and_id(entry, &config(None)),
            ("Orders".to_owned(), "com.example.orders".to_owned())
        );
        // A release asks for it.
        let error = release_name_and_id(entry, &config(None))
            .unwrap_err()
            .to_string();
        assert!(error.contains("nsh.json needs an `id`"), "{error}");
        // The placeholder is only warned about.
        assert_eq!(
            release_name_and_id(entry, &config(Some("com.example.orders")))
                .unwrap()
                .1,
            "com.example.orders"
        );
        assert_eq!(
            release_name_and_id(entry, &config(Some("com.acme.orders"))).unwrap(),
            ("Orders".to_owned(), "com.acme.orders".to_owned())
        );
    }

    #[test]
    fn a_name_without_ascii_letters_still_makes_an_id() {
        let config = AppConfig::default();
        for dir in ["apps/应用/App.tsx", "apps/---/App.tsx"] {
            let id = name_and_id(Path::new(dir), &config).1;
            assert_eq!(id, "com.example.app", "{dir}");
        }
    }

    /// `name` and `id` name the package's files and the directory a package
    /// replaces: one that is no file name is left out, as any value
    /// `nsh.json` cannot use, and the name and id the app has without them
    /// apply.
    #[test]
    fn a_name_or_id_that_is_no_file_name_is_left_out() {
        let dir = std::env::temp_dir().join(format!("nsh-file-names-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        let read = |name: &str, id: &str| {
            fs::write(
                dir.join("nsh.json"),
                serde_json::json!({ "name": name, "id": id }).to_string(),
            )
            .unwrap();
            read_config(&entry).unwrap()
        };
        for bad in ["", ".", "..", "A/B", "A\\B", "../out", "A\nB"] {
            let config = read(bad, bad);
            assert_eq!(config.name, None, "{bad:?}");
            assert_eq!(config.id, None, "{bad:?}");
        }
        let config = read("AC DC: Live..", "com.acme.live");
        assert_eq!(config.name.as_deref(), Some("AC DC: Live.."));
        assert_eq!(config.id.as_deref(), Some("com.acme.live"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Output files are named by the app's output stem, not its name, so
    /// the same app packages to the same paths wherever `nsh package`
    /// runs and the files copy anywhere; the name as written stays the
    /// app's display name.
    #[test]
    fn output_stems_drop_what_windows_forbids() {
        assert_eq!(output_stem("Hopper Lab"), "Hopper Lab");
        assert_eq!(output_stem("My App"), "My App");
        assert_eq!(output_stem("A/B: C?"), "AB C");
        assert_eq!(output_stem("AC DC: Live.."), "AC DC Live");
        assert_eq!(output_stem("Dots..."), "Dots");
        assert_eq!(output_stem("<>"), "App");
        assert_eq!(output_stem("My?App"), "MyApp");
        assert_eq!(output_stem("App."), "App");
        assert_eq!(output_stem("App "), "App");
        assert_eq!(output_stem("C:escape"), "Cescape");
        assert_eq!(output_stem("foo<bar>"), "foobar");
        // A device name cannot be a file name, `.exe` or not.
        assert_eq!(output_stem("NUL"), "_NUL");
        assert_eq!(output_stem("NUL.txt"), "_NUL.txt");
        assert_eq!(output_stem("con"), "_con");
        assert_eq!(output_stem("Com1"), "_Com1");
        assert_eq!(output_stem("aux.v2"), "_aux.v2");
        assert_eq!(output_stem("Console"), "Console");
        assert_eq!(output_stem("COM10"), "COM10");
    }

    /// The output paths of the targets a package is written for wherever
    /// `nsh package` runs — the web's site directory, Android's package
    /// (the one path `package_android` writes and `nsh run` installs) and
    /// the Linux and terminal directory and archive — all use the output
    /// stem.
    #[test]
    fn cross_platform_output_paths_use_the_output_stem() {
        let out = Path::new("out");
        for (name, stem) in [
            ("C:escape", "Cescape"),
            ("NUL", "_NUL"),
            ("AC DC: Live..", "AC DC Live"),
            ("My?App", "MyApp"),
            ("My App", "My App"),
        ] {
            assert_eq!(output_dir(out, name), out.join(stem), "{name}");
            for extension in ["apk", "aab"] {
                assert_eq!(
                    android_output_path(out, name, extension),
                    out.join(format!("{stem}.{extension}")),
                    "{name}"
                );
            }
            let (tar_stem, dir, archive) = tar_output_paths(out, name);
            assert_eq!(tar_stem, stem, "{name}");
            assert_eq!(dir, out.join(stem), "{name}");
            assert_eq!(archive, out.join(format!("{stem}.tar.gz")), "{name}");
            for (target, map) in [
                (PackageTarget::Linux, "linux"),
                (PackageTarget::Android, "android"),
                (PackageTarget::IosSimulator, "ios-simulator"),
            ] {
                assert_eq!(
                    source_map_path(out, name, target),
                    out.join(format!("{stem}-{map}.map")),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn the_web_host_module_stays_in_the_app_directory() {
        let root = std::env::temp_dir().join(format!("nsh-web-host-{}", std::process::id()));
        let app = root.join("app");
        fs::create_dir_all(app.join("web")).unwrap();
        fs::write(app.join("web/host.js"), "").unwrap();
        fs::write(root.join("outside.js"), "").unwrap();
        let entry = app.join("App.tsx");
        let config = |host: &str| {
            fs::write(
                app.join("nsh.json"),
                serde_json::json!({ "web": { "host": host } }).to_string(),
            )
            .unwrap();
            read_config(&entry).unwrap().web.host.unwrap()
        };
        let inside = web_host_module(&entry, &config("web/host.js")).unwrap();
        assert_eq!(
            inside,
            dunce::canonicalize(app.join("web/host.js")).unwrap()
        );
        assert!(web_host_module(&entry, &config("./web/../web/host.js")).is_ok());
        let outside = root.join("outside.js");
        let refused = [config("../outside.js"), config(outside.to_str().unwrap())];
        #[cfg(unix)]
        let refused = {
            std::os::unix::fs::symlink(&outside, app.join("link.js")).unwrap();
            let mut refused = refused.to_vec();
            refused.push(config("link.js"));
            refused
        };
        for host in refused {
            let error = web_host_module(&entry, &host).unwrap_err().to_string();
            assert!(error.contains("inside the app's directory"), "{error}");
        }
        fs::remove_dir_all(&root).unwrap();
        // An entry named without its directory is in the working directory
        // (the crate's, under `cargo test`).
        assert!(web_host_module(Path::new("App.tsx"), Path::new("Cargo.toml")).is_ok());
    }

    /// A Mac App Store app keeps no extended attribute anywhere in its
    /// bundle, without the `xattr` tool, and without following links out
    /// of it.
    #[cfg(target_os = "macos")]
    #[test]
    fn clears_extended_attributes_through_the_bundle() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt as _};

        let c = |path: &Path| CString::new(path.as_os_str().as_bytes()).unwrap();
        let set = |path: &Path, name: &str| {
            let (path, name) = (c(path), CString::new(name).unwrap());
            let value = b"0081;00000000;Safari;";
            let status = unsafe {
                libc::setxattr(
                    path.as_ptr(),
                    name.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                    libc::XATTR_NOFOLLOW,
                )
            };
            assert_eq!(status, 0, "{}", std::io::Error::last_os_error());
        };
        // The names `path` keeps, but `com.apple.provenance`: macOS keeps
        // that one on every file a sandboxed process writes, `xattr -c` too,
        // and App Store Connect does not refuse it.
        let kept = |path: &Path| {
            let path = c(path);
            let mut names = vec![0u8; 4096];
            let size = unsafe {
                libc::listxattr(
                    path.as_ptr(),
                    names.as_mut_ptr().cast(),
                    names.len(),
                    libc::XATTR_NOFOLLOW,
                )
            };
            assert!(size >= 0, "{}", std::io::Error::last_os_error());
            names.truncate(size as usize);
            names
                .split(|&byte| byte == 0)
                .filter(|name| !name.is_empty() && *name != b"com.apple.provenance")
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect::<Vec<_>>()
        };

        let dir = std::env::temp_dir().join(format!("nsh-xattr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let app = dir.join("Sample.app");
        let resources = app.join("Contents/Resources/nested");
        fs::create_dir_all(&resources).unwrap();
        let outside = dir.join("outside.txt");
        fs::write(&outside, "kept").unwrap();
        let profile = app.join("Contents/embedded.provisionprofile");
        fs::write(&profile, "profile").unwrap();
        let asset = resources.join("asset.png");
        fs::write(&asset, "asset").unwrap();
        let link = app.join("Contents/Resources/outside");
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        set(&outside, "com.apple.quarantine");
        for path in [&app, &resources, &profile, &asset] {
            set(path, "com.apple.quarantine");
            set(path, "org.nsh.test");
        }
        set(&link, "org.nsh.test");

        super::clear_extended_attributes(&app).unwrap();
        for path in [&app, &resources, &profile, &asset, &link] {
            assert_eq!(kept(path), Vec::<String>::new(), "{}", path.display());
        }
        // The link was cleared, not the file it points to.
        assert_eq!(kept(&outside), ["com.apple.quarantine"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Writes the icon set `name` into the asset catalog or group `dir`.
    #[cfg(target_os = "macos")]
    pub(crate) fn write_icon_set(dir: &Path, name: &str, color: [u8; 3]) {
        let set = dir.join(format!("{name}.appiconset"));
        fs::create_dir_all(&set).unwrap();
        image::RgbImage::from_pixel(1024, 1024, image::Rgb(color))
            .save(set.join("icon.png"))
            .unwrap();
        fs::write(
            set.join("Contents.json"),
            r#"{"images":[{"filename":"icon.png","idiom":"universal","platform":"ios","size":"1024x1024"}],"info":{"author":"xcode","version":1}}"#,
        )
        .unwrap();
    }

    #[test]
    fn ios_asset_catalog_keeps_to_its_own_names() {
        let dir = std::env::temp_dir().join(format!("nsh-catalog-names-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let catalog = dir.join("ios/Assets.xcassets");
        fs::create_dir_all(catalog.join("Icons/Sunset.appiconset")).unwrap();
        fs::create_dir_all(catalog.join("Berry.appiconset")).unwrap();
        fs::create_dir_all(catalog.join("Brand.colorset")).unwrap();
        fs::write(dir.join("App.tsx"), "").unwrap();
        for json in [None, Some("{}")] {
            if let Some(json) = json {
                fs::write(dir.join("nsh.json"), json).unwrap();
            }
            let config = read_config(&dir.join("App.tsx")).unwrap();
            assert_eq!(config.ios.asset_catalog.as_deref(), Some(&*catalog));
        }

        let png = Some(Path::new("icon.png"));
        assert_eq!(
            app_catalog_icons(&catalog, png).unwrap(),
            ["Berry", "Sunset"]
        );
        let err = app_catalog_icons(&catalog, None).unwrap_err().to_string();
        assert!(err.contains("`Berry`") && err.contains("`icon`"), "{err}");
        let composer = Some(Path::new("art/berry.icon"));
        let err = app_catalog_icons(&catalog, composer)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Berry.appiconset"), "{err}");
        for (set, key) in [
            ("appicon.appiconset", "`icon`"),
            ("LaunchBackground.colorset", "`ios.launchScreen.background`"),
            ("launchimage.imageset", "`ios.launchScreen.image`"),
        ] {
            let path = catalog.join("Icons").join(set);
            fs::create_dir(&path).unwrap();
            let err = app_catalog_icons(&catalog, png).unwrap_err().to_string();
            assert!(err.contains(set) && err.contains(key), "{err}");
            fs::remove_dir(&path).unwrap();
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires Xcode"]
    fn packages_the_apps_ios_asset_catalog() {
        let dir = std::env::temp_dir().join(format!("nsh-catalog-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let app = dir.join("Notes.app");
        fs::create_dir_all(&app).unwrap();
        let real = dir.join("shared.xcassets");
        write_icon_set(&real, "Sunset", [240, 110, 20]);
        write_icon_set(&real.join("Group"), "paper-dark", [30, 30, 30]);
        let icon = real.join("Sunset.appiconset/icon.png");
        // As a checkout may share one.
        let catalog = dir.join("Assets.xcassets");
        std::os::unix::fs::symlink(&real, &catalog).unwrap();
        let compile = |icon: Option<&Path>| {
            compile_assets(
                icon,
                None,
                Some(&catalog),
                &app,
                "iphonesimulator",
                IOS_MINIMUM,
            )
        };
        let keys = compile(Some(&icon)).unwrap();
        for key in ["CFBundleIcons", "CFBundleIcons~ipad"] {
            let icons = keys[key].as_dictionary().unwrap();
            let primary = icons["CFBundlePrimaryIcon"].as_dictionary().unwrap();
            assert_eq!(primary["CFBundleIconName"].as_string(), Some("AppIcon"));
            let alternates = icons["CFBundleAlternateIcons"].as_dictionary().unwrap();
            let mut names: Vec<_> = alternates.keys().collect();
            names.sort();
            assert_eq!(names, ["Sunset", "paper-dark"]);
        }

        // actool succeeds for both, without a usable icon.
        let png = real.join("Group/paper-dark.appiconset/icon.png");
        fs::remove_file(&png).unwrap();
        let err = compile(Some(&icon)).unwrap_err().to_string();
        assert!(
            err.contains("`paper-dark`") && err.contains("icon.png"),
            "{err}"
        );
        fs::copy(&icon, &png).unwrap();
        fs::write(
            real.join("Group/Contents.json"),
            r#"{"info":{"author":"xcode","version":1},"properties":{"provides-namespace":true}}"#,
        )
        .unwrap();
        let err = compile(Some(&icon)).unwrap_err().to_string();
        assert!(err.contains("Group/paper-dark"), "{err}");

        // Colors alone need no `icon`.
        fs::remove_dir_all(&real).unwrap();
        let color = real.join("Brand.colorset");
        fs::create_dir_all(&color).unwrap();
        fs::write(
            color.join("Contents.json"),
            r#"{"colors":[{"idiom":"universal","color":{"color-space":"srgb","components":{"red":"1","green":"0","blue":"0","alpha":"1"}}}],"info":{"author":"xcode","version":1}}"#,
        )
        .unwrap();
        fs::remove_file(app.join("Assets.car")).unwrap();
        assert!(compile(None).unwrap().is_empty());
        assert!(app.join("Assets.car").is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires Xcode 26 or later"]
    fn packages_icon_composer_documents() {
        let dir = std::env::temp_dir().join(format!("nsh-composer-{}", std::process::id()));
        let icon = dir.join("Notes.ICON");
        fs::create_dir_all(&icon).unwrap();
        fs::write(
            icon.join("icon.json"),
            r#"{"fill":{"solid":"srgb:0.2,0.5,0.9,1"},"groups":[],"supported-platforms":{"squares":["iOS","macOS"]}}"#,
        )
        .unwrap();
        let mac = dir.join("Resources");
        fs::create_dir_all(&mac).unwrap();
        let keys = compile_assets(Some(&icon), None, None, &mac, "macosx", MACOS_MINIMUM).unwrap();
        assert!(icon.join("icon.json").is_file());
        assert_eq!(keys["CFBundleIconName"].as_string(), Some("Notes"));
        assert_eq!(keys["CFBundleIconFile"].as_string(), Some("Notes"));
        assert!(mac.join("Notes.icns").is_file());
        assert!(mac.join("Assets.car").is_file());

        let mut config = AppConfig {
            icon: Some(AppIcon::All(icon.clone())),
            ..Default::default()
        };
        let work = dir.join(".nsh");
        let image = work.join("icon-macos.icns");
        let args = config.macos_host_args(&work);
        assert_eq!(args, [OsString::from("--icon"), image.clone().into()]);
        assert_eq!(&fs::read(&image).unwrap()[..4], b"icns");
        fs::write(&image, "stale").unwrap();
        assert_eq!(config.macos_host_args(&work), args);
        assert_eq!(&fs::read(&image).unwrap()[..4], b"icns");
        config.icon = Some(AppIcon::All(dir.join("Missing.icon")));
        assert!(config.macos_host_args(&work).is_empty());

        let lowercase = dir.join("Notes.icon");
        fs::rename(&icon, &lowercase).unwrap();
        let ios = dir.join("Notes.app");
        fs::create_dir_all(&ios).unwrap();
        let (config, _) =
            parse_config(r##"{"ios":{"launchScreen":{"background":"#ffffff"}}}"##).unwrap();
        let launch = config.ios.launch_screen.as_ref().unwrap();
        let keys = compile_assets(
            Some(&lowercase),
            Some(launch),
            None,
            &ios,
            "iphonesimulator",
            IOS_MINIMUM,
        )
        .unwrap();
        for key in ["CFBundleIcons", "CFBundleIcons~ipad"] {
            let icons = keys[key].as_dictionary().unwrap();
            let primary = icons["CFBundlePrimaryIcon"].as_dictionary().unwrap();
            assert_eq!(primary["CFBundleIconName"].as_string(), Some("Notes"));
        }
        assert!(ios.join("Assets.car").is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    /// App icons are drawn at 1024 pixels, which `sips` alone cannot
    /// convert.
    #[cfg(target_os = "macos")]
    #[test]
    fn converts_large_icons() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let dir = std::env::temp_dir().join(format!("nsh-icns-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let icns = dir.join("AppIcon.icns");
        macos_icns(&root.join("examples/gallery/icon.png"), &icns).unwrap();
        assert!(fs::metadata(&icns).unwrap().len() > 0);
        assert!(!dir.join("AppIcon.iconset").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tui_packages_for_this_machine() {
        use clap::ValueEnum as _;

        use super::PackageTarget;
        assert_eq!(
            PackageTarget::from_str("tui", false).unwrap(),
            PackageTarget::Tui
        );
        assert_eq!(
            PackageTarget::Tui.asset_target(),
            Some(crate::run::Target::native().os())
        );
        let mut config = super::AppConfig::default();
        config.tui.points_per_cell = Some("10x20".into());
        let info = super::tui_app_json(&config, "Yoke", "com.example.yoke", "1.2.0");
        assert_eq!(info["id"], "com.example.yoke");
        assert_eq!(info["version"], "1.2.0");
        assert_eq!(info["tui"]["pointsPerCell"], "10x20");
    }

    #[test]
    fn gpui_points_to_this_oss_target() {
        use clap::ValueEnum as _;

        use super::PackageTarget;
        // Still parsed, so the refusal can say what to use instead.
        assert_eq!(
            PackageTarget::from_str("gpui", false).unwrap(),
            PackageTarget::Gpui
        );
        assert!(
            PackageTarget::Gpui
                .to_possible_value()
                .unwrap()
                .is_hide_set()
        );
        let expected = if cfg!(target_os = "macos") {
            Some(PackageTarget::Macos)
        } else if cfg!(windows) {
            Some(PackageTarget::Windows)
        } else if cfg!(target_os = "linux") {
            Some(PackageTarget::Linux)
        } else {
            None
        };
        assert_eq!(PackageTarget::desktop(), expected);
    }

    #[test]
    fn desktop_entries_match_windows_by_the_app_id() {
        assert_eq!(
            desktop_entry("Counter", "com.example.counter", "Counter", true, &[], &[]),
            "[Desktop Entry]\nType=Application\nName=Counter\nExec=Counter\n\
             Icon=com.example.counter\nStartupWMClass=com.example.counter\nTerminal=false\n\
             Categories=Utility;\n"
        );
        assert!(!desktop_entry("A", "com.example.a", "A", false, &[], &[]).contains("Icon="));
    }

    #[test]
    fn desktop_entries_open_the_apps_schemes() {
        let entry = desktop_entry(
            "A",
            "com.example.a",
            "A",
            false,
            &["a".into(), "b2".into()],
            &[],
        );
        assert!(entry.contains("Exec=A %u\n"));
        assert!(entry.contains("MimeType=x-scheme-handler/a;x-scheme-handler/b2;\n"));
    }

    #[test]
    fn apps_declare_the_file_types_they_open() {
        let config: AppConfig = serde_json::from_str(
            r#"{ "fileTypes": [
                { "name": "Video", "extensions": ["mp4"], "mimeTypes": ["video/mp4"] },
                { "name": "Notes", "extensions": ["note"], "role": "editor" },
                { "name": "Broken" }
            ] }"#,
        )
        .unwrap();
        // Linux: the desktop entry lists their MIME types and takes files.
        let entry = desktop_entry(
            "A",
            "com.a",
            "A",
            false,
            &["a".into()],
            &file_mime_types(&config.file_types()),
        );
        assert!(entry.contains("Exec=A %U\n"));
        assert!(entry.contains("MimeType=x-scheme-handler/a;video/mp4;\n"));
        // Apple: `CFBundleDocumentTypes`.
        let mut info = plist::Dictionary::new();
        document_types(&mut info, &config.file_types());
        let types = info["CFBundleDocumentTypes"].as_array().unwrap();
        assert_eq!(types.len(), 2);
        let video = types[0].as_dictionary().unwrap();
        assert_eq!(video["CFBundleTypeName"].as_string(), Some("Video"));
        assert_eq!(video["CFBundleTypeRole"].as_string(), Some("Viewer"));
        assert_eq!(
            video["CFBundleTypeExtensions"].as_array().unwrap()[0].as_string(),
            Some("mp4")
        );
        let notes = types[1].as_dictionary().unwrap();
        assert_eq!(notes["CFBundleTypeRole"].as_string(), Some("Editor"));
        // The runners read them from `app.json`.
        let app = desktop_app_json(&config, "A", "com.a", "1.0.0");
        assert_eq!(app["fileTypes"].as_array().unwrap().len(), 2);
        assert!(nsh_core::file_type::declares_file_types(&app));
        let none = desktop_app_json(&AppConfig::default(), "A", "com.a", "1.0.0");
        assert!(none.get("schemes").is_none());
        assert!(none.get("fileTypes").is_none());
    }

    // `ditto` is macOS's.
    #[cfg(target_os = "macos")]
    #[test]
    fn ipa_holds_the_app_under_payload() {
        let dir = std::env::temp_dir().join(format!("nsh-ipa-{}", std::process::id()));
        let app = dir.join("Demo.app");
        fs::create_dir_all(app.join("nsh")).unwrap();
        fs::write(app.join("Demo"), b"binary").unwrap();
        fs::write(app.join("nsh/bundle.nshc"), b"code").unwrap();
        let ipa = dir.join("Demo.ipa");
        make_ipa(&app, &ipa).unwrap();
        let listing = Command::new("unzip").arg("-Z1").arg(&ipa).output().unwrap();
        let listing = String::from_utf8(listing.stdout).unwrap();
        let mut entries: Vec<&str> = listing.lines().collect();
        entries.sort_unstable();
        assert_eq!(
            entries,
            [
                "Payload/",
                "Payload/Demo.app/",
                "Payload/Demo.app/Demo",
                "Payload/Demo.app/nsh/",
                "Payload/Demo.app/nsh/bundle.nshc"
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// What crates declare is read for the Rust targets a package is built
    /// for: each architecture of a macOS one.
    #[test]
    fn crates_are_read_for_every_target_a_package_builds() {
        use crate::module_meta::Platform;
        let read = |target: PackageTarget, arch| target.module_meta_triples(arch);
        assert_eq!(
            read(PackageTarget::Macos, Some(Arch::Universal)),
            Some((&[MACOS_ARM64, MACOS_X86_64][..], Platform::Macos))
        );
        assert_eq!(
            read(PackageTarget::Macos, Some(Arch::X86_64)),
            Some((&[MACOS_X86_64][..], Platform::Macos))
        );
        assert_eq!(
            read(PackageTarget::Macos, None),
            Some((Arch::native().macos_triples(), Platform::Macos))
        );
        assert_eq!(
            read(PackageTarget::Ios, None),
            Some((&["aarch64-apple-ios"][..], Platform::Ios))
        );
        assert_eq!(read(PackageTarget::Windows, None), None);
    }

    /// A crate's macOS translation reaches the package's `InfoPlist.strings`
    /// for the app's languages.
    #[test]
    fn crates_macos_translations_reach_the_package() {
        use crate::module_meta::{ModuleMeta, Platform};
        let mut meta = ModuleMeta::default();
        meta.macos_info.insert(
            "NSBluetoothAlwaysUsageDescription".into(),
            serde_json::json!("Connects to peripherals."),
        );
        meta.macos_strings.insert(
            "zh-Hans".into(),
            serde_json::json!({ "NSBluetoothAlwaysUsageDescription": "连接外设。" }),
        );
        let mut config = AppConfig {
            localizations: vec!["zh-Hans".into()],
            ..Default::default()
        };
        meta.apply(&mut config, Platform::Macos).unwrap();
        config.macos.check().unwrap();
        let info = macos_info_plist("Demo", "com.example.demo", "Demo", &config, false).unwrap();
        let localized = config.macos.localized_info(&info).unwrap();
        assert!(
            localized["zh-Hans"]
                .contains("\"NSBluetoothAlwaysUsageDescription\" = \"连接外设。\";"),
            "{localized:?}"
        );
    }

    #[test]
    fn macos_package_merges_and_checks_module_metadata() {
        assert_eq!(
            PackageTarget::Macos.module_meta_triples(None),
            Some((
                Arch::native().macos_triples(),
                crate::module_meta::Platform::Macos
            ))
        );
        let mut config = AppConfig::default();
        let mut meta = crate::module_meta::ModuleMeta::default();
        meta.macos_info.insert(
            "NSBluetoothAlwaysUsageDescription".into(),
            serde_json::json!("Connects to peripherals."),
        );
        meta.macos_info
            .insert("LSMinimumSystemVersion".into(), serde_json::json!("15.0"));
        meta.macos_entitlements.insert(
            "com.apple.security.network.client".into(),
            serde_json::json!(true),
        );
        meta.apply(&mut config, crate::module_meta::Platform::Macos)
            .unwrap();
        config.macos.check().unwrap();
        let info = macos_info_plist("Demo", "com.example.demo", "Demo", &config, false).unwrap();
        assert_eq!(
            info["NSBluetoothAlwaysUsageDescription"],
            plist::Value::String("Connects to peripherals.".into())
        );
        assert_eq!(
            info["LSMinimumSystemVersion"],
            plist::Value::String("15.0".into())
        );
        let entitlements = config.macos.entitlements().unwrap();
        assert_eq!(
            entitlements["com.apple.security.network.client"],
            plist::Value::Boolean(true)
        );

        // An invalid merged minimum macOS version is caught by `config.macos.check()`.
        let mut bad_config = AppConfig::default();
        let mut bad_meta = crate::module_meta::ModuleMeta::default();
        bad_meta
            .macos_info
            .insert("LSMinimumSystemVersion".into(), serde_json::json!("13.0"));
        bad_meta
            .apply(&mut bad_config, crate::module_meta::Platform::Macos)
            .unwrap();
        let error = bad_config.macos.check().unwrap_err().to_string();
        assert!(
            error.contains("macos.infoPlist.LSMinimumSystemVersion: \"13.0\" is below"),
            "{error}"
        );
    }
}
