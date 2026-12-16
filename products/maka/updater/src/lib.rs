/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Channel-isolated self-update for packaged Maka desktop and CLI installations,
//! built directly on `nsh-updater` and Maka's durable Host restart flow.

#[cfg(unix)]
pub mod cli_path;
pub mod ssh;
pub mod wsl;

use futures_util::StreamExt as _;
use maka_event_log::root::{RootNamespaces, RootOwner};
use maka_host_runtime::application::host::Client as HostClient;
use nsh_updater::install::{Installation as Package, Staged};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::io::AsyncWriteExt as _;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct Installation {
    package: Package,
    root: PathBuf,
    executable: PathBuf,
    original: std::sync::Arc<same_file::Handle>,
}

impl Installation {
    fn open(root: PathBuf, executable: &Path) -> Result<Self, Error> {
        let package = Package::directory(&root, executable)
            .ok_or_else(|| Error::NotInstallable("invalid installation directory".into()))?;
        Ok(Self {
            package,
            root,
            executable: executable.to_owned(),
            original: std::sync::Arc::new(same_file::Handle::from_path(executable)?),
        })
    }

    pub fn can_install(&self) -> bool {
        self.package.can_install()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn check_installable(&self) -> Result<(), Error> {
        self.require_dedicated()?;
        if !self.can_install() {
            return Err(Error::NotInstallable(
                "Read-only Maka installation. Update using the account that owns the installation."
                    .into(),
            ));
        }
        Ok(())
    }

    fn require_dedicated(&self) -> Result<(), Error> {
        let root = self.root();
        #[cfg(target_os = "macos")]
        if root.extension().is_some_and(|ext| ext == "app") {
            if !Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", "--deep"])
                .arg(root)
                .status()?
                .success()
            {
                return Err(Error::NotInstallable(
                    "Updates require an intact signed Maka.app bundle.".into(),
                ));
            }
            return Ok(());
        }
        #[cfg(windows)]
        let binaries = [
            "maka.exe",
            "maka-desktop-shell.exe",
            "maka-python-worker.exe",
            "maka-service.exe",
        ];
        #[cfg(not(windows))]
        let binaries = ["maka", "maka-desktop-shell", "maka-python-worker"];
        if !binaries.iter().all(|name| root.join(name).is_file()) {
            return Err(Error::NotInstallable("Incomplete Maka installation. Install the full distribution in a dedicated directory.".into()));
        }
        for entry in std::fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let packaged = binaries.contains(&name.as_ref())
                || matches!(
                    name.as_ref(),
                    "LICENSE" | "NOTICE" | "DISCLAIMER" | "THIRD_PARTY_NOTICES.txt"
                )
                || (!cfg!(windows) && matches!(name.as_ref(), "maka.png" | "install.sh"))
                || (cfg!(windows)
                    && (matches!(
                        name.as_ref(),
                        "unins000.exe" | "unins000.dat" | "unins000.msg"
                    ) || name.starts_with(".nsh-updater-old-")));
            if !packaged || !entry.file_type()?.is_file() {
                return Err(Error::NotInstallable("Mixed installation directory. Move Server state and other extra files outside the Maka installation before updating.".into()));
            }
        }
        Ok(())
    }

    fn lock(&self) -> Result<maka_event_log::root::FileLease, Error> {
        let mut name = std::ffi::OsString::from(".");
        name.push(
            self.root.file_name().ok_or_else(|| {
                Error::NotInstallable("missing installation directory name".into())
            })?,
        );
        name.push(".update.lock");
        let lease = maka_event_log::root::FileLease::acquire(&self.root.with_file_name(name))
            .map_err(|error| {
                if error.kind() == io::ErrorKind::WouldBlock {
                    Error::NotInstallable(
                        "Another update is committing this Maka installation.".into(),
                    )
                } else {
                    Error::Io(error)
                }
            })?;
        self.verify_identity()?;
        Ok(lease)
    }

    fn verify_identity(&self) -> Result<(), Error> {
        if *self.original != same_file::Handle::from_path(&self.executable)? {
            return Err(Error::NotInstallable(
                "installation changed; restart before updating".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct StagedUpdate {
    installation: Installation,
    staged: Staged,
}

pub struct LockedUpdate {
    update: StagedUpdate,
    lease: maka_event_log::root::FileLease,
}

impl StagedUpdate {
    pub async fn lock(self) -> Result<LockedUpdate, Error> {
        tokio::task::spawn_blocking(move || {
            if !self.staged.scratch_dir().is_dir() {
                return Err(Error::NotInstallable(
                    "Staged update files are no longer on disk; download the update again.".into(),
                ));
            }
            let lease = self.installation.lock()?;
            self.installation.require_dedicated()?;
            Ok(LockedUpdate {
                update: self,
                lease,
            })
        })
        .await
        .map_err(|e| Error::Io(io::Error::other(e.to_string())))?
    }

    fn replace(self) -> Result<PathBuf, Error> {
        self.installation.require_dedicated()?;
        self.staged.finish().map_err(Error::from)
    }
}

/// Application identifier shared across desktop bundles and `latest.json`.
pub const APP_ID: &str = "org.apache.maka.desktop";
/// A clean desktop-shell exit asking its supervising launcher to open another window process.
pub const RELAUNCH_DESKTOP: u8 = 75;
/// Advertised only by launchers that understand the desktop relaunch exit code.
pub const RELAUNCH_SUPPORTED_ENV: &str = "MAKA_DESKTOP_RELAUNCH_SUPPORTED";
/// Default GitHub repository hosting releases and nightly prereleases.
pub const DEFAULT_REPO: &str = "apache/maka";
/// Environment variable carrying a custom State Root across an update restart.
pub const RESTART_ROOT_ENV: &str = "MAKA_RESTART_ROOT";
/// Environment variable naming the exiting desktop PID on Windows restarts.
pub const RESTART_WAIT_PID_ENV: &str = "MAKA_RESTART_WAIT_PID";

/// Default bound when waiting for a retiring Host to release its Root lease.
pub const HOST_STOP_TIMEOUT: Duration = Duration::from_secs(15);
const HOST_STOP_POLL: Duration = Duration::from_millis(100);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
pub const WAIT_LIMIT_SECS: u64 = 15;

/// Update channel stamped at build time. Channels are strictly isolated:
/// nightly builds only track nightly prereleases, release builds only track
/// official releases, and development builds never check for updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Dev,
    Nightly,
    Release,
}

impl Channel {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("nightly") => Self::Nightly,
            Some("release") => Self::Release,
            _ => Self::Dev,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Nightly => "nightly",
            Self::Release => "release",
        }
    }
}

/// Immutable build identity stamped at compile time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildInfo {
    pub channel: Channel,
    pub version: String,
    pub repo: String,
    #[serde(skip_serializing)]
    pub public_key: Option<String>,
}

impl BuildInfo {
    /// Reads the build identity compiled into this binary.
    pub fn current() -> Self {
        let channel = Channel::parse(option_env!("MAKA_UPDATE_CHANNEL"));
        let version = option_env!("MAKA_BUILD_VERSION")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(env!("CARGO_PKG_VERSION"))
            .to_owned();
        let repo = option_env!("MAKA_UPDATE_REPO")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(DEFAULT_REPO)
            .to_owned();
        let public_key = option_env!("MAKA_UPDATE_PUBLIC_KEY")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        Self {
            channel,
            version,
            repo,
            public_key,
        }
    }

    /// Builds the `nsh-updater` configuration for this channel, or `None` for
    /// development builds.
    pub fn config(&self) -> Result<Option<nsh_updater::Config>, Error> {
        match self.channel {
            Channel::Dev => Ok(None),
            Channel::Nightly => {
                let public_key = self.public_key.clone().ok_or(Error::MissingPublicKey)?;
                let mut config = nsh_updater::Config::default();
                config.id = APP_ID.to_owned();
                config.version = self.version.clone();
                config.url = Some(format!(
                    "https://github.com/{}/releases/download/nightly/{}",
                    self.repo,
                    nsh_updater::MANIFEST
                ));
                config.public_key = Some(public_key);
                config.validate()?;
                Ok(Some(config))
            }
            Channel::Release => {
                let mut config = nsh_updater::Config::default();
                config.id = APP_ID.to_owned();
                config.version = self.version.clone();
                config.github = Some(self.repo.clone());
                config.public_key = self.public_key.clone();
                config.validate()?;
                Ok(Some(config))
            }
        }
    }
}

/// Upper bound on persisted/displayed release notes payload size.
pub const MAX_RELEASE_NOTES_BYTES: usize = 32 * 1024;
/// Upper bound on localized highlight entries accepted from an update manifest or local cache.
pub const MAX_LOCALIZED_HIGHLIGHTS_ENTRIES: usize = 16;
// Bounded total manifest / GitHub Release API read cap; localized manifests must stay within
// this envelope (note: 16 entries x 32 KiB worst-case exceeds 256 KiB, so oversized manifests
// fail closed at the bounded stream cap rather than allocating unbounded memory).
const MAX_RELEASE_API_BYTES: usize = 256 * 1024;

/// Update offered for this machine and channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableUpdate {
    pub version: String,
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlights: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlights_localized: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    pub url: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

/// Release notes fetched for a specific version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchedReleaseNotes {
    pub version: String,
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlights_localized: Option<BTreeMap<String, String>>,
    pub url: Option<String>,
}

/// Byte-level download progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub received: u64,
    pub total: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("nightly updates require a compiled MAKA_UPDATE_PUBLIC_KEY")]
    MissingPublicKey,
    #[error("this installation cannot self-update in place: {0}")]
    NotInstallable(String),
    #[error("update request failed: {0}")]
    Http(String),
    #[error("{0}")]
    Updater(#[from] nsh_updater::Error),
    #[error("Host did not stop before applying update: {0}")]
    HostStop(String),
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// Enforces channel boundaries on top of `nsh-updater`'s SemVer ordering:
/// release builds never accept prereleases; nightly builds only accept
/// `-nightly.*` prereleases.
pub fn accepts_version(channel: Channel, version: &str) -> bool {
    let Ok(parsed) = semver::Version::parse(version) else {
        return false;
    };
    match channel {
        Channel::Dev => false,
        Channel::Release => parsed.pre.is_empty(),
        Channel::Nightly => parsed.pre.as_str().starts_with("nightly."),
    }
}

/// Returns `true` when both strings parse as SemVer versions and `candidate`
/// is strictly newer than `current`.
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    let (Ok(candidate), Ok(current)) = (
        semver::Version::parse(candidate),
        semver::Version::parse(current),
    ) else {
        return false;
    };
    candidate > current
}

/// Orders version strings by SemVer when valid, ranking valid SemVer above non-SemVer strings.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(va), Ok(vb)) => va.cmp(&vb),
        (Ok(_), Err(_)) => std::cmp::Ordering::Greater,
        (Err(_), Ok(_)) => std::cmp::Ordering::Less,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// Returns `true` when `raw` parses as an `https://` URL with a host and no embedded credentials.
pub fn is_safe_https_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() != raw.len()
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.host_str().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

pub fn is_safe_github_release_url(raw: &str, repo: &str) -> bool {
    if !is_safe_https_url(raw) || !is_valid_github_repo(repo) {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(raw) else {
        return false;
    };
    if parsed.host_str() != Some("github.com") || parsed.port().is_some() {
        return false;
    }
    let prefix = format!("/{repo}/releases");
    let path = parsed.path();
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn strip_unsafe_control_chars(raw: &str) -> std::borrow::Cow<'_, str> {
    if !raw
        .bytes()
        .any(|b| (b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t')) || b == 0x7f)
    {
        return std::borrow::Cow::Borrowed(raw);
    }
    std::borrow::Cow::Owned(
        raw.chars()
            .filter(|&ch| !ch.is_ascii_control() || matches!(ch, '\n' | '\r' | '\t'))
            .collect(),
    )
}

/// Normalizes and bounds release notes text to `MAX_RELEASE_NOTES_BYTES` on a UTF-8 boundary.
pub fn truncate_release_notes(raw: &str) -> Option<String> {
    let cleaned = strip_unsafe_control_chars(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MAX_RELEASE_NOTES_BYTES {
        return Some(trimmed.to_owned());
    }
    let mut end = MAX_RELEASE_NOTES_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let sliced = trimmed[..end].trim_end();
    (!sliced.is_empty()).then(|| sliced.to_owned())
}

/// Normalizes a BCP 47 locale tag via `maka-i18n`, rejecting POSIX `.charset`/`@modifier` suffixes.
pub fn normalize_locale_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.contains(['.', '@']) {
        return None;
    }
    maka_i18n::normalize_bcp47(trimmed)
}

fn sanitize_localized_pairs<'a>(
    pairs: impl Iterator<Item = (&'a str, &'a str)>,
) -> Option<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (key, value) in pairs {
        let Some(locale) = normalize_locale_tag(key) else {
            continue;
        };
        let Some(cleaned) = truncate_release_notes(value) else {
            continue;
        };
        if out.len() >= MAX_LOCALIZED_HIGHLIGHTS_ENTRIES && !out.contains_key(&locale) {
            continue;
        }
        out.insert(locale, cleaned);
    }
    (!out.is_empty()).then_some(out)
}

/// Sanitizes an optional localized highlights map: validates/normalizes BCP 47 keys,
/// bounds each entry to `MAX_RELEASE_NOTES_BYTES`, and caps entry count.
pub fn sanitize_highlights_localized(
    raw: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    sanitize_localized_pairs(raw.iter().map(|(k, v)| (k.as_str(), v.as_str())))
}

fn parse_highlights_localized_value(value: &serde_json::Value) -> Option<BTreeMap<String, String>> {
    let map = value.as_object()?;
    sanitize_localized_pairs(
        map.iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.as_str(), s))),
    )
}

fn is_valid_github_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let valid_segment = |seg: &str| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    valid_segment(owner) && valid_segment(name)
}

fn sanitize_release_tag_version(version: &str) -> Option<&str> {
    let stripped = version.trim().strip_prefix('v').unwrap_or(version.trim());
    if stripped.is_empty() || stripped == "." || stripped == ".." {
        return None;
    }
    stripped
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
        .then_some(stripped)
}

fn release_tag_for_version(version: &str) -> Option<String> {
    let clean = sanitize_release_tag_version(version)?;
    if clean.ends_with("-incubating") {
        Some(format!("v{clean}"))
    } else {
        // Release workflow publishes Apache Incubator tags as `vX.Y.Z-incubating`.
        Some(format!("v{clean}-incubating"))
    }
}

/// Returns the canonical HTTPS GitHub Releases page URL for `info` and optional `version`.
pub fn release_page_url(info: &BuildInfo, version: Option<&str>) -> String {
    let repo = if is_valid_github_repo(&info.repo) {
        info.repo.as_str()
    } else {
        DEFAULT_REPO
    };
    match info.channel {
        Channel::Nightly => format!("https://github.com/{repo}/releases/tag/nightly"),
        Channel::Release => match version.and_then(release_tag_for_version) {
            Some(tag) => format!("https://github.com/{repo}/releases/tag/{tag}"),
            None => format!("https://github.com/{repo}/releases"),
        },
        Channel::Dev => format!("https://github.com/{repo}/releases"),
    }
}

/// Resolves the self-updatable installation directory for `exe`.
///
/// Only self-contained desktop/CLI installations qualify:
/// - macOS: `<Name>.app/Contents/MacOS/<exe>` with sibling `maka` inside the bundle.
/// - Linux/Windows: a directory holding `<exe>` and sibling `maka[.exe]`,
///   excluding Cargo build output directories.
fn installation_root_and_rel(exe: &Path) -> Result<(PathBuf, PathBuf), Error> {
    let parent = exe
        .parent()
        .ok_or_else(|| Error::NotInstallable("executable has no parent directory".into()))?;

    #[cfg(target_os = "macos")]
    {
        if let Some(bundle) = app_bundle(exe) {
            if !parent.join("maka").is_file() {
                return Err(Error::NotInstallable(
                    "Maka.app is not self-contained (missing bundled maka launcher)".into(),
                ));
            }
            let rel = exe.strip_prefix(bundle).map_err(|_| {
                Error::NotInstallable("executable is not inside Maka.app bundle".into())
            })?;
            return Ok((bundle.to_path_buf(), rel.to_path_buf()));
        }
        Err(Error::NotInstallable(
            "macOS self-updates require a self-contained Maka.app bundle".into(),
        ))
    }

    #[cfg(not(target_os = "macos"))]
    {
        if is_cargo_target_dir(parent) {
            return Err(Error::NotInstallable(
                "development build under Cargo target directory".into(),
            ));
        }
        let launcher_name = if cfg!(windows) { "maka.exe" } else { "maka" };
        if !parent.join(launcher_name).is_file() {
            return Err(Error::NotInstallable(format!(
                "missing sibling {launcher_name} beside executable"
            )));
        }
        let rel = exe.strip_prefix(parent).map_err(|_| {
            Error::NotInstallable("executable is not inside installation directory".into())
        })?;
        Ok((parent.to_path_buf(), rel.to_path_buf()))
    }
}

pub fn installation_for_executable(exe: &Path) -> Result<Installation, Error> {
    let (root, _) = installation_root_and_rel(exe)?;
    Installation::open(root, exe)
}

/// Resolves the current running process's self-updatable installation.
pub fn current_installation() -> Result<Installation, Error> {
    let exe = std::env::current_exe()?.canonicalize()?;
    installation_for_executable(&exe)
}

/// Whether this running installation can replace itself in place.
pub fn can_install() -> bool {
    current_installation().is_ok_and(|install| install.can_install())
}

/// Removes leftover files from previous updates while preserving any staging
/// directory owned by another still-running process.
pub fn remove_stale_leftovers() {
    let Ok(exe) = std::env::current_exe().and_then(|p| p.canonicalize()) else {
        return;
    };
    let Ok((root, rel_exe)) = installation_root_and_rel(&exe) else {
        return;
    };
    remove_stale_leftovers_for(&root, &rel_exe);
}

fn remove_stale_leftovers_for(root: &Path, relative_executable: &Path) {
    const STAGED_PREFIX: &str = ".nsh-updater-staged-";
    const OLD_MARKER: &str = ".nsh-updater-old-";
    let my_pid = std::process::id();
    let parent = root.parent().unwrap_or(root);
    if let (Some(app_name), Ok(entries)) = (root.file_name(), std::fs::read_dir(parent)) {
        let app_name = app_name.to_string_lossy();
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let text = file_name.to_string_lossy();
            let stale_stage =
                stale_owner_entry(&text, STAGED_PREFIX, my_pid) == Some(app_name.as_ref());
            let stale_old = stale_owner_entry(&text, OLD_MARKER, my_pid) == Some(app_name.as_ref());
            if stale_stage || stale_old {
                let path = entry.path();
                let _ = if path.is_dir() {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
            }
        }
    }

    let mut dir = root.to_path_buf();
    let mut components = relative_executable.components();
    components.next_back();
    loop {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                let text = file_name.to_string_lossy();
                if stale_owner_entry(&text, OLD_MARKER, my_pid).is_some() {
                    let path = entry.path();
                    let _ = if path.is_dir() {
                        std::fs::remove_dir_all(&path)
                    } else {
                        std::fs::remove_file(&path)
                    };
                }
            }
        }
        match components.next() {
            Some(component) => dir.push(component),
            None => break,
        }
    }
}

/// Parses `<prefix><pid>-<rest>` or `<prefix><pid>.<seq>-<rest>` and returns
/// `Some(rest)` only when `pid` belongs to a different process that is
/// confirmed to have exited.
fn stale_owner_entry<'a>(text: &'a str, prefix: &str, my_pid: u32) -> Option<&'a str> {
    let rest = text.strip_prefix(prefix)?;
    let (owner, name) = rest.split_once('-')?;
    let pid = match owner.split_once('.') {
        Some((pid_text, seq_text)) => {
            seq_text.parse::<u64>().ok()?;
            pid_text.parse::<u32>().ok()?
        }
        None => owner.parse::<u32>().ok()?,
    };
    (pid != my_pid && is_process_confirmed_exited(pid)).then_some(name)
}

/// Returns `true` only when `pid` is confirmed to have exited. Query failures
/// (such as `EPERM` / `ERROR_ACCESS_DENIED`) return `false` so cleanup never
/// removes a directory owned by a live process it cannot inspect.
#[cfg(unix)]
fn is_process_confirmed_exited(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill(pid, 0) sends no signal and only probes process existence.
    let rc = unsafe { libc::kill(pid, 0) };
    rc != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Returns `true` only when `pid` is confirmed to have exited. Query failures
/// (such as `ERROR_ACCESS_DENIED`) return `false` so cleanup never removes a
/// directory owned by a live process it cannot inspect.
#[cfg(windows)]
fn is_process_confirmed_exited(pid: u32) -> bool {
    use std::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const STILL_ACTIVE: u32 = 259;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess/GetExitCodeProcess/CloseHandle check for a null handle
    // and close any opened handle before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // For a nonzero PID, ERROR_INVALID_PARAMETER means no such process;
            // ERROR_ACCESS_DENIED and any other failure preserve the entry.
            return io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER);
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code != STILL_ACTIVE
    }
}

/// Checks for a newer release on `info`'s channel.
pub async fn check(info: &BuildInfo) -> Result<Option<AvailableUpdate>, Error> {
    let Some(config) = info.config()? else {
        return Ok(None);
    };
    check_with_config(info.channel, &config, &nsh_updater::platform()).await
}

/// Checks a specific `nsh-updater` configuration and target platform.
pub async fn check_with_config(
    channel: Channel,
    config: &nsh_updater::Config,
    platform: &str,
) -> Result<Option<AvailableUpdate>, Error> {
    let client = http_client(REQUEST_TIMEOUT)?;
    let manifest_url = config.manifest_url();
    let manifest_bytes = fetch_bytes(&client, &manifest_url).await?;
    let signature = match config.signature_url() {
        Some(sig_url) => Some(fetch_bytes(&client, &sig_url).await?),
        None => None,
    };
    let Some(available) = config.check(&manifest_bytes, signature.as_deref(), platform)? else {
        return Ok(None);
    };
    if !accepts_version(channel, &available.version) {
        return Ok(None);
    }
    let repo_hint = config
        .github
        .as_deref()
        .filter(|repo| is_valid_github_repo(repo))
        .or_else(|| repo_from_github_url(&manifest_url));
    let extras = parse_manifest_highlights(&manifest_bytes, &available.version, repo_hint);
    let (highlights, highlights_localized, release_url) = match extras {
        ManifestHighlightsLookup::Matched {
            highlights,
            highlights_localized,
            release_url,
        } => (highlights, highlights_localized, release_url),
        ManifestHighlightsLookup::VersionMismatch | ManifestHighlightsLookup::Unavailable => {
            (None, None, None)
        }
    };
    Ok(Some(AvailableUpdate {
        version: available.version,
        notes: available.notes,
        highlights,
        highlights_localized,
        release_url,
        url: available.url,
        sha256: available.sha256,
        size: available.size,
    }))
}

fn repo_from_github_url(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    let candidate = &rest[..owner.len() + 1 + name.len()];
    is_valid_github_repo(candidate).then_some(candidate)
}

#[derive(Deserialize)]
struct GitHubReleasePayload {
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestHighlightsPayload {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    highlights: Option<serde_json::Value>,
    #[serde(default)]
    highlights_localized: Option<serde_json::Value>,
    #[serde(default)]
    release_url: Option<serde_json::Value>,
}

const RELEASE_NOTES_ZH_CN_HEADING: &str = "## Notes (简体中文)";
const RELEASE_NOTES_END_HEADINGS: &[&str] = &[
    RELEASE_NOTES_ZH_CN_HEADING,
    "## Downloads",
    "## Install (Current Nightly)",
    "## Previous Nightly",
    "## Apache Incubator Disclaimer",
];
const RELEASE_NOTES_ZH_CN_END_HEADINGS: &[&str] = &[
    "## Notes",
    "## Downloads",
    "## Install (Current Nightly)",
    "## Previous Nightly",
    "## Apache Incubator Disclaimer",
];

/// Extracts a named top-level `## ` section produced by `nightly-manifest.mjs`,
/// preserving nested headings and fenced code blocks until one of `end_headings`
/// appears outside a code fence.
fn extract_markdown_section(
    body: &str,
    start_heading: &str,
    end_headings: &[&str],
) -> Option<String> {
    let normalized = body.replace("\r\n", "\n");
    let mut in_section = false;
    let mut active_fence: Option<(char, usize)> = None;
    let mut lines = Vec::new();
    for line in normalized.lines() {
        let trimmed = line.trim();
        if let Some((fence_char, fence_len)) = active_fence {
            if in_section {
                lines.push(line);
            }
            let close_len = trimmed
                .bytes()
                .take_while(|&b| b == fence_char as u8)
                .count();
            if close_len >= fence_len && trimmed[close_len..].trim().is_empty() {
                active_fence = None;
            }
            continue;
        }
        if let Some(first) = trimmed.chars().next().filter(|&c| c == '`' || c == '~') {
            let len = trimmed.bytes().take_while(|&b| b == first as u8).count();
            if len >= 3 && (first == '~' || !trimmed[len..].contains('`')) {
                active_fence = Some((first, len));
                if in_section {
                    lines.push(line);
                }
                continue;
            }
        }
        if !in_section {
            if trimmed == start_heading {
                in_section = true;
            }
            continue;
        }
        if end_headings.contains(&trimmed) {
            break;
        }
        lines.push(line);
    }
    if !in_section {
        return None;
    }
    truncate_release_notes(&lines.join("\n"))
}

fn extract_user_notes_section(body: &str) -> Option<String> {
    extract_markdown_section(body, "## Notes", RELEASE_NOTES_END_HEADINGS)
}

fn extract_zh_cn_notes_section(body: &str) -> Option<String> {
    extract_markdown_section(
        body,
        RELEASE_NOTES_ZH_CN_HEADING,
        RELEASE_NOTES_ZH_CN_END_HEADINGS,
    )
}

fn parse_github_release_notes(
    bytes: &[u8],
    version: &str,
    repo: &str,
) -> Option<FetchedReleaseNotes> {
    let payload: GitHubReleasePayload = serde_json::from_slice(bytes).ok()?;
    let notes = payload.body.as_deref().and_then(extract_user_notes_section);
    let highlights_localized = payload
        .body
        .as_deref()
        .and_then(extract_zh_cn_notes_section)
        .map(|zh| BTreeMap::from([("zh-CN".to_owned(), zh)]));
    if notes.is_none() && highlights_localized.is_none() {
        return None;
    }
    let url = payload
        .html_url
        .filter(|candidate| is_safe_github_release_url(candidate, repo));
    Some(FetchedReleaseNotes {
        version: version.to_owned(),
        notes: notes.unwrap_or_default(),
        highlights_localized,
        url,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum ManifestHighlightsLookup {
    Matched {
        highlights: Option<String>,
        highlights_localized: Option<BTreeMap<String, String>>,
        release_url: Option<String>,
    },
    VersionMismatch,
    Unavailable,
}

fn parse_manifest_highlights(
    bytes: &[u8],
    expected_version: &str,
    repo: Option<&str>,
) -> ManifestHighlightsLookup {
    let Ok(payload) = serde_json::from_slice::<ManifestHighlightsPayload>(bytes) else {
        return ManifestHighlightsLookup::Unavailable;
    };
    let Some(version) = payload.version.as_deref() else {
        return ManifestHighlightsLookup::Unavailable;
    };
    if version != expected_version {
        return ManifestHighlightsLookup::VersionMismatch;
    }
    let highlights = payload
        .highlights
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .and_then(truncate_release_notes);
    let highlights_localized = payload
        .highlights_localized
        .as_ref()
        .and_then(parse_highlights_localized_value);
    let release_url = payload
        .release_url
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .filter(|candidate| match repo {
            Some(expected_repo) => is_safe_github_release_url(candidate, expected_repo),
            None => is_safe_https_url(candidate),
        })
        .map(str::to_owned);
    ManifestHighlightsLookup::Matched {
        highlights,
        highlights_localized,
        release_url,
    }
}

async fn fetch_bounded_bytes(
    client: &reqwest::Client,
    url: &str,
    accept: Option<&str>,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, Error> {
    let mut request = client.get(url);
    if let Some(header) = accept {
        request = request.header(reqwest::header::ACCEPT, header);
    }
    let response = request
        .send()
        .await
        .map_err(|e| Error::Http(format!("{url}: {e}")))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(Error::Http(format!("{url}: HTTP {}", response.status())));
    }
    let mut stream = response.bytes_stream();
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Error::Http(format!("{url}: {e}")))?;
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= max_bytes {
            break;
        }
    }
    Ok(Some(buf))
}

/// Fetches user-facing release highlights for `version` on `info`'s channel when not cached locally.
pub async fn fetch_release_notes(
    info: &BuildInfo,
    version: &str,
) -> Result<Option<FetchedReleaseNotes>, Error> {
    if info.channel == Channel::Dev {
        return Ok(None);
    }
    let repo = if is_valid_github_repo(&info.repo) {
        info.repo.as_str()
    } else {
        DEFAULT_REPO
    };
    let client = https_only_http_client(REQUEST_TIMEOUT)?;
    let fallback_url = release_page_url(info, Some(version));

    let manifest_url = match info.channel {
        Channel::Dev => return Ok(None),
        Channel::Nightly => format!(
            "https://github.com/{repo}/releases/download/nightly/{}",
            nsh_updater::MANIFEST
        ),
        Channel::Release => {
            let Some(tag) = release_tag_for_version(version) else {
                return Ok(None);
            };
            format!(
                "https://github.com/{repo}/releases/download/{tag}/{}",
                nsh_updater::MANIFEST
            )
        }
    };

    if let Ok(Some(manifest_bytes)) =
        fetch_bounded_bytes(&client, &manifest_url, None, MAX_RELEASE_API_BYTES).await
    {
        match parse_manifest_highlights(&manifest_bytes, version, Some(repo)) {
            ManifestHighlightsLookup::Matched {
                highlights,
                highlights_localized,
                release_url,
            } => {
                if highlights.is_some() || highlights_localized.is_some() {
                    return Ok(Some(FetchedReleaseNotes {
                        version: version.to_owned(),
                        notes: highlights.unwrap_or_default(),
                        highlights_localized,
                        url: Some(release_url.unwrap_or(fallback_url)),
                    }));
                }
                // Routine nightly builds without highlights stay silent rather than surfacing boilerplate.
                if info.channel == Channel::Nightly {
                    return Ok(None);
                }
            }
            ManifestHighlightsLookup::VersionMismatch | ManifestHighlightsLookup::Unavailable => {
                if info.channel == Channel::Nightly {
                    return Ok(None);
                }
            }
        }
    } else if info.channel == Channel::Nightly {
        return Ok(None);
    }

    let Some(tag) = release_tag_for_version(version) else {
        return Ok(None);
    };
    let api_url = format!("https://api.github.com/repos/{repo}/releases/tags/{tag}");
    let Some(bytes) = fetch_bounded_bytes(
        &client,
        &api_url,
        Some("application/vnd.github+json"),
        MAX_RELEASE_API_BYTES,
    )
    .await?
    else {
        return Ok(None);
    };
    Ok(parse_github_release_notes(&bytes, version, repo))
}

struct PartFileGuard {
    part: Option<PathBuf>,
    final_path: Option<PathBuf>,
}

impl PartFileGuard {
    fn new(part: PathBuf) -> Self {
        Self {
            part: Some(part),
            final_path: None,
        }
    }

    fn arm_final(&mut self, final_path: PathBuf) {
        self.final_path = Some(final_path);
    }

    fn disarm(&mut self) {
        self.part = None;
        self.final_path = None;
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if let Some(part) = self.part.take() {
            let _ = std::fs::remove_file(part);
        }
        if let Some(final_path) = self.final_path.take() {
            let _ = std::fs::remove_file(final_path);
        }
    }
}

/// Streams `update` into `dir`, verifying its exact SHA-256 and byte length.
pub async fn download<F>(
    update: &AvailableUpdate,
    dir: &Path,
    mut on_progress: F,
) -> Result<PathBuf, Error>
where
    F: FnMut(Progress),
{
    let sha256 = update
        .sha256
        .as_deref()
        .ok_or_else(|| Error::NotInstallable("update manifest has no archive SHA-256".into()))?;
    let ext = archive_extension(&update.url).ok_or_else(|| {
        Error::NotInstallable(format!("unsupported archive format: {}", update.url))
    })?;
    tokio::fs::create_dir_all(dir).await?;

    // Keep both in-flight download and pre-staging archive at private hidden paths
    // so external cache cleanup never unlinks an archive before stage() opens it.
    let download_id = Uuid::new_v4();
    let part_path = dir.join(format!(".maka-update-{download_id}.part"));
    let final_path = dir.join(format!(
        ".maka-update-{}-{download_id}{ext}",
        sanitize_filename(&update.version)
    ));

    let client = http_client(DOWNLOAD_TIMEOUT)?;
    let response = client
        .get(&update.url)
        .send()
        .await
        .map_err(|e| Error::Http(format!("{}: {e}", update.url)))?;
    if !response.status().is_success() {
        return Err(Error::Http(format!(
            "{}: HTTP {}",
            update.url,
            response.status()
        )));
    }
    let total = update.size.or_else(|| response.content_length());
    let mut verifier = nsh_updater::Download::new(sha256, update.size);
    // Declared before `file` so reverse drop order closes the handle before deleting
    // the `.part` file on error or async task cancellation.
    let mut part_guard = PartFileGuard::new(part_path.clone());
    let mut file = tokio::fs::File::create(&part_path).await?;
    let mut stream = response.bytes_stream();
    on_progress(Progress { received: 0, total });
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Error::Http(format!("{}: {e}", update.url)))?;
        let received = verifier.update(&chunk)?;
        file.write_all(&chunk).await?;
        on_progress(Progress { received, total });
    }
    file.flush().await?;
    drop(file);
    verifier.finish()?;
    part_guard.arm_final(final_path.clone());
    let _ = tokio::fs::remove_file(&final_path).await;
    tokio::fs::rename(&part_path, &final_path).await?;
    part_guard.disarm();
    Ok(final_path)
}

pub async fn unpack_host(
    root: PathBuf,
    binary: &'static str,
    archive: PathBuf,
) -> Result<Staged, Error> {
    tokio::task::spawn_blocking(move || {
        let package = Package::directory(&root, &root.join(binary))
            .ok_or_else(|| Error::NotInstallable("invalid Host archive layout".into()))?;
        Ok(package.stage(&archive)?)
    })
    .await
    .map_err(|e| Error::Io(io::Error::other(e.to_string())))?
}

/// Unpacks and verifies `archive` beside `installation` without modifying
/// the installed files yet. Runs blocking filesystem/codesign work off the
/// async executor.
pub async fn stage(installation: Installation, archive: PathBuf) -> Result<StagedUpdate, Error> {
    tokio::task::spawn_blocking(move || {
        let staged = installation.package.stage(&archive)?;
        Ok(StagedUpdate {
            installation,
            staged,
        })
    })
    .await
    .map_err(|e| Error::Io(io::Error::other(e.to_string())))?
}

/// Swaps a verified staged update into place off the async executor.
pub async fn finish(staged: StagedUpdate) -> Result<PathBuf, Error> {
    tokio::task::spawn_blocking(move || {
        let _lease = staged.installation.lock()?;
        staged.replace()
    })
    .await
    .map_err(|e| Error::Io(io::Error::other(e.to_string())))?
}

impl LockedUpdate {
    pub fn unlock(self) -> StagedUpdate {
        self.update
    }

    /// Swaps a verified staged update into place off the async executor while
    /// keeping `guard` (such as a `RootLease` or launch lock) alive inside the
    /// blocking thread until `staged.finish()` actually returns, even if the
    /// awaiting future is cancelled.
    pub async fn finish_with_guard<G: Send + 'static>(self, guard: G) -> Result<PathBuf, Error> {
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let lease = self.lease;
            lease.validate()?;
            self.update.installation.verify_identity()?;
            self.update.replace()
        })
        .await
        .map_err(|e| Error::Io(io::Error::other(e.to_string())))?
    }
}

/// Exclusive writer lease on a State Root held across installation file swaps
/// so no candidate Host can start while binaries are being replaced.
pub struct RootLease(#[allow(dead_code)] RootOwner);

impl std::fmt::Debug for RootLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootLease").finish_non_exhaustive()
    }
}

/// Result of a non-blocking attempt to fence an existing State Root.
pub enum RootLeaseAttempt {
    /// The Root directory has not been initialized yet; no Host can own it.
    Absent,
    /// Exclusive writer lease acquired; hold across `finish()`.
    Acquired(Box<RootLease>),
    /// Another Host currently holds the Root (starting up or draining).
    Busy,
}

/// Non-destructive check for whether the local Maka Host has no active
/// runs, workers, goals, or in-flight invocations. Open idle desktop windows
/// and their passive read-only UI subscriptions do not count as busy.
pub async fn is_host_idle(endpoint: &Path, epoch: Uuid) -> Result<bool, Error> {
    HostClient::is_idle(endpoint, epoch, true)
        .await
        .map_err(|error| Error::HostStop(error.to_string()))
}

/// Atomically retires the local Maka Host only when no active runs, workers,
/// goals, or non-observation invocations are in flight, while allowing idle
/// connected desktop windows. Returns `Ok(None)` without disturbing the Host
/// when active work is running, or `Ok(Some(RootLease))` once drained.
pub async fn try_stop_host_if_idle(
    root: &Path,
    endpoint: &Path,
    epoch: Uuid,
) -> Result<Option<RootLease>, Error> {
    match HostClient::retire_if_idle_allowing_observations(endpoint, epoch).await {
        Ok(true) => wait_for_root_release(root, HOST_STOP_TIMEOUT)
            .await
            .map(Some),
        Ok(false) => Ok(None),
        Err(error) => {
            if HostClient::status(endpoint, Some(epoch))
                .await
                .is_ok_and(|status| !status.closed)
            {
                return Err(Error::HostStop(error.to_string()));
            }
            wait_for_root_release(root, HOST_STOP_TIMEOUT)
                .await
                .map(Some)
        }
    }
}

/// Gracefully interrupts and stops the running local Maka Host, then acquires
/// and returns the State Root's `RootOwner` writer lease so durable execution
/// has finished draining and no new Host can start while files are swapped.
pub async fn stop_host(root: &Path, endpoint: &Path, epoch: Uuid) -> Result<RootLease, Error> {
    if let Err(error) = HostClient::retire_with_options(endpoint, epoch, true, true).await
        && HostClient::status(endpoint, Some(epoch))
            .await
            .is_ok_and(|status| !status.closed)
    {
        return Err(Error::HostStop(error.to_string()));
    }
    wait_for_root_release(root, HOST_STOP_TIMEOUT).await
}

/// Atomically retires the running local Maka Host only when zero interactive
/// sessions are attached. With `interrupt = false`, also refuses while active
/// background runs are in flight; with `interrupt = true`, interrupts background
/// runs while still refusing connected desktop/CLI sessions under the Host's
/// `access_gate`. Returns `Ok(None)` without disturbing the Host when refused,
/// or `Ok(Some(RootLease))` once the Host has released its Root writer lease.
pub async fn try_stop_host_without_sessions(
    root: &Path,
    endpoint: &Path,
    epoch: Uuid,
    interrupt: bool,
) -> Result<Option<RootLease>, Error> {
    match HostClient::retire_if_no_sessions(endpoint, epoch, interrupt).await {
        Ok(true) => wait_for_root_release(root, HOST_STOP_TIMEOUT)
            .await
            .map(Some),
        Ok(false) => Ok(None),
        Err(error) => {
            if HostClient::status(endpoint, Some(epoch))
                .await
                .is_ok_and(|status| !status.closed)
            {
                return Err(Error::HostStop(error.to_string()));
            }
            wait_for_root_release(root, HOST_STOP_TIMEOUT)
                .await
                .map(Some)
        }
    }
}

/// Non-blocking attempt to acquire the exclusive `RootOwner` writer lease on
/// `root` without creating or modifying an uninitialized Root directory.
pub async fn try_acquire_root_lease(root: &Path) -> Result<RootLeaseAttempt, Error> {
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let namespaces =
            RootNamespaces::for_current_account().map_err(|e| Error::HostStop(e.to_string()))?;
        match RootOwner::open(&root, &namespaces) {
            Ok(owner) => Ok(RootLeaseAttempt::Acquired(Box::new(RootLease(owner)))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(RootLeaseAttempt::Absent),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(RootLeaseAttempt::Busy),
            Err(error) => Err(Error::HostStop(error.to_string())),
        }
    })
    .await
    .map_err(|e| Error::HostStop(e.to_string()))?
}

/// Waits until no live Host holds the exclusive `RootOwner` writer lease on
/// `root` and returns the acquired lease so callers can hold it across file swap.
pub async fn wait_for_root_release(root: &Path, timeout: Duration) -> Result<RootLease, Error> {
    let root = root.to_path_buf();
    let deadline = Instant::now() + timeout;
    tokio::task::spawn_blocking(move || {
        let namespaces =
            RootNamespaces::for_current_account().map_err(|e| Error::HostStop(e.to_string()))?;
        loop {
            match RootOwner::open(&root, &namespaces) {
                Ok(owner) => return Ok(RootLease(owner)),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(Error::HostStop(
                            "timed out waiting for Maka Host to finish draining and release its Root writer lease"
                                .into(),
                        ));
                    }
                    std::thread::sleep(HOST_STOP_POLL);
                }
                Err(error) => return Err(Error::HostStop(error.to_string())),
            }
        }
    })
    .await
    .map_err(|e| Error::HostStop(e.to_string()))?
}

/// Schedules `new_executable` to start once this process exits, stripping stale
/// `MAKA_HOST_*` connection variables so the restarted desktop launches the new
/// Host binary and lets durable execution resume active runs.
pub fn spawn_restarted_desktop(new_executable: &Path, root: Option<&Path>) -> Result<(), Error> {
    let pid = std::process::id();
    let mut command = restart_command(new_executable, root, pid);
    for stale in [
        "MAKA_HOST_ROOT",
        "MAKA_HOST_ENDPOINT",
        "MAKA_HOST_EPOCH",
        "MAKA_LAUNCHER",
        RELAUNCH_SUPPORTED_ENV,
    ] {
        command.env_remove(stale);
    }
    if let Some(root) = root {
        command.env(RESTART_ROOT_ENV, root);
    } else {
        command.env_remove(RESTART_ROOT_ENV);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
        command.spawn().map(drop).map_err(Error::from)
    }
    #[cfg(windows)]
    {
        spawn_windows_restart(&mut command).map_err(Error::from)
    }
}

#[cfg(windows)]
fn spawn_windows_restart(command: &mut Command) -> io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::{
        Foundation::ERROR_ACCESS_DENIED,
        System::{
            JobObjects::{
                JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, QueryInformationJobObject,
            },
            Threading::CREATE_BREAKAWAY_FROM_JOB,
        },
    };

    // The service launcher's last Job handle closes as the old desktop exits.
    match command.creation_flags(CREATE_BREAKAWAY_FROM_JOB).spawn() {
        Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            // NULL reports only the innermost Job. Win32 exposes no public API to
            // enumerate anonymous ancestor Jobs of the calling process.
            // SAFETY: the output
            // points to a writable, correctly sized structure for this info class.
            let queried = unsafe {
                QueryInformationJobObject(
                    std::ptr::null_mut(),
                    JobObjectExtendedLimitInformation,
                    (&raw mut limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                )
            };
            // Never inherit a kill-on-close Job. If breakaway is already allowed,
            // dropping the flag is not a remedy for an access denial.
            let no_retry = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_BREAKAWAY_OK
                | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
            if queried == 0 || limits.BasicLimitInformation.LimitFlags & no_retry != 0 {
                return Err(error);
            }
            // External grouping Jobs can forbid breakaway without killing their
            // members on close. Keep the replacement subject to that policy.
            command.creation_flags(0).spawn().map(drop)
        }
        result => result.map(drop),
    }
}

#[cfg(unix)]
fn restart_command(new_executable: &Path, root: Option<&Path>, pid: u32) -> Command {
    let tries = WAIT_LIMIT_SECS * 10;
    let script = format!(
        r#"i=0; while kill -0 "$0" 2>/dev/null && [ $i -lt {tries} ]; do sleep 0.1; i=$((i+1)); done; exec "$@""#
    );
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(script).arg(pid.to_string());
    if cfg!(target_os = "macos")
        && let Some(bundle) = app_bundle(new_executable)
    {
        // Launch macOS app bundles via LaunchServices so the restarted process
        // owns a live responsible PID instead of inheriting the exiting parent's.
        command.args(["/usr/bin/open", "-n"]);
        if let Some(root) = root.filter(|root| !root.as_os_str().is_empty()) {
            let mut env = std::ffi::OsString::from(RESTART_ROOT_ENV);
            env.push("=");
            env.push(root);
            command.arg("--env").arg(env);
        }
        command.arg(bundle);
    } else {
        command.arg(new_executable);
    }
    command
}

#[cfg(windows)]
fn restart_command(new_executable: &Path, _root: Option<&Path>, pid: u32) -> Command {
    let mut command = Command::new(new_executable);
    command.env(RESTART_WAIT_PID_ENV, pid.to_string());
    command
}

fn http_client(timeout: Duration) -> Result<reqwest::Client, Error> {
    reqwest::Client::builder()
        .user_agent(format!("maka-updater/{}", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .build()
        .map_err(|e| Error::Http(e.to_string()))
}

fn https_only_http_client(timeout: Duration) -> Result<reqwest::Client, Error> {
    reqwest::Client::builder()
        .user_agent(format!("maka-updater/{}", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .timeout(timeout)
        .build()
        .map_err(|e| Error::Http(e.to_string()))
}

async fn fetch_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, Error> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| Error::Http(format!("{url}: {e}")))?;
    if !response.status().is_success() {
        return Err(Error::Http(format!("{url}: HTTP {}", response.status())));
    }
    response
        .bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| Error::Http(format!("{url}: {e}")))
}

fn archive_extension(url: &str) -> Option<&'static str> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if path.ends_with(".tar.gz") {
        Some(".tar.gz")
    } else if path.ends_with(".tgz") {
        Some(".tgz")
    } else if path.ends_with(".zip") {
        Some(".zip")
    } else {
        None
    }
}

fn sanitize_filename(version: &str) -> String {
    version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Returns the enclosing macOS app for an executable in its `Contents/MacOS` directory.
#[cfg(unix)]
pub fn app_bundle(exe: &Path) -> Option<&Path> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then_some(bundle)
}

#[cfg(not(target_os = "macos"))]
fn is_cargo_target_dir(dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !matches!(name, "debug" | "release") {
        return false;
    }
    dir.ancestors()
        .skip(1)
        .take(2)
        .any(|p| p.file_name().and_then(|n| n.to_str()) == Some("target"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest as _, Sha256};
    use std::collections::BTreeMap;
    use tokio::io::AsyncReadExt as _;

    const TEST_PUBLIC_KEY: &str = "oGP7zSYfzVnmOd519QY4J2Xqr44gvInzQLuz0lzR54E=";
    const TEST_SECRET_KEY: &str = "5V38Ej8EjohdJV5f3Zwfe1/XAnAZt8tf9aQGn0IOFK8=";

    #[test]
    fn channel_isolation_rejects_cross_channel_versions() {
        assert!(!accepts_version(Channel::Dev, "0.2.0"));
        assert!(!accepts_version(Channel::Dev, "0.2.0-nightly.20261121.1"));

        assert!(accepts_version(Channel::Release, "0.2.1"));
        assert!(!accepts_version(
            Channel::Release,
            "0.2.1-nightly.20261121.1"
        ));
        assert!(!accepts_version(Channel::Release, "0.2.1-rc.1"));

        assert!(accepts_version(
            Channel::Nightly,
            "0.2.0-nightly.20261121.1"
        ));
        assert!(!accepts_version(Channel::Nightly, "0.2.1"));
        assert!(!accepts_version(Channel::Nightly, "0.2.1-rc.1"));
    }

    #[test]
    fn newer_version_uses_semver_ordering() {
        assert!(is_newer_version(
            "0.2.0-nightly.20261121.10",
            "0.2.0-nightly.20261121.9"
        ));
        assert!(is_newer_version(
            "0.2.0-nightly.20261122.1",
            "0.2.0-nightly.20261121.99"
        ));
        assert!(is_newer_version("0.2.1", "0.2.0"));
        assert!(!is_newer_version(
            "0.2.0-nightly.20261121.1",
            "0.2.0-nightly.20261121.1"
        ));
        assert!(!is_newer_version(
            "0.2.0-nightly.20261121.1",
            "0.2.0-nightly.20261121.2"
        ));
        assert!(!is_newer_version("not-a-version", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "not-a-version"));
    }

    #[test]
    fn nightly_config_requires_public_key_and_targets_nightly_tag() {
        let missing = BuildInfo {
            channel: Channel::Nightly,
            version: "0.2.0-nightly.20261121.1".into(),
            repo: "apache/maka".into(),
            public_key: None,
        };
        assert!(matches!(missing.config(), Err(Error::MissingPublicKey)));

        let valid = BuildInfo {
            public_key: Some(TEST_PUBLIC_KEY.into()),
            ..missing
        };
        let config = valid.config().unwrap().unwrap();
        assert_eq!(
            config.manifest_url(),
            "https://github.com/apache/maka/releases/download/nightly/latest.json"
        );
        assert_eq!(
            config.signature_url().as_deref(),
            Some("https://github.com/apache/maka/releases/download/nightly/latest.json.sig")
        );
    }

    #[test]
    fn release_config_targets_github_latest_release() {
        let info = BuildInfo {
            channel: Channel::Release,
            version: "0.2.0".into(),
            repo: "apache/maka".into(),
            public_key: None,
        };
        let config = info.config().unwrap().unwrap();
        assert_eq!(
            config.manifest_url(),
            "https://github.com/apache/maka/releases/latest/download/latest.json"
        );
    }

    #[test]
    fn node_nightly_manifest_signature_verifies_with_nsh_updater() {
        let sample = br#"{"id":"org.apache.maka.desktop","version":"0.2.0-nightly.20261121.2"}"#;
        let node_sig = b"FRCQsh5Ht43NYGF8hgM462ZZF8aFoMF9A+sNGmBl1Ux95o7RLh+iOts2qjRLdNoT1Yx+nG45bofDfhq5YKUiCg==";
        nsh_updater::verify(TEST_PUBLIC_KEY, sample, node_sig).unwrap();
    }

    #[test]
    fn dev_channel_disables_updates() {
        let info = BuildInfo {
            channel: Channel::Dev,
            version: "0.2.0".into(),
            repo: "apache/maka".into(),
            public_key: Some(TEST_PUBLIC_KEY.into()),
        };
        assert!(info.config().unwrap().is_none());
    }

    async fn serve_once(routes: BTreeMap<String, Vec<u8>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..routes.len() + 2 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, body) = match routes.get(path) {
                        Some(bytes) => ("200 OK", bytes.as_slice()),
                        None => ("404 Not Found", b"not found".as_slice()),
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn signed_nightly_check_and_verified_download_round_trip() {
        let archive_bytes = b"fake-tar-gz-payload-for-hash-verification".to_vec();
        let sha256 = Sha256::digest(&archive_bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let mut platforms = BTreeMap::new();
        let mut asset = nsh_updater::Asset::default();
        asset.url = "Maka-nightly-test.tar.gz".into();
        asset.sha256 = Some(sha256.clone());
        asset.size = Some(archive_bytes.len() as u64);
        platforms.insert(nsh_updater::platform(), asset);

        let mut manifest = nsh_updater::Manifest::default();
        manifest.id = APP_ID.into();
        manifest.version = "0.2.0-nightly.20261121.2".into();
        manifest.notes = Some("Nightly test".into());
        manifest.platforms = platforms;

        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        let sig_bytes = nsh_updater::sign(TEST_SECRET_KEY, &manifest_bytes)
            .unwrap()
            .into_bytes();

        let mut routes = BTreeMap::new();
        routes.insert("/latest.json".into(), manifest_bytes);
        routes.insert("/latest.json.sig".into(), sig_bytes);
        routes.insert("/Maka-nightly-test.tar.gz".into(), archive_bytes.clone());
        let base = serve_once(routes).await;

        let mut config = nsh_updater::Config::default();
        config.id = APP_ID.into();
        config.version = "0.2.0-nightly.20261121.1".into();
        config.url = Some(format!("{base}/latest.json"));
        config.public_key = Some(TEST_PUBLIC_KEY.into());

        // Release channel must ignore a nightly prerelease even if pointed at the same manifest.
        let cross = check_with_config(Channel::Release, &config, &nsh_updater::platform())
            .await
            .unwrap();
        assert!(cross.is_none());

        // Nightly channel accepts the newer nightly build.
        let found = check_with_config(Channel::Nightly, &config, &nsh_updater::platform())
            .await
            .unwrap()
            .expect("expected nightly update");
        assert_eq!(found.version, "0.2.0-nightly.20261121.2");

        // Download verifies exact SHA-256 and preserves archive extension.
        let temp = tempfile::tempdir().unwrap();
        let mut last_received = 0;
        let path = download(&found, temp.path(), |p| last_received = p.received)
            .await
            .unwrap();
        assert_eq!(last_received, archive_bytes.len() as u64);
        assert!(path.to_string_lossy().ends_with(".tar.gz"));
        assert_eq!(std::fs::read(&path).unwrap(), archive_bytes);
    }

    #[tokio::test]
    async fn download_rejects_corrupted_bytes_and_cleans_part_file() {
        let mut routes = BTreeMap::new();
        routes.insert("/bad.tar.gz".into(), b"corrupted".to_vec());
        let base = serve_once(routes).await;

        let update = AvailableUpdate {
            version: "0.2.0-nightly.20261121.3".into(),
            notes: None,
            highlights: None,
            highlights_localized: None,
            release_url: None,
            url: format!("{base}/bad.tar.gz"),
            sha256: Some("0".repeat(64)),
            size: Some(9),
        };
        let temp = tempfile::tempdir().unwrap();
        let err = download(&update, temp.path(), |_| {}).await.unwrap_err();
        assert!(matches!(err, Error::Updater(_)));
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_installation_requires_self_contained_app_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let macos_dir = temp.path().join("Maka.app/Contents/MacOS");
        std::fs::create_dir_all(&macos_dir).unwrap();
        let shell = macos_dir.join("maka-desktop-shell");
        std::fs::write(&shell, b"shell").unwrap();

        // Without bundled sibling `maka`, in-place update is refused.
        assert!(installation_for_executable(&shell).is_err());

        // With sibling `maka`, the whole Maka.app bundle is the installation root.
        std::fs::write(macos_dir.join("maka"), b"cli").unwrap();
        let install = installation_for_executable(&shell).unwrap();
        assert!(install.can_install());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn shared_bin_directories_are_not_replaceable() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["maka", "maka-desktop-shell", "maka-python-worker"] {
            std::fs::write(
                dir.path()
                    .join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
                b"fixture",
            )
            .unwrap();
        }
        #[cfg(windows)]
        std::fs::write(dir.path().join("maka-service.exe"), b"fixture").unwrap();
        let installation = installation_for_executable(
            &dir.path()
                .join(format!("maka{}", std::env::consts::EXE_SUFFIX)),
        )
        .unwrap();
        installation.require_dedicated().unwrap();
        std::fs::write(dir.path().join("start-server.sh"), b"custom script").unwrap();
        assert!(installation.require_dedicated().is_err());
    }

    #[test]
    fn installation_rejects_concurrent_and_superseded_writers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Maka");
        std::fs::create_dir(&root).unwrap();
        let launcher = root.join("maka");
        let shell = root.join("shell");
        std::fs::write(&launcher, b"launcher").unwrap();
        std::fs::write(&shell, b"shell").unwrap();
        let server = Installation::open(root.clone(), &launcher).unwrap();
        let desktop = Installation::open(root, &shell).unwrap();
        let lease = server.lock().unwrap();
        assert!(desktop.lock().is_err());
        std::fs::rename(&shell, shell.with_extension("old")).unwrap();
        std::fs::write(&shell, b"replacement").unwrap();
        drop(lease);
        assert!(matches!(desktop.lock(), Err(Error::NotInstallable(_))));
    }

    #[tokio::test]
    async fn stage_and_finish_replaces_directory_from_tar_gz_archive() {
        use flate2::{Compression, write::GzEncoder};
        use std::env::consts::EXE_SUFFIX;

        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("maka");
        std::fs::create_dir_all(&installed).unwrap();
        let exe = installed.join(format!("maka-desktop-shell{EXE_SUFFIX}"));
        let cli = installed.join(format!("maka{EXE_SUFFIX}"));
        std::fs::write(&exe, b"#!/bin/sh\necho old\n").unwrap();
        std::fs::write(&cli, b"#!/bin/sh\necho old-cli\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            for path in [&exe, &cli] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        #[cfg(windows)]
        std::fs::write(installed.join("maka-service.exe"), b"service").unwrap();
        let archive_path = temp.path().join("maka-new.tar.gz");
        {
            let file = std::fs::File::create(&archive_path).unwrap();
            let encoder = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(encoder);
            for (name, bytes) in [
                (
                    format!("maka/maka-desktop-shell{EXE_SUFFIX}"),
                    b"#!/bin/sh\necho new\n".as_slice(),
                ),
                (
                    format!("maka/maka{EXE_SUFFIX}"),
                    b"#!/bin/sh\necho new-cli\n".as_slice(),
                ),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append_data(&mut header, name, bytes).unwrap();
            }
            builder.into_inner().unwrap().finish().unwrap();
        }

        let install = Installation::open(installed.clone(), &exe).unwrap();
        std::fs::write(
            installed.join(format!("maka-python-worker{EXE_SUFFIX}")),
            b"worker",
        )
        .unwrap();
        let contender = stage(install.clone(), archive_path.clone()).await.unwrap();
        let locked = stage(install.clone(), archive_path.clone())
            .await
            .unwrap()
            .lock()
            .await
            .unwrap();
        assert!(matches!(
            contender.lock().await,
            Err(Error::NotInstallable(_))
        ));
        assert!(temp.path().join(".maka.update.lock").is_file());
        let state = installed.join("state");
        std::fs::create_dir(&state).unwrap();
        let db = state.join("server.sqlite");
        std::fs::write(&db, b"live server data").unwrap();
        assert!(matches!(
            locked.finish_with_guard(()).await,
            Err(Error::NotInstallable(_))
        ));
        assert_eq!(std::fs::read(&db).unwrap(), b"live server data");
        assert_eq!(std::fs::read(&exe).unwrap(), b"#!/bin/sh\necho old\n");
        std::fs::remove_dir_all(state).unwrap();

        let stale = stage(install.clone(), archive_path.clone()).await.unwrap();
        let staged = stage(install, archive_path).await.unwrap();
        let replaced_exe = finish(staged).await.unwrap();
        assert_eq!(replaced_exe, exe);
        assert!(matches!(finish(stale).await, Err(Error::NotInstallable(_))));
        assert_eq!(std::fs::read(&exe).unwrap(), b"#!/bin/sh\necho new\n");
        assert_eq!(std::fs::read(&cli).unwrap(), b"#!/bin/sh\necho new-cli\n");
    }

    #[tokio::test]
    async fn wait_for_root_release_blocks_until_writer_lease_is_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let root_path = temp.path().join("host-root");
        let namespaces = RootNamespaces::for_current_account().unwrap();
        let owner = RootOwner::create(&root_path, &namespaces).unwrap();

        // While the writer lease is held, a short wait must fail rather than claiming Host stopped.
        let err = wait_for_root_release(&root_path, Duration::from_millis(150))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::HostStop(_)));

        // Releasing the lease allows wait_for_root_release to acquire and hold the lease.
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(owner);
        });
        let lease = wait_for_root_release(&root_path, Duration::from_secs(3))
            .await
            .unwrap();
        releaser.join().unwrap();

        // While the updater holds RootLease, no candidate can acquire the Root.
        assert!(matches!(
            try_acquire_root_lease(&root_path).await.unwrap(),
            RootLeaseAttempt::Busy
        ));
        drop(lease);
        assert!(matches!(
            try_acquire_root_lease(&root_path).await.unwrap(),
            RootLeaseAttempt::Acquired(_)
        ));
        assert!(matches!(
            try_acquire_root_lease(&temp.path().join("missing-root"))
                .await
                .unwrap(),
            RootLeaseAttempt::Absent
        ));
    }

    #[test]
    fn remove_stale_leftovers_preserves_live_pid_stage_and_old_backups_and_deletes_dead_ones() {
        let temp = tempfile::tempdir().unwrap();
        let app_dir = temp.path().join("maka");
        std::fs::create_dir_all(&app_dir).unwrap();

        // Spawn a short-lived child so we have a real live PID distinct from our own PID.
        #[cfg(unix)]
        let mut child = Command::new("/bin/sleep").arg("10").spawn().unwrap();
        #[cfg(windows)]
        let mut child = Command::new("cmd")
            .args(["/C", "timeout /T 10 /NOBREAK > NUL"])
            .spawn()
            .unwrap();
        let live_pid = child.id();

        let live_stage = temp
            .path()
            .join(format!(".nsh-updater-staged-{live_pid}.3-maka"));
        let dead_stage = temp.path().join(".nsh-updater-staged-99999999.2-maka");
        let dead_stage_legacy = temp.path().join(".nsh-updater-staged-99999999-maka");
        let live_old_dir = temp
            .path()
            .join(format!(".nsh-updater-old-{live_pid}-maka"));
        let dead_old_dir = temp.path().join(".nsh-updater-old-99999999-maka");
        let live_old_file = app_dir.join(format!(".nsh-updater-old-{live_pid}-maka.exe"));
        let dead_old_file = app_dir.join(".nsh-updater-old-99999999-maka.exe");
        std::fs::create_dir_all(&live_stage).unwrap();
        std::fs::create_dir_all(&dead_stage).unwrap();
        std::fs::create_dir_all(&dead_stage_legacy).unwrap();
        std::fs::create_dir_all(&live_old_dir).unwrap();
        std::fs::create_dir_all(&dead_old_dir).unwrap();
        std::fs::write(&live_old_file, b"live-rollback").unwrap();
        std::fs::write(&dead_old_file, b"dead-leftover").unwrap();

        remove_stale_leftovers_for(&app_dir, Path::new("maka-desktop-shell"));

        let _ = child.kill();
        let _ = child.wait();

        assert!(
            live_stage.is_dir(),
            "live process staging directory must not be deleted"
        );
        assert!(
            !dead_stage.exists(),
            "dead process sequenced staging directory should be cleaned"
        );
        assert!(
            !dead_stage_legacy.exists(),
            "dead process legacy staging directory should be cleaned"
        );
        assert!(
            live_old_dir.is_dir(),
            "live process directory rollback backup must not be deleted"
        );
        assert!(
            !dead_old_dir.exists(),
            "dead process directory backup should be cleaned"
        );
        assert!(
            live_old_file.is_file(),
            "live process file rollback backup must not be deleted"
        );
        assert!(
            !dead_old_file.exists(),
            "dead process renamed binary leftover should be cleaned"
        );
    }

    #[tokio::test]
    async fn cancelled_download_removes_partial_file() {
        use tokio::io::AsyncWriteExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (hold_tx, hold_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let header = "HTTP/1.1 200 OK\r\nContent-Length: 262144\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(&vec![0x5au8; 131_072]).await;
            let _ = socket.flush().await;
            let _ = hold_rx.await;
        });

        let dir = tempfile::tempdir().unwrap();
        let update = AvailableUpdate {
            version: "0.2.0-nightly.99".into(),
            notes: None,
            highlights: None,
            highlights_localized: None,
            release_url: None,
            url: format!("http://{addr}/maka.tar.gz"),
            sha256: Some("0".repeat(64)),
            size: Some(262_144),
        };
        let (received_tx, received_rx) = tokio::sync::oneshot::channel::<()>();
        let mut received_tx = Some(received_tx);
        let download_dir = dir.path().to_path_buf();
        let task = tokio::spawn(async move {
            let _ = download(&update, &download_dir, |progress| {
                if progress.received >= 65_536
                    && let Some(tx) = received_tx.take()
                {
                    let _ = tx.send(());
                }
            })
            .await;
        });

        received_rx.await.unwrap();
        task.abort();
        let _ = task.await;
        let _ = hold_tx.send(());
        let _ = server.await;

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert!(
            leftovers.is_empty(),
            "expected no .part leftovers after abort, found: {leftovers:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_restart_command_uses_open_with_restart_root_env() {
        let exe = Path::new("/Applications/Maka.app/Contents/MacOS/maka-desktop-shell");
        let root = Path::new("/tmp/maka root");
        let command = restart_command(exe, Some(root), 4242);
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &args[3..],
            &[
                "/usr/bin/open",
                "-n",
                "--env",
                "MAKA_RESTART_ROOT=/tmp/maka root",
                "/Applications/Maka.app",
            ]
        );
    }

    #[test]
    fn release_page_url_uses_incubating_tag_and_channel_conventions() {
        let release = BuildInfo {
            channel: Channel::Release,
            version: "0.4.0".into(),
            repo: "apache/maka".into(),
            public_key: None,
        };
        assert_eq!(
            release_page_url(&release, Some("0.4.0")),
            "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        );
        assert_eq!(
            release_page_url(&release, Some("v0.4.0-incubating")),
            "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        );
        assert_eq!(
            release_page_url(&release, Some("../evil")),
            "https://github.com/apache/maka/releases"
        );

        let nightly = BuildInfo {
            channel: Channel::Nightly,
            version: "0.4.0-nightly.1".into(),
            repo: "bad/repo/extra".into(),
            public_key: None,
        };
        assert_eq!(
            release_page_url(&nightly, Some("0.4.0-nightly.1")),
            "https://github.com/apache/maka/releases/tag/nightly"
        );

        let dev = BuildInfo {
            channel: Channel::Dev,
            version: "0.4.0".into(),
            repo: "apache/maka".into(),
            public_key: None,
        };
        assert_eq!(
            release_page_url(&dev, Some("0.4.0")),
            "https://github.com/apache/maka/releases"
        );
    }

    #[test]
    fn parse_manifest_highlights_ignores_boilerplate_notes_and_validates_release_url() {
        // Routine nightly manifest only carries boilerplate `notes` and no `highlights`.
        let routine_nightly = br###"{
            "id": "org.apache.maka.desktop",
            "version": "0.3.0-nightly.20261211.82",
            "notes": "Unofficial developer nightly build 0.3.0-nightly.20261211.82 (abcdef123456). Not an official Apache Software Foundation release.",
            "releaseUrl": "https://github.com/apache/maka/releases/tag/nightly"
        }"###;
        assert_eq!(
            parse_manifest_highlights(
                routine_nightly,
                "0.3.0-nightly.20261211.82",
                Some("apache/maka")
            ),
            ManifestHighlightsLookup::Matched {
                highlights: None,
                highlights_localized: None,
                release_url: Some("https://github.com/apache/maka/releases/tag/nightly".into()),
            }
        );

        // Release manifest with explicit user-facing highlights and canonical releaseUrl.
        let release_with_highlights = br###"{
            "id": "org.apache.maka.desktop",
            "version": "0.4.0",
            "notes": "Apache Maka 0.4.0 (incubating) (abcdef123456)",
            "highlights": "- Faster startup\n- Improved workspace preview",
            "releaseUrl": "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        }"###;
        assert_eq!(
            parse_manifest_highlights(release_with_highlights, "0.4.0", Some("apache/maka")),
            ManifestHighlightsLookup::Matched {
                highlights: Some("- Faster startup\n- Improved workspace preview".into()),
                highlights_localized: None,
                release_url: Some(
                    "https://github.com/apache/maka/releases/tag/v0.4.0-incubating".into()
                ),
            }
        );

        // Release manifest with localized highlights normalizes keys and filters malformed entries.
        let bilingual_release = r####"{
            "id": "org.apache.maka.desktop",
            "version": "0.4.0",
            "highlights": "- Faster startup",
            "highlightsLocalized": {
                "zh_cn": "### 更新亮点\n\n- 启动更快\u0000",
                "bad key!": "- ignored",
                "ja": "   ",
                "fr": 42
            },
            "releaseUrl": "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        }"####
            .as_bytes();
        assert_eq!(
            parse_manifest_highlights(bilingual_release, "0.4.0", Some("apache/maka")),
            ManifestHighlightsLookup::Matched {
                highlights: Some("- Faster startup".into()),
                highlights_localized: Some(BTreeMap::from([(
                    "zh-CN".into(),
                    "### 更新亮点\n\n- 启动更快".into(),
                )])),
                release_url: Some(
                    "https://github.com/apache/maka/releases/tag/v0.4.0-incubating".into()
                ),
            }
        );

        // Moving nightly manifest with a newer version must not bind to an older build.
        assert_eq!(
            parse_manifest_highlights(
                routine_nightly,
                "0.3.0-nightly.20261210.80",
                Some("apache/maka")
            ),
            ManifestHighlightsLookup::VersionMismatch
        );

        // Untrusted releaseUrl is dropped while highlights remain valid.
        let untrusted_url = br###"{
            "version": "0.4.0",
            "highlights": "- Fix crash",
            "releaseUrl": "https://evil.example/apache/maka/releases/tag/v0.4.0"
        }"###;
        assert_eq!(
            parse_manifest_highlights(untrusted_url, "0.4.0", Some("apache/maka")),
            ManifestHighlightsLookup::Matched {
                highlights: Some("- Fix crash".into()),
                highlights_localized: None,
                release_url: None,
            }
        );

        // Non-string highlights values (array/object/etc.) yield None without dropping a valid releaseUrl.
        let array_highlights = br###"{
            "version": "0.4.0",
            "highlights": ["Faster startup", "Improved PDF preview"],
            "highlightsLocalized": ["not", "an", "object"],
            "releaseUrl": "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        }"###;
        assert_eq!(
            parse_manifest_highlights(array_highlights, "0.4.0", Some("apache/maka")),
            ManifestHighlightsLookup::Matched {
                highlights: None,
                highlights_localized: None,
                release_url: Some(
                    "https://github.com/apache/maka/releases/tag/v0.4.0-incubating".into()
                ),
            }
        );

        let malformed_highlights = br###"{
            "version": "0.4.0",
            "highlights": { "unexpected": true },
            "releaseUrl": "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        }"###;
        assert_eq!(
            parse_manifest_highlights(malformed_highlights, "0.4.0", Some("apache/maka")),
            ManifestHighlightsLookup::Matched {
                highlights: None,
                highlights_localized: None,
                release_url: Some(
                    "https://github.com/apache/maka/releases/tag/v0.4.0-incubating".into()
                ),
            }
        );

        // Malformed releaseUrl yields None without dropping valid highlights.
        let malformed_release_url = br###"{
            "version": "0.4.0",
            "highlights": "- Fix crash",
            "releaseUrl": 12345
        }"###;
        assert_eq!(
            parse_manifest_highlights(malformed_release_url, "0.4.0", Some("apache/maka")),
            ManifestHighlightsLookup::Matched {
                highlights: Some("- Fix crash".into()),
                highlights_localized: None,
                release_url: None,
            }
        );
    }

    #[test]
    fn available_update_deserializes_legacy_and_localized_payloads() {
        let legacy_json = r###"{
            "version": "0.3.1",
            "notes": "Bug fixes",
            "url": "https://github.com/apache/maka/releases/download/v0.3.1/Maka.tar.gz",
            "sha256": null,
            "size": 1024
        }"###;
        let parsed: AvailableUpdate = serde_json::from_str(legacy_json).expect("legacy json");
        assert_eq!(parsed.version, "0.3.1");
        assert_eq!(parsed.notes.as_deref(), Some("Bug fixes"));
        assert_eq!(parsed.highlights, None);
        assert_eq!(parsed.highlights_localized, None);
        assert_eq!(parsed.release_url, None);
        let serialized_legacy = serde_json::to_value(&parsed).expect("serialize legacy");
        assert!(serialized_legacy.get("highlightsLocalized").is_none());

        let localized_json = r###"{
            "version": "0.4.0",
            "notes": "Apache Maka 0.4.0",
            "highlights": "- Faster startup",
            "highlightsLocalized": { "zh-CN": "- 启动更快" },
            "releaseUrl": "https://github.com/apache/maka/releases/tag/v0.4.0-incubating",
            "url": "https://github.com/apache/maka/releases/download/v0.4.0-incubating/Maka.tar.gz",
            "sha256": null,
            "size": 2048
        }"###;
        let parsed_localized: AvailableUpdate =
            serde_json::from_str(localized_json).expect("localized json");
        assert_eq!(
            parsed_localized.highlights_localized,
            Some(BTreeMap::from([("zh-CN".into(), "- 启动更快".into())]))
        );
    }

    #[test]
    fn parse_github_release_notes_extracts_bilingual_sections_separately() {
        let bilingual_body = r####"{
            "body": "## Release Info\n- **Version**: `0.4.0`\n\n## Notes\n\n### Highlights\n\n- Faster startup\n\n## Notes (简体中文)\n\n### 更新亮点\n\n- 启动速度提升\n\n## Downloads\n| macOS |",
            "html_url": "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        }"####
            .as_bytes();
        let parsed =
            parse_github_release_notes(bilingual_body, "0.4.0", "apache/maka").expect("parsed");
        assert_eq!(parsed.notes, "### Highlights\n\n- Faster startup");
        assert_eq!(
            parsed.highlights_localized,
            Some(BTreeMap::from([(
                "zh-CN".into(),
                "### 更新亮点\n\n- 启动速度提升".into(),
            )]))
        );
        assert_eq!(
            parsed.url.as_deref(),
            Some("https://github.com/apache/maka/releases/tag/v0.4.0-incubating")
        );
    }

    #[test]
    fn sanitize_highlights_localized_caps_entry_count_and_truncates_oversized_utf8() {
        let mut many = BTreeMap::new();
        for i in 0..(MAX_LOCALIZED_HIGHLIGHTS_ENTRIES + 5) {
            let tag = format!("en-{}", 100 + i);
            many.insert(tag, format!("- Item {i}"));
        }
        // POSIX charset/modifier suffixes are rejected as manifest locale keys.
        many.insert("zh_CN.UTF-8".into(), "- rejected posix".into());
        many.insert("de_DE@euro".into(), "- rejected modifier".into());

        let sanitized = sanitize_highlights_localized(&many).expect("sanitized");
        assert_eq!(sanitized.len(), MAX_LOCALIZED_HIGHLIGHTS_ENTRIES);
        assert!(!sanitized.contains_key("zh-CN"));
        assert!(!sanitized.contains_key("de-DE"));

        // >32 KiB multi-byte Chinese highlights truncate cleanly on a UTF-8 char boundary without panic.
        let oversized_zh = "你".repeat(MAX_RELEASE_NOTES_BYTES);
        let payload = serde_json::json!({
            "version": "0.4.0",
            "highlightsLocalized": {
                "zh-CN": oversized_zh,
            },
        });
        let bytes = serde_json::to_vec(&payload).expect("serialize payload");
        match parse_manifest_highlights(&bytes, "0.4.0", Some("apache/maka")) {
            ManifestHighlightsLookup::Matched {
                highlights_localized: Some(map),
                ..
            } => {
                let truncated = map.get("zh-CN").expect("zh-CN entry");
                assert!(truncated.len() <= MAX_RELEASE_NOTES_BYTES);
                assert!(!truncated.is_empty());
                assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
            }
            other => panic!("expected matched localized highlights, got {other:?}"),
        }
    }

    #[test]
    fn parse_github_release_notes_extracts_only_user_notes_section_and_bounds_size() {
        // Real RELEASE_NOTES.md template without ## Notes yields None (no disclaimer noise).
        let boilerplate_only = br###"{
            "body": "> [!WARNING]\n> UNOFFICIAL\n\n## Build Info\n- Version: 0.4.0\n\n## Downloads\n| macOS |\n\n## Apache Incubator Disclaimer\nApache Maka is undergoing incubation.",
            "html_url": "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        }"###;
        assert!(parse_github_release_notes(boilerplate_only, "0.4.0", "apache/maka").is_none());

        // Real RELEASE_NOTES.md template with ## Notes preserves nested ## subheadings
        // (such as ## Highlights / ## Bug Fixes) and fenced code blocks until the template
        // section boundary (## Downloads / ## Install (Current Nightly) / etc.).
        let with_subheadings = br###"{
            "body": "## Release Info\n- **Version**: `0.4.0`\n\n## Notes\n\n## Highlights\n- Faster startup\n- Added PDF preview\n\n## Bug Fixes\n- Fixed reconnect loop\n\n```md\n## Downloads\n```\n\n## Downloads\n| macOS |\n\n## Apache Incubator Disclaimer\nApache Maka is undergoing incubation.",
            "html_url": "https://github.com/apache/maka/releases/tag/v0.4.0-incubating"
        }"###;
        let parsed = parse_github_release_notes(with_subheadings, "0.4.0", "apache/maka").unwrap();
        assert_eq!(
            parsed.notes,
            "## Highlights\n- Faster startup\n- Added PDF preview\n\n## Bug Fixes\n- Fixed reconnect loop\n\n```md\n## Downloads\n```"
        );
        assert_eq!(
            parsed.url.as_deref(),
            Some("https://github.com/apache/maka/releases/tag/v0.4.0-incubating")
        );

        assert!(!is_safe_https_url("http://github.com/apache/maka"));
        assert!(!is_safe_https_url("javascript:alert(1)"));
        assert!(!is_safe_https_url(
            "https://user:pass@github.com/apache/maka"
        ));

        let oversized = "你".repeat(MAX_RELEASE_NOTES_BYTES);
        let truncated = truncate_release_notes(&oversized).unwrap();
        assert!(truncated.len() <= MAX_RELEASE_NOTES_BYTES);
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
    }

    #[test]
    fn version_comparison_covers_nightly_stable_and_downgrade_edges() {
        assert!(is_newer_version(
            "0.3.0-nightly.20261211.82",
            "0.3.0-nightly.20261210.80"
        ));
        assert!(is_newer_version("0.3.0", "0.3.0-nightly.20261211.82"));
        assert!(is_newer_version("0.3.1", "0.3.0"));
        assert!(!is_newer_version("0.3.0", "0.3.0"));
        assert!(!is_newer_version("0.3.0", "0.3.1"));
        assert!(!is_newer_version("0.3.0-nightly.20261211.82", "0.3.0"));
        assert!(!is_newer_version("invalid", "0.3.0"));
        assert_eq!(
            compare_versions("0.3.0-nightly.20261211.82", "0.3.0-nightly.20261210.80"),
            std::cmp::Ordering::Greater
        );
    }
}
