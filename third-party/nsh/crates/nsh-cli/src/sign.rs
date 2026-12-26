//! Signed packages: `nsh keygen`, `nsh certify`, `nsh publish`,
//! `nsh verify` and `nsh revoke` (see `nsh_package` for the trust model).

use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};
use nsh_package::{
    App, Certificate, Contents, PublicKey, Revocations, SecretKey, TrustStore, build, certify,
    identity, revoke, verify_signature,
};

fn read_secret(path: &Path) -> anyhow::Result<SecretKey> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    SecretKey::from_base64(&text).with_context(|| format!("{}", path.display()))
}

fn read_public(path: &Path) -> anyhow::Result<PublicKey> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    PublicKey::from_base64(&text).with_context(|| format!("{}", path.display()))
}

fn write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, bytes).with_context(|| format!("write {}", path.display()))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `nsh keygen <name>`: `<name>.secret` (readable by the owner only) and
/// `<name>.pub`. Never overwrites a key.
pub(crate) fn keygen(name: &Path) -> anyhow::Result<()> {
    // Appended, not `with_extension`: that replaces whatever follows a
    // name's last dot (`keys/acme.ci` would give `keys/acme.secret`). A
    // name given as one of the two files still names that pair.
    let name = match name.extension().and_then(|e| e.to_str()) {
        Some("secret" | "pub") => name.with_extension(""),
        _ => name.to_path_buf(),
    };
    let Some(file_name) = name.file_name() else {
        bail!("{}: give the key a name, as in keys/root", name.display());
    };
    let key_file = |suffix: &str| {
        let mut file = file_name.to_owned();
        file.push(suffix);
        name.with_file_name(file)
    };
    let secret_path = key_file(".secret");
    let public_path = key_file(".pub");
    for path in [&secret_path, &public_path] {
        if path.exists() {
            bail!("{} exists; keys are never overwritten", path.display());
        }
    }
    if let Some(dir) = name.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let key = SecretKey::generate()?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(&secret_path)
        .with_context(|| format!("create {}", secret_path.display()))?;
    writeln!(file, "{}", key.to_base64())?;
    write(
        &public_path,
        format!("{}\n", key.public().to_base64()).as_bytes(),
    )?;
    println!(
        "key {}: {} (keep it secret), {}",
        key.public().id(),
        secret_path.display(),
        public_path.display()
    );
    Ok(())
}

/// `nsh certify`: the root certifies a release key for app ids, for `days`
/// from now.
pub(crate) fn certify_key(
    root: &Path,
    key: &Path,
    apps: &[String],
    days: u64,
    out: &Path,
) -> anyhow::Result<()> {
    if apps.is_empty() {
        bail!("name the app ids the key may sign for (--apps com.example.*)");
    }
    let root = read_secret(root)?;
    let key = read_public(key)?;
    let from = now();
    // Checked: release builds wrap on overflow, which would sign a
    // certificate that ends within hours while this reports `days`.
    let Some(until) = days
        .checked_mul(86_400)
        .and_then(|seconds| from.checked_add(seconds))
    else {
        bail!("--days {days} ends past the latest time a certificate can hold");
    };
    let cert = certify(&root, &key, apps, from, until);
    write(out, cert.to_json().as_bytes())?;
    println!(
        "{}: key {} certified by root {} for {} until {} days from now",
        out.display(),
        key.id(),
        root.public().id(),
        apps.join(", "),
        days
    );
    Ok(())
}

/// Where `nsh publish` puts the bundle's source map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum SourceMapOut {
    /// In the package: devices map error stacks to the app's sources.
    Package,
    /// In `<package>.map`, next to the package.
    File,
    /// Nowhere.
    #[value(name = "none")]
    Omit,
}

/// Options of `nsh publish`.
pub(crate) struct PublishOptions<'a> {
    pub(crate) entry: &'a Path,
    pub(crate) key: &'a Path,
    pub(crate) cert: &'a Path,
    pub(crate) out: Option<PathBuf>,
    pub(crate) config: crate::package::AppConfig,
    pub(crate) source_map: SourceMapOut,
    /// Without line tables (`nsh_js::Strip::All`).
    pub(crate) strip_debug: bool,
    /// An extension package of the host these name (`--extension`).
    pub(crate) extension: Option<crate::extension::HostArgs>,
}

/// `nsh publish`: a release build of the app, signed into a `.nshpkg`.
pub(crate) fn publish(options: PublishOptions<'_>) -> anyhow::Result<()> {
    let entry = dunce::canonicalize(options.entry)?;
    let config = &options.config;
    let (name, id) = crate::package::release_name_and_id(&entry, config)?;
    let Some(build_number) = config.build else {
        bail!(
            "a package needs a build number (nsh.json `build` or --build): older builds are refused once a newer one was installed"
        );
    };
    if let Some(min) = &config.min_runtime {
        nsh_package::check_min_runtime(min).map_err(anyhow::Error::msg)?;
    }
    let key = read_secret(options.key)?;
    let cert_path = options.cert;
    let cert = Certificate::from_json(
        &fs::read_to_string(cert_path).with_context(|| format!("read {}", cert_path.display()))?,
    )?;

    // The line tables stay unless asked otherwise: the package carries the
    // bundle's source anyway, and without them reported stacks have no
    // positions to map.
    let strip = if options.strip_debug {
        nsh_js::Strip::All
    } else {
        nsh_js::Strip::Source
    };
    if let Some(args) = &options.extension {
        let host = crate::extension::host_of(args)?;
        // An extension's native modules are its host's: the host app's
        // lock and its crates' Cargo dependencies name the nshm they come
        // from (`requires::linked`).
        let host_dir = match &args.app {
            Some(dir) => Some(nsh_bundler::app_dir::app_dir_of(&crate::entry::resolve(
                dir,
            )?)),
            None => None,
        };
        let app = App {
            id: id.clone(),
            name,
            version: config.version.clone().unwrap_or_else(|| "1.0.0".to_owned()),
            build: build_number.into(),
        };
        let (mut contents, summary) =
            crate::extension::contents(&entry, app, host, host_dir.as_deref(), config, strip)?;
        crate::ui::done(format!("built {} {summary}", crate::ui::path(&entry)));
        let separate_map = match options.source_map {
            SourceMapOut::Package => None,
            SourceMapOut::File => contents.source_map.take(),
            SourceMapOut::Omit => {
                contents.source_map = None;
                None
            }
        };
        return write_package(&contents, &key, &cert, options.out, separate_map);
    }
    let mut built =
        crate::build::compile_release(&entry, strip, config).map_err(|e| e.into_error(&entry))?;
    crate::ui::done(format!(
        "built {} {}",
        crate::ui::path(&entry),
        built.summary("")
    ));
    let linked = crate::requires::linked(&nsh_bundler::app_dir::app_dir_of(&entry))?;
    let needs = crate::requires::needs(built.native_use.as_ref(), &linked);
    needs.warn();
    crate::nshm_api::check_requires(built.native_use.as_ref(), &linked, &needs.requires)?;
    let mut assets = Vec::with_capacity(built.assets.len());
    for asset in &built.assets {
        let bytes = fs::read(&asset.source).with_context(|| format!("read {}", asset.path))?;
        assets.push((asset.path.clone(), bytes));
    }
    let separate_map = match options.source_map {
        SourceMapOut::Package => None,
        SourceMapOut::File => built.source_map.take(),
        SourceMapOut::Omit => {
            built.source_map = None;
            None
        }
    };
    let app = App {
        id: id.clone(),
        name,
        version: config.version.clone().unwrap_or_else(|| "1.0.0".to_owned()),
        build: build_number.into(),
    };
    let mut contents =
        Contents::new(app, built.code).bytecode(built.bytecode, nsh_js::BYTECODE_VERSION);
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
    write_package(&contents, &key, &cert, options.out, separate_map)
}

/// Signs `contents` into a package at `out` (default: [`default_out`]),
/// with the source map `separate_map` next to it.
fn write_package(
    contents: &Contents,
    key: &SecretKey,
    cert: &Certificate,
    out: Option<PathBuf>,
    separate_map: Option<String>,
) -> anyhow::Result<()> {
    let bytes = build(contents, key, cert)?;
    let (id, build_number) = (&contents.app.id, contents.app.build);
    let out = out.unwrap_or_else(|| default_out(id, build_number));
    write(&out, &bytes)?;
    if let Some(map) = &separate_map {
        write_source_map(&map_path(&out), map)?;
    }
    println!(
        "{}: {}{} {} (build {}), {} assets, {} KB, signed by {}, for runtime {} or newer",
        out.display(),
        id,
        contents
            .extension
            .as_ref()
            .map(extension_text)
            .unwrap_or_default(),
        contents.app.version,
        build_number,
        contents.assets.len(),
        bytes.len().div_ceil(1024),
        key.public().id(),
        contents
            .min_runtime
            .as_deref()
            .unwrap_or(nsh_package::RUNTIME_VERSION)
    );
    println!(
        "  needs {}",
        crate::requires::text(
            contents
                .min_runtime
                .as_deref()
                .unwrap_or(nsh_package::RUNTIME_VERSION),
            &contents.requires,
            &contents.parts
        )
    );
    Ok(())
}

/// How `nsh publish` and `nsh verify` name a package's extension field, after
/// its id: ` (an extension of <host>, API <api>)`.
fn extension_text(extension: &nsh_package::Extension) -> String {
    format!(
        " (an extension of {}, API {})",
        extension.host, extension.api
    )
}

/// Whether `nsh publish` was given a package to sign again, not an app.
pub(crate) fn is_package(entry: &Path) -> bool {
    entry.extension().is_some_and(|e| e == "nshpkg")
}

/// Where `nsh publish` writes a package unless told otherwise.
fn default_out(id: &str, build: impl std::fmt::Display) -> PathBuf {
    PathBuf::from(".nsh/out").join(format!("{id}-{build}.nshpkg"))
}

/// `nsh publish <package>`: `package` signed again with another release key,
/// its contents unchanged (`nsh_package::resign`).
pub(crate) fn resign(
    package: &Path,
    key: &Path,
    cert: &Path,
    out: Option<PathBuf>,
) -> anyhow::Result<()> {
    let bytes = fs::read(package).with_context(|| format!("read {}", package.display()))?;
    let key = read_secret(key)?;
    let cert = Certificate::from_json(
        &fs::read_to_string(cert).with_context(|| format!("read {}", cert.display()))?,
    )?;
    let signed = nsh_package::resign(&bytes, &key, &cert)
        .with_context(|| format!("{}", package.display()))?;
    let header = verify_signature(&signed)?;
    let app = header.app();
    let out = out.unwrap_or_else(|| default_out(&app.id, app.build));
    write(&out, &signed)?;
    println!(
        "{}: {} {} (build {}), signed again by {}, for runtime {} or newer",
        out.display(),
        app.id,
        app.version,
        app.build,
        key.public().id(),
        header.min_runtime()
    );
    Ok(())
}

/// Writes a bundle's source map to `path`, for [`symbolicate`].
pub(crate) fn write_source_map(path: &Path, map: &str) -> anyhow::Result<()> {
    write(path, map.as_bytes())?;
    crate::ui::done(format!(
        "wrote the source map to {} ({})",
        crate::ui::path(path),
        crate::ui::bytes(map.len())
    ));
    Ok(())
}

/// `<package>.map`: where `nsh publish --source-map file` writes the map.
fn map_path(package: &Path) -> PathBuf {
    let mut name = package.as_os_str().to_owned();
    name.push(".map");
    PathBuf::from(name)
}

/// `nsh symbolicate`: rewrites the `bundle.js:LINE:COL` positions of an
/// error report (`input`, else standard input) to app source positions,
/// with a source map or the one in a package (whose own signature is
/// checked).
pub(crate) fn symbolicate(map: &Path, input: Option<&Path>) -> anyhow::Result<()> {
    let json = if map.extension().is_some_and(|e| e == "nshpkg") {
        let bytes = fs::read(map).with_context(|| format!("read {}", map.display()))?;
        nsh_package::source_map(&bytes)
            .with_context(|| format!("{}", map.display()))?
            .with_context(|| {
                format!(
                    "{} holds no source map (published with --source-map file or none)",
                    map.display()
                )
            })?
    } else {
        fs::read_to_string(map).with_context(|| format!("read {}", map.display()))?
    };
    let text = match input {
        Some(path) => {
            fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?
        }
        None => std::io::read_to_string(std::io::stdin()).context("read standard input")?,
    };
    print!("{}", nsh_engine::symbolicate(&json, &text));
    Ok(())
}

/// `nsh verify`: checks a package as an app trusting `roots` (and knowing
/// `revocations`) would; without roots, only its signature.
pub(crate) fn verify(
    package: &Path,
    roots: &[PathBuf],
    revocations: Option<&Path>,
) -> anyhow::Result<()> {
    let bytes = fs::read(package).with_context(|| format!("read {}", package.display()))?;
    if roots.is_empty() {
        let header = verify_signature(&bytes)?;
        let app = header.app();
        println!(
            "signature valid: {}{} {} (build {}), sha256 {}, for runtime {} or newer; the certificate was not checked (pass --root)",
            app.id,
            header.extension().map(extension_text).unwrap_or_default(),
            app.version,
            app.build,
            identity(&bytes)?,
            header.min_runtime()
        );
        return Ok(());
    }
    let mut store = TrustStore::new();
    for root in roots {
        store.add_root(read_public(root)?);
    }
    if let Some(path) = revocations {
        let list = Revocations::from_json(
            &fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?,
        )?;
        store.update_revocations(list)?;
    }
    let verified = store.verify(&bytes, nsh_js::BYTECODE_VERSION)?;
    println!(
        "valid: {}{} {} (build {}), release key {}, sha256 {}, {} assets, bytecode {}",
        verified.app.id,
        verified
            .extension
            .as_ref()
            .map(extension_text)
            .unwrap_or_default(),
        verified.app.version,
        verified.app.build,
        verified.key_id,
        verified.sha256,
        verified.assets.len(),
        if verified.bytecode().is_some() {
            "for this runtime"
        } else {
            "for another runtime (the source runs)"
        }
    );
    for ignored in &verified.ignored {
        crate::ui::warn(format!("this runtime ignores {ignored} (from a newer nsh)"));
    }
    Ok(())
}

/// `nsh revoke`: a revocation list signed by the root. With `extend`, it
/// keeps that list's entries and its sequence number goes up by one unless
/// given.
pub(crate) fn revoke_list(
    root: &Path,
    extend: Option<&Path>,
    sequence: Option<u64>,
    keys: &[String],
    packages: &[String],
    out: &Path,
) -> anyhow::Result<()> {
    let root = read_secret(root)?;
    let (mut all_keys, mut all_packages, previous) = match extend {
        Some(path) => {
            let list = Revocations::from_json(
                &fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?,
            )?;
            let (sequence, keys, packages) = list.contents()?;
            // A list signed before ids were checked may hold key ids in
            // capitals, which revoke nothing: carry them over in the case
            // devices compare.
            let keys = keys.iter().map(|k| k.to_ascii_lowercase()).collect();
            (keys, packages, Some(sequence))
        }
        None => (Vec::new(), Vec::new(), None),
    };
    let sequence = match (sequence, previous) {
        (Some(s), Some(p)) if s <= p => bail!("--sequence {s} must exceed the extended list's {p}"),
        (Some(s), _) => s,
        (None, Some(p)) => p + 1,
        (None, None) => bail!(
            "give --sequence (higher than any list published before) or --extend the last list"
        ),
    };
    for key in keys {
        all_keys.push(revoked_id(
            key,
            16,
            "--key",
            "a release key id, as `nsh keygen` prints it",
        )?);
    }
    for package in packages {
        all_packages.push(revoked_id(
            package,
            64,
            "--package",
            "a package SHA-256, as `nsh verify` prints it",
        )?);
    }
    let list = revoke(&root, sequence, &all_keys, &all_packages);
    write(out, list.to_json().as_bytes())?;
    let (_, keys, packages) = list.contents()?;
    println!(
        "{}: list {sequence}, {} release keys and {} packages revoked",
        out.display(),
        keys.len(),
        packages.len()
    );
    Ok(())
}

/// A key id or package hash for a revocation list, in the lower-case hex
/// that devices compare it with: anything else would be signed into a list
/// that revokes nothing.
fn revoked_id(value: &str, digits: usize, flag: &str, expected: &str) -> anyhow::Result<String> {
    if value.len() != digits || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{flag} {value}: expected {expected} ({digits} hex digits)");
    }
    Ok(value.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use nsh_package::{App, Contents, SecretKey, TrustStore, build, certify};

    use super::*;

    /// `<dir>/<name>.secret` and `<dir>/<name>.cert`: a release key
    /// certified by a new root for any app. Returns the root and the key.
    fn release_key(dir: &Path, name: &str) -> (SecretKey, SecretKey) {
        let root = SecretKey::generate().unwrap();
        let key = SecretKey::generate().unwrap();
        let cert = certify(&root, &key.public(), &["*".into()], 0, u64::MAX);
        write(
            &dir.join(format!("{name}.secret")),
            key.to_base64().as_bytes(),
        )
        .unwrap();
        write(&dir.join(format!("{name}.cert")), cert.to_json().as_bytes()).unwrap();
        (root, key)
    }

    /// The key files are the whole name plus `.secret` / `.pub`, dots in
    /// the name included; a name given with one of those suffixes keeps
    /// naming the same pair.
    #[test]
    fn keygen_names_the_files_after_the_whole_name() {
        let dir = std::env::temp_dir().join(format!("nsh-keygen-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        keygen(&dir.join("acme.ci")).unwrap();
        keygen(&dir.join("acme.root")).unwrap();
        keygen(&dir.join("release.pub")).unwrap();
        keygen(&dir.join("ci.secret")).unwrap();
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "acme.ci.pub",
                "acme.ci.secret",
                "acme.root.pub",
                "acme.root.secret",
                "ci.pub",
                "ci.secret",
                "release.pub",
                "release.secret"
            ]
        );
        assert!(keygen(&dir.join("acme.ci")).is_err());
        assert!(keygen(&dir.join("..")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resign_writes_the_package_signed_by_the_new_key() {
        let dir = std::env::temp_dir().join(format!("nsh-resign-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (_, ci) = release_key(&dir, "ci");
        let (platform_root, platform) = release_key(&dir, "platform");
        let ci_cert =
            Certificate::from_json(&fs::read_to_string(dir.join("ci.cert")).unwrap()).unwrap();
        let app = App {
            id: "com.example.demo".into(),
            name: "Demo".into(),
            version: "1.2.0".into(),
            build: 7,
        };
        let contents = Contents::new(app, "1");
        let input = dir.join("in.nshpkg");
        write(&input, &build(&contents, &ci, &ci_cert).unwrap()).unwrap();
        let out = dir.join("out/signed.nshpkg");

        resign(
            &input,
            &dir.join("platform.secret"),
            &dir.join("platform.cert"),
            Some(out.clone()),
        )
        .unwrap();

        let mut store = TrustStore::new();
        store.add_root(platform_root.public());
        let package = store.verify(&fs::read(&out).unwrap(), "v").unwrap();
        assert_eq!(package.key_id, platform.public().id());
        assert_eq!(package.app.build, 7);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A key id typed in capitals revokes the key, and an entry that can
    /// match no key or package is refused instead of signed.
    #[test]
    fn revoke_takes_ids_in_any_case_and_refuses_what_matches_nothing() {
        let dir = std::env::temp_dir().join(format!("nsh-revoke-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (root, key) = release_key(&dir, "release");
        write(&dir.join("root.secret"), root.to_base64().as_bytes()).unwrap();
        let cert =
            Certificate::from_json(&fs::read_to_string(dir.join("release.cert")).unwrap()).unwrap();
        let app = App {
            id: "com.example.demo".into(),
            name: "Demo".into(),
            version: "1.0.0".into(),
            build: 1,
        };
        let contents = Contents::new(app, "1");
        let package = build(&contents, &key, &cert).unwrap();
        let list = dir.join("revoked.json");
        let sign_list = |keys: &[String], packages: &[String]| {
            revoke_list(
                &dir.join("root.secret"),
                None,
                Some(1),
                keys,
                packages,
                &list,
            )
        };

        let revoked = |keys: &[String], packages: &[String]| {
            sign_list(keys, packages).unwrap();
            let mut store = TrustStore::new();
            store.add_root(root.public());
            store
                .update_revocations(
                    Revocations::from_json(&fs::read_to_string(&list).unwrap()).unwrap(),
                )
                .unwrap();
            matches!(
                store.verify(&package, "v"),
                Err(nsh_package::Error::Revoked(_))
            )
        };
        let mut store = TrustStore::new();
        store.add_root(root.public());
        let sha256 = store.verify(&package, "v").unwrap().sha256;

        assert!(revoked(&[key.public().id().to_ascii_uppercase()], &[]));
        assert!(revoked(&[], &[sha256.to_ascii_uppercase()]));

        for (keys, packages) in [
            (vec![dir.join("release.pub").display().to_string()], vec![]),
            (vec![key.public().to_base64()], vec![]),
            (vec![], vec![format!("sha256:{}", "a".repeat(64))]),
            (vec![], vec!["a".repeat(63)]),
        ] {
            assert!(
                sign_list(&keys, &packages).is_err(),
                "{keys:?} {packages:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// A number of days whose end does not fit in a timestamp is refused,
    /// not wrapped into a certificate that ends within hours.
    #[test]
    fn certify_refuses_days_past_the_end_of_time() {
        let dir = std::env::temp_dir().join(format!("nsh-certify-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = SecretKey::generate().unwrap();
        let key = SecretKey::generate().unwrap();
        write(&dir.join("root.secret"), root.to_base64().as_bytes()).unwrap();
        write(&dir.join("key.pub"), key.public().to_base64().as_bytes()).unwrap();
        let out = dir.join("key.cert");
        let apps = ["*".to_owned()];
        let certify = |days| {
            certify_key(
                &dir.join("root.secret"),
                &dir.join("key.pub"),
                &apps,
                days,
                &out,
            )
        };

        assert!(certify(u64::MAX / 86_400 + 1).is_err());
        assert!(certify(u64::MAX / 86_400).is_err());
        assert!(!out.exists());
        certify(365).unwrap();
        assert!(out.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
