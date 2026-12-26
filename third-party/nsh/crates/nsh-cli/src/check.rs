//! `nsh check`: type checks an app with TypeScript's native compiler
//! (TypeScript 7, written in Go: a single executable with its `lib.*.d.ts`
//! files, no Node). A pinned release is downloaded once from the npm
//! registry, its tarball checked against the integrity recorded here, and
//! kept in nsh's cache; `--tsc` (or `NSH_TSC`) uses another `tsc` instead.
//!
//! An app with Rust crates of its own (`nsh.json` `"rust"`) has its crates
//! checked first, each with `cargo check --all-targets` in its directory
//! ([`cargo_check`]): a Rust app (`"root"`) only that, unless it has a
//! `tsconfig.json` (for its TypeScript tests), a mixed app both.
//!
//! The check is incremental: `tsc` keeps what it learned in
//! `.nsh/tsc.tsbuildinfo` ([`INCREMENTAL`]) and the next check re-checks
//! only the files that changed and those whose imports' types changed.
//! The file records the compiler's version and options, so another `tsc`
//! or a changed `tsconfig.json` starts over. This overrides the
//! `tsconfig.json`'s own `incremental` and `tsBuildInfoFile`; arguments
//! after `--` that set either (`-- --incremental false`) take precedence.
//!
//! `nsh build` and `nsh package` run the same incremental check first
//! ([`advise`]), but only warn on type errors; `nsh run` and `nsh dev`
//! do not check.
//!
//! `--format json` collects what the check finds instead of printing it
//! ([`collect`]): the type errors `tsc` reports, the warnings of the
//! source checks (unknown classes, locales, `capabilities.fs` roots, the
//! manifest), and the error that stopped the check, each with a stable
//! `code` and its file, line and column when it has them; [`finish`]
//! prints them as one JSON document on stdout, for agents and CI.

use std::{
    env,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::Mutex,
};

use anyhow::{Context as _, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use sha2::{Digest as _, Sha512};

use crate::rust_app::RustApp;

/// The TypeScript release `nsh check` uses.
const TYPESCRIPT: &str = "7.0.2";

/// The npm package of [`TYPESCRIPT`]'s compiler for each host
/// (`@typescript/typescript-<name>`), and its tarball's `dist.integrity`.
const BUILDS: &[(&str, &str, &str, &str)] = &[
    (
        "macos",
        "aarch64",
        "darwin-arm64",
        "sha512-gowzar9MwS/aRWp6f3a4KUqzRjAZjOsmGNCM6LcTgXum+dBfgsBVMN+AgvOCCbguXyick6LJhpBszxMebJ8syA==",
    ),
    (
        "macos",
        "x86_64",
        "darwin-x64",
        "sha512-SZ9xZInqApNlNGc9s0W1VSsktYSOe9cFqNOIqmN1Gs8SmkjKZYFt017G4VwPxASInODuAdbTW7sXiFUf893RgA==",
    ),
    (
        "linux",
        "x86_64",
        "linux-x64",
        "sha512-EYdf2cNg7rgCWJnxCdJ+F3V39O8ihb37eHAu1LK8oAFizgTQbPOK7zHHXbPt8rX24COqODXeI3sIf0fCXG7H/A==",
    ),
    (
        "linux",
        "aarch64",
        "linux-arm64",
        "sha512-Qh4eU4/y3yDjnfjjyPYihMj5/ODIlmt+Bzu17OI+fiSRDW57QmU5SiN63exPRNJPKUzcc1INa1NXdrJ+MqHjUQ==",
    ),
    (
        "windows",
        "x86_64",
        "win32-x64",
        "sha512-0BQ3HkAHHlKLSp1qRvf3SUhGpGsDuhB/jgFw75guyqbxJqEaS0Cw/VFO8i2nHglJUzQCRtMMR/IBAKE3ETMC4g==",
    ),
    (
        "windows",
        "aarch64",
        "win32-arm64",
        "sha512-Gyl1Vy6OsWesLzmq+EP0Fb7b4Nid5232AvcA2SFcdYreldpNtYFFofPjnt62y9hQy7VTaZp65ICJjuAQRaVcIQ==",
    ),
];

/// Where an incremental check keeps `tsc`'s build info, in the app
/// directory (`.nsh/` is git-ignored and nsh's own).
const INCREMENTAL: &str = ".nsh/tsc.tsbuildinfo";

/// The `tsc` arguments that make a check incremental, unless the
/// arguments after `--` already decide it.
fn incremental(dir: &Path, args: &[String]) -> Vec<std::ffi::OsString> {
    let decided = args.iter().any(|arg| {
        let name = arg.split('=').next().unwrap_or(arg).to_ascii_lowercase();
        matches!(name.as_str(), "-i" | "--incremental" | "--tsbuildinfofile")
    });
    if decided {
        return Vec::new();
    }
    vec![
        "--incremental".into(),
        "--tsBuildInfoFile".into(),
        dir.join(INCREMENTAL).into_os_string(),
    ]
}

/// The compiler's file in the package (`tsc.exe` on Windows).
const TSC: &str = if cfg!(windows) {
    "package/lib/tsc.exe"
} else {
    "package/lib/tsc"
};

/// Type checks the app of `entry` (its directory's `tsconfig.json`, with
/// the `.nsh/types` and `.nsh/tsconfig.json` the command line wrote
/// before) and fails on errors; warns when the `tsconfig.json` does not
/// extend `.nsh/tsconfig.json` (one the app changed, from before it did).
pub(crate) fn check(entry: &Path, tsc: Option<&Path>, args: &[String]) -> anyhow::Result<()> {
    let dir = dunce::canonicalize(entry)?
        .parent()
        .context("entry has no directory")?
        .to_path_buf();
    if !dir.join("tsconfig.json").exists() {
        bail!(
            "{} has no tsconfig.json: `nsh init {}` adds one",
            dir.display(),
            dir.display()
        );
    }
    set_root(&dir);
    if !crate::init::tsconfig_extends_nsh(&dir) {
        warning(
            Diagnostic::warning("nsh-tsconfig", "nsh").at("tsconfig.json", None),
            format!(
                "{} does not extend ./.nsh/tsconfig.json, where nsh keeps its TypeScript settings \
             (`lib`, the paths of `nsh` and the app's crates, the globals) current: add \
             `\"extends\": \"./.nsh/tsconfig.json\"` and drop the options it sets, as the \
             tsconfig.json of `nsh init` does",
                crate::ui::path(&dir.join("tsconfig.json"))
            ),
        );
    }
    let tsc = match tsc {
        Some(tsc) => tsc.to_path_buf(),
        None => typescript()?,
    };
    if collecting() {
        // Run in the app's directory, so the files `tsc` names are
        // relative to it, as every other diagnostic's.
        let output = Command::new(&tsc)
            .current_dir(&dir)
            .args(["-p", ".", "--noEmit", "--pretty", "false"])
            .args(incremental(&dir, args))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("run {}", tsc.display()))?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        let found = tsc_diagnostics(&text);
        if !output.status.success() && !found.iter().any(|d| d.severity == Severity::Error) {
            push(Diagnostic::error("tsc", "tsc").message(format!(
                "type check failed ({}): {}",
                output.status,
                text.trim()
            )));
        }
        for d in found {
            push(d);
        }
        return Ok(());
    }
    let mut command = Command::new(&tsc);
    command
        .arg("-p")
        .arg(&dir)
        .arg("--noEmit")
        .args(incremental(&dir, args));
    // `--watch` never ends: its output streams, without a step.
    let watch = args
        .iter()
        .any(|a| matches!(a.to_ascii_lowercase().as_str(), "-w" | "--watch"));
    if watch {
        let status = command
            .args(args)
            .status()
            .with_context(|| format!("run {}", tsc.display()))?;
        if !status.success() {
            bail!("type check failed ({status})");
        }
        return Ok(());
    }
    let step = crate::ui::Step::start(format!("type checking {}", crate::ui::path(&dir)));
    let status = run_tsc(&mut command, args, step)?;
    if !status.success() {
        bail!("type check failed ({status})");
    }
    crate::ui::done(format!("no type errors in {}", crate::ui::path(&dir)));
    Ok(())
}

/// Runs `tsc` (`command`, then the user's `args`) under `step`'s spinner,
/// its output kept until the step ends and then printed as `tsc` would
/// have: diagnostics pretty when stdout is a terminal (and `NO_COLOR` is
/// unset), as `tsc` decides for itself.
fn run_tsc(
    command: &mut Command,
    args: &[String],
    step: crate::ui::Step,
) -> anyhow::Result<std::process::ExitStatus> {
    use std::io::{IsTerminal as _, Write as _};
    // Captured, `tsc` sees no terminal: told, unless the user's `args`
    // (after it) say otherwise.
    if std::io::stdout().is_terminal() && env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) {
        command.arg("--pretty");
    }
    let output = command.args(args).stdin(Stdio::null()).output();
    step.finish();
    let output =
        output.with_context(|| format!("run {}", command.get_program().to_string_lossy()))?;
    let _ = std::io::stdout().write_all(&output.stdout);
    let _ = std::io::stderr().write_all(&output.stderr);
    Ok(output.status)
}

/// The type check `nsh build` and `nsh package` run before they build:
/// the same incremental `tsc` as [`check`] (sharing its build info, so an
/// unchanged app costs only a few tens of milliseconds), but advisory.
/// Type errors are printed and end in a warning, never failing the build,
/// and an app without TypeScript, or a `tsc` that cannot be had (offline
/// on first use, a host without a build), skips it with a note.
/// `NSH_TSC` picks another `tsc`, as for `nsh check`.
pub(crate) fn advise(entry: &Path) {
    if !has_typescript(entry) {
        return;
    }
    let Some(dir) = dunce::canonicalize(entry)
        .ok()
        .and_then(|entry| entry.parent().map(Path::to_path_buf))
    else {
        return;
    };
    if !dir.join("tsconfig.json").exists() {
        return;
    }
    let tsc = match env::var_os("NSH_TSC") {
        Some(tsc) if !tsc.is_empty() => PathBuf::from(tsc),
        _ => match typescript() {
            Ok(tsc) => tsc,
            Err(e) => {
                log::warn!("skipped the type check: {e:#}");
                return;
            }
        },
    };
    let step = crate::ui::Step::start(format!("type checking {}", crate::ui::path(&dir)));
    let mut command = Command::new(&tsc);
    command
        .arg("-p")
        .arg(&dir)
        .arg("--noEmit")
        .args(incremental(&dir, &[]));
    match run_tsc(&mut command, &[], step) {
        Ok(status) if status.success() => {}
        Ok(status) => {
            log::warn!("type errors above ({status}); building anyway: `nsh check` fails on them")
        }
        Err(e) => log::warn!("skipped the type check: {e:#}"),
    }
}

/// Warns when the app's `locales/` directory has missing keys or mismatched
/// `%{name}` placeholders across locales, or cannot be read.
pub(crate) fn warn_locales(entry: &Path) {
    let app = nsh_bundler::app_dir::app_dir_of(entry);
    set_root(&app);
    match nsh_i18n::read_translations(&app) {
        Ok(translations) => {
            for text in nsh_bundler::translation_warnings(&translations) {
                warning(
                    Diagnostic::warning("nsh-locale", "nsh").at("locales", None),
                    text,
                );
            }
        }
        Err(err) => crate::ui::warn(err),
    }
}

/// Checks static Tailwind classes and WGSL sources in TSX and JSX.
/// TypeScript accepts any string for both.
pub(crate) fn warn_jsx(entry: &Path) {
    let app = nsh_bundler::app_dir::app_dir_of(entry);
    let root = match entry.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    match nsh_bundler::internal::check_jsx(&app, root, Some(nsh_core::shader::Shader::compile)) {
        Ok(found) => {
            for u in found.unknown_classes {
                let text = format!(
                    "{}:{}:{}: unknown class `{}`",
                    u.file, u.line, u.column, u.class
                );
                warning(
                    Diagnostic::warning("nsh-unknown-class", "nsh")
                        .at(&u.file, Some((u.line, u.column)))
                        .message(format!("unknown class `{}`", u.class)),
                    text,
                );
            }
            for shader in found.invalid_shaders {
                let message = format!("invalid WGSL shader: {}", shader.error);
                let text = format!(
                    "{}:{}:{}: {message}",
                    shader.file, shader.line, shader.column
                );
                warning(
                    Diagnostic::warning("nsh-invalid-shader", "nsh")
                        .at(&shader.file, Some((shader.line, shader.column)))
                        .message(message),
                    text,
                );
            }
        }
        Err(err) => crate::ui::warn(err),
    }
}

/// Warns when the app's `nsh.json` accepts versions of a Rust nshm older
/// than the lowest that has what the app uses of it, by the API record the
/// nshm ships, and of a Git nshm locked at a commit that is not its
/// version's tag ([`crate::nshm_api::check_dependencies`]). The app is
/// bundled for it only when an nshm ships a record.
pub(crate) fn warn_nshm_api(entry: &Path) -> anyhow::Result<()> {
    let app = nsh_bundler::app_dir::app_dir_of(entry);
    let linked = crate::nshm::locked_rust(&app)?;
    if linked.is_empty() {
        return Ok(());
    }
    let found = crate::nshm_api::check_dependencies(&app, &linked, || {
        // A Rust app has no bundle.
        if crate::rust_app::is_root(entry) {
            return None;
        }
        match crate::build::native_use(entry) {
            Ok(uses) => Some(uses),
            // The type check reports what fails to build.
            Err(e) => {
                crate::ui::debug(format!(
                    "the nshm requirements are not checked: {:#}",
                    e.into_error(entry)
                ));
                None
            }
        }
    })?;
    for w in found {
        warning(
            Diagnostic::warning(w.code, "nsh").at("nsh.json", None),
            w.message,
        );
    }
    Ok(())
}

/// Warns about each `capabilities.fs` root of the app's `nsh.json` that
/// grants nothing on some platform because it names a path only another
/// one has (#4851).
pub(crate) fn warn_fs_roots(entry: &Path) {
    let app = nsh_bundler::app_dir::app_dir_of(entry);
    // `nsh check` reads the manifest before this warning, so an unreadable
    // one has already stopped the command; this warning is best-effort.
    let Ok(Some(text)) = nsh_bundler::app_dir::read_optional(&app.join("nsh.json")) else {
        return;
    };
    for text in fs_root_warnings(&text) {
        warning(
            Diagnostic::warning("nsh-fs-root", "nsh").at("nsh.json", None),
            text,
        );
    }
}

/// [`warn_fs_roots`]'s warnings for manifest text `text`.
fn fs_root_warnings(text: &str) -> Vec<String> {
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    for key in ["read", "write"] {
        let roots = manifest
            .pointer(&format!("/capabilities/fs/{key}"))
            .and_then(|v| v.as_array());
        for root in roots.into_iter().flatten().filter_map(|v| v.as_str()) {
            if let Some(platforms) = root_unavailable_on(root) {
                warnings.push(format!(
                    "capabilities.fs.{key} root `{root}` grants nothing on {platforms}: \
                     use `/` for the whole file system, or `${{homeDir}}`, `${{dataDir}}` \
                     or a path in the app for a folder every platform has"
                ));
            }
        }
    }
    warnings
}

/// The platforms on which manifest root `root` grants nothing because it
/// names a path only another platform has: a drive (`C:/`) or a share
/// (`\\srv`) off Windows, a rooted path other than `/` (`/Users`) on
/// Windows.
fn root_unavailable_on(root: &str) -> Option<&'static str> {
    if root.starts_with("${") {
        return None;
    }
    let bytes = root.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if drive || root.starts_with("\\\\") || root.starts_with('\\') {
        Some("macOS, Linux, iOS and Android")
    } else if root.starts_with('/') && root != "/" {
        Some("Windows")
    } else {
        None
    }
}

/// The format a command reports in (`--format`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Format {
    /// Lines for a person, on stderr.
    #[default]
    Human,
    /// One JSON document on stdout; the steps' lines stay on stderr.
    Json,
}

/// How much a [`Diagnostic`] matters: an error fails the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Severity {
    Error,
    Warning,
}

/// One thing `nsh check --format json` reports.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct Diagnostic {
    /// What kind of finding it is, stable across releases: `TS2322` for
    /// `tsc`'s, `nsh-<kind>` for NSH's own, `cargo` for a crate's.
    pub(crate) code: String,
    pub(crate) severity: Severity,
    /// The tool that found it: `tsc`, `nsh`, `cargo`.
    pub(crate) source: &'static str,
    /// The file, relative to the app's directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) file: Option<String>,
    /// The field the `nsh.json` parser ignored, such as `web.connect[1]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    /// 1-based line and column in [`Self::file`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) column: Option<usize>,
    pub(crate) message: String,
}

impl Diagnostic {
    fn new(code: &str, severity: Severity, source: &'static str) -> Self {
        Diagnostic {
            code: code.to_owned(),
            severity,
            source,
            file: None,
            path: None,
            line: None,
            column: None,
            message: String::new(),
        }
    }

    fn error(code: &str, source: &'static str) -> Self {
        Self::new(code, Severity::Error, source)
    }

    fn warning(code: &str, source: &'static str) -> Self {
        Self::new(code, Severity::Warning, source)
    }

    fn at(mut self, file: &str, position: Option<(usize, usize)>) -> Self {
        self.file = Some(file.to_owned());
        if let Some((line, column)) = position {
            self.line = Some(line);
            self.column = Some(column);
        }
        self
    }

    fn message(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }
}

/// What `--format json` collected so far ([`collect`]), `None` when
/// the check prints as it goes.
struct Report {
    root: Option<PathBuf>,
    diagnostics: Vec<Diagnostic>,
}

static REPORT: Mutex<Option<Report>> = Mutex::new(None);

/// Collects the check's findings from now on instead of printing them,
/// including warnings any step gives through `ui::warn`, for [`finish`].
pub(crate) fn collect() {
    *REPORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Report {
        root: None,
        diagnostics: Vec::new(),
    });
    crate::ui::capture_warnings();
}

fn collecting() -> bool {
    REPORT.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

fn push(diagnostic: Diagnostic) {
    if let Some(report) = &mut *REPORT.lock().unwrap_or_else(|e| e.into_inner()) {
        report.diagnostics.push(diagnostic);
    }
}

/// Records `dir` as the directory the report's files are relative to.
fn set_root(dir: &Path) {
    if let Some(report) = &mut *REPORT.lock().unwrap_or_else(|e| e.into_inner()) {
        report
            .root
            .get_or_insert_with(|| dunce::canonicalize(dir).unwrap_or_else(|_| dir.to_owned()));
    }
}

/// What `nsh.json` left out, with the field when the parser supplied it.
pub(crate) fn warn_manifest(text: String, field: Option<(String, &'static str)>) {
    let diagnostic = match field {
        Some((path, code)) => Diagnostic {
            path: Some(path),
            ..Diagnostic::warning(code, "nsh").at("nsh.json", None)
        },
        None => Diagnostic::warning("nsh-warning", "nsh"),
    };
    warning(diagnostic, text);
}

/// A warning: `diagnostic` (saying `text` unless it has a message of its
/// own) in a report, else `text` on the terminal.
fn warning(diagnostic: Diagnostic, text: String) {
    if collecting() {
        if diagnostic.message.is_empty() {
            push(diagnostic.message(text));
        } else {
            push(diagnostic);
        }
    } else {
        crate::ui::warn(text);
    }
}

/// Ends a `--format json` check that `result` ended: prints what
/// [`collect`] gathered, the error that stopped it last, as one JSON
/// document on stdout, and fails when any of it is an error.
pub(crate) fn finish(result: &anyhow::Result<ExitCode>) -> ExitCode {
    let report = REPORT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or(Report {
            root: None,
            diagnostics: Vec::new(),
        });
    let mut diagnostics: Vec<Diagnostic> = crate::ui::take_warnings()
        .into_iter()
        .map(|text| Diagnostic::warning("nsh-warning", "nsh").message(text))
        .collect();
    diagnostics.extend(report.diagnostics);
    match result {
        Err(e) => diagnostics
            .push(Diagnostic::error("nsh-error", "nsh").message(crate::ui::with_details(e))),
        Ok(code) if *code != ExitCode::SUCCESS => {
            diagnostics.push(Diagnostic::error("nsh-error", "nsh").message("the check failed"));
        }
        Ok(_) => {}
    }
    let errors = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let json = serde_json::json!({
        "version": 1,
        "ok": errors == 0,
        "root": report.root,
        "errors": errors,
        "warnings": diagnostics.len() - errors,
        "diagnostics": diagnostics,
    });
    println!("{json}");
    if errors == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The diagnostics in `tsc --pretty false`'s output: `file(line,col):
/// error TS2322: message` lines, or `error TS5058: message` for the
/// project, each followed by the indented lines that continue its message.
fn tsc_diagnostics(output: &str) -> Vec<Diagnostic> {
    let mut found: Vec<Diagnostic> = Vec::new();
    for line in output.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(last) = found.last_mut() {
                last.message.push('\n');
                last.message.push_str(line.trim_end());
            }
            continue;
        }
        let (location, rest) = match line.find("): ") {
            Some(i) if line[..i].contains('(') => (Some(&line[..=i]), &line[i + 3..]),
            _ => (None, line),
        };
        let (severity, rest) = if let Some(rest) = rest.strip_prefix("error ") {
            (Severity::Error, rest)
        } else if let Some(rest) = rest.strip_prefix("warning ") {
            (Severity::Warning, rest)
        } else {
            continue;
        };
        let Some((code, message)) = rest.split_once(": ") else {
            continue;
        };
        if !code.starts_with("TS") {
            continue;
        }
        let mut diagnostic = Diagnostic::new(code, severity, "tsc").message(message.trim_end());
        if let Some(location) = location {
            // `App.tsx(3,7)`: the file may itself hold parentheses.
            let open = location.rfind('(').unwrap_or(0);
            let position = location[open + 1..location.len() - 1]
                .split_once(',')
                .and_then(|(l, c)| Some((l.trim().parse().ok()?, c.trim().parse().ok()?)));
            diagnostic = diagnostic.at(&location[..open].replace('\\', "/"), position);
        }
        found.push(diagnostic);
    }
    found
}

/// Checks the crates of `app` with `cargo check --all-targets` (their
/// tests and examples too), each in its own directory, so it builds in the
/// workspace and target directory `cargo` there uses; fails on the first
/// with errors, showing cargo's output.
pub(crate) fn cargo_check(app: &RustApp) -> anyhow::Result<()> {
    // nshm (`nsh add`) are checked by their authors: only the
    // app's own crates, not those installed in `~/.nsh/nshms`, nor the
    // nshm its crates depend on through Cargo, which they check.
    let installed = nsh_bundler::nshm::installed_dir();
    for krate in app.crates() {
        if !krate.is_listed()
            || installed
                .as_ref()
                .is_some_and(|c| krate.dir().starts_with(c))
        {
            continue;
        }
        let mut cmd = krate.cargo("check");
        cmd.arg("--all-targets");
        // An SVG the crate ships in its `assets/` makes its `assets!()`
        // expand the core's `__require_svg!`, which fails the build
        // without the core's `svg` feature: this `cargo check` runs in
        // the crate's own directory, where the app's manifest decides the
        // dependency's features, so `nsh` turns it on here, as it does
        // for the generated describe and test crates.
        if krate.ships_svgs() && krate.declares_nsh_core() {
            cmd.args(["--features", "nsh-core/svg"]);
        }
        crate::ui::cargo_as(&mut cmd, ["checking", "checked"], krate.package())?;
    }
    Ok(())
}

/// Whether the app of `entry` has TypeScript to check: a TSX entry's app,
/// or a Rust app (`nsh.json` `"root"`) with a `tsconfig.json` for its test
/// files.
pub(crate) fn has_typescript(entry: &Path) -> bool {
    !crate::rust_app::is_root(entry)
        || entry
            .parent()
            .is_some_and(|dir| dir.join("tsconfig.json").is_file())
}

/// The `tsc` of [`TYPESCRIPT`], downloaded into the cache the first time.
fn typescript() -> anyhow::Result<PathBuf> {
    let Some(&(_, _, name, integrity)) = BUILDS
        .iter()
        .find(|(os, arch, ..)| *os == env::consts::OS && *arch == env::consts::ARCH)
    else {
        bail!(
            "no TypeScript {TYPESCRIPT} build for {}-{}: pass --tsc <path to tsc>",
            env::consts::OS,
            env::consts::ARCH
        );
    };
    let dir = cache()?.join(format!("typescript-{TYPESCRIPT}-{name}"));
    let tsc = dir.join(TSC);
    if tsc.exists() {
        return Ok(tsc);
    }
    let url = format!(
        "https://registry.npmjs.org/@typescript/typescript-{name}/-/typescript-{name}-{TYPESCRIPT}.tgz"
    );
    log::info!("downloading TypeScript {TYPESCRIPT} ({url})");
    // Once per TypeScript release: a first check (or build) waits for it.
    let step = crate::ui::Step::start(format!("downloading TypeScript {TYPESCRIPT}"));
    let agent: ureq::Agent = crate::self_update::download_config().build().into();
    let response = agent
        .get(&url)
        .call()
        .with_context(|| format!("download {url}"))?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    let mut reader = response.into_body().into_reader();
    let mut tarball = Vec::with_capacity(total.unwrap_or(0));
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let n = reader
            .read(&mut buffer)
            .with_context(|| format!("download {url}"))?;
        if n == 0 {
            break;
        }
        tarball.extend_from_slice(&buffer[..n]);
        step.status(&match total {
            Some(total) => format!(
                "{} of {}",
                crate::ui::bytes(tarball.len()),
                crate::ui::bytes(total)
            ),
            None => crate::ui::bytes(tarball.len()),
        });
    }
    step.status("unpacking");
    verify(&tarball, integrity).with_context(|| url.clone())?;
    // Unpacked next to its final place, then moved there: a run stopped
    // halfway leaves no partial compiler behind.
    let partial = dir.with_extension(format!("partial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial)?;
    tar::Archive::new(flate2::read::GzDecoder::new(tarball.as_slice()))
        .unpack(&partial)
        .context("unpack TypeScript")?;
    if !partial.join(TSC).exists() {
        bail!("{url} has no {TSC}");
    }
    if std::fs::rename(&partial, &dir).is_err() {
        // Another run installed it meanwhile.
        let _ = std::fs::remove_dir_all(&partial);
    }
    step.done_with(
        format!("downloaded TypeScript {TYPESCRIPT}"),
        Some(&crate::ui::bytes(tarball.len())),
    );
    Ok(tsc)
}

/// Checks `data` against an npm `dist.integrity` (`sha512-<base64>`).
fn verify(data: &[u8], integrity: &str) -> anyhow::Result<()> {
    let expected = integrity
        .strip_prefix("sha512-")
        .context("not a sha512 integrity")?;
    let actual = B64.encode(Sha512::digest(data));
    if actual != expected {
        bail!("integrity mismatch: expected {integrity}, got sha512-{actual}");
    }
    Ok(())
}

/// nsh's cache: `NSH_CACHE`, else the platform's cache directory.
pub(crate) fn cache() -> anyhow::Result<PathBuf> {
    if let Some(dir) = env::var_os("NSH_CACHE") {
        return Ok(PathBuf::from(dir));
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home.map(|h| h.join("Library/Caches"))
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".cache")))
    };
    Ok(base
        .context("no cache directory: set NSH_CACHE")?
        .join("nsh"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn checks_are_incremental_unless_the_arguments_decide() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let dir = std::path::Path::new("app");
        let flags = super::incremental(dir, &[]);
        assert_eq!(flags[0], "--incremental");
        assert_eq!(flags[2], dir.join(super::INCREMENTAL).into_os_string());
        assert_eq!(super::incremental(dir, &args(&["--strict"])).len(), 3);
        for decided in [
            &["--incremental", "false"][..],
            &["-i"],
            &["--tsBuildInfoFile=x.tsbuildinfo"],
            &["--Incremental", "false"],
        ] {
            assert!(
                super::incremental(dir, &args(decided)).is_empty(),
                "{decided:?}"
            );
        }
    }

    #[test]
    fn integrity_is_checked() {
        // `printf hello | openssl dgst -sha512 -binary | base64`
        let hello = "sha512-m3HSJL1i83hdltRq0+o9czGb+8KJDKra4t/3JRlnPKcjI8PZm6XBHXx6zG4UuMXaDEZjR1wuXDre9G9zvN7AQw==";
        assert!(super::verify(b"hello", hello).is_ok());
        assert!(super::verify(b"hellO", hello).is_err());
    }

    #[test]
    fn every_build_has_an_integrity() {
        for (.., integrity) in super::BUILDS {
            assert!(
                integrity.starts_with("sha512-") && integrity.len() == 95,
                "{integrity}"
            );
        }
    }
}

#[cfg(test)]
mod diagnostics_tests {
    use super::{Severity, tsc_diagnostics};

    #[test]
    fn tsc_lines_become_diagnostics_with_their_positions() {
        let output = "App.tsx(3,7): error TS2322: Type 'number' is not assignable to type 'string'.\n\
                      src/a (copy).tsx(10,2): error TS2554: Expected 1 arguments, but got 0.\n  \
                      An argument for 'x' was not provided.\n\
                      error TS5058: The specified path does not exist: 'nope'.\n\
                      Found 3 errors.\n";
        let found = tsc_diagnostics(output);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found[0].code, "TS2322");
        assert_eq!(found[0].severity, Severity::Error);
        assert_eq!(found[0].file.as_deref(), Some("App.tsx"));
        assert_eq!((found[0].line, found[0].column), (Some(3), Some(7)));
        assert_eq!(found[1].file.as_deref(), Some("src/a (copy).tsx"));
        assert_eq!((found[1].line, found[1].column), (Some(10), Some(2)));
        assert!(
            found[1]
                .message
                .ends_with("An argument for 'x' was not provided."),
            "{}",
            found[1].message
        );
        assert_eq!(found[2].code, "TS5058");
        assert_eq!(found[2].file, None);
        let json = serde_json::to_value(&found[0]).unwrap();
        assert_eq!(json["severity"], "error");
        assert_eq!(json["source"], "tsc");
    }
}

#[cfg(test)]
mod fs_root_tests {
    use super::{fs_root_warnings, root_unavailable_on};

    #[test]
    fn roots_only_one_platform_has_are_named() {
        for root in ["/", "${homeDir}/docs", "${dataDir}", "assets", "./x"] {
            assert_eq!(root_unavailable_on(root), None, "{root}");
        }
        for root in ["C:/", "D:\\data", "C:", "\\\\srv\\share", "\\Users"] {
            assert_eq!(
                root_unavailable_on(root),
                Some("macOS, Linux, iOS and Android"),
                "{root}"
            );
        }
        for root in ["/Users", "/home/a", "/etc/hosts"] {
            assert_eq!(root_unavailable_on(root), Some("Windows"), "{root}");
        }
        let warnings = fs_root_warnings(
            r#"{"capabilities": {"fs": {"read": ["/", "C:/"], "write": ["/tmp"]}}}"#,
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("fs.read root `C:/`"));
        assert!(warnings[1].contains("fs.write root `/tmp`") && warnings[1].contains("Windows"));
        assert!(fs_root_warnings("not json").is_empty());
    }
}
