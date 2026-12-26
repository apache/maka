//! Self-update of packaged nsh apps (`docs/dev/updater.md`).
//!
//! An app publishes a manifest, `latest.json`: a version and an asset per
//! `<os>-<arch>`. It comes from GitHub Releases
//! (`releases/latest/download/latest.json`, which needs no API call, so no
//! rate limit, and skips drafts and prereleases) or from any host serving
//! the same files. [`Config`] says where, [`Config::check`] decides from the
//! manifest's bytes whether there is a newer version, [`Download`] checks
//! the asset as it arrives and [`install`] replaces the installed app.
//!
//! A manifest may also offer a signed package (`.nshpkg`) of the app's TSX
//! ([`PackageAsset`]): an app whose `nsh.json` trusts package roots
//! ([`Packages`]) runs a newer build of its code without a new app
//! ([`Config::check_package`]; verifying and running it is
//! `nsh-engine`'s `updates`). Its entry states what it needs of the host as
//! its header does (minimum runtime, nshm, runtime parts), so the client and
//! any service distributing packages decide with the same
//! [`HostProfile::check`] which hosts it runs on.
//!
//! No network here: the caller brings the bytes (the JS module `nsh/updater`
//! over the platform's HTTP stack, or a Rust app over its own), and no UI.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
pub use nsh_package::{HostProfile, LinkedNshm, NshmRequirement, Requirements, Unmet, Unsatisfied};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

#[cfg(any(
    all(target_os = "linux", not(target_env = "ohos")),
    target_os = "macos",
    windows
))]
pub mod install;

/// Internal Android APK validation, digest-verified staging, and stale-file
/// pruning used by `nsh-core`.
#[doc(hidden)]
pub mod apk;

pub mod delta;

/// The name of the manifest, next to the release's assets.
pub const MANIFEST: &str = "latest.json";
/// The name of the manifest's detached signature.
pub const SIGNATURE: &str = "latest.json.sig";
/// The package's file holding the [`Config`], an asset of the app.
pub const CONFIG_ASSET: &str = "nsh-updater.json";
/// Keeps a signature over a manifest from being valid as any other signed
/// thing made with the same key (`nsh keygen`'s keys sign packages too).
const CONTEXT: &[u8] = b"nsh-updater-manifest\0";

/// Why an update cannot go on. Messages are for people.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The configuration is wrong.
    #[error("update configuration: {0}")]
    Config(String),
    /// The manifest is malformed, unsigned or for another app.
    #[error("update manifest: {0}")]
    Manifest(String),
    /// The download is not what the manifest says.
    #[error("update download: {0}")]
    Download(String),
    /// The downloaded app cannot replace this one.
    #[error("update install: {0}")]
    Install(String),
    /// The file system refused.
    #[error("update: {0}")]
    Io(#[from] std::io::Error),
}

/// Where an app finds its updates, and what it is now: `nsh.json`'s
/// `"updater"` with the app's id and version, as `nsh package` writes it.
/// Fields it does not know (a newer NSH's) are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Config {
    /// The app's id: what finds the installed app ([`install`]). A manifest
    /// and the package it names may carry another id (an app moved to a new
    /// one): the manifest's signature is what binds an update to the app.
    pub id: String,
    /// The running version.
    pub version: String,
    /// The app's display name (`nsh.json` `"name"`), which the built-in
    /// update prompt shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `owner/repo`: updates from its GitHub Releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    /// The manifest's URL on a host of the app's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Lets the app name a manifest at each update check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<UpdateSource>,
    /// Runtime feeds may use plain HTTP on their own origin.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_http: bool,
    /// Other manifests the app may check instead, by name (`"beta"`): the
    /// app's code picks one by its name ([`Config::channel`]), never by its
    /// URL. Each needs HTTPS and `public_key`, as `url` does.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, String>,
    /// The Ed25519 key manifests are signed with (`nsh keygen`'s `.pub`).
    /// Required with `url` and `channels`; with `github`, unsigned manifests
    /// are refused once it is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    /// The build number of the bundle shipped in the app (`nsh.json`
    /// `"build"`): a package runs only when its build is newer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<u64>,
    /// Signed packages the app takes over the air; `None`: it takes none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packages: Option<Packages>,
    /// Extension packages the app runs on top of its own code; `None`: it
    /// runs none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Extensions>,
    /// HTTP permission for the manifest selected by this check only.
    #[serde(skip)]
    runtime_http: Option<RuntimeHttp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeHttp {
    App,
    Package,
}

/// `nsh.json`'s `"updater": { "source" }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum UpdateSource {
    /// The app supplies the manifest URL to `checkForUpdate` or
    /// `checkForPackage`, using the signing keys it shipped with.
    Runtime,
}

/// `nsh.json`'s `"updater": { "packages": … }`: the app runs newer builds
/// of its code from signed packages (`.nshpkg`) certified by these roots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub struct Packages {
    /// The root public keys (`nsh keygen`'s `root.pub`, base64) whose
    /// certified release keys may sign the app's packages. At least one.
    pub roots: Vec<String>,
    /// Where packages come from; `None`: the app's source (`github` or
    /// `url`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PackageSource>,
    /// With [`PackageSource::Runtime`]: a feed may be plain `http://`
    /// ([`Config::package_feed`]). Its manifest, signature, notes and
    /// package then stay on the feed's origin. The signatures still decide
    /// what runs, and a package not newer than the running build is still
    /// refused, so an attacker on the network can only withhold updates or
    /// see them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_http: bool,
}

/// `nsh.json`'s `"extensions"`: the extension API the app offers, and the
/// roots whose certified release keys may sign its extensions (which need
/// not be the roots of its own packages).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub struct Extensions {
    /// The API the app offers: an extension built for the same major and a
    /// minor up to this one runs.
    pub api: nsh_package::ApiVersion,
    /// The root public keys (base64, as [`Packages::roots`]). At least one.
    pub roots: Vec<String>,
    /// Where newer extension builds are checked for; `None`: each
    /// extension's own feed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PackageSource>,
}

/// `nsh.json`'s `"updater": { "packages": { "source" } }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum PackageSource {
    /// The app's code names the manifest's URL at each check
    /// (`checkForPackage({ url })`, [`Config::package_feed`]): one build of
    /// the app for several servers, chosen at run time. The manifest's
    /// signature (`publicKey`) and the package roots still come from the
    /// app.
    Runtime,
}

impl Config {
    /// Reads the file `nsh package` wrote, checked.
    pub fn parse(bytes: &[u8]) -> Result<Config, Error> {
        let config: Config =
            serde_json::from_slice(bytes).map_err(|e| Error::Config(e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    /// Exactly one source, a well-formed repository or URL, channels with
    /// names and HTTPS URLs, the key a custom host needs, a version that
    /// compares.
    pub fn validate(&self) -> Result<(), Error> {
        semver::Version::parse(&self.version)
            .map_err(|e| Error::Config(format!("version {:?}: {e}", self.version)))?;
        let runtime = self.source == Some(UpdateSource::Runtime);
        if runtime && self.public_key.is_none() {
            return Err(Error::Config(
                "source: a runtime feed needs publicKey (`nsh keygen`'s .pub), as url does".into(),
            ));
        }
        if self.allow_http && !runtime {
            return Err(Error::Config(
                "allowHttp: only feeds the app names at run time (\"source\": \"runtime\") may be plain HTTP"
                    .into(),
            ));
        }
        match (&self.github, &self.url) {
            // A host app whose extensions have feeds of their own (or ship in
            // its resources) needs none of its own.
            (None, None) if runtime || self.runtime_packages() || self.extensions.is_some() => {}
            (Some(repo), None) => {
                let mut parts = repo.split('/');
                let valid = |part: Option<&str>| {
                    part.is_some_and(|p| {
                        !p.is_empty()
                            && p.chars()
                                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
                    })
                };
                if !valid(parts.next()) || !valid(parts.next()) || parts.next().is_some() {
                    return Err(Error::Config(format!(
                        "github: expected \"owner/repo\", got {repo:?}"
                    )));
                }
            }
            (None, Some(url)) => {
                check_url(url).map_err(Error::Config)?;
                if self.public_key.is_none() {
                    return Err(Error::Config(
                        "url: a custom host needs publicKey (`nsh keygen`'s .pub): whoever \
                         controls the host would otherwise control what the app runs"
                            .into(),
                    ));
                }
            }
            _ => {
                return Err(Error::Config("set one of github and url".into()));
            }
        }
        for (name, url) in &self.channels {
            let valid = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
            if !valid {
                return Err(Error::Config(format!(
                    "channels: {name:?} is not a name (letters, digits, \"-\", \"_\", \".\")"
                )));
            }
            check_url(url).map_err(|e| Error::Config(format!("channels.{name}: {e}")))?;
        }
        if !self.channels.is_empty() && self.public_key.is_none() {
            return Err(Error::Config(
                "channels: they need publicKey (`nsh keygen`'s .pub), as url does".into(),
            ));
        }
        if let Some(key) = &self.public_key {
            public_key(key)?;
        }
        if let Some(packages) = &self.packages {
            if self.runtime_packages() && self.public_key.is_none() {
                return Err(Error::Config(
                    "packages.source: a runtime feed needs publicKey (`nsh keygen`'s .pub), as \
                     url does"
                        .into(),
                ));
            }
            if packages.allow_http && !self.runtime_packages() {
                return Err(Error::Config(
                    "packages.allowHttp: only feeds the app names at run time \
                     (\"source\": \"runtime\") may be plain HTTP"
                        .into(),
                ));
            }
            if packages.roots.is_empty() {
                return Err(Error::Config(
                    "packages.roots: name at least one root key (`nsh keygen`'s root.pub)".into(),
                ));
            }
            for root in &packages.roots {
                decode32(root, "packages.roots")?;
            }
        }
        if let Some(extensions) = &self.extensions {
            if extensions.source == Some(PackageSource::Runtime) && self.public_key.is_none() {
                return Err(Error::Config(
                    "extensions.source: a runtime feed needs publicKey (`nsh keygen`'s .pub), as                      url does"
                        .into(),
                ));
            }
            if extensions.roots.is_empty() {
                return Err(Error::Config(
                    "extensions.roots: name at least one root key (`nsh keygen`'s root.pub)".into(),
                ));
            }
            for root in &extensions.roots {
                decode32(root, "extensions.roots")?;
            }
        }
        Ok(())
    }

    /// The roots extensions are verified against; empty when the app runs
    /// no extensions.
    pub fn extension_roots(&self) -> &[String] {
        self.extensions.as_ref().map_or(&[], |e| &e.roots)
    }

    /// The roots packages are verified against; empty when the app takes
    /// no packages.
    pub fn package_roots(&self) -> &[String] {
        self.packages.as_ref().map_or(&[], |p| &p.roots)
    }

    /// Whether the package-only source setting is [`PackageSource::Runtime`].
    pub fn runtime_packages(&self) -> bool {
        self.packages
            .as_ref()
            .is_some_and(|p| p.source == Some(PackageSource::Runtime))
    }

    /// Whether extensions' feeds are [`PackageSource::Runtime`].
    pub fn runtime_extensions(&self) -> bool {
        self.extensions
            .as_ref()
            .is_some_and(|e| e.source == Some(PackageSource::Runtime))
    }

    /// Whether the configuration names a default or selected manifest.
    pub fn has_source(&self) -> bool {
        self.github.is_some() || self.url.is_some()
    }

    /// Selects the manifest at `url` for [`Config::check`] when the app
    /// opts in with [`UpdateSource::Runtime`]. The packaged key still
    /// verifies the manifest, and plain HTTP needs [`Config::allow_http`]
    /// except on loopback. Update requests carry no credentials.
    pub fn app_feed(&self, url: &str) -> Result<Config, Error> {
        if self.source != Some(UpdateSource::Runtime) {
            return Err(Error::Config(
                "url: set `updater.source` to \"runtime\" to choose the app's update source at run time"
                    .into(),
            ));
        }
        self.select_feed(
            url,
            self.allow_http.then_some(RuntimeHttp::App),
            "updater.allowHttp",
        )
    }

    /// This configuration with the manifest at `url` as its source, for
    /// [`Config::check_package`]: what an app with [`UpdateSource::Runtime`]
    /// or [`PackageSource::Runtime`] checks when its code names a feed. Fails
    /// when the app does not take runtime feeds, and for a URL that is not
    /// HTTPS (or plain HTTP with [`Config::allow_http`] or
    /// [`Packages::allow_http`]) or carries a user
    /// name or password: update requests carry no credentials.
    pub fn package_feed(&self, url: &str) -> Result<Config, Error> {
        if self.source != Some(UpdateSource::Runtime) && !self.runtime_packages() {
            return Err(Error::Config(
                "url: set `updater.source` or `updater.packages.source` to \"runtime\" \
                 to choose the package source at run time"
                    .into(),
            ));
        }
        let allow_http = self.allow_http || self.packages.as_ref().is_some_and(|p| p.allow_http);
        self.select_feed(
            url,
            allow_http.then_some(RuntimeHttp::Package),
            "updater.allowHttp or updater.packages.allowHttp",
        )
    }

    fn select_feed(
        &self,
        url: &str,
        runtime_http: Option<RuntimeHttp>,
        http_option: &str,
    ) -> Result<Config, Error> {
        if self.public_key.is_none() {
            return Err(Error::Config("a runtime feed needs publicKey".into()));
        }
        let plain = http_origin(url).is_some();
        if !(plain && runtime_http.is_some()) {
            check_url(url).map_err(|e| {
                let hint = if plain {
                    format!(": set {http_option} to true to allow plain HTTP")
                } else {
                    String::new()
                };
                Error::Config(format!("url: {e}{hint}"))
            })?;
        }
        if authority(url).is_none_or(|(_, authority)| authority.contains('@')) {
            return Err(Error::Config(format!(
                "url: {url:?} is not a URL with a host, or carries a user name or password \
                 (update requests carry no credentials)"
            )));
        }
        Ok(Config {
            github: None,
            url: Some(url.to_owned()),
            channels: BTreeMap::new(),
            runtime_http,
            ..self.clone()
        })
    }

    /// This configuration with the manifest of channel `name` (one of
    /// [`Config::channels`]) as its source: what [`Config::check`] and the
    /// other methods then read. Fails for a name the package does not
    /// declare, so the app's code chooses among the package's sources and
    /// cannot add one.
    pub fn channel(&self, name: &str) -> Result<Config, Error> {
        let url = self.channels.get(name).ok_or_else(|| {
            Error::Config(format!(
                "channel {name:?}: the package declares no such channel (`\"updater\": {{ \"channels\" }}`)"
            ))
        })?;
        Ok(Config {
            github: None,
            url: Some(url.clone()),
            channels: BTreeMap::new(),
            runtime_http: None,
            ..self.clone()
        })
    }

    /// The manifest's URL; empty when the configuration names none
    /// ([`Config::has_source`]).
    pub fn manifest_url(&self) -> String {
        match (&self.github, &self.url) {
            (Some(repo), _) => {
                format!("https://github.com/{repo}/releases/latest/download/{MANIFEST}")
            }
            (_, Some(url)) => url.clone(),
            _ => String::new(),
        }
    }

    /// The signature's URL, next to the manifest; `None`: nothing to check.
    pub fn signature_url(&self) -> Option<String> {
        self.public_key.as_ref()?;
        Some(resolve(&self.manifest_url(), SIGNATURE))
    }

    /// What the manifest offers this machine (`platform`: [`platform`]), if
    /// it is newer than the running version. Fails on a bad signature, a
    /// manifest for another app, or a URL that is not HTTPS.
    ///
    /// On Android, passing `"android"` (what [`platform`] returns) checks
    /// `android-<arch>` first and falls back to `"android"`; passing an
    /// explicit `android-<arch>` also falls back to `"android"`.
    pub fn check(
        &self,
        manifest: &[u8],
        signature: Option<&[u8]>,
        platform: &str,
    ) -> Result<Option<Available>, Error> {
        let android_arch = if cfg!(target_os = "android") && platform == "android" {
            Some(std::env::consts::ARCH)
        } else {
            None
        };
        self.check_with_android_arch(manifest, signature, platform, android_arch)
    }

    /// Internal Android check used by `nsh-core`: direct-APK builds pass
    /// `Some(arch)` (checking `android-<arch>` then `"android"`), whereas
    /// Play Store / `.aab` builds pass `None` (checking only `"android"` and
    /// accepting only store links without `sha256`).
    #[doc(hidden)]
    pub fn check_android(
        &self,
        manifest: &[u8],
        signature: Option<&[u8]>,
        arch: Option<&str>,
    ) -> Result<Option<Available>, Error> {
        match arch {
            Some(arch) => self.check_with_android_arch(manifest, signature, "android", Some(arch)),
            None => Ok(self
                .check_with_android_arch(manifest, signature, "android", None)?
                .filter(|available| available.sha256.is_none())),
        }
    }

    fn check_with_android_arch(
        &self,
        manifest: &[u8],
        signature: Option<&[u8]>,
        platform: &str,
        android_arch: Option<&str>,
    ) -> Result<Option<Available>, Error> {
        self.need_source()?;
        let parsed = self.open(manifest, signature)?;
        let mut version = semver::Version::parse(&parsed.version)
            .map_err(|e| Error::Manifest(format!("version {:?}: {e}", parsed.version)))?;
        let mut current =
            semver::Version::parse(&self.version).map_err(|e| Error::Config(e.to_string()))?;
        // Build metadata does not take part in precedence (semver 2.0.0 §10),
        // but `semver::Version`'s ordering compares it.
        version.build = semver::BuildMetadata::EMPTY;
        current.build = semver::BuildMetadata::EMPTY;
        if version <= current {
            return Ok(None);
        }
        let asset = if let Some(arch) = android_arch {
            parsed
                .platforms
                .get(&format!("android-{arch}"))
                .or_else(|| parsed.platforms.get("android"))
        } else {
            parsed.platforms.get(platform).or_else(|| {
                platform
                    .strip_prefix("android-")
                    .and_then(|_| parsed.platforms.get("android"))
            })
        };
        let Some(asset) = asset else {
            return Ok(None);
        };
        let url = resolve(&self.manifest_url(), &asset.url);
        let allow_http = self.runtime_http == Some(RuntimeHttp::App);
        let check = |url: &str| self.check_feed_url(url, allow_http);
        check(&url).map_err(Error::Manifest)?;
        let localized_notes = self.localized_notes(parsed.localized_notes, check)?;
        Ok(Some(Available {
            version: parsed.version,
            notes: parsed.notes,
            localized_notes,
            url,
            sha256: asset.sha256.clone(),
            size: asset.size,
            delta: self.delta(&asset.deltas)?,
        }))
    }

    /// The package the manifest offers, if the app takes packages, its
    /// build is newer than `running_build` (the running package's, or the
    /// shipped bundle's) and `host` meets everything its entry needs
    /// ([`PackageAsset::requirements`], compared by [`HostProfile::check`],
    /// as the runtime compares the package's header before running it). An
    /// entry the host cannot run is not offered, and the reason is logged.
    /// A host that links no nshm and has no runtime parts passes
    /// [`HostProfile::new`] with its runtime version. Fails as
    /// [`Config::check`] does, and on a package entry without a SHA-256. The
    /// package itself is not trusted from this: whoever downloads it
    /// verifies its signature against [`Packages::roots`].
    pub fn check_package(
        &self,
        manifest: &[u8],
        signature: Option<&[u8]>,
        running_build: u64,
        host: &HostProfile,
    ) -> Result<Option<AvailablePackage>, Error> {
        if self.package_roots().is_empty() {
            return Ok(None);
        }
        self.need_source()?;
        let parsed = self.open(manifest, signature)?;
        let allow_http = self.runtime_http == Some(RuntimeHttp::Package)
            || self.packages.as_ref().is_some_and(|p| p.allow_http);
        self.offered_package(parsed, running_build, host, allow_http)
    }

    /// This configuration with `url` as the feed of an extension's newer
    /// builds (`checkForExtension`), when the app lets its code name it
    /// (`"extensions": { "source": "runtime" }`). Plain HTTP as
    /// [`Config::app_feed`] allows it (`updater.allowHttp`).
    pub fn extension_feed(&self, url: &str) -> Result<Config, Error> {
        if !self.runtime_extensions() {
            return Err(Error::Config(
                "url: set `extensions.source` to \"runtime\" to choose an extension's feed at \
                 run time"
                    .into(),
            ));
        }
        self.select_feed(
            url,
            self.allow_http.then_some(RuntimeHttp::Package),
            "updater.allowHttp",
        )
    }

    /// The build of extension `id` the manifest offers (its `package`), if
    /// the app runs extensions, the manifest is that extension's, its build
    /// is newer than `installed_build` and `host` meets its entry's needs,
    /// compared as [`Config::check_package`] compares a package. Fails as
    /// [`Config::check_package`] does, and on a manifest of another id. The
    /// package itself is not trusted from this: whoever downloads it
    /// verifies its signature against [`Extensions::roots`], and its host
    /// and API against the app's.
    pub fn check_extension(
        &self,
        id: &str,
        manifest: &[u8],
        signature: Option<&[u8]>,
        installed_build: u64,
        host: &HostProfile,
    ) -> Result<Option<AvailablePackage>, Error> {
        if self.extension_roots().is_empty() {
            return Ok(None);
        }
        self.need_source()?;
        let parsed = self.open(manifest, signature)?;
        if parsed.id != id {
            return Err(Error::Manifest(format!(
                "the manifest is {:?}'s, not the extension {id:?}'s",
                parsed.id
            )));
        }
        let allow_http = self.runtime_http == Some(RuntimeHttp::Package);
        self.offered_package(parsed, installed_build, host, allow_http)
    }

    /// The package `parsed` offers, if it is newer than `running_build` and
    /// `host` runs it, its URLs checked.
    fn offered_package(
        &self,
        parsed: Manifest,
        running_build: u64,
        host: &HostProfile,
        allow_http: bool,
    ) -> Result<Option<AvailablePackage>, Error> {
        let Some(package) = parsed.package else {
            return Ok(None);
        };
        if package.build <= running_build {
            return Ok(None);
        }
        if let Err(why) = host.check(&package.requirements()) {
            // A feed offers one package: when this host cannot run it there
            // is nothing to offer, and the reason is all a developer gets.
            log::warn!(
                "updates: not offering {} build {}: {why}",
                parsed.id,
                package.build
            );
            return Ok(None);
        }
        if package.sha256.is_empty() {
            return Err(Error::Manifest("the package has no sha256".into()));
        }
        let url = resolve(&self.manifest_url(), &package.url);
        let check = |url: &str| self.check_feed_url(url, allow_http);
        check(&url).map_err(Error::Manifest)?;
        let localized_notes = self.localized_notes(parsed.localized_notes, check)?;
        let mut deltas = package.deltas;
        for delta in &mut deltas {
            delta.url = resolve(&self.manifest_url(), &delta.url);
            check(&delta.url).map_err(Error::Manifest)?;
        }
        Ok(Some(AvailablePackage {
            version: package.version,
            build: package.build,
            notes: parsed.notes,
            localized_notes,
            url,
            sha256: package.sha256,
            size: package.size,
            deltas,
        }))
    }

    /// The patch of `deltas` from the running version, its URL absolute.
    fn delta(&self, deltas: &[Delta]) -> Result<Option<Delta>, Error> {
        let Some(delta) = deltas.iter().find(|delta| delta.from == self.version) else {
            return Ok(None);
        };
        let mut delta = delta.clone();
        delta.url = resolve(&self.manifest_url(), &delta.url);
        self.check_feed_url(&delta.url, self.runtime_http == Some(RuntimeHttp::App))
            .map_err(Error::Manifest)?;
        Ok(Some(delta))
    }

    fn localized_notes(
        &self,
        mut notes: BTreeMap<String, NotesFile>,
        check: impl Fn(&str) -> Result<(), String>,
    ) -> Result<BTreeMap<String, NotesFile>, Error> {
        for file in notes.values_mut() {
            file.url = resolve(&self.manifest_url(), &file.url);
            check(&file.url).map_err(Error::Manifest)?;
        }
        Ok(notes)
    }

    /// Fails for a configuration without a default or selected manifest.
    fn need_source(&self) -> Result<(), Error> {
        if self.has_source() {
            return Ok(());
        }
        Err(Error::Config(
            "no update source: pass a manifest URL for a runtime feed, or set github or url in nsh.json"
                .into(),
        ))
    }

    /// HTTPS, or plain HTTP on a plain-HTTP manifest's own origin
    /// when allowed, so one opt-in covers one server.
    fn check_feed_url(&self, url: &str, allow_http: bool) -> Result<(), String> {
        match http_origin(url) {
            Some(origin) if allow_http => {
                if http_origin(&self.manifest_url()).as_deref() == Some(origin.as_str()) {
                    Ok(())
                } else {
                    Err(format!(
                        "{url:?} is plain HTTP off the manifest's origin: only the feed's own \
                         server may serve it without HTTPS"
                    ))
                }
            }
            _ => check_url(url),
        }
    }

    /// The manifest, its signature checked. Its id is not checked against
    /// the app's: an update may move the app to a new id or name, and the
    /// signature, with the manifest's URL, decides what installs.
    fn open(&self, manifest: &[u8], signature: Option<&[u8]>) -> Result<Manifest, Error> {
        if let Some(key) = &self.public_key {
            let signature =
                signature.ok_or_else(|| Error::Manifest("the manifest is not signed".into()))?;
            verify(key, manifest, signature)?;
        }
        let parsed: Manifest =
            serde_json::from_slice(manifest).map_err(|e| Error::Manifest(e.to_string()))?;
        Ok(parsed)
    }
}

/// Whether semver-like `have` (`1.2.3`) is at least `needs`, as packages
/// compare their minimum runtime: missing parts count as 0, pre-release
/// and build suffixes are ignored.
/// Returns `false` if either version cannot be read as one to three `u64` parts.
pub fn version_at_least(have: &str, needs: &str) -> bool {
    nsh_package::version_at_least(have, needs)
}

/// `latest.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Manifest {
    /// The app's id.
    pub id: String,
    /// The version it offers.
    pub version: String,
    /// What changed, for the app to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// `notes` in other languages, by BCP 47 tag (`en`, `zh-TW`, `ja`):
    /// each a file of its own, so a client downloads only the one its user
    /// reads. Their hashes are here, under the manifest's signature. `notes`
    /// stays the text for every other language and for older runtimes,
    /// which ignore this.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub localized_notes: BTreeMap<String, NotesFile>,
    /// By [`platform`]: `linux-x86_64`, `macos-aarch64`, `android-aarch64`
    /// (or universal/store `android`), `ios`. Empty in a release that only
    /// has a package (still written: older runtimes require it).
    #[serde(default)]
    pub platforms: BTreeMap<String, Asset>,
    /// A signed package of the app's code, for every platform: apps that
    /// take packages run it without a new app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<PackageAsset>,
}

/// The signed package (`.nshpkg`) of a [`Manifest`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct PackageAsset {
    /// The package's version string (its `nsh.json` `"version"`).
    pub version: String,
    /// The package's build number: newer than the running one to be
    /// offered.
    pub build: u64,
    /// Where it is, absolute or relative to the manifest.
    pub url: String,
    /// The SHA-256 (hex) of the file as downloaded, which checks the
    /// download; not the package's identity (`nsh_package::identity`), which
    /// revocation lists name.
    pub sha256: String,
    /// The package's size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// The lowest runtime that runs it (`MAJOR.MINOR.PATCH`), as its
    /// header says.
    pub min_runtime: String,
    /// The Rust nshm it calls into, by crate name, as its header says.
    /// Omitted when empty; an entry without it needs none (older feeds).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires: BTreeMap<String, NshmRequirement>,
    /// The optional runtime parts it does not load without, as its header
    /// says. Omitted when empty; an entry without it needs none.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub parts: BTreeSet<String>,
    /// Patches from earlier packages to this one ([`delta`]): a device
    /// that has the package a patch's `base` names downloads the patch
    /// instead of this file. Omitted when empty; older runtimes ignore it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deltas: Vec<Delta>,
}

impl PackageAsset {
    /// Its requirements of a host, for [`HostProfile::check`]: what a
    /// client compares before offering it, and what a service distributing
    /// packages compares with the profile a host sends it.
    pub fn requirements(&self) -> Requirements {
        let mut needs = Requirements::new(self.min_runtime.clone());
        needs.requires = self.requires.clone();
        needs.parts = self.parts.clone();
        needs
    }
}

/// A newer package of the app's code ([`Config::check_package`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AvailablePackage {
    /// Its version string.
    pub version: String,
    /// Its build number.
    pub build: u64,
    /// What changed (the manifest's notes).
    pub notes: Option<String>,
    /// The manifest's notes in other languages, by BCP 47 tag, their URLs
    /// absolute.
    pub localized_notes: BTreeMap<String, NotesFile>,
    /// Where it is, absolute.
    pub url: String,
    /// Its SHA-256, in hex.
    pub sha256: String,
    /// Its size in bytes.
    pub size: Option<u64>,
    /// The manifest's patches to it from earlier packages, their URLs
    /// absolute: the downloader takes the one whose `base` is the identity
    /// of a package it has ([`delta::package_identity`]), else the whole
    /// package.
    pub deltas: Vec<Delta>,
}

/// One language's notes in a [`Manifest`]: a text file beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct NotesFile {
    /// Where it is, absolute or relative to the manifest.
    pub url: String,
    /// Its SHA-256, in hex.
    pub sha256: String,
}

/// The notes of `locale` (a BCP 47 tag, `_` read as `-`) among `notes`:
/// its own tag, else each shorter one in turn (`zh-Hant` then `zh` for
/// `zh-Hant-TW`), as the app's translations fall back; compared without
/// case. `None`: show the manifest's `notes`.
pub fn notes_for<'a>(
    notes: &'a BTreeMap<String, NotesFile>,
    locale: &str,
) -> Option<&'a NotesFile> {
    let locale = locale.replace('_', "-");
    let mut tag = Some(locale.as_str());
    while let Some(have) = tag {
        let found = notes
            .iter()
            .find(|(name, _)| name.replace('_', "-").eq_ignore_ascii_case(have))
            .map(|(_, file)| file);
        if found.is_some() {
            return found;
        }
        tag = have.rfind('-').map(|end| &have[..end]);
    }
    None
}

/// The notes in `bytes`, downloaded for `file`: its text when the hash
/// matches.
pub fn open_notes(file: &NotesFile, bytes: Vec<u8>) -> Result<String, Error> {
    if sha256(&bytes) != file.sha256.to_ascii_lowercase() {
        return Err(Error::Manifest(format!(
            "{}: not the notes the manifest names",
            file.url
        )));
    }
    String::from_utf8(bytes).map_err(|_| Error::Manifest(format!("{}: not UTF-8", file.url)))
}

/// One platform's entry of a [`Manifest`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Asset {
    /// Where it is, absolute or relative to the manifest. With no `sha256`,
    /// a page to send the user to (a store's).
    pub url: String,
    /// The archive's SHA-256, in hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The archive's size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Patches from earlier versions to this one ([`delta`]): an app
    /// running `from` downloads one instead of the archive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deltas: Vec<Delta>,
}

/// A zstd patch from an earlier release to the [`Manifest`]'s ([`delta`]),
/// in a platform's [`Asset::deltas`] or the package's
/// [`PackageAsset::deltas`]. The client rebuilds the patch's reference
/// from what it has installed, checks it against `base`, applies the patch
/// and checks the result against `result`; on any difference it downloads
/// the whole archive or package instead.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Delta {
    /// The version it patches (the app's, or the package's version
    /// string).
    pub from: String,
    /// The SHA-256 of the reference: of that version's files as
    /// [`delta::base`] writes them for an app, the identity of the earlier
    /// package for a package ([`delta::package_identity`]).
    pub base: String,
    /// Where the patch is, absolute or relative to the manifest.
    pub url: String,
    /// The patch's SHA-256, in hex.
    pub sha256: String,
    /// The patch's size in bytes.
    pub size: u64,
    /// The SHA-256 of what the patch makes: a `.tar` of the new app, or
    /// the raw encoding of the new package (its identity).
    pub result: String,
}

/// A newer version for this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Available {
    /// Its version.
    pub version: String,
    /// What changed.
    pub notes: Option<String>,
    /// What changed in other languages, by BCP 47 tag, their URLs
    /// absolute: [`notes_for`] picks one.
    pub localized_notes: BTreeMap<String, NotesFile>,
    /// Where it is, absolute.
    pub url: String,
    /// The archive's SHA-256; `None`: `url` is a page, not an archive.
    pub sha256: Option<String>,
    /// The archive's size.
    pub size: Option<u64>,
    /// The patch from the running version, if the manifest has one.
    pub delta: Option<Delta>,
}

/// This machine's key in [`Manifest::platforms`]: `<os>-<arch>` on desktop;
/// `ios`, `android`, or `harmonyos` (HarmonyOS's Rust target counts as
/// Linux: `target_env = "ohos"`). On Android, [`Config::check`] automatically
/// tries `android-<arch>` (such as `android-aarch64`) before falling back to
/// `"android"`.
pub fn platform() -> String {
    let os = if cfg!(target_env = "ohos") {
        "harmonyos"
    } else {
        std::env::consts::OS
    };
    let arch = std::env::consts::ARCH;
    match os {
        "ios" | "android" | "harmonyos" => os.to_owned(),
        _ => format!("{os}-{arch}"),
    }
}

/// Signs a manifest's bytes with a secret key (`nsh keygen`'s `.secret`):
/// the contents of the `.sig`, base64.
pub fn sign(secret_key: &str, manifest: &[u8]) -> Result<String, Error> {
    let seed = decode32(secret_key, "secret key")?;
    let key = SigningKey::from_bytes(&seed);
    Ok(B64.encode(key.sign(&framed(manifest)).to_bytes()))
}

/// Checks a manifest's signature (the base64 of [`sign`]).
pub fn verify(public: &str, manifest: &[u8], signature: &[u8]) -> Result<(), Error> {
    let key = public_key(public)?;
    let bad = || Error::Manifest("the signature does not match the app's publicKey".to_owned());
    let text = std::str::from_utf8(signature).map_err(|_| bad())?;
    let bytes = B64.decode(text.trim()).map_err(|_| bad())?;
    let signature = Signature::from_slice(&bytes).map_err(|_| bad())?;
    key.verify_strict(&framed(manifest), &signature)
        .map_err(|_| bad())
}

fn framed(manifest: &[u8]) -> Vec<u8> {
    [CONTEXT, manifest].concat()
}

fn public_key(key: &str) -> Result<VerifyingKey, Error> {
    VerifyingKey::from_bytes(&decode32(key, "publicKey")?)
        .map_err(|e| Error::Config(format!("publicKey: {e}")))
}

fn decode32(text: &str, what: &str) -> Result<[u8; 32], Error> {
    B64.decode(text.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Error::Config(format!("{what}: expected 32 bytes of base64")))
}

/// HTTPS only, or plain HTTP to this machine (a local test).
fn check_url(url: &str) -> Result<(), String> {
    let Some((scheme, authority)) = authority(url) else {
        return Err(format!("{url:?} is not an https:// URL"));
    };
    if authority.contains('@') {
        return Err(format!(
            "{url:?} carries a user name or password (update requests carry no credentials)"
        ));
    }
    let Some((host, _)) = host_port(&authority) else {
        return Err(format!("{url:?} is not an https:// URL"));
    };
    let loopback = scheme == "http" && matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    if scheme == "https" || loopback {
        Ok(())
    } else {
        Err(format!("{url:?} is not an https:// URL"))
    }
}

/// `url`'s scheme and authority (`host:port`, with any user info), each
/// lower-case; `None` without `scheme://` and a non-empty authority, or with
/// a backslash in it, which URL parsers read differently.
fn authority(url: &str) -> Option<(String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if scheme.is_empty() || authority.is_empty() || authority.contains('\\') {
        return None;
    }
    Some((scheme.to_ascii_lowercase(), authority.to_ascii_lowercase()))
}

/// Splits an authority without user info into `(host, port)`. An empty port
/// (`host:`) counts as none; a non-numeric or out-of-range port is rejected.
fn host_port(authority: &str) -> Option<(&str, Option<u16>)> {
    let (host, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let inner = &authority[1..close];
        if inner.is_empty() || inner.contains('[') {
            return None;
        }
        let host = &authority[..=close];
        let tail = &authority[close + 1..];
        if tail.is_empty() {
            (host, None)
        } else {
            (host, Some(tail.strip_prefix(':')?))
        }
    } else if let Some((host, port)) = authority.split_once(':') {
        if host.is_empty() || host.contains(['[', ']']) {
            return None;
        }
        (host, Some(port))
    } else {
        if authority.contains(['[', ']']) {
            return None;
        }
        (authority, None)
    };
    let port = match port {
        None | Some("") => None,
        Some(digits) if digits.bytes().all(|b| b.is_ascii_digit()) => {
            Some(digits.parse::<u16>().ok()?)
        }
        Some(_) => return None,
    };
    Some((host, port))
}

/// The origin (`http://host` or `http://host:port`) of a plain-HTTP `url`
/// without user info, with the default HTTP port (`:80`) and empty ports
/// omitted; `None` for any other URL.
fn http_origin(url: &str) -> Option<String> {
    let (scheme, authority) = authority(url)?;
    if scheme != "http" || authority.contains('@') {
        return None;
    }
    let (host, port) = host_port(&authority)?;
    match port {
        None | Some(80) => Some(format!("http://{host}")),
        Some(port) => Some(format!("http://{host}:{port}")),
    }
}

/// `url` as an absolute URL, relative ones next to `base` (an absolute path
/// on `base`'s origin, or a protocol-relative `//…` URL with `base`'s scheme).
fn resolve(base: &str, url: &str) -> String {
    // Only a scheme before `://` makes a URL absolute, not one in its query.
    if url.split_once("://").is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    }) {
        return url.to_owned();
    }
    let path_end = base.find(['?', '#']).unwrap_or(base.len());
    let base = &base[..path_end];
    if url.starts_with("//")
        && let Some((scheme, _)) = base.split_once("://")
        && !scheme.is_empty()
    {
        return format!("{scheme}:{url}");
    }
    if let Some((_, rest)) = base.split_once("://")
        && !rest.contains('/')
    {
        return format!("{base}/{}", url.trim_start_matches('/'));
    }
    if url.starts_with('/')
        && let Some((scheme, rest)) = base.split_once("://")
    {
        let origin_end = rest.find('/').unwrap_or(rest.len());
        return format!("{scheme}://{}{url}", &rest[..origin_end]);
    }
    match base.rfind('/') {
        Some(slash) => format!("{}{url}", &base[..=slash]),
        None => url.to_owned(),
    }
}

/// An archive as it arrives: refuses more bytes than the manifest says, and
/// [`Download::finish`] anything but its hash and size.
#[derive(Debug)]
pub struct Download {
    hash: Sha256,
    received: u64,
    sha256: String,
    size: Option<u64>,
}

impl Download {
    /// Starts one, for what the manifest says of it.
    pub fn new(sha256: &str, size: Option<u64>) -> Download {
        Download {
            hash: Sha256::new(),
            received: 0,
            sha256: sha256.to_ascii_lowercase(),
            size,
        }
    }

    /// Counts and hashes `chunk`; the bytes so far.
    pub fn update(&mut self, chunk: &[u8]) -> Result<u64, Error> {
        self.received += chunk.len() as u64;
        if self.size.is_some_and(|size| self.received > size) {
            return Err(Error::Download(format!(
                "more than the {} bytes the manifest says",
                self.size.unwrap_or_default()
            )));
        }
        self.hash.update(chunk);
        Ok(self.received)
    }

    /// Whether what arrived is what the manifest says.
    pub fn finish(self) -> Result<(), Error> {
        if let Some(size) = self.size
            && size != self.received
        {
            return Err(Error::Download(format!(
                "{} bytes, the manifest says {size}",
                self.received
            )));
        }
        let actual = hex(&self.hash.finalize());
        if actual != self.sha256 {
            return Err(Error::Download(format!(
                "SHA-256 {actual}, the manifest says {}",
                self.sha256
            )));
        }
        Ok(())
    }
}

/// The SHA-256 of `bytes` in hex, as a manifest has it.
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
    const UNREADABLE_VERSIONS: [&str; 9] = [
        "abc",
        "",
        "v2.0.0",
        "99999999999999999999.0.0",
        "0.5.0.1",
        "-1.0.0",
        "0.5.",
        ".5.0",
        "+1.0.0",
    ];

    fn public() -> String {
        let seed = decode32(SECRET, "").unwrap();
        B64.encode(SigningKey::from_bytes(&seed).verifying_key().to_bytes())
    }

    fn config() -> Config {
        Config {
            id: "com.example.app".into(),
            version: "1.2.0".into(),
            github: Some("owner/repo".into()),
            ..Config::default()
        }
    }

    fn manifest(version: &str, url: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app",
            "version": version,
            "platforms": { "linux-x86_64": { "url": url, "sha256": "ab", "size": 2 } },
        }))
        .unwrap()
    }

    /// A locale falls back one subtag at a time, as the app's own
    /// translations do (`zh-Hant-TW`, `zh-Hant`, `zh`), with `_` read as
    /// `-`.
    #[test]
    fn notes_fall_back_one_subtag_at_a_time() {
        let notes: BTreeMap<String, NotesFile> = ["zh-TW", "zh-Hant", "zh", "ja"]
            .into_iter()
            .map(|tag| {
                let file = NotesFile {
                    url: format!("notes.{tag}.md"),
                    sha256: "ab".into(),
                };
                (tag.to_owned(), file)
            })
            .collect();
        let pick = |locale| notes_for(&notes, locale).map(|file| file.url.as_str());
        assert_eq!(pick("zh-TW"), Some("notes.zh-TW.md"));
        assert_eq!(pick("zh_TW"), Some("notes.zh-TW.md"));
        assert_eq!(pick("zh-Hant-TW"), Some("notes.zh-Hant.md"));
        assert_eq!(pick("zh_Hant_HK"), Some("notes.zh-Hant.md"));
        assert_eq!(pick("zh-Hans-CN"), Some("notes.zh.md"));
        assert_eq!(pick("ja-JP"), Some("notes.ja.md"));
        assert_eq!(pick("en-US"), None);
        assert_eq!(pick(""), None);
        // A hand-written manifest's `zh_HK` still matches.
        let hk = BTreeMap::from([(
            "zh_HK".to_owned(),
            NotesFile {
                url: "notes.zh_HK.md".into(),
                sha256: "ab".into(),
            },
        )]);
        assert_eq!(
            notes_for(&hk, "zh-HK").map(|file| file.url.as_str()),
            Some("notes.zh_HK.md")
        );
    }

    #[test]
    fn localized_notes_are_files_beside_the_manifest() {
        let zh_tw = sha256("修復".as_bytes());
        let bytes = serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app",
            "version": "2.0.0",
            "notes": "Fixes",
            "localizedNotes": {
                "zh-TW": { "url": "notes.zh-TW.md", "sha256": zh_tw },
                "ja": { "url": "https://cdn.example.com/notes.ja.md", "sha256": "ab" },
            },
            "platforms": { "linux-x86_64": { "url": "a.tar.gz", "sha256": "ab", "size": 2 } },
        }))
        .unwrap();
        let available = config()
            .check(&bytes, None, "linux-x86_64")
            .unwrap()
            .unwrap();
        assert_eq!(available.notes.as_deref(), Some("Fixes"));
        let file = notes_for(&available.localized_notes, "zh-tw").unwrap();
        assert_eq!(
            file.url,
            "https://github.com/owner/repo/releases/latest/download/notes.zh-TW.md"
        );
        assert_eq!(
            open_notes(file, "修復".as_bytes().to_vec()).unwrap(),
            "修復"
        );
        assert!(open_notes(file, b"tampered".to_vec()).is_err());
        assert_eq!(
            notes_for(&available.localized_notes, "ja-JP").unwrap().url,
            "https://cdn.example.com/notes.ja.md"
        );
        assert!(notes_for(&available.localized_notes, "zh-CN").is_none());
        assert!(notes_for(&available.localized_notes, "en").is_none());
        // A manifest without them reads as before, and writes as before.
        let plain = config()
            .check(&manifest("2.0.0", "a.tar.gz"), None, "linux-x86_64")
            .unwrap()
            .unwrap();
        assert!(plain.localized_notes.is_empty());
        let written = serde_json::to_value(Manifest::default()).unwrap();
        assert!(written.get("localizedNotes").is_none());
        // Notes over plain HTTP are refused as archives are.
        let http = serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app",
            "version": "2.0.0",
            "localizedNotes": { "ja": { "url": "http://x.dev/ja.md", "sha256": "ab" } },
            "platforms": { "linux-x86_64": { "url": "a.tar.gz", "sha256": "ab", "size": 2 } },
        }))
        .unwrap();
        assert!(config().check(&http, None, "linux-x86_64").is_err());
    }

    #[test]
    fn github_reads_the_latest_release_without_the_api() {
        assert_eq!(
            config().manifest_url(),
            "https://github.com/owner/repo/releases/latest/download/latest.json"
        );
    }

    #[test]
    fn a_config_has_one_good_source() {
        assert!(config().validate().is_ok());
        for repo in ["owner", "a/b/c", "a/", "/b", "a/b?c"] {
            let config = Config {
                github: Some(repo.into()),
                ..config()
            };
            assert!(config.validate().is_err(), "{repo}");
        }
        let none = Config {
            github: None,
            ..config()
        };
        assert!(none.validate().is_err());
        let both = Config {
            url: Some("https://x.dev/latest.json".into()),
            public_key: Some(public()),
            ..config()
        };
        assert!(both.validate().is_err());
    }

    #[test]
    fn a_custom_host_needs_a_key_and_https() {
        let custom = |url: &str, key| Config {
            github: None,
            url: Some(url.into()),
            public_key: key,
            ..config()
        };
        assert!(
            custom("https://x.dev/latest.json", None)
                .validate()
                .is_err()
        );
        assert!(
            custom("http://x.dev/latest.json", Some(public()))
                .validate()
                .is_err()
        );
        assert!(
            custom("http://localhost.evil.dev/l.json", Some(public()))
                .validate()
                .is_err()
        );
        assert!(
            custom("https://x.dev/latest.json", Some(public()))
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn plain_http_is_for_this_machine_not_its_user_info() {
        // The host of these is evil.dev: "localhost:80" is a user name and
        // password.
        for url in [
            "http://localhost:80@evil.dev/latest.json",
            "http://127.0.0.1:x@evil.dev/a.tar.gz",
            "http://[::1]:80@evil.dev/",
            "HTTP://LOCALHOST:80@evil.dev/latest.json",
            "http://user@localhost/a",
            "https://user@host/a.tar.gz",
            "HTTPS://user:pass@cdn.example.com/a",
            "https:///a",
            "http://[::1]evil.dev/a",
            "http://localhost:bad/a",
            "http://localhost:+80/a",
        ] {
            assert!(check_url(url).is_err(), "{url}");
        }
        for url in [
            "http://localhost",
            "http://localhost:8080/latest.json",
            "http://127.0.0.1/a",
            "http://[::1]:3000/a",
            "HTTPS://cdn.example.com/a",
            "Https://CDN.Example.COM:8443/a?b=1#c",
            "https://cdn.example.com/pkg@1.2.3/app.tar.gz",
            "http://LOCALHOST:8080/a",
            "HTTP://LocalHost/latest.json",
            "HTTP://127.0.0.1:8080/a",
            "HTTP://[::1]:3000/a",
            "http://localhost?feed=1",
            "http://localhost#top",
            "http://127.0.0.1?feed=1",
            "http://[::1]?feed=1",
            "http://[::1]#frag",
            "http://localhost:8080?feed=1",
            "http://localhost:/a",
        ] {
            assert!(check_url(url).is_ok(), "{url}");
        }
    }

    fn with_channels(channels: &[(&str, &str)]) -> Config {
        Config {
            public_key: Some(public()),
            channels: channels
                .iter()
                .map(|(name, url)| ((*name).to_owned(), (*url).to_owned()))
                .collect(),
            ..config()
        }
    }

    #[test]
    fn channels_need_names_https_and_a_key() {
        assert!(
            with_channels(&[("beta", "https://x.dev/beta/latest.json")])
                .validate()
                .is_ok()
        );
        assert!(
            with_channels(&[("beta", "http://x.dev/beta/latest.json")])
                .validate()
                .is_err()
        );
        for name in ["", "a b", "a/b"] {
            assert!(
                with_channels(&[(name, "https://x.dev/l.json")])
                    .validate()
                    .is_err(),
                "{name:?}"
            );
        }
        let unsigned = Config {
            public_key: None,
            ..with_channels(&[("beta", "https://x.dev/beta/latest.json")])
        };
        assert!(unsigned.validate().is_err());
        // The packaged file keeps them; one without any reads as before.
        let beta = with_channels(&[("beta", "https://x.dev/beta/latest.json")]);
        let bytes = serde_json::to_vec(&beta).unwrap();
        assert_eq!(Config::parse(&bytes).unwrap(), beta);
        let plain = serde_json::to_value(config()).unwrap();
        assert!(plain.get("channels").is_none());
    }

    #[test]
    fn a_channel_is_chosen_by_a_declared_name_only() {
        let config = with_channels(&[("beta", "https://x.dev/beta/latest.json")]);
        let beta = config.channel("beta").unwrap();
        assert_eq!(beta.manifest_url(), "https://x.dev/beta/latest.json");
        assert_eq!(
            beta.signature_url().as_deref(),
            Some("https://x.dev/beta/latest.json.sig")
        );
        assert!(beta.validate().is_ok());
        assert!(config.channel("nightly").is_err());
        assert!(config.channel("https://evil.dev/latest.json").is_err());
        // The default source stays the package's own.
        assert_eq!(
            config.manifest_url(),
            "https://github.com/owner/repo/releases/latest/download/latest.json"
        );
        // Archives resolve next to the channel's manifest; the signature,
        // the id and the newer version are checked as on the default.
        let bytes = manifest("2.0.0", "a.tar.gz");
        let signature = sign(SECRET, &bytes).unwrap();
        let available = beta
            .check(&bytes, Some(signature.as_bytes()), "linux-x86_64")
            .unwrap()
            .unwrap();
        assert_eq!(available.url, "https://x.dev/beta/a.tar.gz");
        assert!(beta.check(&bytes, None, "linux-x86_64").is_err());
        let older = manifest("1.1.0", "a.tar.gz");
        let signature = sign(SECRET, &older).unwrap();
        assert!(
            beta.check(&older, Some(signature.as_bytes()), "linux-x86_64")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_patch_from_the_running_version_is_offered() {
        let delta = |from: &str| {
            serde_json::json!({ "from": from, "base": "aa", "url": format!("from-{from}.patch"),
                                "sha256": "bb", "size": 3, "result": "cc" })
        };
        let manifest = |deltas: serde_json::Value| {
            serde_json::to_vec(&serde_json::json!({
                "id": "com.example.app", "version": "1.3.0",
                "platforms": { "linux-x86_64": { "url": "a.tar.gz", "sha256": "ab", "size": 2,
                                                 "deltas": deltas } },
            }))
            .unwrap()
        };
        let check = |bytes: Vec<u8>| {
            config()
                .check(&bytes, None, "linux-x86_64")
                .unwrap()
                .unwrap()
        };
        let available = check(manifest(serde_json::json!([
            delta("1.1.0"),
            delta("1.2.0")
        ])));
        let offered = available.delta.unwrap();
        assert_eq!(offered.from, "1.2.0");
        assert_eq!(
            offered.url,
            "https://github.com/owner/repo/releases/latest/download/from-1.2.0.patch"
        );
        assert!(
            check(manifest(serde_json::json!([delta("1.1.0")])))
                .delta
                .is_none()
        );
        // Older manifests have none.
        assert!(check(manifest(serde_json::json!([]))).delta.is_none());
    }

    #[test]
    fn only_a_newer_version_for_this_platform_is_offered() {
        let check = |version: &str, platform: &str| {
            config()
                .check(&manifest(version, "app.tar.gz"), None, platform)
                .unwrap()
        };
        assert!(check("1.2.0", "linux-x86_64").is_none());
        assert!(check("1.1.9", "linux-x86_64").is_none());
        assert!(check("1.3.0", "macos-aarch64").is_none());
        let available = check("1.10.0", "linux-x86_64").unwrap();
        assert_eq!(available.version, "1.10.0");
        assert_eq!(
            available.url,
            "https://github.com/owner/repo/releases/latest/download/app.tar.gz"
        );
    }

    #[test]
    fn build_metadata_does_not_make_a_version_newer() {
        let check = |running: &str, offered: &str| {
            let config = Config {
                version: running.into(),
                ..config()
            };
            config
                .check(&manifest(offered, "app.tar.gz"), None, "linux-x86_64")
                .unwrap()
        };
        assert!(check("1.2.0", "1.2.0+20241231").is_none());
        assert!(check("1.2.0+b2", "1.2.0+b10").is_none());
        assert!(check("1.2.0+build.1", "1.2.0").is_none());
        // Only the version core and the pre-release take part.
        assert!(check("1.2.0-rc.1+a", "1.2.0+a").is_some());
        assert!(check("1.2.0+a", "1.2.1+a").is_some());
    }

    #[test]
    fn signatures_are_checked_when_a_key_is_set() {
        let signed = Config {
            public_key: Some(public()),
            ..config()
        };
        let bytes = manifest("2.0.0", "a.tar.gz");
        let signature = sign(SECRET, &bytes).unwrap();
        assert!(
            signed
                .check(&bytes, Some(signature.as_bytes()), "linux-x86_64")
                .unwrap()
                .is_some()
        );
        // Unsigned, tampered with, signed by another key.
        assert!(signed.check(&bytes, None, "linux-x86_64").is_err());
        let tampered = manifest("3.0.0", "a.tar.gz");
        assert!(
            signed
                .check(&tampered, Some(signature.as_bytes()), "linux-x86_64")
                .is_err()
        );
        let other = sign("AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=", &bytes).unwrap();
        assert!(
            signed
                .check(&bytes, Some(other.as_bytes()), "linux-x86_64")
                .is_err()
        );
    }

    #[test]
    fn a_manifest_of_another_id_is_taken_plain_http_is_refused() {
        // An app moving to a new id: the signature binds, not the id.
        let other = manifest("2.0.0", "https://x.dev/a.tar.gz");
        let other = String::from_utf8(other)
            .unwrap()
            .replace("com.example.app", "com.other");
        let found = config()
            .check(other.as_bytes(), None, "linux-x86_64")
            .unwrap()
            .unwrap();
        assert_eq!(found.version, "2.0.0");
        let plain = manifest("2.0.0", "http://x.dev/a.tar.gz");
        assert!(config().check(&plain, None, "linux-x86_64").is_err());
    }

    fn takes_packages() -> Config {
        Config {
            build: Some(3),
            packages: Some(Packages {
                roots: vec![public()],
                ..Packages::default()
            }),
            ..config()
        }
    }

    fn package_manifest(build: u64, min_runtime: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app",
            "version": "1.2.0",
            "notes": "Fixes",
            "package": {
                "version": "1.2.1", "build": build, "url": "com.example.app-5.nshpkg",
                "sha256": "ab", "size": 2, "minRuntime": min_runtime,
            },
        }))
        .unwrap()
    }

    #[test]
    fn extensions_are_read_from_the_packaged_file() {
        let mut json = serde_json::to_value(config()).unwrap();
        json["extensions"] = serde_json::json!({ "api": "1.4", "roots": [public()] });
        let parsed = Config::parse(&serde_json::to_vec(&json).unwrap()).unwrap();
        let extensions = parsed.extensions.as_ref().unwrap();
        assert_eq!(extensions.api, nsh_package::ApiVersion::new(1, 4));
        assert_eq!(parsed.extension_roots(), [public()]);
        assert!(!parsed.runtime_extensions());
        // It round-trips.
        let bytes = serde_json::to_vec(&parsed).unwrap();
        assert_eq!(Config::parse(&bytes).unwrap(), parsed);
        // A runtime source needs the manifest key; no roots, a root that is
        // not a key, an API that is not MAJOR.MINOR or an unknown field are
        // refused.
        json["extensions"]["source"] = "runtime".into();
        assert!(Config::parse(&serde_json::to_vec(&json).unwrap()).is_err());
        json["publicKey"] = public().into();
        let parsed = Config::parse(&serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(parsed.runtime_extensions());
        for bad in [
            serde_json::json!({ "api": "1.4", "roots": [] }),
            serde_json::json!({ "api": "1.4", "roots": ["not a key"] }),
            serde_json::json!({ "api": "1", "roots": [public()] }),
            serde_json::json!({ "api": "1.4", "roots": [public()], "x": 1 }),
            serde_json::json!({ "roots": [public()] }),
        ] {
            json["extensions"] = bad.clone();
            assert!(
                Config::parse(&serde_json::to_vec(&json).unwrap()).is_err(),
                "{bad}"
            );
        }
        // No extensions: none.
        assert!(config().extension_roots().is_empty());
        // A host with extensions needs no feed of its own; without them it
        // still does.
        let mut host = serde_json::json!({
            "id": "com.example.app", "version": "1.2.0",
            "extensions": { "api": "1.0", "roots": [public()] },
        });
        assert!(Config::parse(&serde_json::to_vec(&host).unwrap()).is_ok());
        host.as_object_mut().unwrap().remove("extensions");
        assert!(Config::parse(&serde_json::to_vec(&host).unwrap()).is_err());
    }

    #[test]
    fn package_roots_are_keys() {
        assert!(takes_packages().validate().is_ok());
        let none = Config {
            packages: Some(Packages::default()),
            ..config()
        };
        assert!(none.validate().is_err());
        let bad = Config {
            packages: Some(Packages {
                roots: vec!["not a key".into()],
                ..Packages::default()
            }),
            ..config()
        };
        assert!(bad.validate().is_err());
        // The packaged file keeps them.
        let bytes = serde_json::to_vec(&takes_packages()).unwrap();
        assert_eq!(Config::parse(&bytes).unwrap(), takes_packages());
    }

    #[test]
    fn only_a_newer_package_this_runtime_runs_is_offered() {
        let check = |config: &Config, build, min: &str, running| {
            config
                .check_package(
                    &package_manifest(build, min),
                    None,
                    running,
                    &runtime_only(),
                )
                .unwrap()
        };
        let available = check(&takes_packages(), 5, "0.5.0", 3).unwrap();
        assert_eq!((available.version.as_str(), available.build), ("1.2.1", 5));
        assert_eq!(available.notes.as_deref(), Some("Fixes"));
        assert_eq!(
            available.url,
            "https://github.com/owner/repo/releases/latest/download/com.example.app-5.nshpkg"
        );
        // Not newer than what runs, a newer runtime needed, or no roots.
        assert!(check(&takes_packages(), 5, "0.5.0", 5).is_none());
        assert!(check(&takes_packages(), 2, "0.5.0", 3).is_none());
        assert!(check(&takes_packages(), 5, "0.6.0", 3).is_none());
        assert!(check(&takes_packages(), 5, "0.5.0-beta.1", 3).is_some());
        assert!(check(&config(), 5, "0.5.0", 3).is_none());
        // A manifest without a package, or of only a package.
        let plain = manifest("1.3.0", "a.tar.gz");
        assert!(
            takes_packages()
                .check_package(&plain, None, 3, &runtime_only())
                .unwrap()
                .is_none()
        );
        assert!(
            takes_packages()
                .check(&package_manifest(5, "0.5.0"), None, "linux-x86_64")
                .unwrap()
                .is_none()
        );
    }

    /// A package entry that needs `requires` and `parts` beside its
    /// minimum runtime, as `nsh update-manifest` writes it.
    fn needy_manifest(build: u64, requires: serde_json::Value, parts: &[&str]) -> Vec<u8> {
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&package_manifest(build, "0.5.0")).unwrap();
        manifest["package"]["requires"] = requires;
        manifest["package"]["parts"] = serde_json::json!(parts);
        serde_json::to_vec(&manifest).unwrap()
    }

    /// A host on runtime 0.5.0 that links no nshm and has no parts.
    fn runtime_only() -> HostProfile {
        HostProfile::new("0.5.0")
    }

    /// A host on runtime 0.5.0 linking `acme-ui` 0.3.2 with part `plot`.
    fn acme_host() -> HostProfile {
        HostProfile::new("0.5.0")
            .link(LinkedNshm::new("acme-ui", "0.3.2"))
            .part("plot")
    }

    #[test]
    fn only_a_package_the_host_runs_is_offered() {
        let check = |manifest: &[u8], host: &HostProfile| {
            takes_packages()
                .check_package(manifest, None, 3, host)
                .unwrap()
        };
        let host = acme_host();
        // Met: an older compatible nshm version and a part the host has.
        let fits = needy_manifest(
            5,
            serde_json::json!({ "acme-ui": { "version": "0.3.0" } }),
            &["plot"],
        );
        assert_eq!(check(&fits, &host).unwrap().build, 5);
        // An optional nshm the host does not link.
        let optional = needy_manifest(
            5,
            serde_json::json!({ "acme-charts": { "version": "1.0.0", "optional": true } }),
            &[],
        );
        assert!(check(&optional, &host).is_some());
        // Not met: a newer nshm, another compatibility range, an nshm or a
        // part the host lacks, a newer runtime.
        for (requires, parts) in [
            (
                serde_json::json!({ "acme-ui": { "version": "0.3.5" } }),
                &[][..],
            ),
            (
                serde_json::json!({ "acme-ui": { "version": "0.4.0" } }),
                &[],
            ),
            (
                serde_json::json!({ "acme-charts": { "version": "1.0.0" } }),
                &[],
            ),
            (serde_json::json!({}), &["rich-editor"]),
        ] {
            let manifest = needy_manifest(5, requires.clone(), parts);
            assert!(check(&manifest, &host).is_none(), "{requires} {parts:?}");
        }
        assert!(check(&package_manifest(5, "0.6.0"), &host).is_none());
        // Only a newer build is offered, as without needs.
        assert!(
            takes_packages()
                .check_package(&fits, None, 5, &host)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn entries_without_needs_are_offered_as_before() {
        // A feed written before entries carried needs: only the minimum
        // runtime counts, whatever the host links.
        let old = package_manifest(5, "0.5.0");
        for host in [runtime_only(), acme_host()] {
            assert_eq!(
                takes_packages()
                    .check_package(&old, None, 3, &host)
                    .unwrap()
                    .unwrap()
                    .build,
                5
            );
        }
        assert!(
            takes_packages()
                .check_package(&package_manifest(5, "0.6.0"), None, 3, &acme_host())
                .unwrap()
                .is_none()
        );
        // A host that knows only its runtime links no nshm and has no parts:
        // an entry needing either is not offered, an optional nshm still is.
        let check = |requires: serde_json::Value, parts: &[&str]| {
            takes_packages()
                .check_package(
                    &needy_manifest(5, requires, parts),
                    None,
                    3,
                    &runtime_only(),
                )
                .unwrap()
        };
        assert!(
            check(
                serde_json::json!({ "acme-ui": { "version": "0.3.0" } }),
                &[]
            )
            .is_none()
        );
        assert!(check(serde_json::json!({}), &["plot"]).is_none());
        let optional = serde_json::json!({ "acme-ui": { "version": "0.3.0", "optional": true } });
        assert!(check(optional, &[]).is_some());
    }

    #[test]
    fn package_entries_carry_their_needs_only_when_there_are_some() {
        let mut asset = PackageAsset {
            version: "1.2.1".into(),
            build: 5,
            url: "app-5.nshpkg".into(),
            sha256: "ab".into(),
            min_runtime: "0.5.0".into(),
            ..PackageAsset::default()
        };
        let json = serde_json::to_value(&asset).unwrap();
        assert!(json.get("requires").is_none() && json.get("parts").is_none());
        assert_eq!(asset.requirements(), Requirements::new("0.5.0"));

        let needs = Requirements::new("0.5.0")
            .require("acme-ui", NshmRequirement::new("0.3.0"))
            .require("acme-charts", NshmRequirement::new("1.0.0").optional(true))
            .part("plot");
        asset.requires = needs.requires.clone();
        asset.parts = needs.parts.clone();
        let json = serde_json::to_value(&asset).unwrap();
        // The same shape as the package header's fields.
        let header = serde_json::to_value(&needs).unwrap();
        for field in ["minRuntime", "requires", "parts"] {
            assert_eq!(json[field], header[field], "{field}");
        }
        let back: PackageAsset = serde_json::from_value(json).unwrap();
        assert_eq!(back.requirements(), needs);
        assert!(acme_host().check(&back.requirements()).is_ok());
    }

    #[test]
    fn an_extension_the_host_cannot_run_is_not_offered() {
        let feed = takes_extensions(Some(PackageSource::Runtime))
            .extension_feed("https://x.dev/tools/latest.json")
            .unwrap();
        let entry = |requires: serde_json::Value| {
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&extension_at("com.example.tools", 5, "tools-5.nshpkg"))
                    .unwrap();
            manifest["package"]["requires"] = requires;
            serde_json::to_vec(&manifest).unwrap()
        };
        let check = |bytes: &[u8]| {
            let signature = signed(bytes);
            feed.check_extension(
                "com.example.tools",
                bytes,
                Some(signature.as_bytes()),
                3,
                &acme_host(),
            )
            .unwrap()
        };
        assert!(
            check(&entry(
                serde_json::json!({ "acme-ui": { "version": "0.3.0" } })
            ))
            .is_some()
        );
        assert!(
            check(&entry(
                serde_json::json!({ "acme-ui": { "version": "0.4.0" } })
            ))
            .is_none()
        );
    }

    #[test]
    fn versions_compare_by_their_numbers_or_are_not_met() {
        assert!(version_at_least("0.2.0", "0.2.0"));
        assert!(version_at_least("0.10.0", "0.9.9"));
        assert!(!version_at_least("0.1.9", "0.2.0"));
        assert!(version_at_least("1", "0.9.9"));
        assert!(version_at_least("1.2", "1.2.0"));
        assert!(version_at_least("0.2.0-beta.1", "0.2.0"));
        assert!(version_at_least("0.2.0", "0.2.0+abc"));
        assert!(version_at_least("0.2.0-beta.1+abc", "0.2.0"));
        for needs in UNREADABLE_VERSIONS {
            assert!(!version_at_least("999.0.0", needs), "needs {needs:?}");
        }
        for have in UNREADABLE_VERSIONS {
            assert!(!version_at_least(have, "0.0.0"), "have {have:?}");
        }
    }

    #[test]
    fn a_minimum_runtime_the_runtime_cannot_read_is_not_offered() {
        for min in UNREADABLE_VERSIONS {
            assert!(
                takes_packages()
                    .check_package(&package_manifest(5, min), None, 3, &runtime_only())
                    .unwrap()
                    .is_none(),
                "{min:?}"
            );
        }
    }

    #[test]
    fn valid_minimum_runtime_forms_compare_as_before() {
        for (base, offered) in [
            ("0", true),
            ("0.4", true),
            ("0.5", true),
            ("0.5.0", true),
            ("0.5.1", false),
            ("0.6", false),
            ("1", false),
        ] {
            for suffix in ["", "-beta.1", "+build.1", "-beta.1+build.1"] {
                let min = format!("{base}{suffix}");
                assert_eq!(
                    takes_packages()
                        .check_package(&package_manifest(5, &min), None, 3, &runtime_only())
                        .unwrap()
                        .is_some(),
                    offered,
                    "{min:?}"
                );
            }
        }
    }

    #[test]
    fn a_package_offers_its_patches_by_the_package_they_start_from() {
        let delta = |build: u64| {
            serde_json::json!({ "from": format!("1.2.{build}"), "base": format!("{build:02}"),
                                "url": format!("app.nshpkg.from-{build}.nshpatch"),
                                "sha256": "bb", "size": 3, "result": "cc" })
        };
        let manifest = |deltas: Option<serde_json::Value>| {
            let mut json: serde_json::Value =
                serde_json::from_slice(&package_manifest(5, "0.1.0")).unwrap();
            if let Some(deltas) = deltas {
                json["package"]["deltas"] = deltas;
            }
            serde_json::to_vec(&json).unwrap()
        };
        let check = |bytes: Vec<u8>| {
            takes_packages()
                .check_package(&bytes, None, 3, &runtime_only())
                .unwrap()
                .unwrap()
        };
        let available = check(manifest(Some(serde_json::json!([delta(3), delta(4)]))));
        // Every patch is offered: the client knows which package it has.
        assert_eq!(available.deltas.len(), 2);
        assert_eq!(available.deltas[1].base, "04");
        assert_eq!(available.deltas[1].from, "1.2.4");
        assert_eq!(
            available.deltas[0].url,
            "https://github.com/owner/repo/releases/latest/download/app.nshpkg.from-3.nshpatch"
        );
        // Older manifests have none, and none is written then.
        assert!(check(manifest(None)).deltas.is_empty());
        let entry: Manifest = serde_json::from_slice(&manifest(None)).unwrap();
        let json = serde_json::to_value(entry.package.unwrap()).unwrap();
        assert!(json.get("deltas").is_none());
        let entry: Manifest =
            serde_json::from_slice(&manifest(Some(serde_json::json!([delta(4)])))).unwrap();
        let json = serde_json::to_value(entry.package.unwrap()).unwrap();
        assert_eq!(json["deltas"][0]["base"], "04");
        // A patch's URL is checked as the package's.
        let insecure = manifest(Some(serde_json::json!([{
            "from": "1.2.4", "base": "04", "url": "http://x.dev/p.nshpatch",
            "sha256": "bb", "size": 3, "result": "cc",
        }])));
        assert!(
            takes_packages()
                .check_package(&insecure, None, 3, &runtime_only())
                .is_err()
        );
    }

    #[test]
    fn package_manifests_are_checked_as_others() {
        let signed = Config {
            public_key: Some(public()),
            ..takes_packages()
        };
        let bytes = package_manifest(5, "0.1.0");
        assert!(
            signed
                .check_package(&bytes, None, 3, &runtime_only())
                .is_err()
        );
        let signature = sign(SECRET, &bytes).unwrap();
        assert!(
            signed
                .check_package(&bytes, Some(signature.as_bytes()), 3, &runtime_only())
                .unwrap()
                .is_some()
        );
        let plain = serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app", "version": "1.0.0",
            "package": { "version": "1", "build": 9, "url": "http://x.dev/p.nshpkg",
                         "sha256": "ab", "minRuntime": "0.1.0" },
        }))
        .unwrap();
        assert!(
            takes_packages()
                .check_package(&plain, None, 3, &runtime_only())
                .is_err()
        );
    }

    /// An app taking packages from feeds its code names, over plain HTTP
    /// when `allow_http`.
    fn runtime_feeds(allow_http: bool) -> Config {
        Config {
            github: None,
            public_key: Some(public()),
            packages: Some(Packages {
                roots: vec![public()],
                source: Some(PackageSource::Runtime),
                allow_http,
            }),
            ..takes_packages()
        }
    }

    fn signed(manifest: &[u8]) -> String {
        sign(SECRET, manifest).unwrap()
    }

    fn takes_extensions(source: Option<PackageSource>) -> Config {
        Config {
            github: None,
            url: None,
            public_key: Some(public()),
            extensions: Some(Extensions {
                api: nsh_package::ApiVersion::new(1, 4),
                roots: vec![public()],
                source,
            }),
            ..config()
        }
    }

    fn extension_at(id: &str, build: u64, url: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "id": id,
            "version": "2.0.0",
            "package": {
                "version": "2.0.1", "build": build, "url": url,
                "sha256": "ab", "size": 2, "minRuntime": "0.1.0",
            },
        }))
        .unwrap()
    }

    #[test]
    fn an_extensions_newer_build_comes_from_its_feed() {
        // Only an app that lets its code name the feed takes one.
        assert!(
            takes_extensions(None)
                .extension_feed("https://x.dev/tools/latest.json")
                .is_err()
        );
        let feed = takes_extensions(Some(PackageSource::Runtime))
            .extension_feed("https://x.dev/tools/latest.json")
            .unwrap();
        let check = |manifest: Vec<u8>, installed| {
            let signature = signed(&manifest);
            feed.check_extension(
                "com.example.tools",
                &manifest,
                Some(signature.as_bytes()),
                installed,
                &runtime_only(),
            )
        };
        let found = check(extension_at("com.example.tools", 5, "tools-5.nshpkg"), 3)
            .unwrap()
            .unwrap();
        assert_eq!(
            (found.build, found.url.as_str()),
            (5, "https://x.dev/tools/tools-5.nshpkg")
        );
        // Not newer, another extension's manifest, unsigned, plain HTTP.
        assert!(
            check(extension_at("com.example.tools", 3, "t.nshpkg"), 3)
                .unwrap()
                .is_none()
        );
        assert!(check(extension_at("com.example.other", 5, "t.nshpkg"), 3).is_err());
        let manifest = extension_at("com.example.tools", 5, "t.nshpkg");
        assert!(
            feed.check_extension("com.example.tools", &manifest, None, 3, &runtime_only())
                .is_err()
        );
        assert!(
            check(
                extension_at("com.example.tools", 5, "http://x.dev/t.nshpkg"),
                3
            )
            .is_err()
        );
        // An app without extensions is offered none.
        let none = runtime_feeds(false)
            .package_feed("https://x.dev/latest.json")
            .unwrap();
        let signature = signed(&manifest);
        assert!(
            none.check_extension(
                "com.example.tools",
                &manifest,
                Some(signature.as_bytes()),
                3,
                &runtime_only()
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn an_extension_minimum_runtime_the_runtime_cannot_read_is_not_offered() {
        let feed = takes_extensions(Some(PackageSource::Runtime))
            .extension_feed("https://x.dev/tools/latest.json")
            .unwrap();
        for min in UNREADABLE_VERSIONS {
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&extension_at("com.example.tools", 5, "tools-5.nshpkg"))
                    .unwrap();
            manifest["package"]["minRuntime"] = min.into();
            let bytes = serde_json::to_vec(&manifest).unwrap();
            let signature = signed(&bytes);
            assert!(
                feed.check_extension(
                    "com.example.tools",
                    &bytes,
                    Some(signature.as_bytes()),
                    3,
                    &runtime_only(),
                )
                .unwrap()
                .is_none(),
                "{min:?}"
            );
        }
    }

    #[test]
    fn runtime_feeds_need_a_key_and_opt_in_to_http() {
        assert!(runtime_feeds(false).validate().is_ok());
        assert!(runtime_feeds(true).validate().is_ok());
        let bytes = serde_json::to_vec(&runtime_feeds(true)).unwrap();
        assert_eq!(Config::parse(&bytes).unwrap(), runtime_feeds(true));
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains(r#""source":"runtime""#), "{text}");
        assert!(text.contains(r#""allowHttp":true"#), "{text}");
        // A signature still decides what is offered.
        let unsigned = Config {
            public_key: None,
            ..runtime_feeds(false)
        };
        assert!(unsigned.validate().is_err());
        // HTTP only for feeds named at run time, never the packaged source.
        let mut fixed = takes_packages();
        fixed.packages.as_mut().unwrap().allow_http = true;
        assert!(fixed.validate().is_err());
        // Without runtime packages, a source is still needed.
        let mut none = takes_packages();
        none.github = None;
        assert!(none.validate().is_err());
        // An older runtime's file, and one asking for an unknown source.
        let old = br#"{"id":"a.b","version":"1.0.0","github":"o/r","packages":{"roots":[]}}"#;
        assert!(matches!(Config::parse(old), Err(Error::Config(_))));
        let unknown = format!(
            r#"{{"id":"a.b","version":"1.0.0","github":"o/r","packages":{{"roots":["{}"],"source":"elsewhere"}}}}"#,
            public()
        );
        assert!(Config::parse(unknown.as_bytes()).is_err());
    }

    #[test]
    fn a_runtime_feed_is_chosen_by_the_app_only_when_it_opts_in() {
        let feed = runtime_feeds(false)
            .package_feed("https://a.example/updates/latest.json")
            .unwrap();
        assert_eq!(feed.manifest_url(), "https://a.example/updates/latest.json");
        assert_eq!(
            feed.signature_url().as_deref(),
            Some("https://a.example/updates/latest.json.sig")
        );
        // The packaged source decides unless the app opts in.
        let fixed = Config {
            public_key: Some(public()),
            ..takes_packages()
        };
        assert!(fixed.package_feed("https://a.example/latest.json").is_err());
        // Plain HTTP needs allowHttp; loopback is a local test, as for `url`.
        assert!(
            runtime_feeds(false)
                .package_feed("http://10.0.0.2/latest.json")
                .is_err()
        );
        assert!(
            runtime_feeds(false)
                .package_feed("http://127.0.0.1:8080/latest.json")
                .is_ok()
        );
        assert!(
            runtime_feeds(true)
                .package_feed("http://10.0.0.2:8080/latest.json")
                .is_ok()
        );
        for bad in [
            "ftp://10.0.0.2/latest.json",
            "file:///etc/latest.json",
            "http:///latest.json",
            "http://user:pass@10.0.0.2/latest.json",
            "https://token@a.example/latest.json",
            "http://10.0.0.2\\@evil.dev/latest.json",
            "latest.json",
        ] {
            assert!(runtime_feeds(true).package_feed(bad).is_err(), "{bad}");
        }
        // A runtime-only app checks for no new app.
        assert!(feed.has_source());
        let only = runtime_feeds(false);
        assert!(!only.has_source());
        assert!(
            only.check(&manifest("9.0.0", "a.tar.gz"), None, "linux-x86_64")
                .is_err()
        );
        assert!(
            only.check_package(&package_manifest(5, "0.1.0"), None, 3, &runtime_only())
                .is_err()
        );
    }

    #[test]
    fn a_shared_runtime_source_keeps_app_and_package_checks_separate() {
        let mut config = runtime_feeds(false);
        config.packages.as_mut().unwrap().source = None;
        config.source = Some(UpdateSource::Runtime);
        let url = "http://10.0.0.2:8080/updates/latest.json";
        assert!(config.validate().is_ok());
        assert!(config.app_feed(url).is_err());
        assert!(config.package_feed(url).is_err());
        config.allow_http = true;
        let app = config.app_feed(url).unwrap();
        let package = config.package_feed(url).unwrap();
        let mut bytes =
            serde_json::from_slice::<serde_json::Value>(&manifest("1.3.0", "a.tar.gz")).unwrap();
        bytes["package"] = serde_json::json!({
            "version": "1.3.0", "build": 5, "minRuntime": "0.1.0", "url": "app.nshpkg", "sha256": "ab",
        });
        bytes["localizedNotes"] =
            serde_json::json!({ "ja": { "url": "notes.ja.md", "sha256": "ab" } });
        bytes["platforms"]["linux-x86_64"]["deltas"] = serde_json::json!([
            { "from": "1.2.0", "base": "aa", "url": "app.patch", "sha256": "bb", "size": 3, "result": "cc" },
        ]);
        let check = |doc: &serde_json::Value, feed: &Config| {
            let bytes = serde_json::to_vec(doc).unwrap();
            let signature = signed(&bytes);
            feed.check(&bytes, Some(signature.as_bytes()), "linux-x86_64")
        };
        let available = check(&bytes, &app).unwrap().unwrap();
        assert_eq!(available.url, "http://10.0.0.2:8080/updates/a.tar.gz");
        assert_eq!(
            available.delta.unwrap().url,
            "http://10.0.0.2:8080/updates/app.patch"
        );
        assert_eq!(
            available.localized_notes["ja"].url,
            "http://10.0.0.2:8080/updates/notes.ja.md"
        );
        assert!(check(&bytes, &package).is_err());
        let manifest = serde_json::to_vec(&bytes).unwrap();
        let signature = signed(&manifest);
        let available = package
            .check_package(&manifest, Some(signature.as_bytes()), 3, &runtime_only())
            .unwrap()
            .unwrap();
        assert_eq!(available.url, "http://10.0.0.2:8080/updates/app.nshpkg");
        assert!(app.check(&manifest, None, "linux-x86_64").is_err());
        for path in [
            "/platforms/linux-x86_64/url",
            "/localizedNotes/ja/url",
            "/platforms/linux-x86_64/deltas/0/url",
        ] {
            let mut off_origin = bytes.clone();
            *off_origin.pointer_mut(path).unwrap() = "http://10.0.0.3/file".into();
            assert!(check(&off_origin, &app).is_err(), "{path}");
        }
        assert!(runtime_feeds(true).app_feed(url).is_err());
        for url in [
            "http://updates.example:8080",
            "http://updates.example:8080?feed=stable",
        ] {
            let feed = config.app_feed(url).unwrap();
            assert_eq!(feed.manifest_url(), url);
            assert_eq!(
                feed.signature_url().as_deref(),
                Some("http://updates.example:8080/latest.json.sig")
            );
            assert_eq!(
                check(&bytes, &feed).unwrap().unwrap().url,
                "http://updates.example:8080/a.tar.gz"
            );
        }
    }

    fn package_at(build: u64, url: &str, notes: Option<&str>) -> Vec<u8> {
        let mut manifest = serde_json::json!({
            "id": "com.example.app",
            "version": "1.2.0",
            "package": {
                "version": "1.2.1", "build": build, "url": url,
                "sha256": "ab", "size": 2, "minRuntime": "0.1.0",
            },
        });
        if let Some(notes) = notes {
            manifest["localizedNotes"] =
                serde_json::json!({ "ja": { "url": notes, "sha256": "ab" } });
        }
        serde_json::to_vec(&manifest).unwrap()
    }

    #[test]
    fn a_plain_http_feed_stays_on_its_origin() {
        let feed = runtime_feeds(true)
            .package_feed("http://10.0.0.2:8080/updates/latest.json")
            .unwrap();
        let check = |manifest: Vec<u8>| {
            let signature = signed(&manifest);
            feed.check_package(&manifest, Some(signature.as_bytes()), 3, &runtime_only())
        };
        let found = check(package_at(5, "app-5.nshpkg", Some("notes.ja.md")))
            .unwrap()
            .unwrap();
        assert_eq!(found.url, "http://10.0.0.2:8080/updates/app-5.nshpkg");
        assert_eq!(
            found.localized_notes["ja"].url,
            "http://10.0.0.2:8080/updates/notes.ja.md"
        );
        assert!(check(package_at(5, "HTTP://10.0.0.2:8080/p/app-5.nshpkg", None)).is_ok());
        assert!(check(package_at(5, "https://cdn.example/app-5.nshpkg", None)).is_ok());
        let proto_rel = check(package_at(5, "//10.0.0.2:8080/p/app-5.nshpkg", None))
            .unwrap()
            .unwrap();
        assert_eq!(proto_rel.url, "http://10.0.0.2:8080/p/app-5.nshpkg");
        for elsewhere in [
            "http://10.0.0.3:8080/app-5.nshpkg",
            "http://10.0.0.2/app-5.nshpkg",
            "http://10.0.0.2:8080@evil.dev/app-5.nshpkg",
            "//evil.dev/app-5.nshpkg",
            "//user@10.0.0.2:8080/app-5.nshpkg",
            "//localhost:80@evil.dev/app-5.nshpkg",
        ] {
            assert!(
                check(package_at(5, elsewhere, None)).is_err(),
                "{elsewhere}"
            );
        }
        // Pathless plain-HTTP feed also rejects cross-origin protocol-relative assets.
        let pathless = runtime_feeds(true)
            .package_feed("http://10.0.0.2:8080")
            .unwrap();
        let off_origin = package_at(5, "//evil.dev/app-5.nshpkg", None);
        let signature = signed(&off_origin);
        assert!(
            pathless
                .check_package(&off_origin, Some(signature.as_bytes()), 3, &runtime_only())
                .is_err()
        );
        // Default HTTP port (:80) and empty port (:) normalize to the same origin.
        let default_port_feed = runtime_feeds(true)
            .package_feed("http://10.0.0.2/latest.json")
            .unwrap();
        for same_origin in [
            "http://10.0.0.2:80/app-5.nshpkg",
            "http://10.0.0.2:080/app-5.nshpkg",
            "http://10.0.0.2:/app-5.nshpkg",
            "HTTP://10.0.0.2:80/app-5.nshpkg",
            "//10.0.0.2:80/app-5.nshpkg",
        ] {
            let manifest = package_at(5, same_origin, None);
            let signature = signed(&manifest);
            assert!(
                default_port_feed
                    .check_package(&manifest, Some(signature.as_bytes()), 3, &runtime_only())
                    .is_ok(),
                "{same_origin}"
            );
        }
        for other_port in [
            "http://10.0.0.2:8080/app-5.nshpkg",
            "http://10.0.0.2:+80/app-5.nshpkg",
        ] {
            let manifest = package_at(5, other_port, None);
            let signature = signed(&manifest);
            assert!(
                default_port_feed
                    .check_package(&manifest, Some(signature.as_bytes()), 3, &runtime_only())
                    .is_err(),
                "{other_port}"
            );
        }
        let explicit_80_feed = runtime_feeds(true)
            .package_feed("http://10.0.0.2:80/latest.json")
            .unwrap();
        for same_origin in [
            "http://10.0.0.2/app-5.nshpkg",
            "http://10.0.0.2:/app-5.nshpkg",
        ] {
            let manifest = package_at(5, same_origin, None);
            let signature = signed(&manifest);
            assert!(
                explicit_80_feed
                    .check_package(&manifest, Some(signature.as_bytes()), 3, &runtime_only())
                    .is_ok(),
                "{same_origin}"
            );
        }
        assert_eq!(
            http_origin("http://[::1]:80/a"),
            http_origin("http://[::1]/a")
        );
        assert_eq!(
            http_origin("http://[::1]:/a"),
            http_origin("http://[::1]/a")
        );
        assert!(check(package_at(5, "a.nshpkg", Some("http://evil.dev/ja.md"))).is_err());
        // An HTTPS feed gets no plain-HTTP downloads from the opt-in.
        let secure = runtime_feeds(true)
            .package_feed("https://a.example/latest.json")
            .unwrap();
        let manifest = package_at(5, "http://a.example/app-5.nshpkg", None);
        let signature = signed(&manifest);
        assert!(
            secure
                .check_package(&manifest, Some(signature.as_bytes()), 3, &runtime_only())
                .is_err()
        );
    }

    /// What someone on the network can do to a plain-HTTP feed: not change a
    /// manifest, and not get an older one, however validly signed, offered
    /// again.
    #[test]
    fn a_plain_http_feed_cannot_be_tampered_with_or_downgraded() {
        let feed = runtime_feeds(true)
            .package_feed("http://10.0.0.2/latest.json")
            .unwrap();
        let newer = package_at(7, "app-7.nshpkg", None);
        let signature = signed(&newer);
        assert!(
            feed.check_package(&newer, None, 5, &runtime_only())
                .is_err()
        );
        let mut forged = newer.clone();
        let at = forged.len() - 2;
        forged[at] = b' ';
        assert!(
            feed.check_package(&forged, Some(signature.as_bytes()), 5, &runtime_only())
                .is_err()
        );
        // A replay of the running build's manifest, or an older one.
        for build in [5, 4, 1] {
            let old = package_at(build, "app.nshpkg", None);
            let signature = signed(&old);
            assert!(
                feed.check_package(&old, Some(signature.as_bytes()), 5, &runtime_only())
                    .unwrap()
                    .is_none(),
                "build {build}"
            );
        }
        assert!(
            feed.check_package(&newer, Some(signature.as_bytes()), 5, &runtime_only())
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn relative_urls_resolve_against_the_manifest() {
        let base = "https://example.com/app/latest.json?x=1";
        assert_eq!(resolve(base, "app.tar"), "https://example.com/app/app.tar");
        assert_eq!(
            resolve(base, "https://cdn.example.com/a.tar"),
            "https://cdn.example.com/a.tar"
        );
        // An absolute path keeps the manifest's origin only.
        assert_eq!(
            resolve(base, "/dl/app.tar"),
            "https://example.com/dl/app.tar"
        );
        assert_eq!(
            resolve("https://example.com", "/dl/app.tar"),
            "https://example.com/dl/app.tar"
        );
        // A `://` in the query does not make a relative URL absolute.
        assert_eq!(
            resolve(base, "app.tar?from=https://mirror.example.com/a"),
            "https://example.com/app/app.tar?from=https://mirror.example.com/a"
        );
        // Protocol-relative URLs inherit the manifest's scheme for both
        // path-bearing and pathless bases.
        assert_eq!(
            resolve(base, "//cdn.example.com/app.tar"),
            "https://cdn.example.com/app.tar"
        );
        assert_eq!(
            resolve("https://example.com", "//cdn.example.com/app.tar"),
            "https://cdn.example.com/app.tar"
        );
        assert_eq!(
            resolve("https://example.com?feed=1", "//cdn.example.com/app.tar"),
            "https://cdn.example.com/app.tar"
        );
        assert_eq!(
            resolve("http://10.0.0.2/app/latest.json", "//evil.dev/a.nshpkg"),
            "http://evil.dev/a.nshpkg"
        );
        assert_eq!(
            resolve("http://10.0.0.2", "//evil.dev/a.nshpkg"),
            "http://evil.dev/a.nshpkg"
        );
        assert_eq!(
            resolve(
                base,
                "//cdn.example.com/a.tar?from=https://mirror.example.com/a"
            ),
            "https://cdn.example.com/a.tar?from=https://mirror.example.com/a"
        );
        // Protocol-relative URLs with user info or empty host are still rejected.
        assert!(check_url(&resolve(base, "//user@host/a.tar.gz")).is_err());
        assert!(check_url(&resolve(base, "///evil.dev/a.tar.gz")).is_err());
        assert!(
            config()
                .check(
                    &manifest("2.0.0", "//user@host/a.tar.gz"),
                    None,
                    "linux-x86_64"
                )
                .is_err()
        );
    }

    #[test]
    fn downloads_must_match_the_manifest() {
        let bytes = b"archive";
        let mut good = Download::new(&sha256(bytes), Some(7));
        assert_eq!(good.update(bytes).unwrap(), 7);
        assert!(good.finish().is_ok());

        let mut wrong = Download::new(&sha256(b"other!!"), Some(7));
        wrong.update(bytes).unwrap();
        assert!(wrong.finish().is_err());

        let mut long = Download::new(&sha256(bytes), Some(3));
        assert!(long.update(bytes).is_err());

        let mut short = Download::new(&sha256(b"arc"), Some(7));
        short.update(b"arc").unwrap();
        assert!(short.finish().is_err());
    }

    #[test]
    fn android_selects_abi_specific_entry_before_universal_or_store_fallback() {
        let per_abi_and_universal = serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app",
            "version": "2.0.0",
            "platforms": {
                "android-aarch64": { "url": "app-2.0.0-android-aarch64.apk", "sha256": "aa", "size": 10 },
                "android": { "url": "app-2.0.0-android.apk", "sha256": "bb", "size": 20 },
            },
        }))
        .unwrap();
        let arm64 = config()
            .check(&per_abi_and_universal, None, "android-aarch64")
            .unwrap()
            .unwrap();
        assert!(arm64.url.ends_with("/app-2.0.0-android-aarch64.apk"));
        assert_eq!(arm64.sha256.as_deref(), Some("aa"));

        // An ABI without a dedicated entry falls back to universal `"android"`.
        let arm32 = config()
            .check(&per_abi_and_universal, None, "android-arm")
            .unwrap()
            .unwrap();
        assert!(arm32.url.ends_with("/app-2.0.0-android.apk"));
        assert_eq!(arm32.sha256.as_deref(), Some("bb"));

        // Store-link manifests (`--link android=https://...`, no sha256) remain compatible.
        let store_link = serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app",
            "version": "2.0.0",
            "platforms": {
                "android": { "url": "https://play.google.com/store/apps/details?id=com.example.app" },
            },
        }))
        .unwrap();
        let linked = config()
            .check(&store_link, None, "android-aarch64")
            .unwrap()
            .unwrap();
        assert_eq!(
            linked.url,
            "https://play.google.com/store/apps/details?id=com.example.app"
        );
        assert!(linked.sha256.is_none());

        // Without a universal `"android"` entry, a mismatched ABI is never offered.
        let arm64_only = serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app",
            "version": "2.0.0",
            "platforms": {
                "android-aarch64": { "url": "app-2.0.0-android-aarch64.apk", "sha256": "aa", "size": 10 },
            },
        }))
        .unwrap();
        assert!(
            config()
                .check(&arm64_only, None, "android-x86_64")
                .unwrap()
                .is_none()
        );

        // `check_android` mirrors Android runtime behavior: direct-APK builds
        // pass `Some(arch)` and try `android-<arch>` before `"android"`, while
        // store builds pass `None` and accept only store links under `"android"`.
        let mixed = serde_json::to_vec(&serde_json::json!({
            "id": "com.example.app",
            "version": "2.0.0",
            "platforms": {
                "android-aarch64": { "url": "app-2.0.0-android-aarch64.apk", "sha256": "aa", "size": 10 },
                "android": { "url": "https://play.google.com/store/apps/details?id=com.example.app" },
            },
        }))
        .unwrap();
        let direct = config()
            .check_android(&mixed, None, Some("aarch64"))
            .unwrap()
            .unwrap();
        assert!(direct.url.ends_with("/app-2.0.0-android-aarch64.apk"));
        assert_eq!(direct.sha256.as_deref(), Some("aa"));
        let store = config().check_android(&mixed, None, None).unwrap().unwrap();
        assert_eq!(
            store.url,
            "https://play.google.com/store/apps/details?id=com.example.app"
        );
        assert!(store.sha256.is_none());
        assert!(
            config()
                .check_android(&per_abi_and_universal, None, None)
                .unwrap()
                .is_none()
        );
    }
}
