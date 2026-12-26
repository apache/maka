//! The toolchain's side of app updates (`docs/dev/updater.md`): `nsh.json`'s
//! `"updater"` goes into the package, packages also leave an archive named
//! for their platform, and `nsh update-manifest` writes the manifest
//! describing the archives of one version and a signed package of the app's
//! code (`--package`).

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, bail};
use nsh_updater::{
    Asset, CONFIG_ASSET, Config, Extensions, MANIFEST, Manifest, PackageAsset, Packages, SIGNATURE,
};
use serde::Deserialize;

use crate::{package::AppConfig, ui};

/// `nsh.json`'s `"updater"`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdaterConfig {
    /// `owner/repo`: updates from its GitHub Releases.
    pub(crate) github: Option<String>,
    /// The manifest's URL on a host of the app's own.
    pub(crate) url: Option<String>,
    /// Lets the app name a manifest at each update check.
    pub(crate) source: Option<nsh_updater::UpdateSource>,
    /// Runtime feeds may use plain HTTP on their own origin.
    #[serde(default)]
    pub(crate) allow_http: bool,
    /// Other manifests the app's code may check instead, by name
    /// (`checkForUpdate({ channel })`).
    #[serde(default)]
    pub(crate) channels: std::collections::BTreeMap<String, String>,
    /// The manifests' Ed25519 key (`nsh keygen`'s `.pub`).
    pub(crate) public_key: Option<String>,
    /// Signed packages of the app's code the app runs over the air.
    pub(crate) packages: Option<PackagesConfig>,
}

/// `nsh.json`'s `"updater": { "packages": … }`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PackagesConfig {
    /// The roots (`nsh keygen`'s `root.pub`, base64) whose certified
    /// release keys sign the app's packages.
    pub(crate) roots: Vec<String>,
    /// `"runtime"`: the app's code names the feed at each check
    /// (`checkForPackage({ url })`).
    pub(crate) source: Option<nsh_updater::PackageSource>,
    /// Runtime feeds may be plain HTTP, on one origin each.
    #[serde(default)]
    pub(crate) allow_http: bool,
}

/// `nsh.json`'s `"extensions"`: the extension API the app offers and the
/// roots it trusts for extension packages (`docs/dev/extensions.md`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExtensionsConfig {
    /// The API, `MAJOR.MINOR`: extensions built for the same major and a
    /// minor up to this one run.
    pub(crate) api: String,
    /// The roots (`nsh keygen`'s `root.pub`, base64) whose certified
    /// release keys sign the app's extensions.
    #[serde(default)]
    pub(crate) roots: Vec<String>,
    /// `"runtime"`: the app's code names each extension's feed at each
    /// check (`checkForExtension(id, { url })`).
    pub(crate) source: Option<nsh_updater::PackageSource>,
}

/// The app's version, as packages have it.
pub(crate) fn version(config: &AppConfig) -> &str {
    config.version.as_deref().unwrap_or("1.0.0")
}

/// Whether `config` configures whole-app self-updates (a feed for app archives
/// or APKs, rather than OTA packages alone).
pub(crate) fn has_app_updater(config: &AppConfig) -> bool {
    config.updater.as_ref().is_some_and(|u| {
        u.github.is_some() || u.url.is_some() || !u.channels.is_empty() || u.source.is_some()
    })
}

/// The updater platform keys for an Android APK holding `abis`
/// (`android-aarch64`, `android-arm`, `android-x86_64`, `android-x86`),
/// sorted and deduplicated: a multi-ABI APK is emitted for each ABI it
/// carries so ARM-only builds are never offered to `x86_64` devices and never
/// collide with an `"android"` Play Store link.
pub(crate) fn android_update_platforms(abis: &[String]) -> Vec<&'static str> {
    let mut platforms: Vec<&'static str> = abis
        .iter()
        .filter_map(|abi| match abi.as_str() {
            "arm64-v8a" => Some("android-aarch64"),
            "armeabi-v7a" => Some("android-arm"),
            "x86_64" => Some("android-x86_64"),
            "x86" => Some("android-x86"),
            _ => None,
        })
        .collect();
    platforms.sort_unstable();
    platforms.dedup();
    platforms
}

/// The checked configuration of an app with `"updater"` or `"extensions"`.
fn runtime_config(config: &AppConfig, id: &str) -> anyhow::Result<Option<Config>> {
    let extensions = config
        .extensions
        .as_ref()
        .map(runtime_extensions)
        .transpose()?;
    // A host that runs extensions has the configuration without an
    // update feed of its own.
    let none = UpdaterConfig::default();
    let updater = match (&config.updater, &extensions) {
        (Some(updater), _) => updater,
        (None, Some(_)) => &none,
        (None, None) => return Ok(None),
    };
    let mut runtime = Config::default();
    runtime.extensions = extensions;
    runtime.id = id.to_owned();
    runtime.version = version(config).to_owned();
    runtime.name = config.name.clone();
    runtime.github = updater.github.clone();
    runtime.url = updater.url.clone();
    runtime.source = updater.source;
    runtime.allow_http = updater.allow_http;
    runtime.channels = updater.channels.clone();
    runtime.public_key = updater.public_key.clone();
    runtime.build = Some(config.build.unwrap_or(1).into());
    runtime.packages = updater.packages.as_ref().map(|packages| {
        let mut runtime = Packages::default();
        runtime.roots = packages.roots.iter().map(|r| r.trim().to_owned()).collect();
        runtime.source = packages.source;
        runtime.allow_http = packages.allow_http;
        runtime
    });
    runtime.validate().context("nsh.json")?;
    Ok(Some(runtime))
}

/// `nsh.json`'s `"extensions"` as the launcher reads it.
fn runtime_extensions(extensions: &ExtensionsConfig) -> anyhow::Result<Extensions> {
    let mut runtime = Extensions::default();
    runtime.api = extensions
        .api
        .parse()
        .map_err(|e: String| anyhow::anyhow!("nsh.json: extensions.api: {e}"))?;
    runtime.roots = extensions
        .roots
        .iter()
        .map(|r| r.trim().to_owned())
        .collect();
    runtime.source = extensions.source;
    Ok(runtime)
}

/// The extension API `config`'s app offers (`"extensions": { "api" }`);
/// `None` when it offers none.
pub(crate) fn extension_api(config: &AppConfig) -> anyhow::Result<Option<nsh_package::ApiVersion>> {
    config
        .extensions
        .as_ref()
        .map(|e| runtime_extensions(e).map(|e| e.api))
        .transpose()
}

/// The directory beside `nsh.json` whose extension packages an app ships
/// (`extensions/*.nshpkg`), installed at its first start.
pub(crate) const SHIPPED_EXTENSIONS: &str = "extensions";

/// Adds the configuration to the package's assets, where `nsh/updater` reads
/// it on every platform, and the extension packages the app ships
/// ([`SHIPPED_EXTENSIONS`] in `dir`, its `nsh.json`'s directory), each
/// checked as the app will check it.
pub(crate) fn add_config(
    config: &AppConfig,
    id: &str,
    dir: &Path,
    out: &Path,
    built: &mut crate::build::Built,
) -> anyhow::Result<()> {
    let Some(runtime) = runtime_config(config, id)? else {
        return Ok(());
    };
    fs::create_dir_all(out)?;
    let source = out.join(format!(".{CONFIG_ASSET}"));
    fs::write(&source, serde_json::to_vec(&runtime)?)?;
    built.assets.push(crate::build::Asset {
        path: CONFIG_ASSET.to_owned(),
        source,
        targets: Vec::new(),
    });
    for package in shipped_extensions(dir, &runtime)? {
        let name = package
            .file_name()
            .and_then(|n| n.to_str())
            .context("an extension package has no name")?
            .to_owned();
        built.assets.push(crate::build::Asset {
            path: format!("{SHIPPED_EXTENSIONS}/{name}"),
            source: package,
            targets: Vec::new(),
        });
    }
    Ok(())
}

/// The extension packages in `dir`'s [`SHIPPED_EXTENSIONS`], each checked as
/// the app (`runtime`) checks one at its first start: an extension of this
/// app, signed by a key its `extensions.roots` certify, for an API it offers.
fn shipped_extensions(dir: &Path, runtime: &Config) -> anyhow::Result<Vec<PathBuf>> {
    let Ok(entries) = fs::read_dir(dir.join(SHIPPED_EXTENSIONS)) else {
        return Ok(Vec::new());
    };
    let mut packages: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "nshpkg"))
        .collect();
    packages.sort();
    if packages.is_empty() {
        return Ok(packages);
    }
    let Some(extensions) = &runtime.extensions else {
        bail!(
            "{}: the app ships extension packages but declares no extension API (nsh.json \"extensions\")",
            dir.join(SHIPPED_EXTENSIONS).display()
        );
    };
    let mut trust = nsh_package::TrustStore::new();
    for root in &extensions.roots {
        trust.add_root(nsh_package::PublicKey::from_base64(root)?);
    }
    for package in &packages {
        let bytes = fs::read(package).with_context(|| format!("read {}", package.display()))?;
        let file = package.display();
        let verified = trust
            .verify(&bytes, "")
            .with_context(|| format!("{file}: the app's extensions.roots refuse it"))?;
        let Some(extension) = &verified.extension else {
            bail!("{file} is a package of an app, not an extension");
        };
        if extension.host != runtime.id {
            bail!(
                "{file} is an extension of {}, the app is {}",
                extension.host,
                runtime.id
            );
        }
        if !extensions.api.accepts(extension.api) {
            bail!(
                "{file} is built for API {}, which the app's API {} does not run",
                extension.api,
                extensions.api
            );
        }
    }
    Ok(packages)
}

/// `<name>-<version>-<os>-<arch>.<extension>`: what a release publishes, one
/// per platform, for this machine's.
#[cfg(test)]
fn archive_name(name: &str, version: &str, extension: &str) -> String {
    platform_archive_name(name, version, &nsh_updater::platform(), extension)
}

/// [`archive_name`] for `platform` (`macos-x86_64`): a macOS package built
/// for another processor (`nsh package --arch`).
pub(crate) fn platform_archive_name(
    name: &str,
    version: &str,
    platform: &str,
    extension: &str,
) -> String {
    let name: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("{name}-{version}-{platform}.{extension}")
}

/// Copies the package's archive under its release name for `platform` (the
/// updater's name of the platform it runs on, `windows-x86_64`), for an app
/// with `"updater"`.
pub(crate) fn copy_archive(
    config: &AppConfig,
    name: &str,
    platform: &str,
    archive: &Path,
    out: &Path,
) -> anyhow::Result<()> {
    if config.updater.is_none() {
        return Ok(());
    }
    let extension = match archive.extension().and_then(|e| e.to_str()) {
        Some("zip") => "zip",
        Some("apk") => "apk",
        _ => "tar.gz",
    };
    let release = out.join(platform_archive_name(
        name,
        version(config),
        platform,
        extension,
    ));
    fs::copy(archive, &release).with_context(|| format!("copy {}", archive.display()))?;
    ui::done(format!("update archive {}", ui::path(&release)));
    Ok(())
}

/// Archives a macOS `.app` under its release name, for an app with
/// `"updater"`. `tar` keeps the bundle's links and modes, which its
/// signature covers; `COPYFILE_DISABLE` keeps out the AppleDouble files
/// (`._<name>`) it would add for extended attributes, which it does not.
/// `platforms` are the updater's names of the platforms the app runs on
/// (`macos-aarch64`), one archive each: a universal app is the update of
/// either.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn archive_macos_app(
    config: &AppConfig,
    name: &str,
    app: &Path,
    out: &Path,
    platforms: &[String],
) -> anyhow::Result<()> {
    if config.updater.is_none() {
        return Ok(());
    }
    let Some((first, others)) = platforms.split_first() else {
        return Ok(());
    };
    let release = out.join(platform_archive_name(
        name,
        version(config),
        first,
        "tar.gz",
    ));
    let output = Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .arg("-czf")
        .arg(&release)
        .arg("-C")
        .arg(out)
        .arg(app.file_name().context("the app has no name")?)
        .output()
        .context("run tar")?;
    if !output.status.success() {
        bail!(
            "creating {} failed: {}",
            release.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    ui::done(format!("update archive {}", ui::path(&release)));
    for platform in others {
        let copy = out.join(platform_archive_name(
            name,
            version(config),
            platform,
            "tar.gz",
        ));
        fs::copy(&release, &copy).with_context(|| format!("copy {}", release.display()))?;
        ui::done(format!("update archive {}", ui::path(&copy)));
    }
    Ok(())
}

/// Options of `nsh update-manifest`.
pub(crate) struct ManifestOptions<'a> {
    pub(crate) archives: &'a [PathBuf],
    pub(crate) package: Option<&'a Path>,
    pub(crate) entry: &'a Path,
    pub(crate) key: Option<&'a Path>,
    pub(crate) notes: &'a [String],
    pub(crate) links: &'a [String],
    pub(crate) previous: &'a [PathBuf],
    pub(crate) previous_packages: &'a [PathBuf],
    pub(crate) base_url: Option<&'a str>,
    pub(crate) out: &'a Path,
}

/// The platform in an archive's name, after its version.
fn archive_platform(file: &str, version: &str) -> Option<String> {
    let marker = format!("-{version}-");
    let start = file.rfind(&marker)? + marker.len();
    let rest = &file[start..];
    let platform = rest
        .strip_suffix(".tar.gz")
        .or_else(|| rest.strip_suffix(".zip"))
        .or_else(|| rest.strip_suffix(".apk"))?;
    (!platform.is_empty()).then(|| platform.to_owned())
}

/// The version of `previous`, an archive of `platform` named as `nsh
/// package` names them; `None` for another platform's.
fn previous_version(previous: &Path, name: &str, platform: &str) -> Option<String> {
    let file = previous.file_name()?.to_str()?;
    let prefix = platform_archive_name(name, "", "", "");
    let prefix = prefix.strip_suffix("--.")?;
    let rest = file.strip_prefix(prefix)?.strip_prefix('-')?;
    let rest = rest
        .strip_suffix(".tar.gz")
        .or_else(|| rest.strip_suffix(".zip"))?;
    let version = rest.strip_suffix(platform)?.strip_suffix('-')?;
    (!version.is_empty()).then(|| version.to_owned())
}

/// Writes the patch from the app in `previous` (version `from`) to the app
/// in `archive` (`bytes`) beside the manifest, unless it saves little.
fn write_delta(
    previous: &Path,
    from: &str,
    archive: &Path,
    bytes: &[u8],
    options: &ManifestOptions<'_>,
) -> anyhow::Result<Option<nsh_updater::Delta>> {
    let scratch = std::env::temp_dir().join(format!("nsh-delta-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    fs::create_dir_all(&scratch)?;
    let made = (|| -> anyhow::Result<_> {
        let old = unpack(previous, &scratch.join("old"))?;
        let mut base = Vec::new();
        let base_sha = nsh_updater::delta::base(&old, &mut base)?;
        let (result, result_sha) = if bytes.starts_with(&[0x1f, 0x8b]) {
            let mut tar = Vec::new();
            std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(bytes), &mut tar)?;
            let sha = nsh_updater::sha256(&tar);
            (tar, sha)
        } else {
            let new = unpack(archive, &scratch.join("new"))?;
            let mut tar = Vec::new();
            let sha = nsh_updater::delta::tree(&new, &mut tar)?;
            (tar, sha)
        };
        let mut patch = Vec::new();
        nsh_updater::delta::make(&base, &result, &mut patch)?;
        Ok((base_sha, result_sha, patch))
    })();
    let _ = fs::remove_dir_all(&scratch);
    let (base, result, patch) =
        made.with_context(|| format!("a patch from {}", previous.display()))?;
    let file = archive
        .file_name()
        .and_then(|f| f.to_str())
        .context("the archive has no file name")?;
    if patch.len() as u64 * 10 > bytes.len() as u64 * 9 {
        ui::plain(format!(
            "no patch from {from} for {file}: {} bytes, the archive {}",
            patch.len(),
            bytes.len()
        ));
        return Ok(None);
    }
    let stem = file
        .strip_suffix(".tar.gz")
        .or_else(|| file.strip_suffix(".zip"))
        .unwrap_or(file);
    let name = format!("{stem}.from-{from}.patch");
    fs::create_dir_all(options.out)?;
    let path = options.out.join(&name);
    fs::write(&path, &patch)?;
    ui::done(format!(
        "wrote {} ({}% of the archive)",
        ui::path(&path),
        (patch.len() as u64 * 100).div_ceil(bytes.len().max(1) as u64)
    ));
    let mut delta = nsh_updater::Delta::default();
    delta.from = from.to_owned();
    delta.base = base;
    delta.url = match options.base_url {
        Some(url) => format!("{}/{name}", url.trim_end_matches('/')),
        None => name,
    };
    delta.sha256 = nsh_updater::sha256(&patch);
    delta.size = patch.len() as u64;
    delta.result = result;
    Ok(Some(delta))
}

/// Writes the patch from the earlier package `previous` to the package at
/// `package` beside the manifest, unless it saves little. Both are patched in
/// their raw encodings, which their identities are the SHA-256s of, so
/// either encoding of either makes the same patch. No patch when either is
/// larger than devices patch ([`nsh_updater::delta::PACKAGE_PATCH_LIMIT`]).
fn write_package_delta(
    previous: &Path,
    package: &Path,
    options: &ManifestOptions<'_>,
) -> anyhow::Result<Option<nsh_updater::Delta>> {
    write_package_delta_within(
        previous,
        package,
        options,
        nsh_updater::delta::PACKAGE_PATCH_LIMIT,
    )
}

/// [`write_package_delta`] for devices that patch packages of at most
/// `limit` bytes uncompressed.
fn write_package_delta_within(
    previous: &Path,
    package: &Path,
    options: &ManifestOptions<'_>,
    limit: u64,
) -> anyhow::Result<Option<nsh_updater::Delta>> {
    // The package, its app, its size as a file and uncompressed.
    let read = |path: &Path| -> anyhow::Result<(Vec<u8>, nsh_package::App, u64, u64)> {
        let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let header = nsh_package::verify_signature(&bytes)
            .with_context(|| format!("{} is not a signed package", path.display()))?;
        let raw = nsh_package::raw_size(&bytes)?;
        let (app, size) = (header.app().clone(), bytes.len() as u64);
        Ok((bytes, app, size, raw))
    };
    let (old_bytes, old, _, old_raw) = read(previous)?;
    let (new_bytes, new, size, new_raw) = read(package)?;
    let file = package
        .file_name()
        .and_then(|f| f.to_str())
        .context("the package has no file name")?;
    if old.id != new.id {
        bail!(
            "--previous-package {}: a package of {}, not {}",
            previous.display(),
            old.id,
            new.id
        );
    }
    if old.build >= new.build {
        bail!(
            "--previous-package {}: build {} is not older than {file}'s build {}",
            previous.display(),
            old.build,
            new.build
        );
    }
    if old_raw > limit || new_raw > limit {
        ui::warn(format!(
            "no patch from build {} for {file}: devices patch packages of at most {limit} bytes \
             uncompressed, these are {old_raw} and {new_raw}",
            old.build
        ));
        return Ok(None);
    }
    let base = nsh_updater::delta::package_base(old_bytes, limit)?;
    let result = nsh_updater::delta::package_base(new_bytes, limit)?;
    let mut patch = Vec::new();
    nsh_updater::delta::make(&base, &result, &mut patch)
        .with_context(|| format!("a patch from {}", previous.display()))?;
    if patch.len() as u64 * 10 > size * 9 {
        ui::plain(format!(
            "no patch from build {} for {file}: {} bytes, the package {size}",
            old.build,
            patch.len()
        ));
        return Ok(None);
    }
    // The base's identity tells apart earlier packages of one build
    // (rebuilt, or of another channel).
    let base_identity = nsh_updater::sha256(&base);
    let name = format!(
        "{file}.from-{}-{}.nshpatch",
        old.build,
        &base_identity[..12]
    );
    fs::create_dir_all(options.out)?;
    let path = options.out.join(&name);
    fs::write(&path, &patch)?;
    ui::done(format!(
        "wrote {} ({}% of the package)",
        ui::path(&path),
        (patch.len() as u64 * 100).div_ceil(size.max(1))
    ));
    let mut delta = nsh_updater::Delta::default();
    delta.from = old.version;
    delta.base = base_identity;
    delta.url = match options.base_url {
        Some(url) => format!("{}/{name}", url.trim_end_matches('/')),
        None => name,
    };
    delta.sha256 = nsh_updater::sha256(&patch);
    delta.size = patch.len() as u64;
    delta.result = nsh_updater::sha256(&result);
    Ok(Some(delta))
}

/// Unpacks an archive `nsh package` made into `into`; the app in it.
fn unpack(archive: &Path, into: &Path) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(into)?;
    let file = fs::File::open(archive).with_context(|| format!("open {}", archive.display()))?;
    if archive.extension().is_some_and(|e| e == "zip") {
        zip::ZipArchive::new(file)?.extract(into)?;
    } else {
        tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(into)?;
    }
    let mut apps = fs::read_dir(into)?
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with("._"))
        .map(|e| e.path())
        .collect::<Vec<_>>();
    match (apps.pop(), apps.is_empty()) {
        (Some(app), true) if app.is_dir() => Ok(app),
        _ => bail!("{}: expected one directory, the app", archive.display()),
    }
}

/// `--notes`: the default notes' text and the other languages' files, by
/// tag. Tagged ones need the default, the text for every other language.
/// The default notes, and the tagged ones' bytes by tag.
type Notes = (Option<String>, Vec<(String, Vec<u8>)>);

fn notes(args: &[String]) -> anyhow::Result<Notes> {
    let tag_is_good = |tag: &str| {
        !tag.is_empty()
            && tag
                .split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
    };
    let mut default = None;
    let mut tagged: Vec<(String, Vec<u8>)> = Vec::new();
    for arg in args {
        match arg.split_once('=') {
            Some((tag, file)) => {
                if !tag_is_good(tag) || file.is_empty() {
                    bail!(
                        "--notes {arg}: expected <file> or <tag>=<file>, such as zh-TW=CHANGES.zh-TW.md"
                    );
                }
                if tagged
                    .iter()
                    .any(|(have, _)| have.eq_ignore_ascii_case(tag))
                {
                    bail!("--notes: {tag} given twice");
                }
                let text =
                    fs::read_to_string(file).with_context(|| format!("--notes: read {file}"))?;
                tagged.push((tag.to_owned(), text.into_bytes()));
            }
            None => {
                if default.is_some() {
                    bail!("--notes: more than one file without a tag");
                }
                default =
                    Some(fs::read_to_string(arg).with_context(|| format!("--notes: read {arg}"))?);
            }
        }
    }
    if !tagged.is_empty() && default.is_none() {
        bail!("--notes <tag>=<file> needs --notes <file> too: the text every other language shows");
    }
    Ok((default, tagged))
}

/// Why a GitHub manifest without `--base-url` can break: its relative URLs
/// resolve next to `releases/latest/download/`, which follows the newest
/// release, so an update checked just before the next release is published
/// is then looked for in that release. `None`: nothing drifts.
fn drifting_urls(github: Option<&str>, base_url: Option<&str>) -> Option<String> {
    let repo = github.filter(|_| base_url.is_none())?;
    Some(format!(
        "the archives' URLs are relative to releases/latest/download/, which moves to each new release: \
         an update checked before the next release is published then fails to download. Pass \
         --base-url https://github.com/{repo}/releases/download/<tag> with this release's tag"
    ))
}

/// `nsh update-manifest`.
pub(crate) fn manifest(options: ManifestOptions<'_>) -> anyhow::Result<()> {
    let entry = crate::entry::resolve(&dunce::canonicalize(options.entry)?).with_context(|| {
        "nsh update-manifest reads the app's nsh.json (its \"updater\", \"id\", \"version\"): \
         run it in the app's directory, or pass the directory as ENTRY"
    })?;
    let config = crate::package::read_config(&entry)?;
    let (name, id) = crate::package::release_name_and_id(&entry, &config)?;
    let Some(runtime) = runtime_config(&config, &id)? else {
        bail!("nsh.json has no \"updater\"");
    };
    let version = version(&config);
    if let Some(warning) = drifting_urls(runtime.github.as_deref(), options.base_url) {
        ui::warn(warning);
    }
    let mut platforms = std::collections::BTreeMap::new();
    for archive in options.archives {
        let file = archive
            .file_name()
            .and_then(|f| f.to_str())
            .with_context(|| format!("{} has no file name", archive.display()))?;
        let Some(platform) = archive_platform(file, version) else {
            bail!(
                "{file}: expected <name>-{version}-<platform>.tar.gz, .zip or .apk, as `nsh package` names them"
            );
        };
        let bytes = fs::read(archive).with_context(|| format!("read {}", archive.display()))?;
        let url = match options.base_url {
            Some(base) => format!("{}/{file}", base.trim_end_matches('/')),
            None => file.to_owned(),
        };
        let mut asset = Asset::default();
        asset.url = url;
        asset.sha256 = Some(nsh_updater::sha256(&bytes));
        asset.size = Some(bytes.len() as u64);
        let is_apk = archive.extension().is_some_and(|e| e == "apk");
        if !is_apk {
            for previous in options.previous {
                let Some(from) = previous_version(previous, &name, &platform) else {
                    continue;
                };
                fs::create_dir_all(options.out)?;
                if let Some(delta) = write_delta(previous, &from, archive, &bytes, &options)? {
                    asset.deltas.push(delta);
                }
            }
        }
        platforms.insert(platform, asset);
    }
    for link in options.links {
        let Some((platform @ ("ios" | "android"), url)) = link.split_once('=') else {
            bail!("--link {link}: expected ios=<url> or android=<url>");
        };
        if platforms.contains_key(platform) {
            bail!(
                "--link {platform}={url}: conflicts with an archive already given for {platform}"
            );
        }
        let mut asset = Asset::default();
        asset.url = url.to_owned();
        platforms.insert(platform.to_owned(), asset);
    }
    let package = options
        .package
        .map(|path| -> anyhow::Result<_> {
            let mut asset = package_asset(path, &runtime, options.base_url)?;
            for previous in options.previous_packages {
                if let Some(delta) = write_package_delta(previous, path, &options)? {
                    asset.deltas.push(delta);
                }
            }
            Ok(asset)
        })
        .transpose()?;
    if options.archives.is_empty() && package.is_none() && options.links.is_empty() {
        bail!("nothing to describe: pass archives, --package or --link");
    }
    let (notes, tagged) = notes(options.notes)?;
    let mut localized_notes = std::collections::BTreeMap::new();
    let mut notes_files = Vec::new();
    for (tag, bytes) in tagged {
        let file = format!("notes.{tag}.md");
        let mut entry = nsh_updater::NotesFile::default();
        entry.url = match options.base_url {
            Some(base) => format!("{}/{file}", base.trim_end_matches('/')),
            None => file.clone(),
        };
        entry.sha256 = nsh_updater::sha256(&bytes);
        localized_notes.insert(tag, entry);
        notes_files.push((file, bytes));
    }
    let mut manifest = Manifest::default();
    manifest.id = id;
    manifest.version = version.to_owned();
    manifest.notes = notes;
    manifest.localized_notes = localized_notes;
    manifest.platforms = platforms;
    manifest.package = package;
    let bytes = serde_json::to_vec_pretty(&manifest)?;
    fs::create_dir_all(options.out)?;
    for (file, bytes) in &notes_files {
        let path = options.out.join(file);
        fs::write(&path, bytes)?;
        ui::done(format!("wrote {}", ui::path(&path)));
    }
    let path = options.out.join(MANIFEST);
    fs::write(&path, &bytes)?;
    ui::done(format!("wrote {}", ui::path(&path)));
    match (options.key, &runtime.public_key) {
        (Some(key), Some(public)) => {
            let secret =
                fs::read_to_string(key).with_context(|| format!("read {}", key.display()))?;
            let signature = nsh_updater::sign(&secret, &bytes)?;
            // Signed with the wrong key, every app would refuse the release.
            nsh_updater::verify(public, &bytes, signature.as_bytes())
                .context("--key is not the key of nsh.json's updater.publicKey")?;
            let path = options.out.join(SIGNATURE);
            fs::write(&path, format!("{signature}\n"))?;
            ui::done(format!("wrote {}", ui::path(&path)));
        }
        (None, Some(_)) => {
            bail!("nsh.json has updater.publicKey: pass --key, or apps refuse this manifest")
        }
        (Some(_), None) => bail!("--key without updater.publicKey in nsh.json: apps check nothing"),
        (None, None) => {}
    }
    Ok(())
}

/// The manifest's entry of the signed package at `path`: checked as the
/// app will (its roots in `nsh.json`, its id), so a release cannot offer a
/// package every app refuses.
fn package_asset(
    path: &Path,
    runtime: &Config,
    base_url: Option<&str>,
) -> anyhow::Result<PackageAsset> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let file = path
        .file_name()
        .and_then(|f| f.to_str())
        .with_context(|| format!("{} has no file name", path.display()))?;
    let header = nsh_package::verify_signature(&bytes)
        .with_context(|| format!("{file} is not a signed package"))?;
    let app = header.app();
    if app.id != runtime.id {
        bail!(
            "{file} is a package of {}, the app is {}",
            app.id,
            runtime.id
        );
    }
    let roots = runtime.package_roots();
    if roots.is_empty() && header.extension().is_some() {
        // Its hosts verify it with their `extensions.roots`, which its own
        // `nsh.json` may repeat as `updater.packages.roots` to be checked here.
        ui::warn(format!(
            "{file} is an extension: the roots in its hosts' extensions.roots must certify its \
             key (list them as this nsh.json's updater.packages.roots to check it here)"
        ));
    } else if roots.is_empty() {
        ui::warn(
            "nsh.json has no updater.packages.roots: apps of this build run no packages, newer \
             ones will",
        );
    } else {
        let mut trust = nsh_package::TrustStore::new();
        for root in roots {
            trust.add_root(nsh_package::PublicKey::from_base64(root)?);
        }
        trust.verify(&bytes, "").with_context(|| {
            format!("{file}: the app's roots (updater.packages.roots) refuse it")
        })?;
    }
    let mut asset = PackageAsset::default();
    asset.version = app.version.clone();
    asset.build = app.build;
    asset.url = match base_url {
        Some(base) => format!("{}/{file}", base.trim_end_matches('/')),
        None => file.to_owned(),
    };
    asset.sha256 = nsh_updater::sha256(&bytes);
    asset.size = Some(bytes.len() as u64);
    asset.min_runtime = header.min_runtime().to_owned();
    // Its other requirements of a host, so a client (and any service that
    // distributes it) offers it only to hosts that run it.
    let requirements = header.requirements();
    asset.requires = requirements.requires;
    asset.parts = requirements.parts;
    Ok(asset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_keeps_the_channels_nsh_json_names() {
        let key = "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w=";
        let config = |channels: &str| -> AppConfig {
            serde_json::from_str(&format!(
                r#"{{ "version": "1.2.0", "updater": {{ "url": "https://x.dev/latest.json",
                    "channels": {channels}, "publicKey": "{key}" }} }}"#
            ))
            .unwrap()
        };
        let runtime = runtime_config(
            &config(r#"{ "beta": "https://x.dev/beta/latest.json" }"#),
            "dev.app",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            runtime.channel("beta").unwrap().manifest_url(),
            "https://x.dev/beta/latest.json"
        );
        // Checked as `url` is, when the app is packaged.
        assert!(
            runtime_config(
                &config(r#"{ "beta": "http://x.dev/beta/latest.json" }"#),
                "dev.app"
            )
            .is_err()
        );
    }

    #[test]
    fn archives_name_their_platform() {
        assert_eq!(
            archive_platform("My-App-1.2.0-linux-x86_64.tar.gz", "1.2.0").as_deref(),
            Some("linux-x86_64")
        );
        assert_eq!(
            archive_platform("App-1.2.0-windows-aarch64.zip", "1.2.0").as_deref(),
            Some("windows-aarch64")
        );
        assert_eq!(
            archive_platform("App-1.2.0-android-aarch64.apk", "1.2.0").as_deref(),
            Some("android-aarch64")
        );
        assert_eq!(
            archive_platform("App-1.2.0-android.apk", "1.2.0").as_deref(),
            Some("android")
        );
        assert_eq!(
            archive_platform("App-1.1.0-linux-x86_64.tar.gz", "1.2.0"),
            None
        );
        assert_eq!(archive_platform("App-1.2.0-linux.dmg", "1.2.0"), None);
    }

    #[test]
    fn android_update_platforms_maps_each_contained_abi_without_wildcarding_omitted_abis() {
        assert_eq!(
            android_update_platforms(&["arm64-v8a".to_owned()]),
            ["android-aarch64"]
        );
        assert_eq!(
            android_update_platforms(&["armeabi-v7a".to_owned()]),
            ["android-arm"]
        );
        assert_eq!(
            android_update_platforms(&["x86_64".to_owned()]),
            ["android-x86_64"]
        );
        // Default phone APK (`arm64-v8a` + `armeabi-v7a`) emits per-ABI keys,
        // never `"android"` (so `x86_64` is never offered an ARM-only APK).
        assert_eq!(
            android_update_platforms(&["arm64-v8a".to_owned(), "armeabi-v7a".to_owned()]),
            ["android-aarch64", "android-arm"]
        );
        assert_eq!(
            android_update_platforms(&[
                "x86_64".to_owned(),
                "arm64-v8a".to_owned(),
                "armeabi-v7a".to_owned(),
                "arm64-v8a".to_owned(),
            ]),
            ["android-aarch64", "android-arm", "android-x86_64"]
        );
        assert!(android_update_platforms(&[]).is_empty());
    }

    #[test]
    fn has_app_updater_distinguishes_app_feeds_from_ota_only_configs() {
        let none: AppConfig = serde_json::from_str(r#"{ "version": "1.0.0" }"#).unwrap();
        assert!(!has_app_updater(&none));

        let ota_only: AppConfig = serde_json::from_str(
            r#"{
                "version": "1.0.0",
                "updater": {
                    "publicKey": "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w=",
                    "packages": {
                        "roots": ["iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w="],
                        "source": "runtime"
                    }
                }
            }"#,
        )
        .unwrap();
        assert!(!has_app_updater(&ota_only));

        let github: AppConfig = serde_json::from_str(
            r#"{ "version": "1.0.0", "updater": { "github": "owner/repo" } }"#,
        )
        .unwrap();
        assert!(has_app_updater(&github));

        let runtime: AppConfig = serde_json::from_str(
            r#"{
                "version": "1.0.0",
                "updater": {
                    "source": "runtime",
                    "publicKey": "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w="
                }
            }"#,
        )
        .unwrap();
        assert!(has_app_updater(&runtime));
    }

    #[test]
    fn copy_archive_and_manifest_support_android_apks() {
        let dir = std::env::temp_dir().join(format!("nsh-updater-apk-cli-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("App.tsx"), "export default () => null;").unwrap();
        fs::write(
            dir.join("nsh.json"),
            r#"{ "id": "com.example.app", "name": "My App", "version": "1.3.0", "updater": { "github": "owner/repo" } }"#,
        )
        .unwrap();
        let config: AppConfig =
            serde_json::from_str(&fs::read_to_string(dir.join("nsh.json")).unwrap()).unwrap();
        let built_apk = dir.join("My App.apk");
        let apk_bytes = b"PK\x03\x04fake-apk-payload";
        fs::write(&built_apk, apk_bytes).unwrap();

        let mut archives = Vec::new();
        for platform in
            android_update_platforms(&["arm64-v8a".to_owned(), "armeabi-v7a".to_owned()])
        {
            copy_archive(&config, "My App", platform, &built_apk, &dir).unwrap();
            let release_apk = dir.join(format!("My-App-1.3.0-{platform}.apk"));
            assert!(release_apk.is_file());
            archives.push(release_apk);
        }

        let out = dir.join("out");
        manifest(ManifestOptions {
            archives: &archives,
            package: None,
            entry: &dir,
            key: None,
            notes: &[],
            links: &[
                "android=https://play.google.com/store/apps/details?id=com.example.app".to_owned(),
            ],
            previous: &[],
            previous_packages: &[],
            base_url: Some("https://github.com/owner/repo/releases/download/v1.3.0"),
            out: &out,
        })
        .unwrap();
        let written: Manifest =
            serde_json::from_slice(&fs::read(out.join(MANIFEST)).unwrap()).unwrap();
        let arm64 = written.platforms.get("android-aarch64").unwrap();
        assert_eq!(
            arm64.url,
            "https://github.com/owner/repo/releases/download/v1.3.0/My-App-1.3.0-android-aarch64.apk"
        );
        assert_eq!(
            arm64.sha256.as_deref(),
            Some(nsh_updater::sha256(apk_bytes).as_str())
        );
        assert_eq!(arm64.size, Some(apk_bytes.len() as u64));
        assert!(written.platforms.contains_key("android-arm"));
        assert!(!written.platforms.contains_key("android-x86_64"));
        assert_eq!(
            written.platforms.get("android").unwrap().url,
            "https://play.google.com/store/apps/details?id=com.example.app"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A package of `id` signed by a release key `root` certifies, in `dir`.
    fn signed_package(dir: &Path, root: &nsh_package::SecretKey, id: &str) -> PathBuf {
        needy_package(dir, root, id, nsh_package::Requirements::new("0.1.0"))
    }

    /// [`signed_package`] needing `needs` of its host.
    fn needy_package(
        dir: &Path,
        root: &nsh_package::SecretKey,
        id: &str,
        needs: nsh_package::Requirements,
    ) -> PathBuf {
        let release = nsh_package::SecretKey::generate().unwrap();
        let cert = nsh_package::certify(root, &release.public(), &["*".into()], 0, u64::MAX);
        let mut contents = nsh_package::Contents::new(
            nsh_package::App {
                id: id.into(),
                name: "App".into(),
                version: "1.2.1".into(),
                build: 7,
            },
            "1",
        );
        if let Some(min_runtime) = needs.min_runtime {
            contents = contents.min_runtime(min_runtime);
        }
        for (name, requirement) in needs.requires {
            contents = contents.require(name, requirement);
        }
        for part in needs.parts {
            contents = contents.part(part);
        }
        let bytes = nsh_package::build(&contents, &release, &cert).unwrap();
        let path = dir.join(format!("{id}-7.nshpkg"));
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn previous_archives_name_their_version() {
        let version = |file: &str| previous_version(Path::new(file), "My App", "linux-x86_64");
        assert_eq!(
            version("My-App-1.2.0-linux-x86_64.tar.gz").as_deref(),
            Some("1.2.0")
        );
        assert_eq!(
            version("My-App-1.2.0-beta.1-linux-x86_64.zip").as_deref(),
            Some("1.2.0-beta.1")
        );
        assert_eq!(version("My-App-1.2.0-windows-x86_64.zip"), None);
        assert_eq!(version("Other-1.2.0-linux-x86_64.tar.gz"), None);
    }

    #[test]
    fn a_patch_from_the_previous_archive_rebuilds_the_new_one() {
        let dir = std::env::temp_dir().join(format!("nsh-updater-delta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let big: Vec<u8> = (0..300_000u32)
            .flat_map(|i| i.wrapping_mul(2_654_435_761).to_le_bytes())
            .collect();
        let archive = |version: &str, main: &[u8]| {
            let app = dir.join(version).join("App");
            fs::create_dir_all(app.join("assets")).unwrap();
            fs::write(app.join("app"), main).unwrap();
            fs::write(app.join("assets/version.txt"), version).unwrap();
            let path = dir.join(format!("App-{version}-linux-x86_64.tar.gz"));
            let gz = flate2::write::GzEncoder::new(
                fs::File::create(&path).unwrap(),
                flate2::Compression::default(),
            );
            let mut tar = tar::Builder::new(gz);
            tar.append_dir_all("App", &app).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
            (app, path)
        };
        let (old_app, old) = archive("1.0.0", &big);
        let mut newer = big.clone();
        newer[5000..5004].copy_from_slice(b"NEW!");
        let (_, new) = archive("1.1.0", &newer);
        let bytes = fs::read(&new).unwrap();
        let out = dir.join("out");
        let options = ManifestOptions {
            archives: &[],
            package: None,
            entry: &dir,
            key: None,
            notes: &[],
            links: &[],
            previous: &[],
            previous_packages: &[],
            base_url: Some("https://x.dev/r"),
            out: &out,
        };
        let delta = write_delta(&old, "1.0.0", &new, &bytes, &options)
            .unwrap()
            .expect("a patch");
        assert_eq!(delta.from, "1.0.0");
        assert_eq!(
            delta.url,
            "https://x.dev/r/App-1.1.0-linux-x86_64.from-1.0.0.patch"
        );
        let patch = fs::read(out.join("App-1.1.0-linux-x86_64.from-1.0.0.patch")).unwrap();
        assert_eq!(patch.len() as u64, delta.size);
        assert!(
            patch.len() * 10 < bytes.len(),
            "patch {} of {}",
            patch.len(),
            bytes.len()
        );

        // The installed old app is the reference; the result is the new
        // archive's tar.
        let mut base = Vec::new();
        assert_eq!(
            nsh_updater::delta::base(&old_app, &mut base).unwrap(),
            delta.base
        );
        let mut result = Vec::new();
        nsh_updater::delta::apply(&base, &patch[..], &mut result, &delta.result).unwrap();
        let mut tar = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&bytes[..]), &mut tar)
            .unwrap();
        assert_eq!(result, tar);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_package_keeps_a_shared_runtime_source() {
        let key = "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w=";
        let config: AppConfig = serde_json::from_str(&format!(
            r#"{{"version":"1.2.0","updater":{{"publicKey":"{key}","source":"runtime",
                "allowHttp":true,"packages":{{"roots":["{key}"]}}}}}}"#
        ))
        .unwrap();
        let runtime = runtime_config(&config, "dev.app").unwrap().unwrap();
        let bytes = serde_json::to_vec(&runtime).unwrap();
        let shipped = Config::parse(&bytes).unwrap();
        assert!(!shipped.has_source() && !shipped.runtime_packages());
        let url = "http://10.0.0.2/latest.json";
        assert!(shipped.app_feed(url).is_ok());
        assert!(shipped.package_feed(url).is_ok());
    }

    #[test]
    fn the_package_keeps_the_extension_api_and_roots() {
        let key = "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w=";
        let config = |extensions: &str| -> AppConfig {
            serde_json::from_str(&format!(
                r#"{{ "version": "1.2.0", "updater": {{ "github": "owner/repo" }},
                    "extensions": {extensions} }}"#
            ))
            .unwrap()
        };
        let runtime = runtime_config(
            &config(&format!(r#"{{ "api": "1.4", "roots": [" {key}\n"] }}"#)),
            "dev.app",
        )
        .unwrap()
        .unwrap();
        let shipped = Config::parse(&serde_json::to_vec(&runtime).unwrap()).unwrap();
        let extensions = shipped.extensions.as_ref().unwrap();
        assert_eq!(extensions.api, nsh_package::ApiVersion::new(1, 4));
        assert_eq!(shipped.extension_roots(), [key]);
        assert!(!shipped.runtime_extensions());
        assert_eq!(
            extension_api(&config(&format!(
                r#"{{ "api": "2.0", "roots": ["{key}"] }}"#
            )))
            .unwrap(),
            Some(nsh_package::ApiVersion::new(2, 0))
        );
        // An API that is not MAJOR.MINOR, a root that is not a key, none.
        for bad in [
            format!(r#"{{ "api": "1", "roots": ["{key}"] }}"#),
            r#"{ "api": "1.4", "roots": ["nope"] }"#.to_owned(),
            r#"{ "api": "1.4", "roots": [] }"#.to_owned(),
        ] {
            assert!(runtime_config(&config(&bad), "dev.app").is_err(), "{bad}");
        }
        // An unknown key is warned of, as `packages`' are.
        let (read, ignored) = crate::package::parse_config(&format!(
            r#"{{ "extensions": {{ "api": "1.4", "roots": ["{key}"], "root": "x" }} }}"#
        ))
        .unwrap();
        assert_eq!(read.extensions.unwrap().api, "1.4");
        assert!(
            ignored.iter().any(|i| i.contains("extensions.root")),
            "{ignored:?}"
        );
    }

    /// A release key whose seed is `[1; 32]`, so a test can sign a package
    /// again as a newer `nsh` would ([`with_newer_kind`]).
    const RELEASE: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

    /// `package` (format 2, signed with [`RELEASE`]) as an `nsh` newer than
    /// this one writes it: its last file of a kind this one does not know;
    /// compressed.
    fn with_newer_kind(package: &[u8]) -> Vec<u8> {
        use ed25519_dalek::Signer as _;
        use sha2::Digest as _;
        let raw = nsh_package::decompress(package).unwrap();
        // Magic, format, flags, then the header's length and the header.
        let len = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
        let mut header: serde_json::Value = serde_json::from_slice(&raw[12..12 + len]).unwrap();
        let files = header["files"].as_array_mut().unwrap();
        files.last_mut().unwrap()["kind"] = "newerKind".into();
        let header = serde_json::to_vec(&header).unwrap();
        let mut out = raw[..8].to_vec();
        out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(&raw[12 + len..raw.len() - 64]);
        // Format 2's signature: over its context and the SHA-256 of the raw
        // encoding before the signature.
        let mut message = b"nsh-package-v2\0".to_vec();
        message.extend_from_slice(&sha2::Sha256::digest(&out));
        let key = ed25519_dalek::SigningKey::from_bytes(&[1; 32]);
        out.extend_from_slice(&key.sign(&message).to_bytes());
        nsh_package::compress(&out).unwrap()
    }

    #[test]
    fn a_patch_from_an_earlier_package_rebuilds_the_new_one() {
        let dir = std::env::temp_dir().join(format!("nsh-package-delta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let root = nsh_package::SecretKey::generate().unwrap();
        let release = nsh_package::SecretKey::from_base64(RELEASE).unwrap();
        let cert = nsh_package::certify(&root, &release.public(), &["*".into()], 0, u64::MAX);
        let bundle = |edit: &str| {
            (0..20_000)
                .map(|i| {
                    format!(
                        "export const label{i} = \"item {i}: {}\";\n",
                        i * 7919 % 1013
                    )
                })
                .collect::<String>()
                + edit
        };
        // Format 1 (an older runtime's) or format 2, compressed.
        let write = |id: &str, build: u64, source: String, format_2: bool| {
            let contents = nsh_package::Contents::new(
                nsh_package::App {
                    id: id.into(),
                    name: "App".into(),
                    version: format!("1.2.{build}"),
                    build,
                },
                source,
            )
            .min_runtime("0.1.0");
            let bytes = match format_2 {
                true => nsh_package::build_format_2(&contents, &release, &cert),
                false => nsh_package::build(&contents, &release, &cert),
            };
            let path = dir.join(format!("{id}-{build}.nshpkg"));
            fs::write(&path, bytes.unwrap()).unwrap();
            path
        };
        let older = write("com.example.app", 3, bundle(""), false);
        let old = write("com.example.app", 4, bundle("export const a = 1;\n"), true);
        let new = write("com.example.app", 5, bundle("export const b = 2;\n"), true);
        let new_bytes = fs::read(&new).unwrap();
        let out = dir.join("out");
        let options = ManifestOptions {
            archives: &[],
            package: Some(&new),
            entry: &dir,
            key: None,
            notes: &[],
            links: &[],
            previous: &[],
            previous_packages: &[],
            base_url: Some("https://x.dev/r"),
            out: &out,
        };
        let mut names = Vec::new();
        for (previous, build) in [(&older, 3), (&old, 4)] {
            let delta = write_package_delta(previous, &new, &options)
                .unwrap()
                .expect("a patch");
            assert_eq!(delta.from, format!("1.2.{build}"));
            let name = format!(
                "com.example.app-5.nshpkg.from-{build}-{}.nshpatch",
                &delta.base[..12]
            );
            assert_eq!(delta.url, format!("https://x.dev/r/{name}"));
            let patch = fs::read(out.join(&name)).unwrap();
            assert_eq!(patch.len() as u64, delta.size);
            assert_eq!(nsh_updater::sha256(&patch), delta.sha256);
            assert!(patch.len() * 10 < new_bytes.len(), "patch {}", patch.len());
            // From the earlier package's raw encoding to the new one's: their
            // identities.
            let previous = fs::read(previous).unwrap();
            assert_eq!(delta.base, nsh_package::identity(&previous).unwrap());
            assert_eq!(delta.result, nsh_package::identity(&new_bytes).unwrap());
            let base = nsh_package::decompress(&previous).unwrap();
            let mut result = Vec::new();
            nsh_updater::delta::apply(&base, &patch[..], &mut result, &delta.result).unwrap();
            assert_eq!(result, nsh_package::decompress(&new_bytes).unwrap());
            names.push(name);
        }
        // Another package of build 4 (rebuilt) gets a patch of its own.
        fs::rename(&old, dir.join("first-4.nshpkg")).unwrap();
        let rebuilt = write("com.example.app", 4, bundle("export const a = 9;\n"), true);
        let delta = write_package_delta(&rebuilt, &new, &options)
            .unwrap()
            .expect("a patch");
        assert!(!names.iter().any(|name| delta.url.ends_with(name.as_str())));
        for name in &names {
            assert!(out.join(name).exists(), "{name}");
        }
        // Packages larger than devices patch get no patch.
        let raw = |path: &Path| {
            nsh_package::decompress(&fs::read(path).unwrap())
                .unwrap()
                .len()
        };
        let (old_raw, new_raw) = (raw(&rebuilt) as u64, raw(&new) as u64);
        assert!(
            write_package_delta_within(&rebuilt, &new, &options, old_raw.min(new_raw) - 1)
                .unwrap()
                .is_none()
        );
        assert!(
            write_package_delta_within(&rebuilt, &new, &options, old_raw.max(new_raw))
                .unwrap()
                .is_some()
        );
        // A package of a newer `nsh`, with a file kind this one does not
        // know, is patched from as any other, and skipped over the limit.
        let newer = dir.join("newer-4.nshpkg");
        fs::write(&newer, with_newer_kind(&fs::read(&rebuilt).unwrap())).unwrap();
        let delta = write_package_delta(&newer, &new, &options)
            .unwrap()
            .expect("a patch");
        let newer_bytes = fs::read(&newer).unwrap();
        assert_eq!(delta.base, nsh_package::identity(&newer_bytes).unwrap());
        assert_eq!(delta.result, nsh_package::identity(&new_bytes).unwrap());
        assert!(
            write_package_delta_within(&newer, &new, &options, raw(&newer) as u64 - 1)
                .unwrap()
                .is_none()
        );
        // A patch that saves little is not written.
        let unrelated: String = (0..60_000u64)
            .map(|i| format!("{:016x}", i.wrapping_mul(0x9e37_79b9_7f4a_7c15)))
            .collect();
        let far = write("com.example.app", 2, unrelated, true);
        let renewed = write("com.example.app", 6, bundle("export const c = 3;\n"), true);
        assert!(
            write_package_delta(&far, &renewed, &options)
                .unwrap()
                .is_none()
        );
        let written = fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        assert!(
            !written
                .iter()
                .any(|name| name.starts_with("com.example.app-6.nshpkg.from-2-")),
            "{written:?}"
        );
        // Another app's package, or one not older, is refused.
        let other = write("com.example.other", 1, bundle(""), true);
        assert!(write_package_delta(&other, &new, &options).is_err());
        assert!(write_package_delta(&renewed, &new, &options).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// `nsh update-manifest --package` of an extension, run in the
    /// extension's directory: the manifest offers it by its own id.
    #[test]
    fn manifests_offer_an_extension() {
        let dir = std::env::temp_dir().join(format!("nsh-updater-ext-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let root = nsh_package::SecretKey::generate().unwrap();
        let release = nsh_package::SecretKey::generate().unwrap();
        let cert = nsh_package::certify(&root, &release.public(), &["*".into()], 0, u64::MAX);
        let contents = nsh_package::Contents::new(
            nsh_package::App {
                id: "com.example.app.tools".into(),
                name: "Tools".into(),
                version: "1.0.0".into(),
                build: 2,
            },
            "export default () => {}",
        )
        .min_runtime("0.1.0")
        .extension(nsh_package::Extension::new(
            "com.example.app",
            nsh_package::ApiVersion::new(1, 2),
        ));
        let path = dir.join("tools-2.nshpkg");
        fs::write(
            &path,
            nsh_package::build(&contents, &release, &cert).unwrap(),
        )
        .unwrap();
        let mut runtime = Config::default();
        runtime.id = "com.example.app.tools".into();
        runtime.version = "1.0.0".into();
        runtime.github = Some("owner/repo".into());
        let asset = package_asset(&path, &runtime, None).unwrap();
        assert_eq!((asset.version.as_str(), asset.build), ("1.0.0", 2));
        let mut packages = Packages::default();
        packages.roots = vec![root.public().to_base64()];
        runtime.packages = Some(packages);
        assert!(package_asset(&path, &runtime, None).is_ok());
        // Its host's manifest does not offer it.
        runtime.id = "com.example.app".into();
        assert!(package_asset(&path, &runtime, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// `nsh package` ships the extensions in `extensions/` that the app
    /// would install: its own, signed under its extension roots, for an API
    /// it offers.
    #[test]
    fn apps_ship_the_extensions_they_run() {
        let dir = std::env::temp_dir().join(format!("nsh-updater-shipped-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(SHIPPED_EXTENSIONS)).unwrap();
        let root = nsh_package::SecretKey::generate().unwrap();
        let release = nsh_package::SecretKey::generate().unwrap();
        let cert = nsh_package::certify(&root, &release.public(), &["*".into()], 0, u64::MAX);
        let write = |name: &str, host: &str, api: (u32, u32)| {
            let contents = nsh_package::Contents::new(
                nsh_package::App {
                    id: "com.example.app.tools".into(),
                    name: "Tools".into(),
                    version: "1.0.0".into(),
                    build: 1,
                },
                "export default () => {}",
            )
            .extension(nsh_package::Extension::new(
                host,
                nsh_package::ApiVersion::new(api.0, api.1),
            ));
            let path = dir.join(SHIPPED_EXTENSIONS).join(name);
            fs::write(
                &path,
                nsh_package::build(&contents, &release, &cert).unwrap(),
            )
            .unwrap();
            path
        };
        let mut runtime = Config::default();
        runtime.id = "com.example.app".into();
        let mut extensions = Extensions::default();
        extensions.api = nsh_package::ApiVersion::new(1, 4);
        extensions.roots = vec![root.public().to_base64()];
        runtime.extensions = Some(extensions);

        let tools = write("tools.nshpkg", "com.example.app", (1, 2));
        assert_eq!(shipped_extensions(&dir, &runtime).unwrap(), [tools]);
        // Another host's, an API the app does not offer, other roots.
        let other = write("other.nshpkg", "com.example.other", (1, 2));
        assert!(shipped_extensions(&dir, &runtime).is_err());
        fs::remove_file(other).unwrap();
        let newer = write("newer.nshpkg", "com.example.app", (1, 5));
        assert!(shipped_extensions(&dir, &runtime).is_err());
        fs::remove_file(newer).unwrap();
        runtime.extensions.as_mut().unwrap().roots = vec![
            nsh_package::SecretKey::generate()
                .unwrap()
                .public()
                .to_base64(),
        ];
        assert!(shipped_extensions(&dir, &runtime).is_err());
        runtime.extensions = None;
        assert!(shipped_extensions(&dir, &runtime).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_package_keeps_a_runtime_package_source() {
        let key = "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w=";
        let config = |packages: &str| -> serde_json::Result<AppConfig> {
            serde_json::from_str(&format!(
                r#"{{ "version": "1.2.0", "updater": {{ "publicKey": "{key}",
                    "packages": {{ "roots": ["{key}"], {packages} }} }} }}"#
            ))
        };
        let runtime = runtime_config(
            &config(r#""source": "runtime", "allowHttp": true"#).unwrap(),
            "dev.app",
        )
        .unwrap()
        .unwrap();
        assert!(runtime.runtime_packages() && !runtime.has_source());
        assert!(runtime.package_feed("http://10.0.0.2/latest.json").is_ok());
        // HTTP without a runtime source, and sources it does not know.
        let fixed = config(r#""allowHttp": true"#).unwrap();
        assert!(runtime_config(&fixed, "dev.app").is_err());
        assert!(config(r#""source": "anywhere""#).is_err());
    }

    #[test]
    fn manifests_offer_a_package_the_app_trusts() {
        let dir = std::env::temp_dir().join(format!("nsh-updater-package-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let root = nsh_package::SecretKey::generate().unwrap();
        let mut runtime = Config::default();
        runtime.id = "com.example.app".into();
        runtime.version = "1.2.0".into();
        runtime.github = Some("owner/repo".into());
        let mut packages = Packages::default();
        packages.roots = vec![root.public().to_base64()];
        runtime.packages = Some(packages);
        let path = signed_package(&dir, &root, "com.example.app");

        let asset = package_asset(&path, &runtime, None).unwrap();
        assert_eq!((asset.version.as_str(), asset.build), ("1.2.1", 7));
        assert_eq!(asset.url, "com.example.app-7.nshpkg");
        assert_eq!(asset.min_runtime, "0.1.0");
        assert_eq!(asset.sha256, nsh_updater::sha256(&fs::read(&path).unwrap()));
        assert_eq!(asset.size, Some(fs::metadata(&path).unwrap().len()));
        let hosted = package_asset(&path, &runtime, Some("https://x.dev/r/")).unwrap();
        assert_eq!(hosted.url, "https://x.dev/r/com.example.app-7.nshpkg");
        let mut manifest = Manifest::default();
        manifest.package = Some(asset);
        let json = serde_json::to_value(&manifest).unwrap();
        assert_eq!(json["package"]["minRuntime"], "0.1.0");
        // A package that needs no nshm and no parts says nothing of them.
        assert!(json["package"].get("requires").is_none(), "{json}");
        assert!(json["package"].get("parts").is_none(), "{json}");
        assert_eq!(json["platforms"], serde_json::json!({}));

        // Another app's, signed under another root, tampered with.
        let other = signed_package(&dir, &root, "com.example.other");
        assert!(package_asset(&other, &runtime, None).is_err());
        let stranger = nsh_package::SecretKey::generate().unwrap();
        let untrusted = signed_package(&dir, &stranger, "com.example.app");
        assert!(package_asset(&untrusted, &runtime, None).is_err());
        let mut bytes = fs::read(&path).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert!(package_asset(&path, &runtime, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// The manifest's entry states what the package needs of its host, as
    /// its header does.
    #[test]
    fn manifests_carry_what_a_package_needs() {
        let dir = std::env::temp_dir().join(format!("nsh-updater-needs-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let root = nsh_package::SecretKey::generate().unwrap();
        let mut runtime = Config::default();
        runtime.id = "com.example.app".into();
        runtime.version = "1.2.0".into();
        runtime.github = Some("owner/repo".into());
        let mut packages = Packages::default();
        packages.roots = vec![root.public().to_base64()];
        runtime.packages = Some(packages);
        let needs = nsh_package::Requirements::new("0.2.0")
            .require("acme-ui", nsh_package::NshmRequirement::new("0.3.0"))
            .require(
                "acme-charts",
                nsh_package::NshmRequirement::new("1.1.0").optional(true),
            )
            .part("plot");
        let path = needy_package(&dir, &root, "com.example.app", needs.clone());

        let asset = package_asset(&path, &runtime, None).unwrap();
        assert_eq!(asset.requirements(), needs);
        let mut manifest = Manifest::default();
        manifest.package = Some(asset);
        let json = serde_json::to_value(&manifest).unwrap();
        assert_eq!(
            json["package"]["requires"],
            serde_json::json!({
                "acme-charts": { "version": "1.1.0", "optional": true },
                "acme-ui": { "version": "0.3.0" },
            })
        );
        assert_eq!(json["package"]["parts"], serde_json::json!(["plot"]));
        assert_eq!(json["package"]["minRuntime"], "0.2.0");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_github_manifest_without_a_base_url_warns() {
        let warning = drifting_urls(Some("owner/repo"), None).unwrap();
        assert!(
            warning.contains("--base-url https://github.com/owner/repo/releases/download/<tag>")
        );
        assert!(drifting_urls(Some("owner/repo"), Some("https://x.dev/r")).is_none());
        assert!(drifting_urls(None, None).is_none());
    }

    #[test]
    fn notes_take_a_default_and_tagged_files() {
        let dir = std::env::temp_dir().join(format!("nsh-updater-notes-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("CHANGES.zh-TW.md");
        fs::write(&file, "修復").unwrap();
        let path = file.display().to_string();
        let arg = |tag: &str| format!("{tag}={path}");

        let (default, tagged) = notes(&[path.clone(), arg("zh-TW"), arg("en")]).unwrap();
        assert_eq!(default.as_deref(), Some("修復"));
        assert_eq!(tagged[0], ("zh-TW".to_owned(), "修復".as_bytes().to_vec()));
        assert_eq!(tagged.len(), 2);
        assert_eq!(notes(&[]).unwrap(), (None, vec![]));
        // Tagged without the default, a bad tag or file, a tag twice, two defaults.
        assert!(notes(&[arg("en")]).is_err());
        for bad in [arg("zh_TW"), arg("en-"), "en=".to_owned()] {
            assert!(notes(&[path.clone(), bad.clone()]).is_err(), "{bad}");
        }
        assert!(
            notes(&[
                path.clone(),
                format!("en={}", dir.join("missing").display())
            ])
            .is_err()
        );
        assert!(notes(&[path.clone(), arg("en"), arg("EN")]).is_err());
        assert!(notes(&[path.clone(), path.clone()]).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_names_are_safe_in_urls() {
        let name = archive_name("My App", "1.2.0", "zip");
        assert!(name.starts_with("My-App-1.2.0-"), "{name}");
        assert_eq!(
            archive_platform(&name, "1.2.0").as_deref(),
            Some(nsh_updater::platform().as_str())
        );
    }

    /// `com.apple.provenance` is on all a Mac writes, so without this every
    /// archive has them, `tar -t` hiding them.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_archives_hold_no_apple_double_files() {
        let dir = std::env::temp_dir().join(format!("nsh-updater-archive-{}", std::process::id()));
        let contents = dir.join("App.app/Contents");
        fs::create_dir_all(&contents).unwrap();
        let file = contents.join("Info.plist");
        fs::write(&file, "x").unwrap();
        let status = Command::new("/usr/bin/xattr")
            .args(["-w", "dev.nsh.test", "1"])
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        let config: AppConfig =
            serde_json::from_str(r#"{ "version": "1.2.0", "updater": {} }"#).unwrap();

        // A universal app: the archive of both processors.
        let platforms = ["macos-aarch64".to_owned(), "macos-x86_64".to_owned()];
        archive_macos_app(&config, "App", &dir.join("App.app"), &dir, &platforms).unwrap();

        let intel = dir.join("App-1.2.0-macos-x86_64.tar.gz");
        assert_eq!(
            archive_platform("App-1.2.0-macos-x86_64.tar.gz", "1.2.0").as_deref(),
            Some("macos-x86_64")
        );
        let archive = dir.join("App-1.2.0-macos-aarch64.tar.gz");
        assert_eq!(fs::read(&intel).unwrap(), fs::read(&archive).unwrap());
        let gz = flate2::read::GzDecoder::new(fs::File::open(archive).unwrap());
        let mut tar = tar::Archive::new(gz);
        let names: Vec<String> = tar
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
            .collect();
        let _ = fs::remove_dir_all(&dir);
        assert!(names.iter().any(|n| n.ends_with("Info.plist")), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("._")), "{names:?}");
    }
}
