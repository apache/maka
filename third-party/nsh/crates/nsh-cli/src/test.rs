//! `nsh test`: runs an app's test files (`*.test.tsx`, `*.test.ts`, which
//! import `nsh/test`) headless, each on an engine of its own, and says how
//! each test ended (`nsh-testing` runs them). Given an app's entry instead,
//! it opens the app as a test would and takes the steps standard input
//! gives (`await app.press("Add")`); `--trace` prints the mount batches of
//! the apps under their steps. `--coverage` writes headless line and
//! function counts to `.nsh/coverage/lcov.info`.
//!
//! An app this command line serves runs in its process. An app with Rust
//! crates of its own runs in the headless runner built with them
//! (`rust_app.rs`, `nsh_testing::runner`), which asks this process to build
//! each entry ([`RunnerMessage::Build`]): the runner links no bundler. On a
//! real platform (`--target`) the apps run in its hosts, built with the
//! app's crates (`test_host.rs`), and the test files in this process.
//!
//! Given a directory of an app with Rust crates of its own (`nsh.json`
//! `"rust"`), the crates in it are tested first with `cargo test`, each in
//! its own directory ([`cargo_test`]): their results are shown and counted
//! with the TypeScript tests', so a Rust app without test files is tested
//! too. Their tests run on this machine: with `--target` only the test
//! files run.
//!
//! With `--attach` the apps the tests open are the app of a development
//! session that runs already, in the host it shows (`test_attach.rs`).

mod coverage;

use std::{
    collections::HashMap,
    io::{BufRead as _, BufReader, IsTerminal as _, Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{Context as _, bail};
use nsh_bundler::BundleOptions;
use nsh_core::element::description::SetDescription;
use nsh_engine::Bundle;
use nsh_js::CoverageSnapshot;
use nsh_testing::{
    Built, Entry, Reply, RunnerMessage, SCREEN_TEXT_LIMIT, TestRequest, TestResult, TestRun,
    TestStatus, screen_texts,
};

use self::coverage::Coverage;
use crate::{
    build::BuildError,
    logger,
    rust_app::{AppCrate, RustApp},
    ui,
};

/// How long the app runs after it opened before the steps of standard
/// input: long enough for the engine's idle collection (every second at
/// most), so what the app keeps alive shows in a trace.
const IDLE_MS: u32 = 1200;

/// Runs the tests `path` names, of the app whose entry is `entry`: a test
/// file, the test files in a directory (an app's), or an app's entry with
/// the steps standard input gives.
#[allow(
    clippy::too_many_arguments,
    reason = "the flags of `nsh test`, one each"
)]
pub(crate) fn test(
    path: &Path,
    entry: &Path,
    filter: Option<String>,
    release: bool,
    coverage: bool,
    trace: bool,
    fps: bool,
    junit: Option<&Path>,
    jobs: Option<std::num::NonZeroUsize>,
    target: Option<crate::run::Target>,
    browser: Option<&Path>,
    web_host: Option<PathBuf>,
    device: Option<&str>,
    display: Option<usize>,
    foreground: bool,
    attach: Option<Option<u16>>,
) -> anyhow::Result<ExitCode> {
    if target == Some(crate::run::Target::Android)
        && let Some(id) = crate::package::read_config(entry)?.id
    {
        crate::android::derive_application_id(&id)?;
    }
    let app_dir = nsh_bundler::app_dir::app_dir_of(entry);
    let work_dir = app_dir.join(".nsh/test");
    // The app's crates in the directory, which `cargo test` tests.
    let crates: Vec<AppCrate> = match crate::rust_app::current() {
        Some(app) if path.is_dir() && attach.is_none() => app
            .crates()
            .iter()
            .filter(|c| c.dir().starts_with(path))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let files = if is_test_file(path) {
        vec![path.to_owned()]
    } else if attach.is_some() {
        // The running app takes the steps of standard input, given its
        // directory too: a directory's test files would each set up apps
        // of their own.
        vec![steps_file(&work_dir, entry, true)?]
    } else if path.is_dir() {
        let mut files = Vec::new();
        find_tests(&test_root(path), &mut files);
        files.sort();
        if files.is_empty() && (crates.is_empty() || target.is_some()) {
            bail!(
                "no test files in {}: tests are `*.test.tsx` / `*.test.ts` files importing nsh/test{}",
                ui::path(path),
                if crates.is_empty() {
                    ""
                } else {
                    ", and the crates' Rust tests run without --target"
                }
            );
        }
        files
    } else {
        vec![steps_file(&work_dir, path, false)?]
    };
    // How the files are shown: an entry's steps by the entry.
    let shown = |file: &Path| {
        if file.starts_with(&work_dir) {
            ui::path(path)
        } else {
            ui::path(file)
        }
    };
    let start = Instant::now();
    let mut tally = Tally {
        coverage: coverage.then(|| Coverage::new(app_dir)),
        ..Tally::default()
    };
    if browser.is_some() && target.is_none() {
        bail!("--browser goes with --target web");
    }
    if attach.is_some() {
        let given = [
            ("--target", target.is_some()),
            ("--trace", trace),
            ("--fps", fps),
            ("--browser", browser.is_some()),
            ("--web-host", web_host.is_some()),
            ("--display", display.is_some()),
            ("--foreground", foreground),
        ];
        if let Some((flag, _)) = given.iter().find(|(_, set)| *set) {
            bail!(
                "{flag} sets up the app a test opens, and --attach drives a running session's app as it is"
            );
        }
    } else if device.is_some()
        && !matches!(
            target,
            Some(crate::run::Target::Ios | crate::run::Target::Android)
        )
    {
        bail!("--device goes with --target ios or android, or --attach");
    }
    if display.is_some() && !target.is_some_and(crate::test_host::opens_on_a_display) {
        bail!("{}", crate::test_host::DISPLAY_TARGETS);
    }
    if foreground && !target.is_some_and(crate::test_host::runs_in_background) {
        bail!("{}", crate::test_host::FOREGROUND_TARGETS);
    }
    if web_host.is_some() && target.is_some() {
        bail!(
            "--web-host goes with headless runs: --target web takes nsh.json's web.host, the other targets have no page host"
        );
    }
    if release {
        // The app's crates and NSH's in the headless runner and development
        // hosts, optimized as in a package.
        crate::rust_app::set_release_hosts();
    }
    // The page's host of headless runs: `--web-host`, else nsh.json's.
    // Absolute: an app's headless runner opens it too.
    let page_host = match web_host {
        Some(module) => Some(
            dunce::canonicalize(&module)
                .with_context(|| format!("the web host module {}", ui::path(&module)))?,
        ),
        None if target.is_none() => crate::package::read_config(entry)?
            .web
            .host
            .map(|host| crate::package::web_host_module(entry, &host))
            .transpose()?,
        None => None,
    };
    if !crates.is_empty() {
        if target.is_some() {
            ui::note("the crates' Rust tests (`cargo test`) run without --target");
        } else {
            for krate in &crates {
                cargo_test(krate, filter.as_deref(), release, &mut tally);
            }
        }
    }
    let attached = match attach {
        Some(port) if !files.is_empty() => Some(crate::test_attach::starter(port, device, entry)?),
        _ => None,
    };
    let (host, host_target) = match attached {
        Some((host, host_target)) => (Some(host), Some(host_target)),
        None => {
            let host = target
                .filter(|_| !files.is_empty())
                .map(|target| {
                    crate::test_host::starter(
                        target, browser, &work_dir, fps, device, display, foreground, release,
                    )
                })
                .transpose()?;
            // What `open` checks its options against on that host.
            let host_target = target
                .filter(|_| host.is_some())
                .map(crate::test_host::host_target);
            (host, host_target)
        }
    };
    // On a real platform the apps run in hosts built with the app's crates:
    // the test files run here, whatever the app is.
    let ran = match crate::rust_app::current().filter(|_| host.is_none()) {
        _ if files.is_empty() => Ok(()),
        Some(app) => {
            let request = TestRequest {
                protocol: nsh_testing::PROTOCOL,
                bytecode_version: nsh_js::BYTECODE_VERSION.to_owned(),
                files,
                work_dir: work_dir.clone(),
                filter,
                trace,
                verbose: ui::verbose(),
                page_host,
                coverage_root: tally
                    .coverage
                    .as_ref()
                    .map(|coverage| coverage.root.clone()),
            };
            // A trace takes one file at a time.
            let jobs = if trace {
                1
            } else {
                jobs.or_else(|| std::thread::available_parallelism().ok())
                    .map_or(1, std::num::NonZeroUsize::get)
            };
            in_runners(&app, &request, jobs, release, &shown, &mut tally)
        }
        None => {
            let run = TestRun {
                ui_sets: crate::own_sets().to_vec(),
                // On a host the test files run here, without the app's
                // crates: what they import of them gets placeholders.
                compile: compiler(release, tally.coverage.clone(), host.is_some()),
                work_dir: work_dir.clone(),
                filter,
                trace: trace.then(|| Arc::new(Mutex::new(Box::new(std::io::stdout()) as _))),
                host,
                target: host_target,
                page_host,
            };
            // A host, or a trace, takes one file at a time.
            let jobs = if run.host.is_some() || trace {
                1
            } else {
                jobs.or_else(|| std::thread::available_parallelism().ok())
                    .map_or(1, std::num::NonZeroUsize::get)
            };
            run_files(&run, &files, jobs, &shown, &mut tally);
            Ok(())
        }
    };
    crate::test_web::close();
    let mut failed = tally.failed > 0;
    if let Some(report) = junit
        && let Err(error) = std::fs::write(report, tally.junit(start.elapsed()))
    {
        ui::error(format!("write {}: {error}", ui::path(report)));
        failed = true;
    }
    let total = tally.passed + tally.failed + tally.skipped + tally.todo;
    let mut counts = format!("{} passed, {} failed", tally.passed, tally.failed);
    if tally.skipped > 0 {
        counts.push_str(&format!(", {} skipped", tally.skipped));
    }
    if tally.todo > 0 {
        counts.push_str(&format!(", {} todo", tally.todo));
    }
    let summary = format!(
        "{total} {}: {counts} {}",
        if total == 1 { "test" } else { "tests" },
        ui::dim(format!("({})", ui::duration(start.elapsed())))
    );
    if tally.failed > 0 {
        ui::error(summary);
    } else {
        ui::done(summary);
    }
    if let Some(coverage) = &tally.coverage
        && let Err(error) = coverage.write()
    {
        ui::error(format!("{error:#}").replace(['\n', '\r'], " "));
        failed = true;
    }
    ran?;
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Runs the test files `files` as `run` says, `jobs` at a time, showing
/// each one's results as it ends: in order, a file's once those before it
/// were shown.
fn run_files(
    run: &nsh_testing::TestRun,
    files: &[PathBuf],
    jobs: usize,
    shown: &dyn Fn(&Path) -> String,
    tally: &mut Tally,
) {
    if jobs <= 1 || files.len() <= 1 {
        for file in files {
            let shown = shown(file);
            let ran = nsh_testing::run_file(run, file, &mut |result| {
                tally.show(&shown, result);
            });
            if let Err(e) = ran {
                tally.failed(&shown, &e);
            }
        }
        return;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(files.len()) {
            let done = done.clone();
            let next = &next;
            scope.spawn(move || {
                loop {
                    let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(file) = files.get(n) else { break };
                    let ran = nsh_testing::run_file(run, file, &mut |_| {});
                    if done.send((n, ran)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done);
        let mut waiting = HashMap::new();
        let mut shown_up_to = 0;
        for (n, ran) in ended {
            waiting.insert(n, ran);
            while let Some(ran) = waiting.remove(&shown_up_to) {
                let shown = shown(&files[shown_up_to]);
                match ran {
                    Ok(results) => results.iter().for_each(|r| tally.show(&shown, r)),
                    Err(e) => tally.failed(&shown, &e),
                }
                shown_up_to += 1;
            }
        }
    });
}

/// How the tests ended so far, by file.
#[derive(Default)]
struct Tally {
    passed: usize,
    failed: usize,
    skipped: usize,
    todo: usize,
    /// The files shown, in order, with their results, or why one could not
    /// run.
    files: Vec<(String, Vec<TestResult>, Option<String>)>,
    coverage: Option<Coverage>,
}

impl Tally {
    /// Shows how a test of the file shown as `file` ended, and counts it.
    fn show(&mut self, file: &str, result: &TestResult) {
        show(file, result);
        self.count(file, result);
    }

    /// Counts how a test of the file shown as `file` ended, without showing
    /// it.
    fn count(&mut self, file: &str, result: &TestResult) {
        match result.status {
            TestStatus::Passed => self.passed += 1,
            TestStatus::Skipped => self.skipped += 1,
            TestStatus::Todo => self.todo += 1,
            TestStatus::Failed => self.failed += 1,
        }
        self.file(file).1.push(result.clone());
    }

    /// The test file shown as `file` could not run: it counts as a failure.
    fn failed(&mut self, file: &str, message: &str) {
        self.failed += 1;
        ui::error(format!("{file}: {message}"));
        self.file(file).2 = Some(message.to_owned());
    }

    fn file(&mut self, file: &str) -> &mut (String, Vec<TestResult>, Option<String>) {
        let at = match self.files.iter().position(|(f, ..)| f == file) {
            Some(at) => at,
            None => {
                self.files.push((file.to_owned(), Vec::new(), None));
                self.files.len() - 1
            }
        };
        &mut self.files[at]
    }

    /// The results as a JUnit XML report: a `testsuite` per file, a
    /// `testcase` per test, a file that could not run as an `error`.
    fn junit(&self, elapsed: std::time::Duration) -> String {
        use std::fmt::Write as _;
        let seconds = |d: std::time::Duration| format!("{:.3}", d.as_secs_f64());
        let mut suites = String::new();
        let (mut tests, mut failures, mut errors, mut skipped) = (0, 0, 0, 0);
        for (file, results, error) in &self.files {
            let failed = results
                .iter()
                .filter(|r| r.status == TestStatus::Failed)
                .count();
            let skips = results
                .iter()
                .filter(|r| matches!(r.status, TestStatus::Skipped | TestStatus::Todo))
                .count();
            let errs = usize::from(error.is_some());
            let time: std::time::Duration = results.iter().map(|r| r.elapsed).sum();
            tests += results.len() + errs;
            failures += failed;
            errors += errs;
            skipped += skips;
            let file = xml(file);
            let _ = writeln!(
                suites,
                "  <testsuite name=\"{file}\" tests=\"{}\" failures=\"{failed}\" errors=\"{errs}\" \
                 skipped=\"{skips}\" time=\"{}\">",
                results.len() + errs,
                seconds(time)
            );
            for result in results {
                let _ = write!(
                    suites,
                    "    <testcase classname=\"{file}\" name=\"{}\" time=\"{}\"",
                    xml(&result.name),
                    seconds(result.elapsed)
                );
                match (&result.status, &result.failure) {
                    (TestStatus::Skipped, _) => {
                        suites.push_str(">\n      <skipped/>\n    </testcase>\n")
                    }
                    (TestStatus::Todo, _) => {
                        suites.push_str(">\n      <skipped message=\"todo\"/>\n    </testcase>\n");
                    }
                    (_, Some(failure)) => {
                        let mut text = failure.message.clone();
                        if let Some(stack) = &failure.stack {
                            text.push('\n');
                            text.push_str(stack);
                        }
                        if let Some(screen) = &failure.screen {
                            // The report is read by tools: it is cut even
                            // with `-v`, which is for the terminal.
                            let texts = screen_texts(screen, Some(SCREEN_TEXT_LIMIT));
                            text.push_str(&format!("\non screen: {texts}"));
                        }
                        let message = failure.message.lines().next().unwrap_or_default();
                        let _ = write!(
                            suites,
                            ">\n      <failure message=\"{}\">{}</failure>\n    </testcase>\n",
                            xml(message),
                            xml(&text)
                        );
                    }
                    _ => suites.push_str("/>\n"),
                }
            }
            if let Some(error) = error {
                let _ = write!(
                    suites,
                    "    <testcase classname=\"{file}\" name=\"{file}\" time=\"0.000\">\n      \
                     <error message=\"{}\">{}</error>\n    </testcase>\n",
                    xml(error.lines().next().unwrap_or_default()),
                    xml(error)
                );
            }
            suites.push_str("  </testsuite>\n");
        }
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <testsuites name=\"nsh test\" tests=\"{tests}\" failures=\"{failures}\" errors=\"{errors}\" \
             skipped=\"{skipped}\" time=\"{}\">\n{suites}</testsuites>\n",
            seconds(elapsed)
        )
    }
}

/// `text` as XML text or an attribute's value: escaped, without the
/// control characters XML 1.0 refuses.
fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\t' | '\r' => out.push(c),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// What a runner said of a test file, kept until the file's turn to be
/// shown.
enum Said {
    Log {
        level: log::Level,
        target: String,
        message: String,
    },
    Plain(String),
    Result(PathBuf, TestResult),
    Failed(PathBuf, String),
    Coverage(CoverageSnapshot),
}

impl Said {
    fn show(self, shown: &dyn Fn(&Path) -> String, tally: &mut Tally) {
        match self {
            Said::Log {
                level,
                target,
                message,
            } => logger::forward(level, &target, &message),
            Said::Plain(line) => ui::plain(line),
            Said::Result(file, result) => tally.show(&shown(&file), &result),
            Said::Failed(file, message) => tally.failed(&shown(&file), &message),
            Said::Coverage(snapshot) => {
                if let Some(coverage) = &tally.coverage {
                    coverage.merge(snapshot);
                }
            }
        }
    }
}

/// Per-run directory under `<work_dir>/build/` holding the `.nshc` and `.js.map`
/// files built for a headless runner; distinct per process and run so concurrent
/// `nsh test` invocations in the same project never overwrite each other's
/// bytecode, and removed when the run finishes.
struct RunnerBuildDir(PathBuf);

impl RunnerBuildDir {
    fn new(work_dir: &Path) -> Self {
        static NEXT_RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let run = NEXT_RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self(
            work_dir
                .join("build")
                .join(format!("{}-{run}", std::process::id())),
        )
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for RunnerBuildDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs `request` in the headless runner of the app with Rust crates
/// `app`, `jobs` files at a time: a runner process a file, as the files of
/// an app without crates take an engine each. Their results show file by
/// file, in order, a file's once those before it were shown.
fn in_runners(
    app: &RustApp,
    request: &TestRequest,
    jobs: usize,
    release: bool,
    shown: &dyn Fn(&Path) -> String,
    tally: &mut Tally,
) -> anyhow::Result<()> {
    let runner = app.test_runner()?;
    let build_dir = RunnerBuildDir::new(&request.work_dir);
    // The entries the runners ask for are numbered across the run: they
    // share its build directory.
    let builds = std::sync::atomic::AtomicUsize::new(0);
    if jobs <= 1 || request.files.len() <= 1 {
        return in_runner(
            &runner,
            request,
            build_dir.path(),
            &builds,
            release,
            &mut |said| {
                said.show(shown, tally);
            },
        );
    }
    let files = &request.files;
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (done, ended) = std::sync::mpsc::channel();
    let mut failure = None;
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(files.len()) {
            let done = done.clone();
            let (next, builds, runner, build_dir) = (&next, &builds, &runner, build_dir.path());
            scope.spawn(move || {
                loop {
                    let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(file) = files.get(n) else { break };
                    let one = TestRequest {
                        files: vec![file.clone()],
                        ..request.clone()
                    };
                    let mut said = Vec::new();
                    let ran = in_runner(runner, &one, build_dir, builds, release, &mut |s| {
                        said.push(s)
                    });
                    if done.send((n, said, ran)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done);
        let mut waiting = HashMap::new();
        let mut shown_up_to = 0;
        for (n, said, ran) in ended {
            waiting.insert(n, (said, ran));
            while let Some((said, ran)) = waiting.remove(&shown_up_to) {
                said.into_iter().for_each(|s| s.show(shown, tally));
                if let Err(e) = ran {
                    failure.get_or_insert(e);
                }
                shown_up_to += 1;
            }
        }
    });
    failure.map_or(Ok(()), Err)
}

/// Runs `request` in the runner process `runner`: builds the entries it
/// asks for, numbered by `builds`, and hands `said` its results and its
/// log.
fn in_runner(
    runner: &Path,
    request: &TestRequest,
    build_dir: &Path,
    builds: &std::sync::atomic::AtomicUsize,
    release: bool,
    said: &mut dyn FnMut(Said),
) -> anyhow::Result<()> {
    let mut child = Command::new(runner)
        .arg(serde_json::to_string(request)?)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("run {}", runner.display()))?;
    let mut input = child.stdin.take().context("the runner's standard input")?;
    let stderr = child.stderr.take().context("the runner's standard error")?;
    for line in BufReader::new(stderr).lines() {
        let line = line?;
        match RunnerMessage::parse(&line) {
            Some(RunnerMessage::Log {
                level,
                target,
                message,
            }) => said(Said::Log {
                level: level.parse().unwrap_or(log::Level::Info),
                target,
                message,
            }),
            Some(RunnerMessage::Build { entry, kind }) => {
                let n = builds.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let reply = build_for_runner(
                    &entry,
                    kind,
                    build_dir,
                    n,
                    release,
                    request.coverage_root.as_deref(),
                );
                writeln!(input, "{}", serde_json::to_string(&reply)?)
                    .context("answer the runner")?;
            }
            Some(RunnerMessage::Result { file, result }) => said(Said::Result(file, result)),
            Some(RunnerMessage::Failed { file, message }) => said(Said::Failed(file, message)),
            Some(RunnerMessage::Coverage { snapshot }) => said(Said::Coverage(snapshot)),
            None => said(Said::Plain(line)),
        }
    }
    let status = child.wait()?;
    if !status.success() {
        bail!(
            "the headless runner {} exited with {status}",
            ui::path(runner)
        );
    }
    Ok(())
}

/// Builds `entry` for the app's runner, the `n`th build of the run: its
/// files in `build_dir`, or the app's root.
fn build_for_runner(
    entry: &Path,
    kind: Entry,
    build_dir: &Path,
    n: usize,
    release: bool,
    coverage_root: Option<&Path>,
) -> Reply {
    let built = (|| -> anyhow::Result<Reply> {
        let (bytecode, map, capabilities, links, main_window, application, asset_root) = match kind
        {
            Entry::TestFile => test_file_bytecode(entry, coverage_root)?,
            Entry::App => {
                let entry = crate::entry::resolve(entry)?;
                if crate::rust_app::is_root(&entry) {
                    return Ok(Reply::Root);
                }
                bytecode_of(&entry, &crate::ui_sets(), true, release, coverage_root)?
            }
        };
        std::fs::create_dir_all(build_dir).with_context(|| format!("{}", build_dir.display()))?;
        let file = build_dir.join(format!("{n}.nshc"));
        std::fs::write(&file, bytecode).with_context(|| format!("write {}", file.display()))?;
        let source_map = match map {
            Some(map) => {
                let path = build_dir.join(format!("{n}.js.map"));
                std::fs::write(&path, map).with_context(|| format!("write {}", path.display()))?;
                Some(path)
            }
            None => None,
        };
        Ok(Reply::Js {
            bytecode: file,
            source_map,
            capabilities,
            links,
            main_window,
            application,
            asset_root: Some(asset_root),
        })
    })();
    built.unwrap_or_else(|e| Reply::Failed {
        message: crate::ui::with_details(&e),
    })
}

/// The entry made for a test file, bundled against the app's sets and
/// `nsh/test`, and compiled. Test files always keep debug info so failure
/// stacks report exact source locations.
fn test_file_bytecode(entry: &Path, coverage_root: Option<&Path>) -> anyhow::Result<Compiled> {
    let mut sets = crate::ui_sets().to_vec();
    sets.extend(
        nsh_testing::test_sets()
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(SetDescription::from),
    );
    bytecode_of(entry, &sets, false, false, coverage_root)
}

/// A compiled entry: its bytecode, its source map, the capabilities
/// (JSON), links and main window's launch options (JSON) its
/// `nsh.json` declares, which the app runs under, as on a device, and the
/// directory its assets are named from (`nsh_bundler::Bundle::asset_root`).
type Compiled = (
    Vec<u8>,
    Option<String>,
    Option<String>,
    nsh_core::url_scheme::AppLinks,
    Option<String>,
    Option<String>,
    PathBuf,
);

/// `entry` bundled against `sets` and compiled to bytecode, with its
/// source map, declared capabilities, links and main window's launch
/// options; `announce`: saying so; `release`: minify and strip debug info.
fn bytecode_of(
    entry: &Path,
    sets: &[SetDescription],
    announce: bool,
    release: bool,
    coverage_root: Option<&Path>,
) -> anyhow::Result<Compiled> {
    let options = BundleOptions {
        entry: entry.to_path_buf(),
        minify: release,
        split: false,
        ui_sets: sets.to_vec(),
        development: !release,
        ..Default::default()
    };
    let bundle = match coverage_root {
        Some(root) => nsh_bundler::bundle_with_coverage(&options, root),
        None => nsh_bundler::bundle(&options),
    }
    .map_err(|e| BuildError::from(e).into_error(entry))?;
    if announce {
        ui::done(format!(
            "bundled {} {}",
            ui::path(entry),
            ui::dim(format!(
                "({} B in {:.1} ms)",
                bundle.code.len(),
                bundle.elapsed_ms
            ))
        ));
    }
    let bytecode = nsh_js::compile_bytecode_with(&bundle.code, release, sets)?;
    let capabilities = bundle.capabilities.map(|c| c.to_json().to_string());
    Ok((
        bytecode,
        bundle.source_map,
        capabilities,
        bundle.links,
        bundle.main_window,
        bundle.application,
        bundle.asset_root,
    ))
}

/// Prints how a test of the file shown as `file` ended: a line, and for a
/// failure what was thrown, where, and what was on screen.
fn show(file: &str, result: &TestResult) {
    // `cargo test` does not time its tests: theirs show no time.
    let line = if result.elapsed.is_zero() {
        format!("{file} › {}", result.name)
    } else {
        format!(
            "{file} › {} {}",
            result.name,
            ui::dim(format!("({})", ui::duration(result.elapsed)))
        )
    };
    let failure = match (result.status, &result.failure) {
        (TestStatus::Skipped, _) => {
            ui::plain(format!("{} {line} {}", ui::dim("○"), ui::dim("skipped")));
            return;
        }
        (TestStatus::Todo, _) => {
            ui::plain(format!(
                "{} {file} › {} {}",
                ui::yellow("✎"),
                result.name,
                ui::yellow("todo")
            ));
            return;
        }
        (_, Some(failure)) => failure,
        (_, None) => {
            ui::done(line);
            return;
        }
    };
    ui::plain(format!("{} {line}", ui::red("✗")));
    for text in failure.message.lines() {
        ui::detail(format!("  {text}"));
    }
    if let Some(stack) = &failure.stack {
        // The frames in the test file: the runtime's own say nothing.
        for frame in stack.lines().filter(|l| !l.contains("(native)")) {
            ui::detail(ui::dim(format!("  {}", frame.trim_start())));
        }
    }
    // A step's error says what is on screen already, cut to a few KB; `-v`
    // shows all of it.
    if let Some(screen) = failure
        .screen
        .as_ref()
        .filter(|_| ui::verbose() || !failure.message.contains("on screen: "))
    {
        let texts = screen_texts(screen, screen_limit());
        ui::detail(format!("  on screen: {texts}"));
    }
}

/// How much of a failure's texts on screen to show: a few KB, all of them
/// with `-v` (a failure is read, not a document's whole text).
fn screen_limit() -> Option<usize> {
    (!ui::verbose()).then_some(SCREEN_TEXT_LIMIT)
}

/// Tests the app's crate `krate` with `cargo test --no-fail-fast` (with
/// `--release` when `release` is set, and only the tests whose name contains
/// `filter`, if given) in its directory, and shows and counts each test it
/// ran, under the file of its test target.
/// A run that fails with no test failing (the tests do not build, a test
/// binary crashed) counts as a failure of the crate, with cargo's output.
fn cargo_test(krate: &AppCrate, filter: Option<&str>, release: bool, tally: &mut Tally) {
    let step = ui::Step::start(format!(
        "testing {}{}",
        krate.package(),
        if release { " (release build)" } else { "" }
    ));
    let mut cmd = cargo_test_command(krate, filter, release);
    let ran = ui::capture_all(&mut cmd, |line| {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("Compiling ") {
            step.status(rest.split(' ').next().unwrap_or(rest));
        } else if let Some(rest) = line.strip_prefix("Running ") {
            step.status(rest.split(" (").next().unwrap_or(rest));
        }
    });
    step.finish();
    let shown = ui::path(krate.dir());
    let (status, output) = match ran {
        Ok(ran) => ran,
        Err(e) => {
            tally.failed(&shown, &format!("run cargo test: {e}"));
            return;
        }
    };
    let targets = cargo_test_results(&output, &|source| match source {
        Some(source) => ui::path(&krate.dir().join(source)),
        None => format!("{shown} (doc tests)"),
    });
    let mut any_failed = false;
    for (file, results) in &targets {
        for result in results {
            any_failed |= result.status == TestStatus::Failed;
            tally.show(file, result);
        }
    }
    if !status.success() && !any_failed {
        tally.failed(
            &shown,
            &format!("cargo test failed ({status})\n{}", output.trim_end()),
        );
    }
}

/// The `cargo test` command for `krate`, with `--release` and `filter` when
/// given.
fn cargo_test_command(krate: &AppCrate, filter: Option<&str>, release: bool) -> Command {
    let mut cmd = krate.cargo("test");
    cmd.arg("--no-fail-fast").env("CARGO_TERM_COLOR", "never");
    if release {
        cmd.arg("--release");
    }
    if let Some(filter) = filter {
        cmd.arg(filter);
    }
    cmd
}

/// The tests `cargo test`'s `output` reports, by test target in order:
/// each target's name (`file` of its source, `src/lib.rs` or
/// `tests/app/main.rs`; of `None` for the doc tests) and its tests, a
/// failed one with what it printed (its panic).
fn cargo_test_results(
    output: &str,
    file: &dyn Fn(Option<&str>) -> String,
) -> Vec<(String, Vec<TestResult>)> {
    let mut targets: Vec<(String, Vec<TestResult>)> = Vec::new();
    // The failed test whose output is being read, and the output.
    let mut failure: Option<(String, Vec<&str>)> = None;
    let attach = |targets: &mut Vec<(String, Vec<TestResult>)>,
                  failure: &mut Option<(String, Vec<&str>)>| {
        let Some((name, lines)) = failure.take() else {
            return;
        };
        let Some(result) = targets
            .last_mut()
            .and_then(|(_, results)| results.iter_mut().find(|r| r.name == name))
        else {
            return;
        };
        let message = lines.join("\n").trim().to_owned();
        if let Some(failure) = &mut result.failure
            && !message.is_empty()
        {
            failure.message = message;
        }
    };
    for line in output.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("Running ") {
            attach(&mut targets, &mut failure);
            let source = rest.strip_prefix("unittests ").unwrap_or(rest);
            let source = source.split(" (").next().unwrap_or(source);
            targets.push((file(Some(source)), Vec::new()));
        } else if trimmed.starts_with("Doc-tests ") {
            attach(&mut targets, &mut failure);
            targets.push((file(None), Vec::new()));
        } else if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|l| l.strip_suffix(" stdout ----"))
        {
            attach(&mut targets, &mut failure);
            failure = Some((name.to_owned(), Vec::new()));
        } else if line == "failures:" || line.starts_with("test result: ") {
            attach(&mut targets, &mut failure);
        } else if let Some((_, lines)) = &mut failure {
            lines.push(line);
        } else if let Some((name, outcome)) = line
            .strip_prefix("test ")
            .and_then(|l| l.rsplit_once(" ... "))
            && let Some((_, results)) = targets.last_mut()
        {
            let status = match outcome {
                "ok" => TestStatus::Passed,
                "FAILED" => TestStatus::Failed,
                o if o.starts_with("ignored") => TestStatus::Skipped,
                _ => continue,
            };
            let failure = (status == TestStatus::Failed).then(|| nsh_testing::Failure {
                message: "failed".to_owned(),
                stack: None,
                screen: None,
            });
            results.push(TestResult::new(
                name,
                std::time::Duration::ZERO,
                status,
                failure,
            ));
        }
    }
    attach(&mut targets, &mut failure);
    targets.retain(|(_, results)| !results.is_empty());
    targets
}

/// The entry of the app `path` is part of: a directory's, a test file's
/// (the nearest directory up with an app), or `path` itself.
pub(crate) fn app_entry(path: &Path) -> anyhow::Result<PathBuf> {
    if path.is_dir() {
        return crate::entry::resolve(path);
    }
    if !is_test_file(path) {
        return Ok(path.to_owned());
    }
    let mut dir = path.parent();
    while let Some(d) = dir {
        if d.join("nsh.json").exists() || crate::entry::resolve(d).is_ok() {
            return crate::entry::resolve(d);
        }
        dir = d.parent();
    }
    bail!(
        "{}: no app around it (an App.tsx or nsh.json)",
        ui::path(path)
    )
}

/// Where the test files of the directory `path` are: the directory of the
/// entry its `nsh.json` names (`"entry": "app/App.tsx"`: `app/`), the rest
/// of such a project being other code (a server's, with tests of its own);
/// else `path` itself.
fn test_root(path: &Path) -> PathBuf {
    match nsh_bundler::app_dir::config_entry(path) {
        Ok(Some(entry)) => entry
            .parent()
            .map_or_else(|| path.to_owned(), Path::to_path_buf),
        _ => path.to_owned(),
    }
}

fn is_test_file(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".test.tsx") || n.ends_with(".test.ts"))
}

/// Adds the test files under `dir` to `out`, outside hidden directories
/// (`.nsh`), `node_modules`, `target` and what Git ignores (`.gitignore`
/// files, `.git/info/exclude`, the global excludes file). `dir` itself is
/// searched even when Git ignores it: the command line named it.
fn find_tests(dir: &Path, out: &mut Vec<PathBuf>) {
    let walk = ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(true)
        .parents(true)
        .follow_links(true)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            entry.depth() == 0
                || !entry.file_type().is_some_and(|t| t.is_dir())
                || (!name.starts_with('.') && name != "node_modules" && name != "target")
        })
        .build();
    for entry in walk.flatten() {
        if is_test_file(entry.path()) {
            out.push(entry.into_path());
        }
    }
}

/// A test file that opens the app at `entry` on the network, lets it run
/// for a while, then takes the steps standard input gives (none from a
/// terminal), with `app` the app; `attached` (`--attach`), the running
/// app as it is, at once.
fn steps_file(work_dir: &Path, entry: &Path, attached: bool) -> anyhow::Result<PathBuf> {
    let mut steps = String::new();
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        stdin
            .lock()
            .read_to_string(&mut steps)
            .context("read the steps from standard input")?;
    }
    let name = entry
        .file_name()
        .map_or("app".into(), |n| n.to_string_lossy().into_owned());
    let entry_js = serde_json::to_string(&entry.to_string_lossy().replace('\\', "/"))?;
    let open = if attached {
        format!("const app = await open({entry_js});\n")
    } else {
        format!(
            "const app = await open({entry_js}, {{ network: \"live\" }});\nawait app.wait({IDLE_MS});\n"
        )
    };
    let code = format!(
        "// Made by `nsh test {name}`: the steps of standard input.\n\
         import {{ expect, open, test }} from \"nsh/test\";\n\n\
         test(\"steps\", async () => {{\n\
         {open}\
         {steps}\n\
         }});\n"
    );
    std::fs::create_dir_all(work_dir).with_context(|| format!("{}", work_dir.display()))?;
    let file = work_dir.join(format!("{name}.steps.test.ts"));
    std::fs::write(&file, code).with_context(|| format!("write {}", file.display()))?;
    Ok(file)
}

/// Builds the apps tests open against the UI sets this command line
/// serves (each entry once), and the entries made for test files against
/// them and `nsh/test`, in this process.
fn compiler(release: bool, coverage: Option<Coverage>, placeholders: bool) -> nsh_testing::Compile {
    let placeholders = if placeholders {
        native_placeholders(&crate::ui_sets())
    } else {
        Vec::new()
    };
    let built: Mutex<HashMap<PathBuf, Compiled>> = Mutex::new(HashMap::new());
    let coverage_sink = coverage.as_ref().map(Coverage::sink);
    Arc::new(move |entry: &Path, kind: Entry| {
        let coverage_root = coverage.as_ref().map(|coverage| coverage.root.as_path());
        let (bytecode, map, capabilities, links, main_window, application, asset_root) = match kind
        {
            Entry::App => {
                let entry =
                    crate::entry::resolve(entry).map_err(|e| crate::ui::with_details(&e))?;
                let cached = built
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&entry)
                    .cloned();
                match cached {
                    Some(built) => built,
                    None => {
                        let out =
                            bytecode_of(&entry, &crate::ui_sets(), true, release, coverage_root)
                                .map_err(|e| crate::ui::with_details(&e))?;
                        built
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(entry, out.clone());
                        out
                    }
                }
            }
            Entry::TestFile => {
                test_file_bytecode(entry, coverage_root).map_err(|e| crate::ui::with_details(&e))?
            }
        };
        // SAFETY: compiled just now by this runtime.
        let mut bundle = unsafe { Bundle::bytecode(bytecode) };
        if matches!(kind, Entry::TestFile) {
            bundle = bundle.with_chunks(placeholders.iter().cloned());
        }
        let bundle = bundle
            .with_capabilities_json(capabilities.as_deref())?
            // The links it claims and its main window's launch options, as
            // a packaged app's runner reads them.
            .with_links(links)
            .with_main_window(main_window.as_deref())
            .with_application(application.as_deref())
            .with_coverage_sink(coverage_sink.clone());
        Ok(Built::Js {
            bundle: Box::new(bundle),
            source_map: map,
            asset_root,
        })
    })
}

/// Placeholders of the app's native modules in `sets` (those not nsh's
/// own), for test files under `--target` (#4707): the test files run in
/// this process, which has none of the app's crates, while the app runs
/// in its host. Each module exports what its description names, so a test
/// file's imports reaching it load; using an export throws, saying where
/// the module runs.
fn native_placeholders(sets: &[SetDescription]) -> Vec<nsh_engine::Chunk> {
    let own: Vec<String> = crate::own_sets()
        .iter()
        .flat_map(nsh_core::element::Registry::sets)
        .chain(
            nsh_testing::test_sets()
                .iter()
                .flat_map(nsh_core::element::Registry::sets),
        )
        .map(|set| SetDescription::from(set).specifier)
        .collect();
    sets.iter()
        .filter(|set| !own.contains(&set.specifier))
        .map(|set| nsh_engine::Chunk::source(set.specifier.clone(), placeholder_module(set)))
        .collect()
}

/// The JS source of the placeholder of the native module `set`.
fn placeholder_module(set: &SetDescription) -> String {
    let specifier = serde_json::to_string(&set.specifier).unwrap_or_default();
    let mut code = format!(
        "const specifier = {specifier};\n\
         const fail = (name) => {{\n\
         \x20 throw new Error(`${{name}} of the native module '${{specifier}}' is not available in the test file under --target: \\\n\
         the module runs in the app on the host; reach it through the app open() starts, or run the test without --target`);\n\
         }};\n\
         const placeholder = (name) => new Proxy(function () {{}}, {{\n\
         \x20 apply() {{ fail(name); }},\n\
         \x20 construct() {{ fail(name); }},\n\
         \x20 get(target, key) {{\n\
         \x20   if (typeof key === 'symbol' || key === 'then' || key === 'prototype') return target[key];\n\
         \x20   return placeholder(`${{name}}.${{key}}`);\n\
         \x20 }},\n\
         }});\n"
    );
    let mut names: Vec<&str> = Vec::new();
    let all = set
        .exports
        .iter()
        .map(|export| export.name.as_str())
        .chain(set.reexported_values.iter().map(String::as_str))
        .chain(set.native_values.iter().map(String::as_str));
    for name in all {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    for (n, name) in names.iter().enumerate() {
        let quoted = serde_json::to_string(name).unwrap_or_default();
        code.push_str(&format!(
            "const _{n} = placeholder({quoted});\nexport {{ _{n} as {quoted} }};\n"
        ));
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_target_only_the_apps_native_modules_get_placeholders_naming_each_export_once() {
        use nsh_core::element::description::{ExportDescription, ExportKind};
        let app = SetDescription {
            specifier: "app-native".into(),
            exports: vec![
                ExportDescription {
                    name: "Format".into(),
                    kind: ExportKind::Module,
                },
                ExportDescription {
                    name: "save".into(),
                    kind: ExportKind::Function,
                },
            ],
            declarations: String::new(),
            reexported_values: vec!["save".into()],
            reexported_types: Vec::new(),
            native_values: vec!["VERSION".into()],
            assets: Vec::new(),
            undocumented: Vec::new(),
        };
        let mut sets: Vec<SetDescription> = crate::own_sets()
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(SetDescription::from)
            .collect();
        sets.push(app);
        let chunks = native_placeholders(&sets);
        let ids: Vec<&str> = chunks.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["app-native"]);
        let nsh_engine::BundleCode::Source(code) = &chunks[0].code else {
            panic!("a placeholder is JS source");
        };
        for name in ["Format", "save", "VERSION"] {
            assert_eq!(
                code.matches(&format!("as \"{name}\" }}")).count(),
                1,
                "{code}"
            );
        }
        assert!(code.contains("runs in the app on the host"));
    }

    #[test]
    fn cargo_tests_are_read_by_target_with_their_failures() {
        let output = "   Compiling app v0.1.0 (/app)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 1.00s
     Running unittests src/lib.rs (target/debug/deps/app-0123)

running 3 tests
test tests::later ... ignored, slow
test tests::adds ... ok
test tests::fails ... FAILED

failures:

---- tests::fails stdout ----
thread 'tests::fails' panicked at src/lib.rs:9:9:
math is broken

failures:
    tests::fails

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out

     Running unittests src/main.rs (target/debug/deps/app-4567)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

     Running tests/app/main.rs (target/debug/deps/app-89ab)

running 1 test
test opens ... ok

   Doc-tests app

running 1 test
test src/lib.rs - App (line 3) ... ok
";
        let targets = cargo_test_results(output, &|source| {
            source.map_or("app (doc tests)".to_owned(), |s| format!("app/{s}"))
        });
        let names: Vec<(&str, Vec<(&str, TestStatus)>)> = targets
            .iter()
            .map(|(file, results)| {
                (
                    file.as_str(),
                    results
                        .iter()
                        .map(|r| (r.name.as_str(), r.status))
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                (
                    "app/src/lib.rs",
                    vec![
                        ("tests::later", TestStatus::Skipped),
                        ("tests::adds", TestStatus::Passed),
                        ("tests::fails", TestStatus::Failed),
                    ]
                ),
                ("app/tests/app/main.rs", vec![("opens", TestStatus::Passed)]),
                (
                    "app (doc tests)",
                    vec![("src/lib.rs - App (line 3)", TestStatus::Passed)]
                ),
            ]
        );
        let failed = &targets[0].1[2];
        assert_eq!(
            failed.failure.as_ref().unwrap().message,
            "thread 'tests::fails' panicked at src/lib.rs:9:9:\nmath is broken"
        );
        assert!(targets[0].1[1].failure.is_none());
    }

    /// A headless run refuses `--device` before it builds or runs anything:
    /// the simulator it names would go unused.
    #[test]
    fn a_headless_run_refuses_a_simulator() {
        let dir = std::env::temp_dir().join(format!("nsh-test-device-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("App.test.tsx");
        std::fs::write(&file, "").unwrap();
        let err = test(
            &file,
            &dir.join("App.tsx"),
            None,
            false,
            false,
            false,
            false,
            None,
            None,
            None,
            None,
            None,
            Some("iPhone 16"),
            None,
            false,
            None,
        )
        .err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            err.map(|e| e.to_string()).as_deref(),
            Some("--device goes with --target ios or android, or --attach")
        );
    }

    #[test]
    fn test_files_are_found_where_the_app_keeps_them_and_know_their_app() {
        let dir = std::env::temp_dir().join(format!("nsh-test-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for file in [
            "App.tsx",
            "App.test.tsx",
            "src/cart/Cart.test.ts",
            "src/cart/Cart.tsx",
            ".nsh/test/App.test.tsx.run.js",
            ".nsh/test/Old.test.ts",
            "node_modules/x/x.test.ts",
        ] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
        }
        let dir = dunce::canonicalize(&dir).unwrap();
        let mut found = Vec::new();
        find_tests(&dir, &mut found);
        found.sort();
        assert_eq!(
            found,
            [dir.join("App.test.tsx"), dir.join("src/cart/Cart.test.ts")]
        );
        // A test file's app is the nearest one up; a directory's is its own;
        // any other file is an entry.
        let entry = dir.join("App.tsx");
        assert_eq!(
            app_entry(&dir.join("src/cart/Cart.test.ts")).unwrap(),
            entry
        );
        assert_eq!(app_entry(&dir).unwrap(), entry);
        assert_eq!(
            app_entry(&dir.join("src/cart/Cart.tsx")).unwrap(),
            dir.join("src/cart/Cart.tsx")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Tests in what Git ignores (a local checkout of another project, say)
    /// are not the app's, unless the command line names their directory.
    #[test]
    fn test_files_are_not_looked_for_where_git_ignores() {
        let dir = std::env::temp_dir().join(format!("nsh-test-ignored-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (file, text) in [
            (".git/info/exclude", "scratch/\n"),
            (".gitignore", "ref/\n*.local.test.ts\n"),
            ("src/.gitignore", "fixtures/\n"),
            ("App.test.tsx", ""),
            ("src/Cart.test.ts", ""),
            ("src/Cart.local.test.ts", ""),
            ("src/fixtures/Fixture.test.ts", ""),
            ("ref/other/Other.test.tsx", ""),
            ("ref/other/Other.local.test.ts", ""),
            ("scratch/Scratch.test.ts", ""),
        ] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let dir = dunce::canonicalize(&dir).unwrap();
        let found = |root: &Path| {
            let mut found = Vec::new();
            find_tests(root, &mut found);
            found.sort();
            found
        };
        assert_eq!(
            found(&dir),
            [dir.join("App.test.tsx"), dir.join("src/Cart.test.ts")]
        );
        // A directory named on the command line is searched, by the rules
        // of the files in it.
        assert_eq!(
            found(&dir.join("ref")),
            [dir.join("ref/other/Other.test.tsx")]
        );
        assert_eq!(
            found(&dir.join("src/fixtures")),
            [dir.join("src/fixtures/Fixture.test.ts")]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn apps_open_with_the_url_schemes_their_nsh_json_claims() {
        let dir = std::env::temp_dir().join(format!("nsh-test-schemes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nsh.json"),
            r#"{ "schemes": ["MyApp"], "links": [{ "host": "Example.com", "paths": ["/orders/*"] }] }"#,
        )
        .unwrap();
        std::fs::write(dir.join("App.tsx"), "export {};\n").unwrap();
        let built = compiler(false, None, false)(&dir.join("App.tsx"), Entry::App);
        std::fs::remove_dir_all(&dir).unwrap();
        match built {
            Ok(Built::Js { bundle, .. }) => {
                assert_eq!(bundle.links.schemes(), ["myapp"]);
                assert_eq!(bundle.links.web().len(), 1);
                assert_eq!(bundle.links.check("https://example.com/orders/7"), Ok(()));
                assert!(bundle.links.check("https://example.com/").is_err());
            }
            Ok(_) => panic!("a TSX entry builds to JS"),
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn a_junit_report_has_a_suite_per_file_and_says_how_each_test_ended() {
        let result =
            |json: serde_json::Value| -> TestResult { serde_json::from_value(json).unwrap() };
        let elapsed = serde_json::json!({ "secs": 0, "nanos": 250_000_000 });
        let mut tally = Tally::default();
        tally.show(
            "App.test.tsx",
            &result(serde_json::json!({ "name": "cart › adds", "elapsed": elapsed, "status": "Passed", "failure": null })),
        );
        tally.show(
            "App.test.tsx",
            &result(serde_json::json!({
                "name": "shows <b>",
                "elapsed": elapsed,
                "status": "Failed",
                "failure": { "message": "expected \"a\" to be \"b\"\nmore", "stack": "at (App.test.tsx:3:5)", "screen": ["a"] },
            })),
        );
        tally.show(
            "App.test.tsx",
            &result(serde_json::json!({ "name": "later", "elapsed": elapsed, "status": "Skipped", "failure": null })),
        );
        tally.show(
            "App.test.tsx",
            &result(serde_json::json!({ "name": "someday", "elapsed": elapsed, "status": "Todo", "failure": null })),
        );
        tally.failed("Broken.test.ts", "the file is broken");
        assert_eq!(
            (tally.passed, tally.failed, tally.skipped, tally.todo),
            (1, 2, 1, 1)
        );
        let report = tally.junit(std::time::Duration::from_secs(2));
        assert_eq!(
            report,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nsh test" tests="5" failures="1" errors="1" skipped="2" time="2.000">
  <testsuite name="App.test.tsx" tests="4" failures="1" errors="0" skipped="2" time="1.000">
    <testcase classname="App.test.tsx" name="cart › adds" time="0.250"/>
    <testcase classname="App.test.tsx" name="shows &lt;b&gt;" time="0.250">
      <failure message="expected &quot;a&quot; to be &quot;b&quot;">expected &quot;a&quot; to be &quot;b&quot;&#10;more&#10;at (App.test.tsx:3:5)&#10;on screen: &quot;a&quot;</failure>
    </testcase>
    <testcase classname="App.test.tsx" name="later" time="0.250">
      <skipped/>
    </testcase>
    <testcase classname="App.test.tsx" name="someday" time="0.250">
      <skipped message="todo"/>
    </testcase>
  </testsuite>
  <testsuite name="Broken.test.ts" tests="1" failures="0" errors="1" skipped="0" time="0.000">
    <testcase classname="Broken.test.ts" name="Broken.test.ts" time="0.000">
      <error message="the file is broken">the file is broken</error>
    </testcase>
  </testsuite>
</testsuites>
"#
        );
    }

    #[test]
    fn a_junit_report_cuts_a_long_screen() {
        let result =
            |json: serde_json::Value| -> TestResult { serde_json::from_value(json).unwrap() };
        let mut tally = Tally::default();
        let big = "x".repeat(200_000);
        tally.show(
            "App.test.tsx",
            &result(serde_json::json!({
                "name": "a long document",
                "elapsed": { "secs": 0, "nanos": 0 },
                "status": "Failed",
                "failure": { "message": "failed", "screen": [big] },
            })),
        );
        let report = tally.junit(std::time::Duration::from_secs(1));
        assert!(report.len() < 10_000, "{} characters", report.len());
        assert!(report.contains("more characters"), "{report}");
    }

    #[test]
    fn cargo_test_command_passes_release_flag_when_requested() {
        let krate = AppCrate::new("app-native".into(), PathBuf::from("/app/native"));
        let args = |filter: Option<&str>, release: bool| -> Vec<String> {
            cargo_test_command(&krate, filter, release)
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert!(!args(None, false).iter().any(|a| a == "--release"));
        assert!(args(None, true).iter().any(|a| a == "--release"));
        let filtered = args(Some("adds"), true);
        let release_at = filtered.iter().position(|a| a == "--release").unwrap();
        let filter_at = filtered.iter().position(|a| a == "adds").unwrap();
        assert!(release_at < filter_at, "{filtered:?}");
    }

    #[test]
    fn release_mode_builds_app_bundle_without_development_debug_info() {
        let dir = std::env::temp_dir().join(format!("nsh-test-release-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("nsh.json"), "{}").unwrap();
        std::fs::write(
            dir.join("App.tsx"),
            "import { appInfo, mount, Text } from \"nsh\";\n\
             mount(() => <Text>{appInfo().development ? \"dev\" : \"prod\"}</Text>);\n",
        )
        .unwrap();
        let entry = dir.join("App.tsx");
        let debug = bytecode_of(&entry, &crate::ui_sets(), false, false, None).unwrap();
        let release = bytecode_of(&entry, &crate::ui_sets(), false, true, None).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            release.0.len() < debug.0.len(),
            "release bytecode ({} B) should be smaller than debug ({} B)",
            release.0.len(),
            debug.0.len()
        );
    }

    #[test]
    fn runner_build_dirs_isolate_concurrent_runs_and_clean_up_on_drop() {
        let root = std::env::temp_dir().join(format!("nsh-test-build-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("nsh.json"), "{}").unwrap();
        std::fs::write(root.join("App.tsx"), "export {};\n").unwrap();
        let entry = root.join("App.tsx");
        let work_dir = root.join(".nsh/test");

        let first = RunnerBuildDir::new(&work_dir);
        let second = RunnerBuildDir::new(&work_dir);
        assert_ne!(first.path(), second.path());
        assert!(first.path().starts_with(work_dir.join("build")));
        assert!(second.path().starts_with(work_dir.join("build")));

        let first_path = first.path().to_path_buf();
        let second_path = second.path().to_path_buf();

        let (first_bc, second_bc) = match (
            build_for_runner(&entry, Entry::App, first.path(), 1, false, None),
            build_for_runner(&entry, Entry::App, second.path(), 1, false, None),
        ) {
            (Reply::Js { bytecode: a, .. }, Reply::Js { bytecode: b, .. }) => (a, b),
            other => panic!("expected Reply::Js for both runs, got {other:?}"),
        };
        assert_ne!(first_bc, second_bc);
        assert!(first_bc.is_file());
        assert!(second_bc.is_file());

        drop(first);
        assert!(!first_path.exists());
        assert!(second_bc.is_file());

        drop(second);
        assert!(!second_path.exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
