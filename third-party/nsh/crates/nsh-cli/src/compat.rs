//! `nsh compat`: keeps a Rust nshm's API compatible across its releases.
//!
//! A host links an nshm at one version and runs packages built against
//! others, so each version says what it offers. `record` writes the
//! nshm's API record into its crate, which it commits and publishes with
//! the crate:
//!
//! ```text
//! nsh-api/
//!   types/<specifier>.d.ts   the declarations apps build against, as
//!                            `.nsh/types` holds them
//!   since.txt                `<file>: <Name>[.<member>] <version>`: the
//!                            version that first offered each one
//! ```
//!
//! The declarations come from the describe program every command on a
//! Rust app already runs: a Rust nshm's runtime values and its
//! declarations are made from the same specs, so nothing has to run its JS.
//! The names are those `nsh_js::surface` reports breaks by, so a record
//! line, a break and a closure entry spell a declaration the same way.
//! Recording never needs the network: a name keeps the version it was
//! first recorded with, and a new one takes the crate's own version.
//!
//! `check` is what CI runs on an nshm. It fails when the committed record
//! is stale or the published crate would leave it out, and compares the
//! record with the one the last published version shipped (installed as
//! `nsh add` installs nshm) by the rules NSH holds its own API to, inside a
//! compatible version line: an nshm follows the caret its hosts enforce, so
//! a breaking version only lists what it changed.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use anyhow::{Context as _, bail};
use nsh_core::element::description::SetDescription;
use semver::Version;

use crate::{
    check::Format,
    nshm::{self, Candidate, Fetch, Origin, Ref},
    rust_app, ui,
};

/// The record's directory at the root of the nshm's crate.
pub(crate) const DIR: &str = "nsh-api";
/// The versions that first offered each declaration and member.
pub(crate) const SINCE: &str = "since.txt";
/// The declarations, by the paths `.nsh/types` gives them.
pub(crate) const TYPES: &str = "types";
/// The removals made inside a compatible line, for security: `<entry> --
/// <reason>` (`nsh_js::surface::closed`). Written by hand.
const CLOSED: &str = "closed.txt";

/// `nsh compat record`: writes the API record of the Rust nshm whose crate
/// is `dir`, described with `features` (default: all of its own).
pub(crate) fn record(dir: &Path, features: Option<Vec<String>>) -> anyhow::Result<()> {
    let Described {
        dir,
        package,
        files,
    } = describe(dir, "record", features)?;
    let out = dir.join(DIR);
    let previous = match read_text(&out.join(SINCE)) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("read {}", out.join(SINCE).display())),
    };
    let recorded = since(&package.name, previous.as_deref(), &files, &package.version)?;
    write(&out, &files, &recorded.text)?;
    let what = match (previous.is_some(), recorded.added, recorded.dropped) {
        (false, ..) => format!("{} declarations and members", recorded.total),
        (true, 0, 0) => "no change".to_owned(),
        (true, added, dropped) => format!(
            "{} declarations and members, {added} new since {}, {dropped} gone",
            recorded.total, package.version
        ),
    };
    ui::done(format!(
        "recorded the API of {} {} in {}: {what}; commit it with the crate",
        package.name,
        package.version,
        ui::path(&out)
    ));
    Ok(())
}

/// A Rust nshm's crate, described.
struct Described {
    /// Its directory, canonical.
    dir: PathBuf,
    package: Package,
    /// Its declaration files, by their paths in `.nsh/types`.
    files: Vec<(String, String)>,
}

/// The Rust nshm whose crate is `dir`, described with `features` (default:
/// all of its own); `command` is the `nsh compat` command that asks.
fn describe(dir: &Path, command: &str, features: Option<Vec<String>>) -> anyhow::Result<Described> {
    let dir = dunce::canonicalize(dir).with_context(|| format!("{}: not found", dir.display()))?;
    if !dir.join("Cargo.toml").is_file() {
        bail!(
            "{} has no Cargo.toml: `nsh compat {command}` runs in a Rust nshm's crate",
            ui::path(&dir)
        );
    }
    if rust_app::specifier_of(&dir).is_none() || rust_app::registers_nothing(&dir) {
        bail!(
            "{} registers no `#[native_module]`: only a Rust nshm offers its hosts an API to \
             record (a TSX nshm ships inside each app's bundle)",
            ui::path(&dir)
        );
    }
    let package = package(&dir)?;
    // `--features ""` names none: its default features only.
    let features = features
        .unwrap_or_else(|| package.features.clone())
        .into_iter()
        .filter(|f| !f.is_empty())
        .collect();
    let app = rust_app::for_crate(&dir, package.name.clone(), features)?;
    let (sets, _) = app.describe()?;
    let files = files(&sets);
    Ok(Described {
        dir,
        package,
        files,
    })
}

/// What `cargo metadata` says of the crate being recorded.
#[derive(Debug, Default, PartialEq, Eq)]
struct Package {
    name: String,
    /// Its version, with the workspace's inherited.
    version: String,
    /// Its own features but `default`.
    features: Vec<String>,
    /// The registries it may be published to: `None` for any (crates.io
    /// by default), none for `publish = false`.
    publish: Option<Vec<String>>,
    /// Its `repository`.
    repository: Option<String>,
}

/// The package whose manifest is in `dir`, by `cargo metadata`.
fn package(dir: &Path) -> anyhow::Result<Package> {
    let manifest = dir.join("Cargo.toml");
    let output = Command::new(rust_app::cargo())
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .current_dir(dir)
        .output()
        .context("run cargo metadata")?;
    if !output.status.success() {
        return Err(ui::failure(
            format!("cargo metadata failed for {}", ui::path(&manifest)),
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("cargo metadata printed no JSON")?;
    package_of(&metadata, &manifest)
}

/// The package of `metadata` (`cargo metadata` JSON) whose manifest is
/// `manifest`: in a workspace, every member is listed.
fn package_of(metadata: &serde_json::Value, manifest: &Path) -> anyhow::Result<Package> {
    let same = |path: &str| {
        let path = Path::new(path);
        path == manifest || dunce::canonicalize(path).is_ok_and(|p| p == manifest)
    };
    let package = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["manifest_path"].as_str().is_some_and(same))
        .with_context(|| format!("cargo metadata lists no package of {}", manifest.display()))?;
    let field = |key: &str| {
        package[key]
            .as_str()
            .map(str::to_owned)
            .with_context(|| format!("cargo metadata gives the package no {key}"))
    };
    let mut features: Vec<String> = package["features"]
        .as_object()
        .into_iter()
        .flat_map(|f| f.keys())
        .filter(|f| *f != "default")
        .cloned()
        .collect();
    features.sort();
    let publish = package["publish"].as_array().map(|registries| {
        registries
            .iter()
            .filter_map(|r| r.as_str().map(str::to_owned))
            .collect()
    });
    Ok(Package {
        name: field("name")?,
        version: field("version")?,
        features,
        publish,
        repository: package["repository"].as_str().map(str::to_owned),
    })
}

/// The files of `.nsh/types` that declare `sets`, the nshm's sets.
pub(crate) fn files(sets: &[SetDescription]) -> Vec<(String, String)> {
    let own: Vec<String> = sets
        .iter()
        .map(|s| format!("{}.d.ts", s.specifier))
        .collect();
    let mut files: Vec<_> = nsh_js::type_definitions(sets)
        .into_iter()
        .filter(|(path, _)| own.contains(path))
        .collect();
    files.sort();
    files
}

/// The names `files` (declaration files) declare, as breaks name them:
/// `<file>: <Name>` and `<file>: <Name>.<member>`.
pub(crate) fn names(files: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (path, text) in files {
        for (name, declaration) in nsh_js::surface::declarations(text) {
            out.push(format!("{path}: {name}"));
            for member in declaration.members.keys().filter(|m| !m.is_empty()) {
                out.push(format!("{path}: {name}.{member}"));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// A `since.txt` made.
#[derive(Debug)]
struct Recorded {
    text: String,
    /// Its names.
    total: usize,
    /// The names `previous` did not have.
    added: usize,
    /// The names of `previous` that are gone.
    dropped: usize,
}

/// `since.txt` of nshm `name` at `version` for `files`: each name with the
/// version `previous` (the committed `since.txt`) gives it, a new one with
/// `version`.
fn since(
    name: &str,
    previous: Option<&str>,
    files: &[(String, String)],
    version: &str,
) -> anyhow::Result<Recorded> {
    let previous = match previous {
        Some(text) => parse_since(text)?,
        None => BTreeMap::new(),
    };
    let names = names(files);
    let mut text = format!(
        "# The version of {name} that first offered each declaration and member of\n\
         # nsh-api/types/, by the names `nsh compat` reports them. Written by\n\
         # `nsh compat record`: do not edit.\n"
    );
    let mut added = 0;
    for n in &names {
        let since = previous.get(n).map(String::as_str).unwrap_or_else(|| {
            added += 1;
            version
        });
        text.push_str(&format!("{n} {since}\n"));
    }
    let dropped = previous.keys().filter(|n| !names.contains(n)).count();
    Ok(Recorded {
        text,
        total: names.len(),
        added,
        dropped,
    })
}

/// The names and versions of a `since.txt`: the version is a line's last
/// word, as `runtime.txt`'s kind is.
pub(crate) fn parse_since(text: &str) -> anyhow::Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parsed = line
            .rsplit_once(' ')
            .filter(|(_, v)| semver::Version::parse(v).is_ok());
        let Some((name, version)) = parsed else {
            bail!(
                "{DIR}/{SINCE}:{}: `{line}` is not `<declaration> <version>`",
                i + 1
            );
        };
        out.insert(name.to_owned(), version.to_owned());
    }
    Ok(out)
}

/// Writes the record into `out`: `types/` replaced by `files`, `since.txt`.
fn write(out: &Path, files: &[(String, String)], since: &str) -> anyhow::Result<()> {
    let types = out.join(TYPES);
    match fs::remove_dir_all(&types) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("remove {}", types.display())),
    }
    for (path, text) in files {
        let file: PathBuf = types.join(path);
        fs::create_dir_all(file.parent().unwrap_or(&types))
            .with_context(|| format!("create {}", types.display()))?;
        fs::write(&file, text).with_context(|| format!("write {}", file.display()))?;
    }
    fs::write(out.join(SINCE), since)
        .with_context(|| format!("write {}", out.join(SINCE).display()))
}

/// `nsh compat check`: whether the Rust nshm whose crate is `dir`
/// (described with `features`, as `record`) has a fresh API record that its
/// published crate ships, and keeps the API of its last published version,
/// or of `baseline` (a version, or the directory of a crate). Exits 0 when
/// it does or there is nothing to compare, 1 when it does not, 2 when no
/// baseline could be read.
pub(crate) fn check(
    dir: &Path,
    features: Option<Vec<String>>,
    baseline: Option<&str>,
    format: Format,
) -> anyhow::Result<ExitCode> {
    let report = Wanted::parse(baseline).and_then(|wanted| {
        let described = describe(dir, "check", features)?;
        let mut net = nshm::Net::new(nshm::root()?);
        examine(
            &described.dir,
            &described.package,
            &described.files,
            &wanted,
            &mut net,
        )
    });
    match format {
        Format::Human => Ok(report?.print()),
        Format::Json => {
            let (json, exit) = match &report {
                Ok(report) => (report.json(), report.exit()),
                Err(e) => (
                    serde_json::json!({
                        "version": 1,
                        "ok": false,
                        "status": "error",
                        "diagnostics": [Finding::error(Code::Error, None, ui::with_details(e))],
                    }),
                    1,
                ),
            };
            println!("{json}");
            Ok(ExitCode::from(exit))
        }
    }
}

/// The baseline `--baseline` asks for.
#[derive(Debug, PartialEq, Eq)]
enum Wanted {
    /// The highest published version at or below the crate's.
    Latest,
    /// This published version.
    Version(Version),
    /// The crate in this directory (a checkout, an unpacked `.crate`).
    Path(PathBuf),
}

impl Wanted {
    /// `--baseline`: a version, else a directory.
    fn parse(arg: Option<&str>) -> anyhow::Result<Self> {
        let Some(arg) = arg else {
            return Ok(Wanted::Latest);
        };
        if let Ok(version) = Version::parse(arg.strip_prefix('v').unwrap_or(arg)) {
            return Ok(Wanted::Version(version));
        }
        let path = Path::new(arg);
        if !path.join("Cargo.toml").is_file() {
            bail!("--baseline {arg}: neither a version nor the directory of a crate");
        }
        Ok(Wanted::Path(dunce::canonicalize(path)?))
    }
}

/// How bad a [`Finding`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Severity {
    /// It fails the check.
    Error,
    /// Worth knowing; it does not fail the check.
    Note,
}

/// What a [`Finding`] is about, stable across releases (`--format json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
enum Code {
    /// The committed record is not what `record` writes now.
    #[serde(rename = "nsh-api-stale")]
    Stale,
    /// `cargo package` leaves a file of the record out.
    #[serde(rename = "nsh-api-not-shipped")]
    NotShipped,
    /// A declaration or member the baseline offered is gone.
    #[serde(rename = "nsh-api-removed")]
    Removed,
    /// A declaration or member changed in a way that is not a widening.
    #[serde(rename = "nsh-api-changed")]
    Changed,
    /// What apps pass in gained a required member.
    #[serde(rename = "nsh-api-required")]
    Required,
    /// A name's since is not the one the baseline gave it.
    #[serde(rename = "nsh-api-since-changed")]
    SinceChanged,
    /// A new name's since is not after the baseline and at most the
    /// crate's version.
    #[serde(rename = "nsh-api-since-out-of-range")]
    SinceOutOfRange,
    /// The crate's version is published, with another record.
    #[serde(rename = "nsh-api-version-published")]
    Published,
    /// The version starts a new compatible line: changes are notes.
    #[serde(rename = "nsh-api-breaking-version")]
    BreakingVersion,
    /// No version is published at or below the crate's.
    #[serde(rename = "nsh-api-unpublished")]
    Unpublished,
    /// The baseline ships no record.
    #[serde(rename = "nsh-api-unrecorded-baseline")]
    UnrecordedBaseline,
    /// No baseline could be read: unknown, not broken.
    #[serde(rename = "nsh-api-baseline-unavailable")]
    Unavailable,
    /// What stopped the check.
    #[serde(rename = "nsh-error")]
    Error,
}

/// One thing `nsh compat check` reports.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct Finding {
    code: Code,
    severity: Severity,
    /// The record's file, or the name (`<file>: <Name>[.<member>]`).
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<String>,
    message: String,
}

impl Finding {
    fn error(code: Code, entry: Option<String>, message: impl Into<String>) -> Self {
        Finding {
            code,
            severity: Severity::Error,
            entry,
            message: message.into(),
        }
    }

    fn note(code: Code, entry: Option<String>, message: impl Into<String>) -> Self {
        Finding {
            severity: Severity::Note,
            ..Finding::error(code, entry, message)
        }
    }
}

/// What `nsh compat check` found.
#[derive(Debug)]
struct Report {
    name: String,
    version: Version,
    /// The version compared with, when one was.
    baseline: Option<Version>,
    findings: Vec<Finding>,
}

impl Report {
    /// 1 for an error, else 2 when the baseline is unknown, else 0.
    fn exit(&self) -> u8 {
        let error = |f: &&Finding| f.severity == Severity::Error;
        if self
            .findings
            .iter()
            .filter(error)
            .any(|f| f.code != Code::Unavailable)
        {
            1
        } else if self.findings.iter().any(|f| f.code == Code::Unavailable) {
            2
        } else {
            0
        }
    }

    fn json(&self) -> serde_json::Value {
        let exit = self.exit();
        let status = ["compatible", "broken", "unknown"][usize::from(exit)];
        serde_json::json!({
            "version": 1,
            "ok": exit == 0,
            "status": status,
            "nshm": { "name": self.name, "version": self.version.to_string() },
            "baseline": self.baseline.as_ref().map(Version::to_string),
            "diagnostics": self.findings,
        })
    }

    /// Prints the findings for a person; the exit code.
    fn print(&self) -> ExitCode {
        for f in &self.findings {
            match f.severity {
                Severity::Error => ui::error(&f.message),
                Severity::Note => ui::note(&f.message),
            }
        }
        let exit = self.exit();
        let what = format!("{} {}", self.name, self.version);
        match exit {
            0 => {
                let breaking = self
                    .findings
                    .iter()
                    .any(|f| f.code == Code::BreakingVersion);
                ui::done(match &self.baseline {
                    Some(base) if !breaking => format!(
                        "the API record of {what} is fresh, shipped and keeps v{base}'s API"
                    ),
                    _ => format!("the API record of {what} is fresh and shipped"),
                })
            }
            1 => {
                if self.findings.iter().any(|f| {
                    f.severity == Severity::Error
                        && matches!(f.code, Code::Removed | Code::Changed | Code::Required)
                }) {
                    ui::detail(
                        "inside a compatible version line an nshm only adds and widens: keep what \
                         shipped (deprecate it), close a removal made for security in \
                         nsh-api/closed.txt, or publish a breaking version",
                    );
                }
            }
            _ => ui::detail(format!(
                "{what}: unknown, not broken: no baseline could be read (`--baseline` names one)"
            )),
        }
        ExitCode::from(exit)
    }
}

/// A record as committed or published: its declaration files and
/// `since.txt`.
#[derive(Debug, Default)]
struct Record {
    files: Vec<(String, String)>,
    since: String,
}

/// The record in `dir` (an `nsh-api/`), `None` without a `since.txt`.
fn read_record(dir: &Path) -> anyhow::Result<Option<Record>> {
    let since = match read_text(&dir.join(SINCE)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {}", dir.join(SINCE).display())),
    };
    let mut files = Vec::new();
    let types = dir.join(TYPES);
    if types.is_dir() {
        read_types(&types, "", &mut files)?;
    }
    files.sort();
    Ok(Some(Record { files, since }))
}

/// The text of the committed record file `path`, with `\n` line ends: a
/// checkout with `core.autocrlf` (the Windows default) has `\r\n`, which
/// `record` never writes.
fn read_text(path: &Path) -> std::io::Result<String> {
    Ok(fs::read_to_string(path)?.replace("\r\n", "\n"))
}

/// The files below `dir` into `out`, by their paths relative to `types/`
/// with `/` (`prefix` is `dir`'s).
pub(crate) fn read_types(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, String)>,
) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = format!("{prefix}{name}");
        if entry.file_type()?.is_dir() {
            read_types(&entry.path(), &format!("{path}/"), out)?;
        } else {
            let text = read_text(&entry.path())
                .with_context(|| format!("read {}", entry.path().display()))?;
            out.push((path, text));
        }
    }
    Ok(())
}

/// The check of the crate `dir` of `package`, whose sources declare
/// `files`, against `wanted`, fetched by `fetch`.
fn examine(
    dir: &Path,
    package: &Package,
    files: &[(String, String)],
    wanted: &Wanted,
    fetch: &mut dyn Fetch,
) -> anyhow::Result<Report> {
    let version = Version::parse(&package.version)
        .with_context(|| format!("{}: version {}", package.name, package.version))?;
    let out = dir.join(DIR);
    let committed = read_record(&out)?;
    let recorded = since(
        &package.name,
        committed.as_ref().map(|c| c.since.as_str()),
        files,
        &package.version,
    )?;
    let closed = match read_text(&out.join(CLOSED)) {
        Ok(text) => Some(
            nsh_js::surface::closed(&text).map_err(|e| anyhow::anyhow!("{DIR}/{CLOSED}: {e}"))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("read {}", out.join(CLOSED).display())),
    };
    let mut findings = fresh(committed.as_ref(), files, &recorded.text);
    // What is committed must ship; a record that is missing or stale is
    // step 1's.
    if let Some(committed) = &committed {
        let mut paths: Vec<String> = committed
            .files
            .iter()
            .map(|(p, _)| format!("{DIR}/{TYPES}/{p}"))
            .collect();
        paths.push(format!("{DIR}/{SINCE}"));
        if closed.is_some() {
            paths.push(format!("{DIR}/{CLOSED}"));
        }
        findings.extend(shipped(&packaged(dir)?, &paths));
    }

    let mut report = Report {
        name: package.name.clone(),
        version: version.clone(),
        baseline: None,
        findings,
    };
    let base = match wanted {
        Wanted::Path(path) => package_version(path).map(|v| Some((v, path.join(DIR)))),
        Wanted::Version(v) if *v > version => {
            bail!("--baseline {v} is newer than {} {version}", package.name)
        }
        _ => origin(dir, package).and_then(|(origin, sub)| {
            let wanted = match wanted {
                Wanted::Version(v) => Some(v),
                _ => None,
            };
            baseline(fetch, &package.name, &origin, &version, wanted)
                .map(|found| found.map(|(v, at)| (v, at.join(sub).join(DIR))))
        }),
    };
    let (base, at) = match base {
        Ok(Some(found)) => found,
        Ok(None) => {
            report.findings.push(Finding::note(
                Code::Unpublished,
                None,
                format!(
                    "{} has no published version at or below {version}: nothing to compare, the \
                     record starts here",
                    package.name
                ),
            ));
            return Ok(report);
        }
        Err(e) => {
            report.findings.push(Finding::error(
                Code::Unavailable,
                None,
                format!("no baseline: {}", ui::with_details(&e)),
            ));
            return Ok(report);
        }
    };
    report.baseline = Some(base.clone());
    let base_record = match read_record(&at) {
        Ok(Some(record)) => record,
        Ok(None) => {
            report.findings.push(Finding::note(
                Code::UnrecordedBaseline,
                None,
                format!("v{base} ships no API record: nothing to compare, the record starts here"),
            ));
            return Ok(report);
        }
        Err(e) => {
            report.findings.push(Finding::error(
                Code::Unavailable,
                None,
                format!("the record of v{base}: {}", ui::with_details(&e)),
            ));
            return Ok(report);
        }
    };
    let base_since = match parse_since(&base_record.since) {
        Ok(since) => since,
        Err(e) => {
            report.findings.push(Finding::error(
                Code::Unavailable,
                None,
                format!("the record of v{base}: {e}"),
            ));
            return Ok(report);
        }
    };
    let now_since = parse_since(&recorded.text)?;
    report.findings.extend(compare(
        (&base, &base_record.files, &base_since),
        (&version, files, &now_since),
        closed.as_deref().unwrap_or_default(),
    ));
    Ok(report)
}

/// Step 1: whether the committed record is what `record` writes now
/// (`files` and the `since.txt` text `since`).
fn fresh(committed: Option<&Record>, files: &[(String, String)], since: &str) -> Vec<Finding> {
    const RUN: &str = "run `nsh compat record` and commit it";
    let Some(committed) = committed else {
        return vec![Finding::error(
            Code::Stale,
            Some(format!("{DIR}/{SINCE}")),
            format!("no API record ({DIR}/{SINCE}): {RUN}"),
        )];
    };
    let mut out = Vec::new();
    let mut stale = |path: String, what: &str| {
        out.push(Finding::error(
            Code::Stale,
            Some(path.clone()),
            format!("{path} {what}: the record is stale, {RUN}"),
        ));
    };
    for (path, text) in files {
        match committed.files.iter().find(|(p, _)| p == path) {
            None => stale(format!("{DIR}/{TYPES}/{path}"), "is missing"),
            Some((_, old)) if old != text => {
                stale(format!("{DIR}/{TYPES}/{path}"), "differs from the sources")
            }
            Some(_) => {}
        }
    }
    for (path, _) in &committed.files {
        if !files.iter().any(|(p, _)| p == path) {
            stale(format!("{DIR}/{TYPES}/{path}"), "is no longer declared");
        }
    }
    if committed.since != since {
        stale(format!("{DIR}/{SINCE}"), "differs from the sources");
    }
    out
}

/// The files `cargo package` puts in the crate in `dir`.
fn packaged(dir: &Path) -> anyhow::Result<String> {
    let manifest = dir.join("Cargo.toml");
    let output = Command::new(rust_app::cargo())
        .args(["package", "--list", "--allow-dirty", "--manifest-path"])
        .arg(&manifest)
        .current_dir(dir)
        .output()
        .context("run cargo package")?;
    if !output.status.success() {
        return Err(ui::failure(
            format!("cargo package --list failed for {}", ui::path(&manifest)),
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Step 2: the files of `wanted` (the record's) that `list` (`cargo
/// package --list`) leaves out. Cargo lists paths with the platform's
/// separator, `\` on Windows, so they are compared with `/` throughout.
fn shipped(list: &str, wanted: &[String]) -> Vec<Finding> {
    let listed: Vec<String> = list
        .lines()
        .map(|line| line.trim().replace('\\', "/"))
        .collect();
    wanted
        .iter()
        .filter(|path| !listed.contains(path))
        .map(|path| {
            Finding::error(
                Code::NotShipped,
                Some(path.clone()),
                format!(
                    "{path} is not in the published crate (`cargo package --list`): let \
                     `include` name {DIR}/, or `exclude` leave it"
                ),
            )
        })
        .collect()
}

/// The version of the crate in `dir`.
fn package_version(dir: &Path) -> anyhow::Result<Version> {
    let package = package(dir)?;
    Version::parse(&package.version)
        .with_context(|| format!("{}: version {}", package.name, package.version))
}

/// Where the crate's versions are published, and its directory in what is
/// installed of one: crates.io and the crate's root, or, for a crate not
/// published there, the version tags of its `repository` and the crate's
/// directory in its Git checkout.
fn origin(dir: &Path, package: &Package) -> anyhow::Result<(Origin, String)> {
    let crates_io = package
        .publish
        .as_ref()
        .is_none_or(|r| r.iter().any(|r| r == "crates-io"));
    if crates_io {
        return Ok((Origin::Registry, String::new()));
    }
    let Some(url) = &package.repository else {
        bail!(
            "{} is not published to crates.io and names no `repository` whose version tags \
             would have it",
            package.name
        );
    };
    let sub = nshm::git(Some(dir), &["rev-parse", "--show-prefix"]).unwrap_or_default();
    Ok((
        Origin::Git {
            url: url.clone(),
            reference: Ref::Default,
        },
        sub,
    ))
}

/// Step 3: the published version of nshm `name` from `origin` to compare
/// `current` with, installed by `fetch`: `wanted`, or the highest at or
/// below `current` (not yanked, a pre-release only for a pre-release),
/// with its directory; `None` when there is none.
fn baseline(
    fetch: &mut dyn Fetch,
    name: &str,
    origin: &Origin,
    current: &Version,
    wanted: Option<&Version>,
) -> anyhow::Result<Option<(Version, PathBuf)>> {
    let candidates = match fetch.candidates(name, origin) {
        Ok(candidates) => candidates,
        Err(e) if e.downcast_ref::<nshm::Unpublished>().is_some() && wanted.is_none() => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let Some(pick) = pick(&candidates, current, wanted) else {
        if let Some(v) = wanted {
            bail!("{name} v{v} is not published");
        }
        return Ok(None);
    };
    let installed = fetch.install(name, origin, &pick)?;
    let version = pick.version.expect("a picked version");
    Ok(Some((version, fetch.root().join(installed))))
}

/// The candidate [`baseline`] takes.
fn pick(
    candidates: &[Candidate],
    current: &Version,
    wanted: Option<&Version>,
) -> Option<Candidate> {
    candidates
        .iter()
        .filter(|c| match (&c.version, wanted) {
            (Some(v), Some(w)) => v == w,
            (Some(v), None) => {
                !c.yanked && v <= current && (v.pre.is_empty() || !current.pre.is_empty())
            }
            (None, _) => false,
        })
        .max_by(|a, b| a.version.cmp(&b.version))
        .cloned()
}

/// Whether a host linking `now` runs what was built against `base`: the
/// caret `nsh_package::HostProfile` applies, by the leftmost number that
/// is not 0.
fn same_line(base: &Version, now: &Version) -> bool {
    match (base.major, base.minor) {
        (0, 0) => (now.major, now.minor, now.patch) == (0, 0, base.patch),
        (0, minor) => (now.major, now.minor) == (0, minor),
        (major, _) => now.major == major,
    }
}

/// A record's declaration files and since by name.
type Side<'a> = (
    &'a Version,
    &'a [(String, String)],
    &'a BTreeMap<String, String>,
);

/// Step 4: the current record against the baseline's, by
/// docs/dev/compatibility.md's rules less the `closed` removals, and the
/// since values: a baseline name keeps its since, a new one is after the
/// baseline and at most the crate's version. Across a breaking version
/// every change is a note.
fn compare(base: Side, now: Side, closed: &[String]) -> Vec<Finding> {
    let (base_version, base_files, base_since) = base;
    let (version, files, since) = now;
    let mut out = Vec::new();
    for b in nsh_js::surface::types(base_files, files) {
        if closed
            .iter()
            .any(|entry| nsh_js::surface::is_closed(entry, &b))
        {
            continue;
        }
        let (code, entry) = classify(&b);
        out.push(Finding::error(code, Some(entry.to_owned()), b));
    }
    for (name, was) in base_since {
        if let Some(now) = since.get(name)
            && now != was
        {
            out.push(Finding::error(
                Code::SinceChanged,
                Some(name.clone()),
                format!("{name}: since {was} in v{base_version}, now {now}"),
            ));
        }
    }
    let new: Vec<(&String, Version)> = since
        .iter()
        .filter(|(name, _)| !base_since.contains_key(*name))
        .filter_map(|(name, v)| Some((name, Version::parse(v).ok()?)))
        .collect();
    if base_version == version {
        // The same version, published: its record is the one hosts have.
        let changed = !out.is_empty()
            || !new.is_empty()
            || !nsh_js::surface::types(files, base_files).is_empty();
        if changed {
            let dated = match new.len() {
                0 => String::new(),
                1 => format!(", delete the line of the name v{version} lacks from {DIR}/{SINCE}"),
                n => format!(
                    ", delete the lines of the {n} names v{version} lacks from {DIR}/{SINCE}"
                ),
            };
            out.push(Finding::error(
                Code::Published,
                None,
                format!(
                    "v{version} is published with another API record: set a new version{dated} \
                     and run `nsh compat record`"
                ),
            ));
        }
    } else {
        for (name, v) in &new {
            let why = if v <= base_version {
                format!(
                    "but v{base_version} is published without it: delete its line from \
                     {DIR}/{SINCE} and run `nsh compat record`"
                )
            } else if v > version {
                format!("after the crate's version {version}")
            } else {
                continue;
            };
            out.push(Finding::error(
                Code::SinceOutOfRange,
                Some((*name).clone()),
                format!("{name}: since {v}, {why}"),
            ));
        }
    }
    if !same_line(base_version, version) {
        for f in &mut out {
            f.severity = Severity::Note;
        }
        out.insert(
            0,
            Finding::note(
                Code::BreakingVersion,
                None,
                format!(
                    "v{version} starts a new compatible line after v{base_version}: what changed \
                     is listed, not checked"
                ),
            ),
        );
    }
    out
}

/// The code and the entry (`<file>: <Name>[.<member>]`, or `<file>`) of a
/// break `nsh_js::surface::types` reports.
fn classify(b: &str) -> (Code, &str) {
    if let Some(entry) = b.strip_suffix(": removed") {
        (Code::Removed, entry)
    } else if let Some(i) = b.find(": added as required (") {
        (Code::Required, &b[..i])
    } else if let Some(i) = b.find(": was `").or_else(|| b.find(": was a ")) {
        (Code::Changed, &b[..i])
    } else {
        (Code::Changed, b)
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::element::description::{ExportDescription, ExportKind};

    use super::*;

    const GAUGE: &str = "export interface GaugeProps {\n  value: number;\n  size?: \"sm\" | \"md\";\n}\n\
        export declare const Gauge: ((props: GaugeProps) => JSX.Element);\n\
        export interface HapticsModule {\n  impact(style?: string): void;\n  selection(): void;\n}\n\
        export declare const Haptics: HapticsModule;\n";

    fn gauge() -> Vec<(String, String)> {
        vec![("my-gauge.d.ts".to_owned(), GAUGE.to_owned())]
    }

    fn lines(text: &str) -> Vec<&str> {
        text.lines().filter(|l| !l.starts_with('#')).collect()
    }

    #[test]
    fn names_are_declarations_and_their_members() {
        assert_eq!(
            names(&gauge()),
            [
                "my-gauge.d.ts: Gauge",
                "my-gauge.d.ts: GaugeProps",
                "my-gauge.d.ts: GaugeProps.size",
                "my-gauge.d.ts: GaugeProps.value",
                "my-gauge.d.ts: Haptics",
                "my-gauge.d.ts: HapticsModule",
                "my-gauge.d.ts: HapticsModule.impact",
                "my-gauge.d.ts: HapticsModule.selection",
            ]
        );
    }

    #[test]
    fn a_first_record_dates_everything_now() {
        let recorded = since("my-gauge", None, &gauge(), "0.3.0").unwrap();
        assert!(recorded.text.starts_with("# The version of my-gauge"));
        assert_eq!(recorded.total, 8);
        assert!(lines(&recorded.text).iter().all(|l| l.ends_with(" 0.3.0")));
    }

    #[test]
    fn names_keep_their_version_and_new_ones_take_the_crates() {
        let previous = "# a comment\n\
            my-gauge.d.ts: Gauge 0.1.0\n\
            my-gauge.d.ts: GaugeProps 0.1.0\n\
            my-gauge.d.ts: GaugeProps.value 0.1.0\n\
            my-gauge.d.ts: GaugeProps.tone 0.1.0\n\
            my-gauge.d.ts: Haptics 0.2.0\n\
            my-gauge.d.ts: HapticsModule 0.2.0\n\
            my-gauge.d.ts: HapticsModule.impact 0.2.0\n";
        let recorded = since("my-gauge", Some(previous), &gauge(), "0.3.0").unwrap();
        assert_eq!(
            lines(&recorded.text),
            [
                "my-gauge.d.ts: Gauge 0.1.0",
                "my-gauge.d.ts: GaugeProps 0.1.0",
                "my-gauge.d.ts: GaugeProps.size 0.3.0",
                "my-gauge.d.ts: GaugeProps.value 0.1.0",
                "my-gauge.d.ts: Haptics 0.2.0",
                "my-gauge.d.ts: HapticsModule 0.2.0",
                "my-gauge.d.ts: HapticsModule.impact 0.2.0",
                "my-gauge.d.ts: HapticsModule.selection 0.3.0",
            ]
        );
        assert_eq!((recorded.added, recorded.dropped), (2, 1));
        // Recording again changes nothing.
        let again = since("my-gauge", Some(&recorded.text), &gauge(), "0.3.0").unwrap();
        assert_eq!(again.text, recorded.text);
        assert_eq!((again.added, again.dropped), (0, 0));
    }

    #[test]
    fn a_line_without_a_version_is_refused() {
        let error = since(
            "my-gauge",
            Some("my-gauge.d.ts: Gauge\n"),
            &gauge(),
            "0.3.0",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("nsh-api/since.txt:1"), "{error}");
        assert!(since("my-gauge", Some("a b 0.1.0-beta.1\n"), &gauge(), "0.3.0").is_ok());
    }

    #[test]
    fn the_record_keeps_only_the_nshms_files() {
        let set = SetDescription {
            specifier: "my-gauge".to_owned(),
            exports: vec![ExportDescription {
                name: "Gauge".to_owned(),
                kind: ExportKind::Component,
            }],
            declarations: GAUGE.to_owned(),
            reexported_values: Vec::new(),
            reexported_types: Vec::new(),
            native_values: Vec::new(),
            assets: Vec::new(),
            undocumented: Vec::new(),
        };
        let files = files(&[set]);
        assert_eq!(
            files.len(),
            1,
            "{:?}",
            files.iter().map(|f| &f.0).collect::<Vec<_>>()
        );
        assert_eq!(files[0].0, "my-gauge.d.ts");
        assert!(
            files[0].1.contains("export interface GaugeProps"),
            "{}",
            files[0].1
        );
    }

    #[test]
    fn writing_replaces_the_declarations() {
        let dir = std::env::temp_dir().join(format!("nsh-compat-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("types/old")).unwrap();
        fs::write(dir.join("types/old/gone.d.ts"), "").unwrap();
        let files = vec![
            ("my-gauge.d.ts".to_owned(), GAUGE.to_owned()),
            ("my-gauge/charts.d.ts".to_owned(), "export {};\n".to_owned()),
        ];
        write(&dir, &files, "since\n").unwrap();
        assert!(!dir.join("types/old").exists());
        assert_eq!(
            fs::read_to_string(dir.join("types/my-gauge.d.ts")).unwrap(),
            GAUGE
        );
        assert!(dir.join("types/my-gauge/charts.d.ts").is_file());
        assert_eq!(
            fs::read_to_string(dir.join("since.txt")).unwrap(),
            "since\n"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_record_checked_out_with_crlf_is_still_fresh() {
        let dir = std::env::temp_dir().join(format!("nsh-compat-crlf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let files = vec![
            ("my-gauge.d.ts".to_owned(), GAUGE.to_owned()),
            ("my-gauge/charts.d.ts".to_owned(), "export {};\n".to_owned()),
        ];
        let since = "my-gauge 0.1.0\nGaugeProps 0.1.0\n";
        write(&dir, &files, since).unwrap();
        // What `core.autocrlf` (the Windows default) checks out.
        for path in [
            "types/my-gauge.d.ts",
            "types/my-gauge/charts.d.ts",
            "since.txt",
        ] {
            let path = dir.join(path);
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.contains('\n') && !text.contains('\r'));
            fs::write(&path, text.replace('\n', "\r\n")).unwrap();
        }
        let committed = read_record(&dir).unwrap().unwrap();
        assert_eq!(fresh(Some(&committed), &files, since), []);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_package_is_the_manifests_own() {
        let manifest = Path::new("/w/my-gauge/Cargo.toml");
        let metadata = serde_json::json!({ "packages": [
            { "name": "other", "version": "1.0.0", "manifest_path": "/w/other/Cargo.toml", "features": {} },
            { "name": "my-gauge", "version": "0.3.0", "manifest_path": "/w/my-gauge/Cargo.toml",
              "features": { "default": ["haptics"], "haptics": [], "charts": ["dep:plotters"] } },
        ] });
        assert_eq!(
            package_of(&metadata, manifest).unwrap(),
            Package {
                name: "my-gauge".to_owned(),
                version: "0.3.0".to_owned(),
                features: vec!["charts".to_owned(), "haptics".to_owned()],
                publish: None,
                repository: None,
            }
        );
        assert!(package_of(&metadata, Path::new("/w/none/Cargo.toml")).is_err());
    }

    #[test]
    fn the_package_says_where_it_is_published() {
        let manifest = Path::new("/w/my-gauge/Cargo.toml");
        let metadata = serde_json::json!({ "packages": [
            { "name": "my-gauge", "version": "0.3.0", "manifest_path": "/w/my-gauge/Cargo.toml",
              "features": {}, "publish": [], "repository": "https://github.com/acme/gauge" },
        ] });
        let package = package_of(&metadata, manifest).unwrap();
        assert_eq!(package.publish, Some(Vec::new()));
        assert_eq!(
            package.repository.as_deref(),
            Some("https://github.com/acme/gauge")
        );
        let dir = Path::new("/w/my-gauge");
        assert!(matches!(
            origin(dir, &package).unwrap(),
            (Origin::Git { url, reference: Ref::Default }, _) if url == "https://github.com/acme/gauge"
        ));
        let on_crates_io = |publish: Option<Vec<String>>| {
            let package = Package {
                publish,
                ..Package::default()
            };
            origin(dir, &package).map(|(o, sub)| (o == Origin::Registry, sub))
        };
        assert_eq!(on_crates_io(None).unwrap(), (true, String::new()));
        assert_eq!(
            on_crates_io(Some(vec!["crates-io".to_owned()])).unwrap(),
            (true, String::new())
        );
        // Unpublished and without a repository, nothing has its versions.
        assert!(on_crates_io(Some(Vec::new())).is_err());
    }

    #[test]
    fn a_baseline_is_a_version_or_a_crate() {
        assert_eq!(Wanted::parse(None).unwrap(), Wanted::Latest);
        let v = Version::parse("0.3.1").unwrap();
        assert_eq!(
            Wanted::parse(Some("0.3.1")).unwrap(),
            Wanted::Version(v.clone())
        );
        assert_eq!(Wanted::parse(Some("v0.3.1")).unwrap(), Wanted::Version(v));
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            Wanted::parse(Some(&crate_dir.display().to_string())).unwrap(),
            Wanted::Path(dunce::canonicalize(crate_dir).unwrap())
        );
        let error = Wanted::parse(Some("latest")).unwrap_err().to_string();
        assert!(error.contains("neither a version nor"), "{error}");
    }

    #[test]
    fn a_fresh_record_is_what_recording_writes() {
        let recorded = since("my-gauge", None, &gauge(), "0.3.0").unwrap().text;
        let committed = Record {
            files: gauge(),
            since: recorded.clone(),
        };
        assert!(fresh(Some(&committed), &gauge(), &recorded).is_empty());

        let none = fresh(None, &gauge(), &recorded);
        assert_eq!(none.len(), 1);
        assert_eq!(none[0].code, Code::Stale);
        assert!(none[0].message.contains("no API record"), "{none:?}");

        // A declaration changed, one gone from the sources, one not yet
        // recorded, and the since values behind.
        let old = Record {
            files: vec![
                ("my-gauge.d.ts".to_owned(), GAUGE.replace("size?", "tone?")),
                ("my-gauge/old.d.ts".to_owned(), "export {};\n".to_owned()),
            ],
            since: "my-gauge.d.ts: Gauge 0.1.0\n".to_owned(),
        };
        let now = [
            gauge(),
            vec![("my-gauge/new.d.ts".to_owned(), "export {};\n".to_owned())],
        ]
        .concat();
        let stale: Vec<_> = fresh(Some(&old), &now, &recorded)
            .into_iter()
            .map(|f| {
                assert_eq!((f.code, f.severity), (Code::Stale, Severity::Error));
                f.entry.unwrap()
            })
            .collect();
        assert_eq!(
            stale,
            [
                "nsh-api/types/my-gauge.d.ts",
                "nsh-api/types/my-gauge/new.d.ts",
                "nsh-api/types/my-gauge/old.d.ts",
                "nsh-api/since.txt",
            ]
        );
    }

    #[test]
    fn the_record_must_be_in_the_package() {
        let wanted = vec![
            "nsh-api/types/my-gauge.d.ts".to_owned(),
            "nsh-api/since.txt".to_owned(),
        ];
        let list = "Cargo.toml\nCargo.toml.orig\nnsh-api/since.txt\nsrc/lib.rs\n";
        let missing = shipped(list, &wanted);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].code, Code::NotShipped);
        assert_eq!(
            missing[0].entry.as_deref(),
            Some("nsh-api/types/my-gauge.d.ts")
        );
        let list = format!("{list}nsh-api/types/my-gauge.d.ts\n");
        assert!(shipped(&list, &wanted).is_empty());
        // Cargo on Windows lists them with `\`.
        let list = "Cargo.toml\r\nnsh-api\\since.txt\r\nnsh-api\\types\\my-gauge.d.ts\r\n";
        assert!(shipped(list, &wanted).is_empty());
    }

    fn candidate(version: &str, yanked: bool) -> Candidate {
        Candidate {
            version: Some(Version::parse(version).unwrap()),
            commit: None,
            checksum: None,
            yanked,
        }
    }

    #[test]
    fn the_baseline_is_the_highest_published_version_at_or_below() {
        let all = [
            candidate("0.2.0", false),
            candidate("0.3.0", false),
            candidate("0.3.1", true),
            candidate("0.3.2-beta.1", false),
            candidate("0.4.0", false),
            Candidate {
                version: None,
                commit: Some("4f2a1c0".to_owned()),
                checksum: None,
                yanked: false,
            },
        ];
        let at = |current: &str| {
            pick(&all, &Version::parse(current).unwrap(), None)
                .and_then(|c| c.version)
                .map(|v| v.to_string())
        };
        // A yanked version and a pre-release are passed over, a later one
        // is not a baseline.
        assert_eq!(at("0.3.2").as_deref(), Some("0.3.0"));
        assert_eq!(at("0.3.0").as_deref(), Some("0.3.0"));
        assert_eq!(at("0.3.2-beta.2").as_deref(), Some("0.3.2-beta.1"));
        assert_eq!(at("0.1.9"), None);
        // One asked for is taken as it is.
        let yanked = Version::parse("0.3.1").unwrap();
        assert_eq!(
            pick(&all, &Version::parse("0.3.2").unwrap(), Some(&yanked)),
            Some(candidate("0.3.1", true))
        );
    }

    #[test]
    fn a_compatible_line_follows_the_hosts_caret() {
        let line =
            |a: &str, b: &str| same_line(&Version::parse(a).unwrap(), &Version::parse(b).unwrap());
        assert!(line("1.2.0", "1.9.3"));
        assert!(!line("1.2.0", "2.0.0"));
        assert!(line("0.3.0", "0.3.7"));
        assert!(!line("0.3.9", "0.4.0"));
        assert!(line("0.0.3", "0.0.3"));
        assert!(!line("0.0.3", "0.0.4"));
    }

    #[test]
    fn breaks_are_named_as_closures_name_them() {
        assert_eq!(
            classify("a.d.ts: P.size: removed"),
            (Code::Removed, "a.d.ts: P.size")
        );
        assert_eq!(classify("a.d.ts: removed"), (Code::Removed, "a.d.ts"));
        assert_eq!(
            classify("a.d.ts: P.size: was `size?: \"sm\"`, now `size?: number`"),
            (Code::Changed, "a.d.ts: P.size")
        );
        assert_eq!(
            classify("a.d.ts: H: was a interface, now a type"),
            (Code::Changed, "a.d.ts: H")
        );
        assert_eq!(
            classify("a.d.ts: GaugeProps.max: added as required (`max: number`)"),
            (Code::Required, "a.d.ts: GaugeProps.max")
        );
    }

    /// The baseline of the comparisons: my-gauge 0.3.0, where `HapticsModule`
    /// has no `selection` yet.
    fn base() -> (Version, Vec<(String, String)>, BTreeMap<String, String>) {
        let files = vec![(
            "my-gauge.d.ts".to_owned(),
            GAUGE.replace("  selection(): void;\n", ""),
        )];
        let since = parse_since(
            "my-gauge.d.ts: Gauge 0.1.0\n\
             my-gauge.d.ts: GaugeProps 0.1.0\n\
             my-gauge.d.ts: GaugeProps.size 0.2.0\n\
             my-gauge.d.ts: GaugeProps.value 0.1.0\n\
             my-gauge.d.ts: Haptics 0.3.0\n\
             my-gauge.d.ts: HapticsModule 0.3.0\n\
             my-gauge.d.ts: HapticsModule.impact 0.3.0\n",
        )
        .unwrap();
        (Version::parse("0.3.0").unwrap(), files, since)
    }

    /// The since values of `files` at `version`, recorded over the base's.
    fn recorded(files: &[(String, String)], version: &str) -> BTreeMap<String, String> {
        let (_, _, base) = base();
        let previous: String = base.iter().map(|(n, v)| format!("{n} {v}\n")).collect();
        parse_since(
            &since("my-gauge", Some(&previous), files, version)
                .unwrap()
                .text,
        )
        .unwrap()
    }

    fn compared(
        files: &[(String, String)],
        version: &str,
        since: &BTreeMap<String, String>,
        closed: &[String],
    ) -> Vec<(Code, Severity, String)> {
        let (base_version, base_files, base_since) = base();
        let version = Version::parse(version).unwrap();
        compare(
            (&base_version, &base_files, &base_since),
            (&version, files, since),
            closed,
        )
        .into_iter()
        .map(|f| (f.code, f.severity, f.message))
        .collect()
    }

    #[test]
    fn a_compatible_release_adds_and_widens() {
        let widened = vec![(
            "my-gauge.d.ts".to_owned(),
            GAUGE.replace("\"sm\" | \"md\"", "\"sm\" | \"md\" | \"lg\""),
        )];
        let since = recorded(&widened, "0.3.1");
        assert_eq!(since["my-gauge.d.ts: HapticsModule.selection"], "0.3.1");
        assert_eq!(compared(&widened, "0.3.1", &since, &[]), []);
    }

    #[test]
    fn a_compatible_release_keeps_what_shipped() {
        let narrowed = vec![(
            "my-gauge.d.ts".to_owned(),
            GAUGE
                .replace("  size?: \"sm\" | \"md\";\n", "")
                .replace("impact(style?: string)", "impact(style: string)"),
        )];
        let since = recorded(&narrowed, "0.3.1");
        let found = compared(&narrowed, "0.3.1", &since, &[]);
        assert_eq!(
            found,
            [
                (
                    Code::Removed,
                    Severity::Error,
                    "my-gauge.d.ts: GaugeProps.size: removed".to_owned()
                ),
                (
                    Code::Changed,
                    Severity::Error,
                    "my-gauge.d.ts: HapticsModule.impact: was `impact(style?: string): void`, \
                     now `impact(style: string): void`"
                        .to_owned()
                ),
            ]
        );
        // A removal made for security is closed, the rest still fails.
        let closed = nsh_js::surface::closed(
            "my-gauge.d.ts: GaugeProps.size -- it leaked the screen size\n",
        )
        .unwrap();
        let found = compared(&narrowed, "0.3.1", &since, &closed);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, Code::Changed);
        // A breaking version lists the same as notes.
        let found = compared(&narrowed, "0.4.0", &recorded(&narrowed, "0.4.0"), &[]);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found[0].0, Code::BreakingVersion);
        assert!(found.iter().all(|f| f.1 == Severity::Note), "{found:?}");
    }

    #[test]
    fn since_values_keep_the_baselines_and_date_new_names_after_it() {
        let mut since = recorded(&gauge(), "0.3.1");
        since.insert(
            "my-gauge.d.ts: GaugeProps.size".to_owned(),
            "0.3.0".to_owned(),
        );
        since.insert(
            "my-gauge.d.ts: HapticsModule.selection".to_owned(),
            "0.3.0".to_owned(),
        );
        let found = compared(&gauge(), "0.3.1", &since, &[]);
        assert_eq!(
            found
                .iter()
                .map(|(c, _, m)| (*c, m.as_str()))
                .collect::<Vec<_>>(),
            [
                (
                    Code::SinceChanged,
                    "my-gauge.d.ts: GaugeProps.size: since 0.2.0 in v0.3.0, now 0.3.0"
                ),
                (
                    Code::SinceOutOfRange,
                    "my-gauge.d.ts: HapticsModule.selection: since 0.3.0, but v0.3.0 is \
                     published without it: delete its line from nsh-api/since.txt and run \
                     `nsh compat record`"
                ),
            ]
        );
        since.insert(
            "my-gauge.d.ts: HapticsModule.selection".to_owned(),
            "0.3.2".to_owned(),
        );
        let found = compared(&gauge(), "0.3.1", &since, &[]);
        assert!(
            found.iter().any(|(c, _, m)| *c == Code::SinceOutOfRange
                && m.ends_with("after the crate's version 0.3.1")),
            "{found:?}"
        );
    }

    #[test]
    fn a_published_version_keeps_its_record() {
        let (_, files, since) = base();
        assert_eq!(compared(&files, "0.3.0", &since, &[]), []);
        // A name recorded before the version was set.
        let found = compared(&gauge(), "0.3.0", &recorded(&gauge(), "0.3.0"), &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::Published);
        assert!(found[0].2.contains("v0.3.0 is published"), "{found:?}");
        assert!(
            found[0]
                .2
                .contains("delete the line of the name v0.3.0 lacks"),
            "{found:?}"
        );
        // So is a type that only widened.
        let widened = vec![(
            "my-gauge.d.ts".to_owned(),
            files[0]
                .1
                .replace("\"sm\" | \"md\"", "\"sm\" | \"md\" | \"lg\""),
        )];
        let found = compared(&widened, "0.3.0", &since, &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::Published);
    }

    /// A registry in a directory: each version installs a crate with the
    /// record of [`base`], when it has one.
    struct Registry {
        root: PathBuf,
        versions: Vec<(Candidate, bool)>,
        error: Option<fn() -> anyhow::Error>,
        installed: Vec<String>,
    }

    impl Fetch for Registry {
        fn candidates(&mut self, name: &str, _: &Origin) -> anyhow::Result<Vec<Candidate>> {
            if let Some(error) = self.error {
                return Err(error());
            }
            assert_eq!(name, "my-gauge");
            Ok(self.versions.iter().map(|(c, _)| c.clone()).collect())
        }

        fn install(&mut self, name: &str, _: &Origin, c: &Candidate) -> anyhow::Result<String> {
            let version = c.version.as_ref().unwrap().to_string();
            let rel = format!("{name}/{version}");
            let dir = self.root.join(&rel);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(dir.join("src/lib.rs"), "").unwrap();
            fs::write(
                dir.join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n"),
            )
            .unwrap();
            let recorded = self.versions.iter().any(|(v, r)| v == c && *r);
            if recorded {
                let (_, files, since) = base();
                let since: String = since.iter().map(|(n, v)| format!("{n} {v}\n")).collect();
                write(&dir.join(DIR), &files, &since).unwrap();
            }
            self.installed.push(version);
            Ok(rel)
        }

        fn root(&self) -> &Path {
            &self.root
        }
    }

    /// An nshm crate whose record was made for `files` at `version`.
    fn nshm(root: &Path, version: &str, include: &str, files: &[(String, String)]) -> PathBuf {
        let dir = root.join("my-gauge");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"my-gauge\"\nversion = \"{version}\"\nedition = \"2024\"\n\
                 {include}\n[workspace]\n"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), "").unwrap();
        let (_, _, base) = base();
        let previous: String = base.iter().map(|(n, v)| format!("{n} {v}\n")).collect();
        let recorded = since("my-gauge", Some(&previous), files, version).unwrap();
        write(&dir.join(DIR), files, &recorded.text).unwrap();
        dir
    }

    fn package_at(version: &str) -> Package {
        Package {
            name: "my-gauge".to_owned(),
            version: version.to_owned(),
            ..Package::default()
        }
    }

    /// The whole check of a crate on disk, its record in the package
    /// `cargo package --list` makes, against a stand-in registry.
    #[test]
    fn checking_an_nshm_end_to_end() {
        let root = std::env::temp_dir().join(format!("nsh-compat-check-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let registry = |error: Option<fn() -> anyhow::Error>| Registry {
            root: root.join("nshms"),
            versions: vec![
                (candidate("0.2.0", false), false),
                (candidate("0.3.0", false), true),
                (candidate("0.4.0", false), true),
            ],
            error,
            installed: Vec::new(),
        };
        let codes =
            |report: &Report| -> Vec<Code> { report.findings.iter().map(|f| f.code).collect() };

        // 0.3.1 adds `HapticsModule.selection`: compatible with 0.3.0.
        let dir = nshm(&root, "0.3.1", "", &gauge());
        let mut fetch = registry(None);
        let report = examine(
            &dir,
            &package_at("0.3.1"),
            &gauge(),
            &Wanted::Latest,
            &mut fetch,
        )
        .unwrap();
        assert_eq!(report.findings, []);
        assert_eq!(report.baseline, Version::parse("0.3.0").ok());
        assert_eq!(report.exit(), 0);
        assert_eq!(fetch.installed, ["0.3.0"]);
        let json = report.json();
        assert_eq!(json["status"], "compatible");
        assert_eq!(json["nshm"]["version"], "0.3.1");
        assert_eq!(json["baseline"], "0.3.0");

        // The sources dropped `size` and the record was not made again:
        // stale, and a break.
        let narrowed = vec![(
            "my-gauge.d.ts".to_owned(),
            GAUGE.replace("  size?: \"sm\" | \"md\";\n", ""),
        )];
        let report = examine(
            &dir,
            &package_at("0.3.1"),
            &narrowed,
            &Wanted::Latest,
            &mut registry(None),
        )
        .unwrap();
        assert_eq!(codes(&report), [Code::Stale, Code::Stale, Code::Removed]);
        assert_eq!(report.exit(), 1);
        assert_eq!(report.json()["status"], "broken");
        let removed = &report.json()["diagnostics"][2];
        assert_eq!(removed["code"], "nsh-api-removed");
        assert_eq!(removed["severity"], "error");
        assert_eq!(removed["entry"], "my-gauge.d.ts: GaugeProps.size");

        // A package that leaves the record out.
        let dir = nshm(&root, "0.3.1", "include = [\"src/**\"]", &gauge());
        let report = examine(
            &dir,
            &package_at("0.3.1"),
            &gauge(),
            &Wanted::Latest,
            &mut registry(None),
        )
        .unwrap();
        assert_eq!(codes(&report), [Code::NotShipped, Code::NotShipped]);
        assert_eq!(report.exit(), 1);

        // The registry cannot be read: unknown, not broken.
        let dir = nshm(&root, "0.3.1", "", &gauge());
        let report = examine(
            &dir,
            &package_at("0.3.1"),
            &gauge(),
            &Wanted::Latest,
            &mut registry(Some(|| anyhow::anyhow!("index.crates.io: timed out"))),
        )
        .unwrap();
        assert_eq!(codes(&report), [Code::Unavailable]);
        assert_eq!(report.exit(), 2);
        assert_eq!(report.json()["status"], "unknown");

        // Nothing published: the record starts here.
        let report = examine(
            &dir,
            &package_at("0.3.1"),
            &gauge(),
            &Wanted::Latest,
            &mut registry(Some(|| {
                anyhow::Error::new(nshm::Unpublished("my-gauge".to_owned()))
            })),
        )
        .unwrap();
        assert_eq!(codes(&report), [Code::Unpublished]);
        assert_eq!(report.exit(), 0);

        // A baseline published before records were.
        let report = examine(
            &dir,
            &package_at("0.3.1"),
            &gauge(),
            &Wanted::Version(Version::parse("0.2.0").unwrap()),
            &mut registry(None),
        )
        .unwrap();
        assert_eq!(codes(&report), [Code::UnrecordedBaseline]);
        assert_eq!(report.exit(), 0);

        // A baseline in a directory, and one newer than the crate.
        let base_dir = root.join("nshms/my-gauge/0.3.0");
        let report = examine(
            &dir,
            &package_at("0.3.1"),
            &gauge(),
            &Wanted::Path(base_dir),
            &mut registry(Some(|| unreachable!("a directory is not fetched"))),
        )
        .unwrap();
        assert_eq!(report.findings, []);
        assert_eq!(report.baseline, Version::parse("0.3.0").ok());
        let error = examine(
            &dir,
            &package_at("0.3.1"),
            &gauge(),
            &Wanted::Version(Version::parse("0.4.0").unwrap()),
            &mut registry(None),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("newer than my-gauge 0.3.1"), "{error}");

        fs::remove_dir_all(&root).unwrap();
    }
}
