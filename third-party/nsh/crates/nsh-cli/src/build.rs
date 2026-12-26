use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::Context as _;
use nsh_bundler::{AppInfo, BundleError, BundleOptions};

use crate::ui;

/// A failed build, formatted for terminals and for device error screens.
#[derive(Debug)]
pub(crate) struct BuildError {
    pub(crate) colored: String,
    pub(crate) plain: String,
}

impl BuildError {
    /// A build that failed before bundling (a manifest it cannot read).
    pub(crate) fn other(err: anyhow::Error) -> Self {
        let message = format!("{err:#}");
        Self {
            colored: message.clone(),
            plain: message,
        }
    }
}

impl From<BundleError> for BuildError {
    fn from(err: BundleError) -> Self {
        Self {
            colored: err.colored,
            plain: err.plain,
        }
    }
}

impl From<nsh_js::JsError> for BuildError {
    fn from(err: nsh_js::JsError) -> Self {
        Self {
            colored: err.message.clone(),
            plain: err.message,
        }
    }
}

/// A compiled app, in memory.
pub(crate) struct Built {
    /// The bundle as JS source.
    pub(crate) code: String,
    /// The bundle as QuickJS bytecode.
    pub(crate) bytecode: Vec<u8>,
    /// Source map of `code`.
    pub(crate) source_map: Option<String>,
    /// Shared and lazy chunks for a split build ([`compile_split`]).
    pub(crate) chunks: Vec<BuiltChunk>,
    /// Static chunks required by the entry, including transitive imports.
    pub(crate) entry_imports: Vec<String>,
    /// The files the app ships: those it imports and those its UI sets'
    /// crates ship ([`crate_assets`]).
    pub(crate) assets: Vec<Asset>,
    /// The directory its imported assets are named from
    /// (`nsh_bundler::Bundle::asset_root`), where the dev server finds the
    /// media files a literal `asset:/` URL names; `None` for a Rust app.
    pub(crate) asset_root: Option<PathBuf>,
    /// Files of the last build, including shared sources outside the app.
    pub(crate) watch_files: Vec<PathBuf>,
    /// What the app declares it may reach (`nsh.json` `capabilities`).
    pub(crate) capabilities: Option<nsh_core::access::Capabilities>,
    /// Checked URL claims, including fileTypes-derived claims, from the bundler.
    pub(crate) url_schemes: Vec<String>,
    /// The UI sets it imports, by specifier ([`imported_sets`]).
    pub(crate) ui_sets: Vec<String>,
    /// What its code uses of the native modules, by export
    /// (`nsh_bundler::Bundle::native_use`); `None` when unknown (a Rust
    /// app's, a development build's).
    pub(crate) native_use: Option<nsh_bundler::NativeUse>,
    /// What the entry chunk's own code uses of them
    /// (`nsh_bundler::Bundle::entry_native_use`); `None` when unknown, and
    /// then the chunks' are not used either: everything is the entry's.
    pub(crate) entry_native_use: Option<nsh_bundler::NativeUse>,
    /// How long bundling and compiling took (a development build's: bundling, [`compile_hot`]).
    pub(crate) elapsed: Duration,
    /// A Rust app (`nsh.json` `"root"`, [`rust_root`]): no bundle, its
    /// runners mount its root.
    pub(crate) rust_root: bool,
}

/// What a Rust app (`nsh.json` `"root"`) ships besides its runner: the
/// files its crates register (no bundle: the runner mounts the root).
pub(crate) fn rust_root() -> Built {
    Built {
        code: String::new(),
        bytecode: Vec::new(),
        source_map: None,
        chunks: Vec::new(),
        entry_imports: Vec::new(),
        assets: sort_assets(crate_assets()),
        asset_root: None,
        watch_files: Vec::new(),
        capabilities: None,
        url_schemes: Vec::new(),
        ui_sets: Vec::new(),
        native_use: None,
        entry_native_use: None,
        elapsed: Duration::ZERO,
        rust_root: true,
    }
}

/// A chunk of a split build: app code `import()` loads on demand.
pub(crate) struct BuiltChunk {
    /// Its id (`Screen.js`): the name the app's code imports it by, stable
    /// while the app's modules keep their names. Packagers map it to the
    /// chunk's file or URL.
    pub(crate) id: String,
    /// The chunk as JS source (an ES module).
    pub(crate) code: String,
    /// The chunk as QuickJS bytecode.
    pub(crate) bytecode: Vec<u8>,
    /// Source map of `code`.
    pub(crate) source_map: Option<String>,
    /// What its own code uses of the native modules
    /// (`nsh_bundler::Bundle::chunk_native_use`); `None` when unknown.
    pub(crate) native_use: Option<nsh_bundler::NativeUse>,
}

/// A file an app ships.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asset {
    /// Its path among the app's assets (`asset:/<path>`), `/`-separated.
    pub(crate) path: String,
    /// The file.
    pub(crate) source: PathBuf,
    /// The targets it is for; none: every target
    /// (`Registry::assets_for`).
    pub(crate) targets: Vec<nsh_core::platform::Os>,
}

/// The files the UI sets' crates ship (`Registry::assets`), published
/// under `@<package>/`.
pub(crate) fn crate_assets() -> impl Iterator<Item = Asset> {
    let assets: Vec<Asset> = crate::ui_sets()
        .iter()
        .flat_map(|set| &set.assets)
        .map(|file| Asset {
            path: file.path.clone(),
            source: PathBuf::from(&file.source),
            targets: file.targets.clone(),
        })
        .collect();
    assets.into_iter()
}

/// The files the UI sets' crates ship for `target`
/// (`Registry::assets`, `Registry::assets_for`).
pub(crate) fn crate_assets_for(target: nsh_core::platform::Os) -> Vec<Asset> {
    rust_root().assets_for(Some(target)).cloned().collect()
}

fn sort_assets(assets: impl IntoIterator<Item = Asset>) -> Vec<Asset> {
    let mut assets: Vec<Asset> = assets.into_iter().collect();
    assets.sort_by(|a, b| a.path.cmp(&b.path));
    assets.dedup_by(|a, b| a.path == b.path && a.targets == b.targets);
    assets
}

/// The native modules of `natives` that are UI sets (`nsh/base`, an
/// app's own): what a host must serve besides nsh's own modules, which
/// every host has.
fn imported_sets(natives: &[String]) -> Vec<String> {
    natives
        .iter()
        .filter(|spec| crate::ui_sets().iter().any(|set| set.specifier == **spec))
        .cloned()
        .collect()
}

/// The app's assets: `imported` (relative to the app's directory `root`,
/// the bundle's `asset_root`) and the UI sets' ([`crate_assets`]).
fn assets(root: &Path, imported: &[PathBuf]) -> Vec<Asset> {
    sort_assets(
        imported
            .iter()
            .map(|rel| Asset {
                path: rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/"),
                source: root.join(rel),
                targets: Vec::new(),
            })
            .chain(crate_assets()),
    )
}

impl Built {
    /// The files the package for `target` ships: the app's own, and the
    /// crates' of every target or of `target` ([`Registry::assets_for`]).
    /// No `target`: all of them.
    ///
    /// [`Registry::assets_for`]: nsh_core::element::Registry::assets_for
    pub(crate) fn assets_for(
        &self,
        target: Option<nsh_core::platform::Os>,
    ) -> impl Iterator<Item = &Asset> {
        let mut seen = std::collections::HashSet::new();
        self.assets.iter().filter(move |asset| {
            (asset.targets.is_empty()
                || target.is_none_or(|target| asset.targets.contains(&target)))
                && seen.insert(asset.path.as_str())
        })
    }

    /// `capabilities.json` (written next to the bundle), when the app
    /// declares capabilities.
    pub(crate) fn capabilities_json(&self) -> Option<String> {
        self.capabilities.as_ref().map(|c| c.to_json().to_string())
    }

    /// `(3.2 KB js<, 9.8 KB bytecode><, 2 chunks><more>, 21ms)`, dimmed.
    pub(crate) fn summary(&self, more: &str) -> String {
        summary(
            self.code.len(),
            self.bytecode.len(),
            self.chunks.len(),
            more,
            self.elapsed,
        )
    }
}

/// [`Built::summary`] of a build of `code` bytes of JS, `bytecode` bytes of
/// bytecode (0: none) and `chunks` chunks that took `elapsed`.
pub(crate) fn summary(
    code: usize,
    bytecode: usize,
    chunks: usize,
    more: &str,
    elapsed: Duration,
) -> String {
    let bytecode = if bytecode == 0 {
        String::new()
    } else {
        format!(", {} bytecode", ui::bytes(bytecode))
    };
    let chunks = match chunks {
        0 => String::new(),
        1 => ", 1 chunk".to_owned(),
        n => format!(", {n} chunks"),
    };
    ui::dim(format!(
        "({} js{bytecode}{chunks}{more}, {})",
        ui::bytes(code),
        ui::duration(elapsed)
    ))
}

impl BuildError {
    /// The error for a command that ends with it.
    pub(crate) fn into_error(self, entry: &Path) -> anyhow::Error {
        ui::failure(format!("building {} failed", ui::path(entry)), self.colored)
    }
}

/// Bundles `entry` and compiles it to bytecode: one bundle, holding what
/// `import()` loads too (native packages).
pub(crate) fn compile(entry: &Path, release: bool) -> Result<Built, BuildError> {
    compile_with_id(entry, release, None)
}

fn asset_root_override() -> Option<PathBuf> {
    std::env::var_os("NSH_ASSET_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// [`compile`] with a platform's ID for `appInfo()`.
pub(crate) fn compile_with_id(
    entry: &Path,
    release: bool,
    id: Option<&str>,
) -> Result<Built, BuildError> {
    let mut info = AppInfo::default();
    if let Some(id) = id {
        info.id = Some(id.to_owned());
    }
    compile_with(
        entry,
        release,
        false,
        false,
        release.into(),
        info,
        asset_root_override(),
    )
}

/// [`compile`] in release mode for a package of `config`'s app (`split`:
/// as [`compile_split`] does, for web apps), giving it `config`'s version
/// and build number (`--version`, `--build`). Web packages execute JS source
/// natively in the browser and skip unused QuickJS bytecode compilation;
/// native packages and `nsh build --split` keep it. A native package's
/// has its line tables: the errors the app logs have positions, which the
/// source map `nsh package` writes next to it maps (`nsh symbolicate`).
pub(crate) fn compile_package(
    entry: &Path,
    split: bool,
    config: &crate::package::AppConfig,
) -> Result<Built, BuildError> {
    compile_with(
        entry,
        true,
        split,
        split,
        nsh_js::Strip::Source,
        app_info(entry, config),
        asset_root_override(),
    )
}

/// [`compile`], with what `import()` loads split into chunks
/// ([`Built::chunks`]) loaded on demand (web apps).
pub(crate) fn compile_split(entry: &Path, release: bool) -> Result<Built, BuildError> {
    compile_with(
        entry,
        release,
        true,
        false,
        release.into(),
        AppInfo::default(),
        asset_root_override(),
    )
}

/// [`compile`] in release mode (minified), with the bytecode stripped as
/// `strip` says (signed packages keep their line tables by default), giving
/// the app `config`'s version and build number.
pub(crate) fn compile_release(
    entry: &Path,
    strip: nsh_js::Strip,
    config: &crate::package::AppConfig,
) -> Result<Built, BuildError> {
    compile_with(
        entry,
        true,
        false,
        false,
        strip,
        app_info(entry, config),
        asset_root_override(),
    )
}

/// What the app of `entry` uses of the native modules
/// (`nsh_bundler::Bundle::native_use`), from a release bundle that is not
/// compiled to bytecode: `nsh check` reads it.
pub(crate) fn native_use(entry: &Path) -> Result<nsh_bundler::NativeUse, BuildError> {
    let bundle = nsh_bundler::bundle(&BundleOptions {
        entry: entry.to_path_buf(),
        minify: false,
        development: false,
        split: false,
        ui_sets: crate::ui_sets().to_vec(),
        app: AppInfo::default(),
        asset_root_from: asset_root_override(),
        validate_output: false,
        extension: None,
        locales: None,
    })?;
    Ok(bundle.native_use)
}

/// The identity a package of `config`'s app carries (after `--id`,
/// `--name`, `--version` and `--build`, with the defaults the package
/// writers use: [`crate::package::name_and_id`], `1.0.0`, build `1`), so
/// `appInfo()` reports what the package says it is.
pub(crate) fn app_info(entry: &Path, config: &crate::package::AppConfig) -> AppInfo {
    let (name, id) = crate::package::name_and_id(entry, config);
    let mut info = AppInfo::default();
    info.id = Some(id);
    info.name = Some(name);
    info.version = Some(config.version.clone().unwrap_or_else(|| "1.0.0".to_owned()));
    info.build = Some(u64::from(config.build.unwrap_or(1)));
    info
}

fn compile_with(
    entry: &Path,
    release: bool,
    split: bool,
    skip_bytecode: bool,
    strip: nsh_js::Strip,
    app: AppInfo,
    asset_root_from: Option<PathBuf>,
) -> Result<Built, BuildError> {
    let start = Instant::now();
    let mut bundle = nsh_bundler::bundle(&BundleOptions {
        entry: entry.to_path_buf(),
        minify: release,
        development: !release,
        split,
        ui_sets: crate::ui_sets().to_vec(),
        app,
        asset_root_from,
        locales: None,
        validate_output: skip_bytecode,
        extension: None,
    })?;
    let mut chunk_native_use = std::mem::take(&mut bundle.chunk_native_use);
    // Web packages execute JS source natively in the browser and never ship QuickJS bytecode.
    let (bytecode, chunks) = if skip_bytecode {
        let chunks = bundle
            .chunks
            .into_iter()
            .map(|c| BuiltChunk {
                native_use: chunk_native_use.remove(&c.id),
                id: c.id,
                code: c.code,
                bytecode: Vec::new(),
                source_map: c.source_map,
            })
            .collect();
        (Vec::new(), chunks)
    } else {
        let sources: Vec<(&str, &str)> =
            std::iter::once((nsh_js::BUNDLE_NAME, bundle.code.as_str()))
                .chain(
                    bundle
                        .chunks
                        .iter()
                        .map(|c| (c.id.as_str(), c.code.as_str())),
                )
                .collect();
        let mut compiled =
            nsh_js::compile_chunk_bytecode(&bundle.code, &sources, strip, &crate::ui_sets())?
                .into_iter();
        let bytecode = compiled.next().expect("entry bytecode");
        let chunks = bundle
            .chunks
            .into_iter()
            .zip(compiled)
            .map(|(c, bytecode)| BuiltChunk {
                native_use: chunk_native_use.remove(&c.id),
                id: c.id,
                code: c.code,
                bytecode,
                source_map: c.source_map,
            })
            .collect();
        (bytecode, chunks)
    };
    Ok(Built {
        code: bundle.code,
        bytecode,
        source_map: bundle.source_map,
        chunks,
        entry_imports: bundle.entry_imports,
        assets: assets(&bundle.asset_root, &bundle.assets),
        asset_root: Some(bundle.asset_root),
        watch_files: bundle.watch_files,
        capabilities: bundle.capabilities,
        url_schemes: bundle.links.schemes().to_vec(),
        ui_sets: imported_sets(&bundle.natives),
        native_use: Some(bundle.native_use),
        entry_native_use: Some(bundle.entry_native_use),
        elapsed: start.elapsed(),
        rust_root: false,
    })
}

/// Bundles `entry` for development with hot module replacement: the whole
/// app as one script plus the modules, to compute later updates. Its
/// `bytecode` is empty: the dev server sends the update first and compiles
/// the script with [`hot_bytecode`] after (`nsh_dev::DevServer::publish_hot`).
#[cfg(test)]
pub(crate) fn compile_hot(entry: &Path) -> Result<(Built, nsh_bundler::HotBundle), BuildError> {
    let start = Instant::now();
    let hot = nsh_bundler::bundle_hot(entry, &crate::ui_sets())?;
    let (code, source_map) = hot.script();
    let built = hot_built(&hot, code, source_map, start.elapsed());
    Ok((built, hot))
}

/// Assembles [`Built`] metadata around a [`nsh_bundler::HotBundle`] and its
/// already-joined script (allowing callers to skip `HotBundle::script()` when
/// an incremental rebuild produced [`nsh_bundler::HotPatch::Unchanged`]).
pub(crate) fn hot_built(
    hot: &nsh_bundler::HotBundle,
    code: String,
    source_map: Option<String>,
    elapsed: Duration,
) -> Built {
    Built {
        code,
        bytecode: Vec::new(),
        source_map,
        chunks: Vec::new(),
        entry_imports: Vec::new(),
        assets: assets(&hot.asset_root, &hot.assets),
        asset_root: Some(hot.asset_root.clone()),
        watch_files: hot.watch_files.clone(),
        capabilities: hot.capabilities.clone(),
        url_schemes: hot.links.schemes().to_vec(),
        ui_sets: imported_sets(hot.natives()),
        native_use: None,
        entry_native_use: None,
        elapsed,
        rust_root: false,
    }
}

/// The QuickJS bytecode of a development script ([`compile_hot`]'s `code`):
/// its functions' source text left out, their lines kept for stack traces.
pub(crate) fn hot_bytecode(code: &str) -> Result<Vec<u8>, BuildError> {
    Ok(nsh_js::compile_bytecode_with(
        code,
        nsh_js::Strip::Source,
        &crate::ui_sets(),
    )?)
}

/// Bundles `entry` into `out/bundle.js`, `out/bundle.js.map` and
/// `out/bundle.nshc`; `split`: with each chunk next to them
/// (`Screen.js`, `Screen.js.map`, `Screen.nshc`).
/// A Rust app (`nsh.json` `"root"`, its crates built before this command
/// line ran) writes only `app.json` and its crates' assets: its runners
/// mount the root.
pub(crate) fn build(entry: &Path, out: &Path, release: bool, split: bool) -> anyhow::Result<()> {
    let compile = if split { compile_split } else { compile };
    let built = if crate::rust_app::is_root(entry) {
        rust_root()
    } else {
        compile(entry, release).map_err(|e| e.into_error(entry))?
    };
    fs::create_dir_all(out).with_context(|| format!("create {}", out.display()))?;
    let map = built.source_map.as_deref().unwrap_or_default();
    let mut files = vec![
        ("bundle.js".to_owned(), built.code.as_bytes()),
        ("bundle.js.map".to_owned(), map.as_bytes()),
        ("bundle.nshc".to_owned(), &built.bytecode[..]),
    ];
    if built.rust_root {
        // No bundle; one left from a TSX entry would not be this app.
        for (name, _) in files.drain(..) {
            let _ = fs::remove_file(out.join(name));
        }
    }
    for chunk in &built.chunks {
        let stem = chunk.id.strip_suffix(".js").unwrap_or(&chunk.id);
        let map = chunk.source_map.as_deref().unwrap_or_default();
        files.push((chunk.id.clone(), chunk.code.as_bytes()));
        files.push((format!("{}.map", chunk.id), map.as_bytes()));
        files.push((format!("{stem}.nshc"), &chunk.bytecode[..]));
    }
    for (name, bytes) in files {
        let path = out.join(name);
        fs::write(&path, bytes).with_context(|| format!("write {}", path.display()))?;
    }
    // The app's id, which names where it keeps its data, and the links it
    // claims (`Bundle::read`).
    let app = out.join("app.json");
    let id = crate::package::app_id(entry)?;
    let config = crate::package::read_config(&dunce::canonicalize(entry)?)?;
    let links = config.app_links();
    fs::write(
        &app,
        crate::package::app_json(
            {
                let mut info = serde_json::json!({ "id": id });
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
    )
    .with_context(|| format!("write {}", app.display()))?;
    let declared = out.join("capabilities.json");
    match built.capabilities_json() {
        Some(json) => {
            fs::write(&declared, json).with_context(|| format!("write {}", declared.display()))?
        }
        None => {
            let _ = fs::remove_file(&declared);
        }
    }
    // Assets keep their paths: `asset:/img/a.png` -> `out/assets/img/a.png`.
    for asset in &built.assets {
        let dest = out.join("assets").join(&asset.path);
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::copy(&asset.source, &dest).with_context(|| format!("copy {}", asset.path))?;
    }
    let assets = match built.assets.len() {
        0 => String::new(),
        1 => ", 1 asset".to_owned(),
        n => format!(", {n} assets"),
    };
    if built.rust_root {
        ui::done(format!(
            "built the Rust app {} into {} {}",
            ui::path(entry),
            ui::path(out),
            ui::dim(format!("(no bundle: its runners mount the root{assets})"))
        ));
    } else {
        ui::done(format!(
            "built {} into {} {}",
            ui::path(entry),
            ui::path(out),
            built.summary(&assets)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    /// Separates development bundling, hot-script assembly and QuickJS compilation
    /// (which the hot update no longer waits for).
    /// Run with `cargo test -p nsh-cli bench_dev_startup -- --ignored --nocapture`.
    #[test]
    #[ignore = "startup measurement on the counter and gallery"]
    fn bench_dev_startup() {
        use std::time::Instant;

        let sets = crate::ui_sets();
        for app in ["counter", "gallery"] {
            let entry = PathBuf::from(format!("../../examples/{app}/App.tsx"));
            for run in 0..3 {
                let start = Instant::now();
                let hot = nsh_bundler::bundle_hot(&entry, &sets).unwrap();
                let bundled = start.elapsed();
                let start = Instant::now();
                let (code, _) = hot.script();
                let assembled = start.elapsed();
                let start = Instant::now();
                let bytecode = super::hot_bytecode(&code).unwrap();
                let compiled = start.elapsed();
                assert!(!bytecode.is_empty());
                // A rebuild of the same script keeps its bytecode
                // (`DevServer::publish_hot`): the comparison it costs instead.
                let again = code.clone();
                let start = Instant::now();
                assert!(std::hint::black_box(again.as_bytes()) == code.as_bytes());
                let compared = start.elapsed();
                // What keeping the functions' source text would cost.
                let unstripped = nsh_js::compile_bytecode_with(&code, false, &sets).unwrap();
                eprintln!(
                    "{app} run {run}: bundle {bundled:?}, script {assembled:?}, bytecode {compiled:?} (the update goes out after {:?}, was {:?}; the same script again: {compared:?}); {} source bytes, {} bytecode bytes ({} with function source)",
                    bundled + assembled,
                    bundled + assembled + compiled,
                    code.len(),
                    bytecode.len(),
                    unstripped.len()
                );
            }
        }
    }

    #[test]
    fn hosts_must_serve_the_ui_sets_an_app_imports() {
        let natives = ["nsh", "nsh/mobile", "nsh/base"].map(String::from);
        assert_eq!(super::imported_sets(&natives), ["nsh/base"]);
    }

    #[test]
    fn imported_assets_keep_their_paths_under_the_app() {
        let assets = super::assets(
            Path::new("/app"),
            &[PathBuf::from("img/a.png"), PathBuf::from("b.ttf")],
        );
        let paths: Vec<_> = assets
            .iter()
            .map(|a| (a.path.as_str(), a.source.clone()))
            .collect();
        assert_eq!(
            paths,
            [
                ("b.ttf", PathBuf::from("/app/b.ttf")),
                ("img/a.png", PathBuf::from("/app/img/a.png")),
            ]
        );
    }

    #[test]
    fn a_package_ships_the_files_of_its_target() {
        use nsh_core::platform::Os;
        let file = |path: &str, targets: &[Os]| crate::build::Asset {
            path: path.to_owned(),
            source: PathBuf::from(path),
            targets: targets.to_vec(),
        };
        let built = crate::build::Built {
            assets: vec![
                file("all.png", &[]),
                file("web.json", &[Os::Web]),
                file("phones.json", &[Os::Ios, Os::Android]),
            ],
            ..crate::build::rust_root()
        };
        let paths = |target| {
            built
                .assets_for(target)
                .map(|a| a.path.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(Some(Os::Web)), ["all.png", "web.json"]);
        assert_eq!(paths(Some(Os::MacOs)), ["all.png"]);
        assert_eq!(paths(Some(Os::Ios)), ["all.png", "phones.json"]);
    }

    #[test]
    fn a_targeted_build_passes_the_platform_id_to_app_info() {
        let dir = std::env::temp_dir().join(format!("nsh-cli-build-app-id-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(
            &entry,
            "import { appInfo } from 'nsh'; console.log(appInfo().id);",
        )
        .unwrap();
        std::fs::write(dir.join("nsh.json"), r#"{ "id": "com.acme.notes-app.2x" }"#).unwrap();
        let config = crate::package::read_config(&entry).unwrap();
        let id = config.id.as_deref().unwrap();
        let android_id = crate::android::derive_application_id(id).unwrap();
        let plain = super::compile(&entry, true).unwrap();
        assert!(plain.code.contains(id), "{}", plain.code);
        let built = super::compile_with_id(&entry, true, Some(&android_id)).unwrap();
        assert!(
            built.code.contains("com.acme.notes_app.a2x"),
            "{}",
            built.code
        );
        assert!(!built.code.contains(id), "{}", built.code);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An entry below its app (`tests/SubApp.tsx`, which a test opens)
    /// ships the files it imports from anywhere in the app, named from the
    /// app's directory as the app's own entry names them (#1483).
    #[test]
    fn an_entry_below_its_app_ships_assets_named_from_the_app() {
        let dir = std::env::temp_dir().join(format!("nsh-cli-sub-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("nsh.json"), "{}").unwrap();
        std::fs::write(dir.join("App.tsx"), "export {};\n").unwrap();
        // A PNG's header: all the bundler reads of it.
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(4u32.to_be_bytes());
        png.extend(4u32.to_be_bytes());
        png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        std::fs::write(dir.join("assets/dot.png"), &png).unwrap();
        std::fs::write(
            dir.join("tests/SubApp.tsx"),
            "import { Image, mount } from \"nsh\";\nimport dot from \"../assets/dot.png\";\nmount(() => <Image src={dot} />);\n",
        )
        .unwrap();
        let root = dunce::canonicalize(&dir).unwrap();
        let check = |built: &super::Built| {
            assert!(
                built.code.contains("\"asset:/assets/dot.png\""),
                "{}",
                built.code
            );
            let asset = built
                .assets
                .iter()
                .find(|a| a.path == "assets/dot.png")
                .expect("the image ships");
            assert_eq!(asset.source, root.join("assets/dot.png"));
            assert!(asset.source.is_file());
            assert_eq!(built.asset_root.as_deref(), Some(root.as_path()));
        };
        let entry = dir.join("tests/SubApp.tsx");
        check(&super::compile(&entry, false).unwrap());
        check(&super::compile_hot(&entry).unwrap().0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A packaged app logs `bundle.js:LINE:COL`, not `<null>:0:1`, and
    /// there is a map to turn that into the app's sources
    /// (`published_bytecode_keeps_positions_for_the_source_map` in
    /// nsh-engine runs such bytecode).
    #[test]
    fn a_native_package_keeps_line_tables_and_has_a_source_map() {
        let dir = std::env::temp_dir().join(format!("nsh-cli-package-map-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(
            &entry,
            r#"import { Text, mount } from "nsh";
function fail() {
  throw new Error("boom");
}
setTimeout(fail, 100);
mount(() => <Text>errors</Text>);
"#,
        )
        .unwrap();
        let config = crate::package::AppConfig::default();
        let built = super::compile_package(&entry, false, &config).unwrap();
        let compiled =
            |strip| nsh_js::compile_bytecode_with(&built.code, strip, &crate::ui_sets()).unwrap();
        assert!(built.bytecode == compiled(nsh_js::Strip::Source));
        assert!(built.bytecode.len() > compiled(nsh_js::Strip::All).len());

        // `fail`'s throw, as a stack names it: 1-based in the bundle.
        let throws = built.code.find("Error(").expect("the throw");
        let before = &built.code[..throws];
        let line = before.matches('\n').count() + 1;
        let column = throws - before.rfind('\n').map_or(0, |at| at + 1) + 1;
        let mapped = nsh_engine::symbolicate(
            built.source_map.as_deref().expect("a source map"),
            &format!("at a (bundle.js:{line}:{column})"),
        );
        assert!(mapped.contains("App.tsx:3:"), "{mapped}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn web_package_skips_unused_quickjs_bytecode_while_native_and_split_keep_it() {
        let dir = std::env::temp_dir().join(format!("nsh-cli-web-bytecode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("lazy.ts"),
            "export const answer = 42;
",
        )
        .unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(
            &entry,
            r#"import { Text, mount } from "nsh";
const load = () => import("./lazy");
mount(() => <Text>{String(typeof load)}</Text>);
"#,
        )
        .unwrap();
        let config = crate::package::AppConfig::default();

        let web = super::compile_package(&entry, true, &config).unwrap();
        assert!(!web.code.is_empty());
        assert!(web.bytecode.is_empty());
        assert!(!web.chunks.is_empty());
        assert!(
            web.chunks
                .iter()
                .all(|c| !c.code.is_empty() && c.bytecode.is_empty())
        );
        assert!(!web.summary("").contains("bytecode"));

        let native = super::compile_package(&entry, false, &config).unwrap();
        assert!(!native.bytecode.is_empty());
        assert!(native.summary("").contains("bytecode"));

        let split = super::compile_split(&entry, false).unwrap();
        assert!(!split.bytecode.is_empty());
        assert!(!split.chunks.is_empty());
        assert!(split.chunks.iter().all(|c| !c.bytecode.is_empty()));
        assert!(split.summary("").contains("bytecode"));

        // Skipping QuickJS bytecode must still reject invalid regex syntax in
        // both entry modules and lazy JS chunks, while leaving default
        // bundler runs (native builds) governed by QuickJS as before.
        std::fs::write(
            &entry,
            "export const check = (x: string) => /[z-a]/.test(x);
",
        )
        .unwrap();
        assert!(
            nsh_bundler::bundle(&nsh_bundler::BundleOptions {
                entry: entry.clone(),
                minify: true,
                ..Default::default()
            })
            .is_ok(),
            "default bundler path (validate_output = false) must not gate native builds on oxc regex parsing"
        );
        let entry_err = super::compile_package(&entry, true, &config)
            .err()
            .expect("invalid entry regex must fail web package");
        assert!(
            entry_err.plain.to_lowercase().contains("range")
                || entry_err
                    .plain
                    .to_lowercase()
                    .contains("regular expression"),
            "{}",
            entry_err.plain
        );

        std::fs::write(
            dir.join("bad_lazy.js"),
            "export const check = (x) => /[z-a]/.test(x);
",
        )
        .unwrap();
        std::fs::write(
            &entry,
            r#"import { Text, mount } from "nsh";
const load = () => import("./bad_lazy.js");
mount(() => <Text>{String(typeof load)}</Text>);
"#,
        )
        .unwrap();
        let chunk_err = super::compile_package(&entry, true, &config)
            .err()
            .expect("invalid lazy chunk regex must fail web package");
        assert!(
            chunk_err.plain.to_lowercase().contains("range")
                || chunk_err
                    .plain
                    .to_lowercase()
                    .contains("regular expression"),
            "{}",
            chunk_err.plain
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn compile_with_asset_root_ships_shared_source_assets_directly() {
        let root = std::env::temp_dir().join(format!("nsh-asset-root-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let shared_assets = root.join("shared/assets");
        let app_dir = root.join("web");
        std::fs::create_dir_all(&shared_assets).unwrap();
        std::fs::create_dir_all(&app_dir).unwrap();
        let shared_icon = shared_assets.join("icon.svg");
        std::fs::write(&shared_icon, "<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();
        std::fs::write(app_dir.join("nsh.json"), r#"{ "name": "Web" }"#).unwrap();
        let entry = app_dir.join("App.tsx");
        std::fs::write(
            &entry,
            r#"import { Image, mount } from "nsh";
import icon from "../shared/assets/icon.svg";
mount(() => <Image src={icon} />);
"#,
        )
        .unwrap();

        let built = super::compile_with(
            &entry,
            true,
            true,
            true,
            true.into(),
            nsh_bundler::AppInfo::default(),
            Some(root.clone()),
        )
        .unwrap();
        let canonical_icon = dunce::canonicalize(&shared_icon).unwrap();
        assert!(
            built
                .assets
                .iter()
                .any(|asset| asset.path == "shared/assets/icon.svg"
                    && asset.source == canonical_icon),
            "expected shared asset from asset_root_from, got {:?}",
            built.assets
        );
        assert!(
            built.watch_files.contains(&canonical_icon),
            "expected canonical source asset in watch_files, got {:?}",
            built.watch_files
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn target_specific_registrations_for_the_same_path_do_not_shadow_each_other() {
        use nsh_core::platform::Os;
        let asset = |path: &str, src: &str, targets: &[Os]| super::Asset {
            path: path.to_owned(),
            source: PathBuf::from(src),
            targets: targets.to_vec(),
        };
        let built = super::Built {
            assets: super::sort_assets([
                asset("@pkg/data.bin", "web.bin", &[Os::Web]),
                asset("@pkg/data.bin", "apple.bin", &[Os::Ios, Os::MacOs]),
                asset("@pkg/data.bin", "apple-dup.bin", &[Os::Ios]),
                asset("@pkg/shared.txt", "shared.txt", &[]),
            ]),
            ..super::rust_root()
        };
        let pick = |os| {
            built
                .assets_for(Some(os))
                .map(|a| (a.path.as_str(), a.source.to_str().unwrap()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pick(Os::Web),
            [
                ("@pkg/data.bin", "web.bin"),
                ("@pkg/shared.txt", "shared.txt")
            ]
        );
        assert_eq!(
            pick(Os::Ios),
            [
                ("@pkg/data.bin", "apple.bin"),
                ("@pkg/shared.txt", "shared.txt")
            ]
        );
        assert_eq!(
            pick(Os::MacOs),
            [
                ("@pkg/data.bin", "apple.bin"),
                ("@pkg/shared.txt", "shared.txt")
            ]
        );
        assert_eq!(pick(Os::Linux), [("@pkg/shared.txt", "shared.txt")]);
    }
}
