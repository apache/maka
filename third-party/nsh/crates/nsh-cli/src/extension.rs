//! Extension packages (`docs/dev/extensions.md`): add-ons built against the
//! extension API their host app declares (`nsh.json` `"extensions"`), which
//! run in the host's engine beside its own code. `nsh publish --extension`
//! builds and signs one; `nsh run --extension` serves one with its host.
//!
//! An extension imports NSH's modules and its host's native modules (the
//! host's crates, described from the host's directory, `--app`), which stay
//! imports, and bundles everything else; it never imports the host's JS,
//! whose API the host hands to its `activate`.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};
use nsh_package::{ApiVersion, Extension};

use crate::{build::BuildError, package::AppConfig};

/// `nsh publish --extension`'s options of the host.
#[derive(Debug, Clone, Default)]
pub(crate) struct HostArgs {
    /// `--host`: the host app's id.
    pub(crate) host: Option<String>,
    /// `--api`: the host API it is built for.
    pub(crate) api: Option<String>,
    /// `--app`: the host app's directory, whose `nsh.json` gives `--host`
    /// and `--api` when they are not given.
    pub(crate) app: Option<PathBuf>,
}

/// The host and host API an extension is built for: the flags, else the
/// host's `nsh.json` (`--app`): its id and `"extensions": { "api" }`.
pub(crate) fn host_of(args: &HostArgs) -> anyhow::Result<Extension> {
    let host_config = match &args.app {
        Some(dir) => {
            let entry = crate::entry::resolve(dir)
                .with_context(|| format!("--app {}: not an app", dir.display()))?;
            let config = crate::package::read_config(&entry)?;
            let (_, id) = crate::package::release_name_and_id(&entry, &config)?;
            Some((id, crate::updater::extension_api(&config)?))
        }
        None => None,
    };
    let host = match (&args.host, &host_config) {
        (Some(host), _) => host.clone(),
        (None, Some((id, _))) => id.clone(),
        (None, None) => {
            bail!("an extension names its host app: --host <app id> or --app <host's directory>")
        }
    };
    let api: ApiVersion = match (&args.api, &host_config) {
        (Some(api), _) => api
            .parse()
            .map_err(|e: String| anyhow::anyhow!("--api: {e}"))?,
        (None, Some((_, Some(api)))) => *api,
        (None, Some((id, None))) => bail!(
            "the host app {id} declares no extension API (nsh.json \"extensions\": {{ \"api\" }}): pass --api"
        ),
        (None, None) => {
            bail!("an extension names the host API it is built for: --api <major.minor>")
        }
    };
    if let Some((id, _)) = &host_config
        && *id != host
    {
        bail!("--host {host}, but --app is the app {id}");
    }
    if let Some((_, Some(offered))) = &host_config
        && !offered.accepts(api)
    {
        bail!("the host app offers API {offered}, which does not run an extension built for {api}");
    }
    Ok(Extension::new(host, api))
}

/// What an extension's `nsh.json` cannot have: native code of its own,
/// which a host's binary, built without it, cannot run.
pub(crate) fn check_config(config: &AppConfig) -> anyhow::Result<()> {
    if let Some(key) = config.native_code_key() {
        bail!(
            "nsh.json \"{key}\": an extension runs in its host's binary, which has only the host's \
             native code; its native modules are the host's (--app)"
        );
    }
    Ok(())
}

/// A built extension.
pub(crate) struct Built {
    /// Its module (`ext/<id>.js`) as JS source.
    pub(crate) code: String,
    /// The module as QuickJS bytecode, compiled under its name.
    pub(crate) bytecode: Vec<u8>,
    pub(crate) source_map: Option<String>,
    /// The files it ships, relative to its directory (`asset:/ext/<id>/<path>`).
    pub(crate) assets: Vec<(String, PathBuf)>,
    /// What it declares it may reach (its `nsh.json` `capabilities`).
    pub(crate) capabilities: Option<nsh_core::access::Capabilities>,
    /// What its code uses of the native modules
    /// (`nsh_bundler::Bundle::native_use`).
    pub(crate) native_use: nsh_bundler::NativeUse,
}

/// Bundles extension `id` from `entry` and compiles it to bytecode under
/// its module name; `release`: minified, as packages are.
pub(crate) fn compile(
    entry: &Path,
    id: &str,
    release: bool,
    strip: nsh_js::Strip,
) -> Result<Built, BuildError> {
    let mut options = nsh_bundler::BundleOptions {
        entry: entry.to_path_buf(),
        minify: release,
        development: !release,
        ui_sets: crate::ui_sets().to_vec(),
        ..Default::default()
    };
    options.extension = Some(id.to_owned());
    let bundle = nsh_bundler::bundle(&options)?;
    // Under its module name (`ext/<id>.js`), which its stack frames show.
    let bytecode = nsh_js::compile_extension_bytecode(id, &bundle.code, strip, &crate::ui_sets())?;
    let assets = bundle
        .assets
        .iter()
        .map(|rel| {
            (
                rel.to_string_lossy().replace('\\', "/"),
                bundle.asset_root.join(rel),
            )
        })
        .collect();
    Ok(Built {
        code: bundle.code,
        bytecode,
        source_map: bundle.source_map,
        assets,
        capabilities: bundle.capabilities,
        native_use: bundle.native_use,
    })
}

/// The extensions `nsh run --extension` runs on top of the app, by entry.
static DEV_ENTRIES: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Makes `entries` the extensions development sessions run on top of their
/// app ([`dev_entries`]).
pub(crate) fn set_dev_entries(entries: Vec<PathBuf>) {
    *DEV_ENTRIES.lock().unwrap_or_else(|e| e.into_inner()) = entries;
}

/// The extensions `nsh run --extension` named.
pub(crate) fn dev_entries() -> Vec<PathBuf> {
    DEV_ENTRIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// An extension of a development session, built for the API its app offers.
pub(crate) struct DevBuilt {
    /// What the hosts run.
    pub(crate) extension: nsh_dev::protocol::DevExtension,
    /// Its files, as the dev server serves them (`ext/<id>/<path>`).
    pub(crate) assets: Vec<(String, PathBuf)>,
    /// The files its build read.
    pub(crate) watch_files: Vec<PathBuf>,
}

/// Builds the extension at `entry` for development (not minified, source
/// only: the hosts load its module as source), for an app offering `api`.
pub(crate) fn compile_dev(entry: &Path, api: ApiVersion) -> Result<DevBuilt, BuildError> {
    let config = crate::package::read_config(entry).map_err(BuildError::other)?;
    check_config(&config).map_err(BuildError::other)?;
    // As `nsh run` names an app: a development build needs no id of its own.
    let (_, id) = crate::package::name_and_id(entry, &config);
    let options = {
        let mut options = nsh_bundler::BundleOptions {
            entry: entry.to_path_buf(),
            development: true,
            ui_sets: crate::ui_sets().to_vec(),
            ..Default::default()
        };
        options.extension = Some(id.clone());
        options
    };
    let bundle = nsh_bundler::bundle(&options)?;
    let mut extension = nsh_dev::protocol::DevExtension::new(
        id.clone(),
        config.version.clone().unwrap_or_else(|| "1.0.0".to_owned()),
        u64::from(config.build.unwrap_or(1)),
        api.to_string(),
        bundle.code,
    );
    extension.source_map = bundle.source_map;
    let assets = bundle
        .assets
        .iter()
        .map(|rel| {
            let path = rel.to_string_lossy().replace('\\', "/");
            (format!("ext/{id}/{path}"), bundle.asset_root.join(rel))
        })
        .collect();
    Ok(DevBuilt {
        extension,
        assets,
        watch_files: bundle.watch_files,
    })
}

/// `nsh publish --extension`'s contents: extension `app` of `host`, built
/// from `entry`. The host app's directory `host_dir` (`--app`) names the
/// Rust nshm its native modules come from, which the package requires
/// as an app's does (`requires.rs`); without it, none, with a warning
/// when the extension imports modules other than NSH's.
pub(crate) fn contents(
    entry: &Path,
    app: nsh_package::App,
    host: Extension,
    host_dir: Option<&Path>,
    config: &AppConfig,
    strip: nsh_js::Strip,
) -> anyhow::Result<(nsh_package::Contents, String)> {
    check_config(config)?;
    let built = compile(entry, &app.id, true, strip).map_err(|e| e.into_error(entry))?;
    let linked = match host_dir {
        Some(dir) => crate::requires::linked(dir)?,
        None => {
            let foreign = crate::requires::foreign_modules(&built.native_use);
            if !foreign.is_empty() {
                crate::ui::warn(format!(
                    "the extension imports {} without `--app`: the nshm they come from are not \
                     listed in its requirements",
                    foreign
                        .iter()
                        .map(|s| format!("`{s}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            Vec::new()
        }
    };
    let needs = crate::requires::needs(Some(&built.native_use), &linked);
    needs.warn();
    crate::nshm_api::check_requires(Some(&built.native_use), &linked, &needs.requires)?;
    let mut assets = Vec::with_capacity(built.assets.len());
    for (path, source) in &built.assets {
        let bytes = fs::read(source).with_context(|| format!("read {path}"))?;
        assets.push((path.clone(), bytes));
    }
    let summary = format!(
        "{} of JS, {} of bytecode, {} assets",
        crate::ui::bytes(built.code.len()),
        crate::ui::bytes(built.bytecode.len()),
        assets.len()
    );
    let mut contents = nsh_package::Contents::new(app, built.code)
        .bytecode(built.bytecode, nsh_js::BYTECODE_VERSION)
        .extension(host);
    if let Some(capabilities) = &built.capabilities {
        contents = contents.capabilities(capabilities.to_json());
    }
    if let Some(source_map) = built.source_map {
        contents = contents.source_map(source_map);
    }
    for (path, bytes) in assets {
        contents = contents.asset(path, bytes);
    }
    if let Some(min_runtime) = &config.min_runtime {
        contents = contents.min_runtime(min_runtime);
    }
    for (name, requirement) in needs.requires {
        contents = contents.require(name, requirement);
    }
    for part in needs.parts {
        contents = contents.part(part);
    }
    Ok((contents, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nsh-extension-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_host_comes_from_the_flags_or_the_hosts_nsh_json() {
        let host = dir("host");
        fs::write(
            host.join("nsh.json"),
            r#"{ "id": "com.example.app", "extensions": { "api": "1.4", "roots": [] } }"#,
        )
        .unwrap();
        fs::write(host.join("App.tsx"), "").unwrap();
        let args = |host: Option<&str>, api: Option<&str>, app: Option<&Path>| HostArgs {
            host: host.map(str::to_owned),
            api: api.map(str::to_owned),
            app: app.map(Path::to_path_buf),
        };
        let of = |a: HostArgs| host_of(&a).map(|e| (e.host, e.api.to_string()));

        assert_eq!(
            of(args(Some("com.example.app"), Some("1.2"), None)).unwrap(),
            ("com.example.app".to_owned(), "1.2".to_owned())
        );
        assert_eq!(
            of(args(None, None, Some(&host))).unwrap(),
            ("com.example.app".to_owned(), "1.4".to_owned())
        );
        assert_eq!(of(args(None, Some("1.1"), Some(&host))).unwrap().1, "1.1");
        // Missing, malformed, another host than `--app`'s, an API it does
        // not run.
        assert!(of(args(None, Some("1.2"), None)).is_err());
        assert!(of(args(Some("com.example.app"), None, None)).is_err());
        assert!(of(args(Some("com.example.app"), Some("1"), None)).is_err());
        assert!(of(args(Some("com.example.other"), None, Some(&host))).is_err());
        let newer = of(args(None, Some("1.5"), Some(&host))).unwrap_err();
        assert!(newer.to_string().contains("offers API 1.4"), "{newer}");
        assert!(of(args(None, Some("2.0"), Some(&host))).is_err());
        let _ = fs::remove_dir_all(host);
    }

    /// An extension signed by `nsh publish --extension` carries its host and
    /// API, verifies, and its bytecode is its module's.
    #[test]
    fn a_published_extension_names_its_host() {
        let dir = dir("publish");
        fs::write(
            dir.join("nsh.json"),
            r#"{ "id": "com.example.app.tools", "version": "1.0.1", "build": 3 }"#,
        )
        .unwrap();
        fs::write(
            dir.join("Tools.tsx"),
            "import { signal } from \"nsh\";\n\
             export default function activate(host: { register(n: unknown): void }) {\n  \
             host.register(signal(1));\n}\n",
        )
        .unwrap();
        let entry = dir.join("Tools.tsx");
        let config = crate::package::read_config(&entry).unwrap();
        let app = nsh_package::App {
            id: "com.example.app.tools".into(),
            name: "Tools".into(),
            version: "1.0.1".into(),
            build: 3,
        };
        let host = Extension::new("com.example.app", ApiVersion::new(1, 2));
        let (contents, _) = contents(
            &entry,
            app,
            host.clone(),
            None,
            &config,
            nsh_js::Strip::Source,
        )
        .unwrap();
        // `nsh` only: no nshm, no part.
        assert!(contents.requires.is_empty() && contents.parts.is_empty());
        let root = nsh_package::SecretKey::generate().unwrap();
        let key = nsh_package::SecretKey::generate().unwrap();
        let cert = nsh_package::certify(&root, &key.public(), &["*".into()], 0, u64::MAX);
        let bytes = nsh_package::build(&contents, &key, &cert).unwrap();
        let header = nsh_package::verify_signature(&bytes).unwrap();
        assert_eq!(header.extension(), Some(&host));
        assert_eq!(header.app().id, "com.example.app.tools");
        let mut store = nsh_package::TrustStore::new();
        store.add_root(root.public());
        let verified = store.verify(&bytes, nsh_js::BYTECODE_VERSION).unwrap();
        assert_eq!(verified.extension, Some(host));

        // Native code of its own, or an import it cannot bundle, is refused.
        fs::write(
            dir.join("nsh.json"),
            r#"{ "id": "com.example.app.tools", "rust": "crate" }"#,
        )
        .unwrap();
        let config = crate::package::read_config(&entry).unwrap();
        assert!(check_config(&config).is_err());
        fs::write(
            dir.join("Bad.tsx"),
            "import { api } from \"host-app\";\nexport default function activate() { api(); }\n",
        )
        .unwrap();
        let error = compile(
            &dir.join("Bad.tsx"),
            "com.example.app.tools",
            true,
            nsh_js::Strip::Source,
        )
        .err()
        .unwrap();
        assert!(error.plain.contains("host-app"), "{}", error.plain);
        assert!(
            error.plain.contains("An extension imports"),
            "{}",
            error.plain
        );
        let _ = fs::remove_dir_all(dir);
    }
}
