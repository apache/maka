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

mod changed;
mod coverage;
mod failed;
mod reporter;

use std::{
    collections::{HashMap, HashSet},
    io::{BufRead as _, BufReader, IsTerminal as _, Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use anyhow::{Context as _, bail};
use nsh_bundler::BundleOptions;
use nsh_core::element::description::SetDescription;
use nsh_engine::Bundle;
use nsh_js::CoverageSnapshot;
use nsh_testing::{
    BailCounter, Built, Entry, Reply, RunnerMessage, SCREEN_TEXT_LIMIT, TestRequest, TestResult,
    TestRun, TestStatus, screen_texts,
};

use self::coverage::Coverage;
pub(crate) use self::reporter::Reporter;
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

/// Runs the tests `paths` name, of the app whose entry is `entry`: test files,
/// the test files in directories (an app's), or a single app entry with the
/// steps standard input gives.
#[allow(
    clippy::too_many_arguments,
    reason = "the flags of `nsh test`, one each"
)]
pub(crate) fn test(
    paths: &[PathBuf],
    entry: &Path,
    filters: Vec<String>,
    only_failed: bool,
    bail: Option<std::num::NonZeroUsize>,
    retry: u32,
    changed: Option<Option<String>>,
    release: bool,
    coverage: bool,
    trace: bool,
    fps: bool,
    reporter: Reporter,
    junit: Option<&Path>,
    jobs: Option<std::num::NonZeroUsize>,
    target: Option<crate::run::Target>,
    browser: Option<&Path>,
    web_host: Option<PathBuf>,
    device: Option<&str>,
    display: Option<usize>,
    foreground: bool,
    headless: bool,
    attach: Option<Option<u16>>,
) -> anyhow::Result<ExitCode> {
    if paths.is_empty() {
        bail!("at least one path is required");
    }
    if reporter == Reporter::Json && trace {
        bail!("--reporter json cannot be combined with --trace (both write to stdout)");
    }
    if target == Some(crate::run::Target::Android)
        && let Some(id) = crate::package::read_config(entry)?.id
    {
        crate::android::derive_application_id(&id)?;
    }
    let app_dir = nsh_bundler::app_dir::app_dir_of(entry);
    let work_dir = app_dir.join(".nsh/test");
    let steps_mode =
        attach.is_some() || (paths.len() == 1 && !is_test_file(&paths[0]) && !paths[0].is_dir());
    if only_failed && steps_mode {
        bail!("--only-failed applies to test files, not an app entry or --attach");
    }
    if changed.is_some() && (attach.is_some() || paths.iter().any(|p| !p.is_dir())) {
        bail!("--changed filters a directory's test files");
    }
    // The app's crates in the given directories, which `cargo test` tests.
    let mut crates: Vec<AppCrate> = match crate::rust_app::current() {
        Some(app) if attach.is_none() && !only_failed => {
            let mut seen = HashSet::new();
            app.crates()
                .iter()
                .filter(|c| paths.iter().any(|p| p.is_dir() && c.dir().starts_with(p)))
                .filter(|c| seen.insert(c.dir().to_path_buf()))
                .cloned()
                .collect()
        }
        _ => Vec::new(),
    };
    let mut files = if attach.is_some() {
        // The running app takes the steps of standard input, given its
        // directory too: a directory's test files would each set up apps
        // of their own.
        vec![steps_file(&work_dir, entry, true)?]
    } else if steps_mode {
        vec![steps_file(&work_dir, &paths[0], false)?]
    } else {
        let mut files = Vec::new();
        for path in paths {
            if is_test_file(path) {
                files.push(path.to_owned());
            } else if path.is_dir() {
                find_tests(&test_root(path), &mut files);
            } else {
                bail!(
                    "{}: cannot mix an app entry with multiple paths; pass test files or directories, or a single app entry",
                    ui::path(path)
                );
            }
        }
        files.sort();
        files.dedup();
        if files.is_empty() && (crates.is_empty() || target.is_some()) {
            let listed = paths
                .iter()
                .map(|p| ui::path(p))
                .collect::<Vec<_>>()
                .join(", ");
            bail!(
                "no test files in {listed}: tests are `*.test.tsx` / `*.test.ts` files importing nsh/test{}",
                if crates.is_empty() {
                    ""
                } else {
                    ", and the crates' Rust tests run without --target"
                }
            );
        }
        files
    };
    // How the files are shown: an entry's steps by the entry.
    let shown = |file: &Path| {
        if file.starts_with(&work_dir) {
            ui::path(&paths[0])
        } else {
            ui::path(file)
        }
    };
    let start = Instant::now();
    let mut tally = Tally {
        reporter,
        coverage: coverage.then(|| Coverage::new(app_dir.clone())),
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
    if let Some(base) = changed.as_ref() {
        let crate_dirs: Vec<PathBuf> = crates.iter().map(|c| c.dir().to_path_buf()).collect();
        let native_specifiers: Vec<String> = crate::ui_sets()
            .iter()
            .map(|set| set.specifier.clone())
            .collect();
        let selection = changed::select(
            &app_dir,
            &files,
            base.as_deref(),
            page_host.as_deref(),
            &crate_dirs,
            &native_specifiers,
        )?;
        if reporter != Reporter::Json {
            ui::note(&selection.note);
        }
        files = selection.files;
        if !selection.run_crates {
            crates.clear();
        }
    }
    let mut only_tests: HashMap<PathBuf, Vec<String>> = HashMap::new();
    if only_failed {
        match failed::load(&work_dir, &app_dir)? {
            None => {
                if reporter == Reporter::Json {
                    println!(
                        "{}",
                        reporter::json_report(&tally.counts(), &tally.files, start.elapsed())
                    );
                } else {
                    ui::note("no failed tests recorded from the previous run");
                }
                return Ok(ExitCode::SUCCESS);
            }
            Some(recorded) => {
                files.retain(|file| {
                    let key = dunce::canonicalize(file).unwrap_or_else(|_| file.clone());
                    recorded.contains_key(&key)
                });
                for file in &files {
                    let key = dunce::canonicalize(file).unwrap_or_else(|_| file.clone());
                    if let Some(names) = recorded.get(&key)
                        && !names.is_empty()
                    {
                        only_tests.insert(file.clone(), names.clone());
                    }
                }
                if files.is_empty() {
                    if reporter == Reporter::Json {
                        println!(
                            "{}",
                            reporter::json_report(&tally.counts(), &tally.files, start.elapsed())
                        );
                    } else {
                        ui::note("no previously failed tests matched the given paths");
                    }
                    return Ok(ExitCode::SUCCESS);
                }
            }
        }
    }
    let bail_limit = bail.map(std::num::NonZeroUsize::get);
    if !crates.is_empty() {
        if target.is_some() {
            if reporter != Reporter::Json {
                ui::note("the crates' Rust tests (`cargo test`) run without --target");
            }
        } else {
            for krate in &crates {
                if bail_limit.is_some_and(|limit| tally.failed >= limit) {
                    break;
                }
                cargo_test(krate, &filters, release, &mut tally);
            }
        }
    }
    let already_bailed = bail_limit.is_some_and(|limit| tally.failed >= limit);
    let attached = match attach {
        Some(port) if !files.is_empty() && !already_bailed => {
            Some(crate::test_attach::starter(port, device, entry)?)
        }
        _ => None,
    };
    let (host, host_target) = match attached {
        Some((host, host_target)) => (Some(host), Some(host_target)),
        None => {
            let host = target
                .filter(|_| !files.is_empty() && !already_bailed)
                .map(|target| {
                    crate::test_host::starter(
                        target, browser, &work_dir, fps, device, display, foreground, headless,
                        release,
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
        _ if files.is_empty() || already_bailed => Ok(()),
        Some(app) => {
            let remaining_bail = bail_limit.map(|limit| limit.saturating_sub(tally.failed).max(1));
            let request = TestRequest {
                protocol: nsh_testing::PROTOCOL,
                bytecode_version: nsh_js::BYTECODE_VERSION.to_owned(),
                files,
                work_dir: work_dir.clone(),
                filters,
                only_tests,
                bail: remaining_bail,
                retry,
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
                compile: compiler(
                    release,
                    tally.coverage.clone(),
                    host.is_some(),
                    reporter != Reporter::Json,
                ),
                work_dir: work_dir.clone(),
                filters,
                only_tests: None,
                bail: bail_limit,
                retry,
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
            run_files(&run, &files, &only_tests, jobs, &shown, &mut tally);
            Ok(())
        }
    };
    crate::test_web::close();
    if !steps_mode
        && !tally.ran_files.is_empty()
        && let Err(error) = failed::update(&work_dir, &app_dir, &tally.ran_files)
    {
        ui::error(format!(
            "write {}: {error}",
            ui::path(&failed::state_path(&work_dir))
        ));
    }
    let elapsed = start.elapsed();
    let mut failed = tally.failed > 0;
    if let Some(report) = junit
        && let Err(error) = std::fs::write(report, tally.junit(elapsed))
    {
        ui::error(format!("write {}: {error}", ui::path(report)));
        failed = true;
    }
    match reporter {
        Reporter::Json => {
            println!(
                "{}",
                reporter::json_report(&tally.counts(), &tally.files, elapsed)
            );
        }
        Reporter::Default => {
            if let Some(limit) = bail_limit
                && tally.failed >= limit
            {
                ui::note(format!(
                    "stopped early after {} {} (--bail {limit})",
                    tally.failed,
                    if tally.failed == 1 {
                        "failure"
                    } else {
                        "failures"
                    }
                ));
            }
            let total = tally.passed + tally.failed + tally.skipped + tally.todo;
            let passed_label = if tally.flaky > 0 {
                format!("{} passed ({} flaky)", tally.passed, tally.flaky)
            } else {
                format!("{} passed", tally.passed)
            };
            let mut counts = format!("{passed_label}, {} failed", tally.failed);
            if tally.skipped > 0 {
                counts.push_str(&format!(", {} skipped", tally.skipped));
            }
            if tally.todo > 0 {
                counts.push_str(&format!(", {} todo", tally.todo));
            }
            let summary = format!(
                "{total} {}: {counts} {}",
                if total == 1 { "test" } else { "tests" },
                ui::dim(format!("({})", ui::duration(elapsed)))
            );
            if tally.failed > 0 {
                ui::error(summary);
            } else {
                ui::done(summary);
            }
        }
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

fn file_scope(
    file: &Path,
    filters: &[String],
    only_tests: &HashMap<PathBuf, Vec<String>>,
    bailed: bool,
) -> failed::RunScope {
    if bailed || !filters.is_empty() {
        return failed::RunScope::Partial;
    }
    match only_tests.get(file) {
        Some(names) if !names.is_empty() => failed::RunScope::Selected(names.clone()),
        _ => failed::RunScope::WholeFile,
    }
}

/// Runs the test files `files` as `run` says, `jobs` at a time, showing
/// each one's results as it ends: in order, a file's once those before it
/// were shown.
fn run_files(
    run: &nsh_testing::TestRun,
    files: &[PathBuf],
    only_tests: &HashMap<PathBuf, Vec<String>>,
    jobs: usize,
    shown: &dyn Fn(&Path) -> String,
    tally: &mut Tally,
) {
    let bail = run.bail.map(|limit| BailCounter::new(limit, tally.failed));
    let bailed = || bail.as_ref().is_some_and(BailCounter::is_reached);
    if jobs <= 1 || files.len() <= 1 {
        for file in files {
            if bailed() {
                break;
            }
            let shown = shown(file);
            let mut file_run = run.clone();
            file_run.only_tests = only_tests.get(file).cloned();
            let mut report = |result: &TestResult| {
                tally.show_file(file, &shown, result);
            };
            let ran = match &bail {
                Some(counter) => counter.run_file(&file_run, file, &mut report),
                None => nsh_testing::run_file(&file_run, file, &mut report),
            };
            match ran {
                Ok(_) => {
                    tally.finish_file(file, file_scope(file, &run.filters, only_tests, bailed()));
                }
                Err(e) => {
                    if let Some(counter) = &bail {
                        counter.record_failure();
                    }
                    tally.failed_file(file, &shown, &e);
                }
            }
        }
        return;
    }
    let next = AtomicUsize::new(0);
    let (done, ended) = std::sync::mpsc::channel();
    let bail = bail.as_ref();
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(files.len()) {
            let done = done.clone();
            let next = &next;
            scope.spawn(move || {
                loop {
                    if bailed() {
                        break;
                    }
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(n) else { break };
                    let mut file_run = run.clone();
                    file_run.only_tests = only_tests.get(file).cloned();
                    let ran = match bail {
                        Some(counter) => counter.run_file(&file_run, file, &mut |_| {}),
                        None => nsh_testing::run_file(&file_run, file, &mut |_| {}),
                    };
                    if ran.is_err()
                        && let Some(counter) = bail
                    {
                        counter.record_failure();
                    }
                    let was_bailed = bailed();
                    if done.send((n, ran, was_bailed)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done);
        let mut waiting = HashMap::new();
        let mut shown_up_to = 0;
        for (n, ran, was_bailed) in ended {
            waiting.insert(n, (ran, was_bailed));
            while let Some((ran, was_bailed)) = waiting.remove(&shown_up_to) {
                let file = &files[shown_up_to];
                let shown = shown(file);
                match ran {
                    Ok(results) => {
                        results
                            .iter()
                            .for_each(|r| tally.show_file(file, &shown, r));
                        tally.finish_file(
                            file,
                            file_scope(file, &run.filters, only_tests, was_bailed),
                        );
                    }
                    Err(e) => tally.failed_file(file, &shown, &e),
                }
                shown_up_to += 1;
            }
        }
        // If workers stopped early due to `--bail`, drain any completed files
        // beyond a skipped index in order.
        let mut remaining: Vec<_> = waiting.into_iter().collect();
        remaining.sort_by_key(|(n, _)| *n);
        for (n, (ran, was_bailed)) in remaining {
            let file = &files[n];
            let shown = shown(file);
            match ran {
                Ok(results) => {
                    results
                        .iter()
                        .for_each(|r| tally.show_file(file, &shown, r));
                    tally.finish_file(file, file_scope(file, &run.filters, only_tests, was_bailed));
                }
                Err(e) => tally.failed_file(file, &shown, &e),
            }
        }
    });
}

/// How the tests ended so far, by file.
#[derive(Default)]
struct Tally {
    reporter: Reporter,
    passed: usize,
    flaky: usize,
    failed: usize,
    skipped: usize,
    todo: usize,
    /// The files shown, in order, with their results, or why one could not
    /// run.
    files: Vec<(String, Vec<TestResult>, Option<String>)>,
    /// Real test files that ran in this invocation, used to update
    /// `.nsh/test/last-failed.json`.
    ran_files: Vec<failed::RanFile>,
    coverage: Option<Coverage>,
}

impl Tally {
    fn counts(&self) -> reporter::SummaryCounts {
        reporter::SummaryCounts {
            passed: self.passed,
            failed: self.failed,
            skipped: self.skipped,
            todo: self.todo,
            flaky: self.flaky,
        }
    }

    /// Shows how a test of the file shown as `file` ended, and counts it.
    fn show(&mut self, file: &str, result: &TestResult) {
        if self.reporter != Reporter::Json {
            show(file, result);
        }
        self.count(file, result);
    }

    /// Shows how a test of `path` (displayed as `shown`) ended, counts it, and
    /// records it for `.nsh/test/last-failed.json`.
    fn show_file(&mut self, path: &Path, shown: &str, result: &TestResult) {
        self.show(shown, result);
        self.ran_file(path).results.push(result.clone());
    }

    /// Marks `path` as having completed execution with `scope`, even if zero
    /// tests matched, so stale failures in `.nsh/test/last-failed.json` can be
    /// pruned when the file ran without filters or bail.
    fn finish_file(&mut self, path: &Path, scope: failed::RunScope) {
        let entry = self.ran_file(path);
        if entry.file_error.is_none() {
            entry.scope = scope;
        }
    }

    /// Counts how a test of the file shown as `file` ended, without showing
    /// it.
    fn count(&mut self, file: &str, result: &TestResult) {
        match result.status {
            TestStatus::Passed => {
                self.passed += 1;
                if result.attempts > 1 {
                    self.flaky += 1;
                }
            }
            TestStatus::Skipped => self.skipped += 1,
            TestStatus::Todo => self.todo += 1,
            TestStatus::Failed => self.failed += 1,
        }
        self.file(file).1.push(result.clone());
    }

    /// The test file shown as `file` could not run: it counts as a failure.
    fn failed(&mut self, file: &str, message: &str) {
        self.failed += 1;
        if self.reporter != Reporter::Json {
            ui::error(format!("{file}: {message}"));
        }
        self.file(file).2 = Some(message.to_owned());
    }

    /// Records a file-level failure for `path` (displayed as `shown`).
    fn failed_file(&mut self, path: &Path, shown: &str, message: &str) {
        self.failed(shown, message);
        self.ran_file(path).file_error = Some(message.to_owned());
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

    fn ran_file(&mut self, path: &Path) -> &mut failed::RanFile {
        let at = match self.ran_files.iter().position(|f| f.path == path) {
            Some(at) => at,
            None => {
                self.ran_files.push(failed::RanFile {
                    path: path.to_path_buf(),
                    results: Vec::new(),
                    file_error: None,
                    scope: failed::RunScope::Partial,
                });
                self.ran_files.len() - 1
            }
        };
        &mut self.ran_files[at]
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
                if result.attempts > 1 {
                    let _ = write!(suites, " attempts=\"{}\"", result.attempts);
                    if result.status == TestStatus::Passed {
                        suites.push_str(" flaky=\"true\"");
                    }
                }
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
    Result(PathBuf, Box<TestResult>),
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
            Said::Result(file, result) => tally.show_file(&file, &shown(&file), &result),
            Said::Failed(file, message) => {
                if file.as_os_str().is_empty() {
                    tally.failed(&shown(&file), &message);
                } else {
                    tally.failed_file(&file, &shown(&file), &message);
                }
            }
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
    let announce = tally.reporter != Reporter::Json;
    let build_dir = RunnerBuildDir::new(&request.work_dir);
    // The entries the runners ask for are numbered across the run: they
    // share its build directory.
    let builds = std::sync::atomic::AtomicUsize::new(0);
    if jobs <= 1 || request.files.len() <= 1 {
        let failed_before = tally.failed;
        let ran = in_runner(
            &runner,
            request,
            build_dir.path(),
            &builds,
            release,
            announce,
            &mut |said| {
                said.show(shown, tally);
            },
        );
        if ran.is_ok() {
            let was_bailed = request
                .bail
                .is_some_and(|limit| tally.failed.saturating_sub(failed_before) >= limit);
            if !was_bailed {
                for file in &request.files {
                    tally.finish_file(
                        file,
                        file_scope(file, &request.filters, &request.only_tests, false),
                    );
                }
            }
        }
        return ran;
    }
    let files = &request.files;
    let next = AtomicUsize::new(0);
    let failure_count = Arc::new(AtomicUsize::new(0));
    let bail_limit = request.bail;
    let bailed = || bail_limit.is_some_and(|limit| failure_count.load(Ordering::Acquire) >= limit);
    let (done, ended) = std::sync::mpsc::channel();
    let mut failure = None;
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(files.len()) {
            let done = done.clone();
            let failure_count = failure_count.clone();
            let (next, builds, runner, build_dir) = (&next, &builds, &runner, build_dir.path());
            scope.spawn(move || {
                loop {
                    if bailed() {
                        break;
                    }
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(n) else { break };
                    let mut only_tests = HashMap::new();
                    if let Some(names) = request.only_tests.get(file) {
                        only_tests.insert(file.clone(), names.clone());
                    }
                    let remaining_bail = bail_limit.map(|limit| {
                        limit
                            .saturating_sub(failure_count.load(Ordering::Acquire))
                            .max(1)
                    });
                    let one = TestRequest {
                        files: vec![file.clone()],
                        only_tests,
                        bail: remaining_bail,
                        ..request.clone()
                    };
                    let mut said = Vec::new();
                    let ran = in_runner(
                        runner,
                        &one,
                        build_dir,
                        builds,
                        release,
                        announce,
                        &mut |s| {
                            let is_fail = matches!(
                                &s,
                                Said::Result(_, r) if r.status == TestStatus::Failed
                            ) || matches!(&s, Said::Failed(..));
                            if is_fail {
                                failure_count.fetch_add(1, Ordering::AcqRel);
                            }
                            said.push(s);
                        },
                    );
                    let was_bailed = bailed();
                    if done.send((n, said, ran, was_bailed)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done);
        let mut waiting = HashMap::new();
        let mut shown_up_to = 0;
        for (n, said, ran, was_bailed) in ended {
            waiting.insert(n, (said, ran, was_bailed));
            while let Some((said, ran, was_bailed)) = waiting.remove(&shown_up_to) {
                let file = &files[shown_up_to];
                said.into_iter().for_each(|s| s.show(shown, tally));
                if let Err(e) = ran {
                    failure.get_or_insert(e);
                } else {
                    tally.finish_file(
                        file,
                        file_scope(file, &request.filters, &request.only_tests, was_bailed),
                    );
                }
                shown_up_to += 1;
            }
        }
        let mut remaining: Vec<_> = waiting.into_iter().collect();
        remaining.sort_by_key(|(n, _)| *n);
        for (n, (said, ran, was_bailed)) in remaining {
            let file = &files[n];
            said.into_iter().for_each(|s| s.show(shown, tally));
            if let Err(e) = ran {
                failure.get_or_insert(e);
            } else {
                tally.finish_file(
                    file,
                    file_scope(file, &request.filters, &request.only_tests, was_bailed),
                );
            }
        }
    });
    failure.map_or(Ok(()), Err)
}

/// Runs `request` in the runner process `runner`: builds the entries it
/// asks for, numbered by `builds`, and hands `said` its results and its
/// log.
#[allow(clippy::too_many_arguments)]
fn in_runner(
    runner: &Path,
    request: &TestRequest,
    build_dir: &Path,
    builds: &std::sync::atomic::AtomicUsize,
    release: bool,
    announce: bool,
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
                    announce,
                    request.coverage_root.as_deref(),
                );
                writeln!(input, "{}", serde_json::to_string(&reply)?)
                    .context("answer the runner")?;
            }
            Some(RunnerMessage::Result { file, result }) => {
                said(Said::Result(file, Box::new(result)))
            }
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
    announce: bool,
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
                bytecode_of(&entry, &crate::ui_sets(), announce, release, coverage_root)?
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
            if result.attempts > 1 {
                ui::done(format!(
                    "{line} {}",
                    ui::yellow(format!("(flaky, attempt {})", result.attempts))
                ));
            } else {
                ui::done(line);
            }
            return;
        }
    };
    if result.attempts > 1 {
        ui::plain(format!(
            "{} {line} {}",
            ui::red("✗"),
            ui::dim(format!("({} attempts)", result.attempts))
        ));
    } else {
        ui::plain(format!("{} {line}", ui::red("✗")));
    }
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
fn cargo_test(krate: &AppCrate, filters: &[String], release: bool, tally: &mut Tally) {
    let step = ui::Step::start(format!(
        "testing {}{}",
        krate.package(),
        if release { " (release build)" } else { "" }
    ));
    let mut cmd = cargo_test_command(krate, filters, release);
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

/// The `cargo test` command for `krate`, with `--release` and `filters` when
/// given.
fn cargo_test_command(krate: &AppCrate, filters: &[String], release: bool) -> Command {
    let mut cmd = krate.cargo("test");
    cmd.arg("--no-fail-fast").env("CARGO_TERM_COLOR", "never");
    if release {
        cmd.arg("--release");
    }
    if !filters.is_empty() {
        cmd.arg("--");
        cmd.args(filters);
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
        let matches_name = |recorded: &str, section: &str| {
            recorded == section
                || matches!(
                    recorded.strip_prefix(section),
                    Some(" - should panic" | " - compile fail" | " - compile")
                )
        };
        let Some(result) = targets
            .last_mut()
            .and_then(|(_, results)| results.iter_mut().find(|r| matches_name(&r.name, &name)))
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
            let failure =
                (status == TestStatus::Failed).then(|| nsh_testing::Failure::new("failed"));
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

/// Resolves the shared app entry for one or more `paths` passed to `nsh test`.
pub(crate) fn app_entry_for_paths(paths: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let Some((first, rest)) = paths.split_first() else {
        bail!("at least one path is required");
    };
    if rest.is_empty() {
        return app_entry(first);
    }
    for path in paths {
        if !path.is_dir() && !is_test_file(path) {
            bail!(
                "{}: cannot mix an app entry with multiple paths; pass test files or directories, or a single app entry",
                ui::path(path)
            );
        }
    }
    let first_entry = app_entry(first)?;
    let first_dir = nsh_bundler::app_dir::app_dir_of(&first_entry);
    for path in rest {
        let other_entry = app_entry(path)?;
        let other_dir = nsh_bundler::app_dir::app_dir_of(&other_entry);
        if other_dir != first_dir {
            bail!(
                "all paths passed to `nsh test` must belong to the same app ({} vs {})",
                ui::path(&first_dir),
                ui::path(&other_dir)
            );
        }
    }
    Ok(first_entry)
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
fn compiler(
    release: bool,
    coverage: Option<Coverage>,
    placeholders: bool,
    announce: bool,
) -> nsh_testing::Compile {
    let placeholders = if placeholders {
        native_placeholders(&crate::ui_sets())
    } else {
        Vec::new()
    };
    let built: Mutex<HashMap<PathBuf, Compiled>> = Mutex::new(HashMap::new());
    let coverage_sink = coverage.as_ref().map(Coverage::sink);
    Arc::new(move |entry: &Path, kind: Entry| {
        let coverage_root = coverage.as_ref().map(|coverage| coverage.root.as_path());
        let (bytecode, map, capabilities, links, main_window, application, asset_root) =
            match kind {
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
                            let out = bytecode_of(
                                &entry,
                                &crate::ui_sets(),
                                announce,
                                release,
                                coverage_root,
                            )
                            .map_err(|e| crate::ui::with_details(&e))?;
                            built
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(entry, out.clone());
                            out
                        }
                    }
                }
                Entry::TestFile => test_file_bytecode(entry, coverage_root)
                    .map_err(|e| crate::ui::with_details(&e))?,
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

    #[test]
    fn cargo_test_results_keeps_failure_output_for_should_panic_and_doc_tests() {
        let output = "     Running unittests src/lib.rs (target/debug/deps/app-0123)

running 1 test
test tests::panics - should panic ... FAILED

failures:

---- tests::panics stdout ----
note: test did not panic as expected

failures:
    tests::panics

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out

   Doc-tests app

running 2 tests
test src/lib.rs - Bad (line 5) - compile fail ... FAILED
test src/lib.rs - NoRun (line 12) - compile ... FAILED

failures:

---- src/lib.rs - Bad (line 5) stdout ----
Test compiled successfully, but it's marked `compile_fail`

---- src/lib.rs - NoRun (line 12) stdout ----
error[E0425]: cannot find value `missing` in this scope

failures:
    src/lib.rs - Bad (line 5)
    src/lib.rs - NoRun (line 12)

test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out
";
        let targets = cargo_test_results(output, &|source| {
            source.map_or("app (doc tests)".to_owned(), |s| format!("app/{s}"))
        });
        assert_eq!(targets.len(), 2);
        assert_eq!(
            targets[0].1[0].failure.as_ref().unwrap().message,
            "note: test did not panic as expected"
        );
        assert_eq!(
            targets[1].1[0].failure.as_ref().unwrap().message,
            "Test compiled successfully, but it's marked `compile_fail`"
        );
        assert_eq!(
            targets[1].1[1].failure.as_ref().unwrap().message,
            "error[E0425]: cannot find value `missing` in this scope"
        );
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
            &[file],
            &dir.join("App.tsx"),
            Vec::new(),
            false,
            None,
            0,
            None,
            false,
            false,
            false,
            false,
            Reporter::Default,
            None,
            None,
            None,
            None,
            None,
            Some("iPhone 16"),
            None,
            false,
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
        let built = compiler(false, None, false, true)(&dir.join("App.tsx"), Entry::App);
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
        let args = |filters: &[&str], release: bool| -> Vec<String> {
            let owned: Vec<String> = filters.iter().map(|s| (*s).to_owned()).collect();
            cargo_test_command(&krate, &owned, release)
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert!(!args(&[], false).iter().any(|a| a == "--release"));
        assert!(!args(&[], false).iter().any(|a| a == "--"));
        assert!(args(&[], true).iter().any(|a| a == "--release"));
        let filtered = args(&["adds", "removes"], true);
        let release_at = filtered.iter().position(|a| a == "--release").unwrap();
        let sep_at = filtered.iter().position(|a| a == "--").unwrap();
        let adds_at = filtered.iter().position(|a| a == "adds").unwrap();
        let removes_at = filtered.iter().position(|a| a == "removes").unwrap();
        assert!(
            release_at < sep_at && sep_at < adds_at && adds_at < removes_at,
            "{filtered:?}"
        );
    }

    #[test]
    fn cargo_test_command_runs_multiple_filters() {
        let dir = std::env::temp_dir().join(format!(
            "nsh-cargo-test-multi-filter-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"multi-filter-demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "#[cfg(test)]\nmod tests {\n\
             #[test] fn adds() { assert_eq!(1 + 1, 2); }\n\
             #[test] fn removes() { assert_eq!(2 - 1, 1); }\n\
             #[test] fn skipped() { assert_eq!(0, 0); }\n\
             }\n",
        )
        .unwrap();
        let krate = AppCrate::new("multi-filter-demo".into(), dir.clone());
        let filters = vec!["adds".to_owned(), "removes".to_owned()];
        let output = cargo_test_command(&krate, &filters, false)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            output.status.success(),
            "cargo test with multiple filters failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(stdout.contains("test tests::adds ... ok"), "{stdout}");
        assert!(stdout.contains("test tests::removes ... ok"), "{stdout}");
        assert!(!stdout.contains("test tests::skipped"), "{stdout}");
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
            build_for_runner(&entry, Entry::App, first.path(), 1, false, true, None),
            build_for_runner(&entry, Entry::App, second.path(), 1, false, true, None),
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

    #[test]
    fn junit_reports_attempts_and_flaky_passes() {
        let result =
            |json: serde_json::Value| -> TestResult { serde_json::from_value(json).unwrap() };
        let elapsed = serde_json::json!({ "secs": 0, "nanos": 100_000_000 });
        let mut tally = Tally::default();
        tally.show(
            "App.test.tsx",
            &result(serde_json::json!({
                "name": "flaky test",
                "elapsed": elapsed,
                "status": "Passed",
                "failure": null,
                "attempts": 2,
            })),
        );
        tally.show(
            "App.test.tsx",
            &result(serde_json::json!({
                "name": "retried fail",
                "elapsed": elapsed,
                "status": "Failed",
                "failure": { "message": "still broken" },
                "attempts": 3,
            })),
        );
        assert_eq!((tally.passed, tally.flaky, tally.failed), (1, 1, 1));
        let report = tally.junit(std::time::Duration::from_millis(200));
        assert!(
            report.contains(
                r#"<testcase classname="App.test.tsx" name="flaky test" time="0.100" attempts="2" flaky="true"/>"#
            ),
            "{report}"
        );
        assert!(
            report.contains(
                r#"<testcase classname="App.test.tsx" name="retried fail" time="0.100" attempts="3">"#
            ),
            "{report}"
        );
    }

    #[test]
    fn app_entry_for_paths_validates_multiple_paths() {
        let root =
            std::env::temp_dir().join(format!("nsh-test-multi-entry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app_a = root.join("app-a");
        let app_b = root.join("app-b");
        for path in [
            app_a.join("App.tsx"),
            app_a.join("A.test.ts"),
            app_a.join("sub/B.test.ts"),
            app_b.join("App.tsx"),
            app_b.join("C.test.ts"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
        }
        let app_a = dunce::canonicalize(&app_a).unwrap();
        let app_b = dunce::canonicalize(&app_b).unwrap();

        // Multiple files/dirs in the same app resolve to its entry.
        let entry =
            app_entry_for_paths(&[app_a.join("A.test.ts"), app_a.join("sub/B.test.ts")]).unwrap();
        assert_eq!(entry, app_a.join("App.tsx"));

        // Mixing an app entry with multiple paths is rejected.
        let err = app_entry_for_paths(&[app_a.join("App.tsx"), app_a.join("A.test.ts")])
            .unwrap_err()
            .to_string();
        assert!(err.contains("cannot mix an app entry"), "{err}");

        // Paths belonging to different apps are rejected.
        let err = app_entry_for_paths(&[app_a.join("A.test.ts"), app_b.join("C.test.ts")])
            .unwrap_err()
            .to_string();
        assert!(err.contains("same app"), "{err}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_failed_and_multi_path_end_to_end() {
        let root =
            std::env::temp_dir().join(format!("nsh-test-only-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("nsh.json"), "{}").unwrap();
        std::fs::write(root.join("App.tsx"), "export {};\n").unwrap();
        let a = root.join("A.test.ts");
        let b = root.join("B.test.ts");
        std::fs::write(
            &a,
            r#"import { expect, test } from "nsh/test";
test("passes", () => { expect(1).toBe(1); });
test("fails first", () => { throw new Error("nope"); });
"#,
        )
        .unwrap();
        std::fs::write(
            &b,
            r#"import { expect, test } from "nsh/test";
test("b passes", () => { expect(2).toBe(2); });
"#,
        )
        .unwrap();
        let root = dunce::canonicalize(&root).unwrap();
        let entry = root.join("App.tsx");
        let a = dunce::canonicalize(&a).unwrap();
        let b = dunce::canonicalize(&b).unwrap();
        let state_file = root.join(".nsh/test/last-failed.json");

        // 1. Multi-path run (passing both files explicitly, with a duplicate): fails on A::fails first.
        let code = test(
            &[a.clone(), b.clone(), a.clone()],
            &entry,
            Vec::new(),
            false,
            None,
            0,
            None,
            false,
            false,
            false,
            false,
            Reporter::Default,
            None,
            std::num::NonZeroUsize::new(1),
            None,
            None,
            None,
            None,
            None,
            false,
            false,
            None,
        )
        .unwrap();
        assert_eq!(code, ExitCode::FAILURE);
        assert!(state_file.is_file());
        let saved: failed::LastFailed =
            serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
        assert_eq!(
            saved.failures,
            vec![failed::FailedTest {
                file: "A.test.ts".into(),
                test: Some("fails first".into()),
            }]
        );

        // 2. Fix A::fails first and break A::passes (which should NOT run under --only-failed!).
        std::fs::write(
            &a,
            r#"import { expect, test } from "nsh/test";
test("passes", () => { throw new Error("should not run under --only-failed"); });
test("fails first", () => { expect(1).toBe(1); });
"#,
        )
        .unwrap();
        let code = test(
            std::slice::from_ref(&root),
            &entry,
            Vec::new(),
            true,
            None,
            0,
            None,
            false,
            false,
            false,
            false,
            Reporter::Default,
            None,
            std::num::NonZeroUsize::new(1),
            None,
            None,
            None,
            None,
            None,
            false,
            false,
            None,
        )
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        // last-failed.json is cleared once all previously failed tests pass.
        assert!(!state_file.exists());

        // 3. Running --only-failed with no recorded failures succeeds cleanly.
        let code = test(
            std::slice::from_ref(&root),
            &entry,
            Vec::new(),
            true,
            None,
            0,
            None,
            false,
            false,
            false,
            false,
            Reporter::Default,
            None,
            std::num::NonZeroUsize::new(1),
            None,
            None,
            None,
            None,
            None,
            false,
            false,
            None,
        )
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parallel_run_files_bails_across_workers() {
        let root = std::env::temp_dir().join(format!("nsh-test-bail-par-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("nsh.json"), "{}").unwrap();
        std::fs::write(root.join("App.tsx"), "export {};\n").unwrap();
        let mut files = Vec::new();
        for i in 0..8 {
            let f = root.join(format!("T{i:02}.test.ts"));
            std::fs::write(
                &f,
                format!(
                    r#"import {{ test }} from "nsh/test";
test("fail {i}", () => {{ throw new Error("boom {i}"); }});
"#
                ),
            )
            .unwrap();
            files.push(dunce::canonicalize(&f).unwrap());
        }
        let root = dunce::canonicalize(&root).unwrap();
        let run = TestRun {
            ui_sets: crate::own_sets().to_vec(),
            compile: compiler(false, None, false, true),
            work_dir: root.join(".nsh/test"),
            filters: Vec::new(),
            only_tests: None,
            bail: Some(1),
            retry: 0,
            trace: None,
            host: None,
            target: None,
            page_host: None,
        };
        let mut tally = Tally::default();
        run_files(
            &run,
            &files,
            &HashMap::new(),
            2,
            &|p| p.file_name().unwrap().to_string_lossy().into_owned(),
            &mut tally,
        );
        // With 2 workers and --bail 1 across 8 failing files, at most the 2
        // initially dispatched files can run; the remaining 6 are skipped.
        assert!(
            tally.ran_files.len() <= 2 && tally.failed >= 1,
            "expected <= 2 files run with 2 workers and --bail 1, got {} files ({} failed)",
            tally.ran_files.len(),
            tally.failed
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn json_reporter_rejects_trace_flag() {
        let err = test(
            &[PathBuf::from("App.test.ts")],
            Path::new("App.tsx"),
            Vec::new(),
            false,
            None,
            0,
            None,
            false,
            false,
            true,
            false,
            Reporter::Json,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            false,
            false,
            None,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("--reporter json") && err.to_string().contains("--trace"),
            "{err}"
        );
    }

    #[test]
    fn json_reporter_reports_test_fails_and_to_be_close_to() {
        let root = std::env::temp_dir().join(format!(
            "nsh-test-json-fails-close-to-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("nsh.json"), "{}").unwrap();
        std::fs::write(root.join("App.tsx"), "export {};\n").unwrap();
        let file = root.join("FailsAndCloseTo.test.ts");
        std::fs::write(
            &file,
            r#"import { expect, test } from "nsh/test";

test("toBeCloseTo passes", () => {
  expect(0.1 + 0.2).toBeCloseTo(0.3);
});

test.fails("expected failure passes", () => {
  throw new Error("boom");
});

test.fails("unexpected pass fails", () => {
  expect(1).toBe(1);
});
"#,
        )
        .unwrap();
        let root = dunce::canonicalize(&root).unwrap();
        let file = dunce::canonicalize(&file).unwrap();
        let run = TestRun {
            ui_sets: crate::own_sets().to_vec(),
            compile: compiler(false, None, false, true),
            work_dir: root.join(".nsh/test"),
            filters: Vec::new(),
            only_tests: None,
            bail: None,
            retry: 0,
            trace: None,
            host: None,
            target: None,
            page_host: None,
        };
        let mut tally = Tally {
            reporter: Reporter::Json,
            ..Default::default()
        };
        run_files(
            &run,
            &[file],
            &HashMap::new(),
            1,
            &|p| p.file_name().unwrap().to_string_lossy().into_owned(),
            &mut tally,
        );
        let json = reporter::json_report(
            &tally.counts(),
            &tally.files,
            std::time::Duration::from_millis(5),
        );
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["summary"]["passed"], 2);
        assert_eq!(parsed["summary"]["failed"], 1);
        assert_eq!(parsed["summary"]["skipped"], 0);
        let tests = parsed["files"][0]["tests"].as_array().unwrap();
        let summary: Vec<(&str, &str)> = tests
            .iter()
            .map(|t| (t["name"].as_str().unwrap(), t["status"].as_str().unwrap()))
            .collect();
        assert_eq!(
            summary,
            [
                ("toBeCloseTo passes", "passed"),
                ("expected failure passes", "passed"),
                ("unexpected pass fails", "failed"),
            ]
        );
        assert_eq!(
            tests[2]["failure"]["message"],
            "expected test to fail, but it passed"
        );
    }

    #[test]
    fn cli_filters_are_literal_substrings() {
        let root = std::env::temp_dir().join(format!("nsh-test-filter-lit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("nsh.json"), "{}").unwrap();
        let entry = root.join("App.tsx");
        std::fs::write(&entry, "export {};\n").unwrap();
        let file = root.join("Filter.test.ts");
        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";

test("/settings/save", () => {});
test("a.b", () => {});
test("axb", () => { throw new Error("should not match literal a.b"); });
"#,
        )
        .unwrap();
        let junit = root.join("report.xml");
        let root = dunce::canonicalize(&root).unwrap();
        let code = test(
            &[root.join("Filter.test.ts")],
            &root.join("App.tsx"),
            vec!["/settings/save".into(), "a.b".into()],
            false,
            None,
            0,
            None,
            false,
            false,
            false,
            false,
            Reporter::Default,
            Some(&junit),
            None,
            None,
            None,
            None,
            None,
            None,
            false,
            false,
            None,
        )
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        let xml = std::fs::read_to_string(&junit).unwrap();
        assert!(xml.contains("tests=\"2\" failures=\"0\""), "{xml}");
        assert!(xml.contains("/settings/save"), "{xml}");
        assert!(xml.contains("a.b"), "{xml}");
        assert!(!xml.contains("axb"), "{xml}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn last_failed_prunes_renamed_and_removed_tests_without_dropping_filtered_or_bailed() {
        let root = std::env::temp_dir().join(format!("nsh-test-stale-lf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("nsh.json"), "{}").unwrap();
        let entry = root.join("App.tsx");
        std::fs::write(&entry, "export {};\n").unwrap();
        let root = dunce::canonicalize(&root).unwrap();
        let entry = root.join("App.tsx");
        let file = root.join("Stale.test.ts");
        let work_dir = root.join(".nsh/test");

        let run_case = |filters: Vec<String>, only_failed: bool, bail: Option<usize>| {
            test(
                std::slice::from_ref(&file),
                &entry,
                filters,
                only_failed,
                bail.and_then(std::num::NonZeroUsize::new),
                0,
                None,
                false,
                false,
                false,
                false,
                Reporter::Default,
                None,
                std::num::NonZeroUsize::new(1),
                None,
                None,
                None,
                None,
                None,
                false,
                false,
                None,
            )
            .unwrap()
        };

        // 1. Renaming a previously failing test and rerunning the file clears
        // the stale failure name and removes last-failed.json.
        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("passes", () => {});
test("old name", () => { throw new Error("boom"); });
"#,
        )
        .unwrap();
        assert_eq!(run_case(Vec::new(), false, None), ExitCode::FAILURE);
        let loaded = failed::load(&work_dir, &root).unwrap().unwrap();
        assert_eq!(loaded.get(&file), Some(&vec!["old name".to_owned()]));

        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("passes", () => {});
test("new name", () => {});
"#,
        )
        .unwrap();
        assert_eq!(run_case(Vec::new(), false, None), ExitCode::SUCCESS);
        assert_eq!(failed::load(&work_dir, &root).unwrap(), None);
        assert!(!failed::state_path(&work_dir).exists());

        // 2. Removing a failing test and running `--only-failed` also prunes
        // the vanished name even though 0 tests matched in the file.
        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("passes", () => {});
test("vanished", () => { throw new Error("boom"); });
"#,
        )
        .unwrap();
        assert_eq!(run_case(Vec::new(), false, None), ExitCode::FAILURE);
        assert!(failed::state_path(&work_dir).is_file());

        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("passes", () => {});
"#,
        )
        .unwrap();
        assert_eq!(run_case(Vec::new(), true, None), ExitCode::SUCCESS);
        assert_eq!(failed::load(&work_dir, &root).unwrap(), None);
        assert!(!failed::state_path(&work_dir).exists());

        // 3. Clearing all tests from a file and rerunning prunes its stale failure.
        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("solo", () => { throw new Error("boom"); });
"#,
        )
        .unwrap();
        assert_eq!(run_case(Vec::new(), false, None), ExitCode::FAILURE);
        assert!(failed::state_path(&work_dir).is_file());

        std::fs::write(&file, "export {};\n").unwrap();
        assert_eq!(run_case(Vec::new(), false, None), ExitCode::SUCCESS);
        assert_eq!(failed::load(&work_dir, &root).unwrap(), None);
        assert!(!failed::state_path(&work_dir).exists());

        // 4. Filtered and bailed runs keep unexecuted failures intact.
        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("alpha", () => { throw new Error("a"); });
test("beta", () => { throw new Error("b"); });
"#,
        )
        .unwrap();
        assert_eq!(run_case(Vec::new(), false, None), ExitCode::FAILURE);
        let loaded = failed::load(&work_dir, &root).unwrap().unwrap();
        assert_eq!(
            loaded.get(&file),
            Some(&vec!["alpha".to_owned(), "beta".to_owned()])
        );

        // Fix `alpha`, run only `--filter alpha` -> `beta` must stay recorded.
        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("alpha", () => {});
test("beta", () => { throw new Error("b"); });
"#,
        )
        .unwrap();
        assert_eq!(
            run_case(vec!["alpha".into()], false, None),
            ExitCode::SUCCESS
        );
        let loaded = failed::load(&work_dir, &root).unwrap().unwrap();
        assert_eq!(loaded.get(&file), Some(&vec!["beta".to_owned()]));

        // Both failing again, then `--bail 1` stops after `alpha` -> `beta` stays.
        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("alpha", () => { throw new Error("a"); });
test("beta", () => { throw new Error("b"); });
"#,
        )
        .unwrap();
        assert_eq!(run_case(Vec::new(), false, None), ExitCode::FAILURE);
        assert_eq!(run_case(Vec::new(), false, Some(1)), ExitCode::FAILURE);
        let loaded = failed::load(&work_dir, &root).unwrap().unwrap();
        assert_eq!(
            loaded.get(&file),
            Some(&vec!["alpha".to_owned(), "beta".to_owned()])
        );

        // 5. Parallel multi-file `--only-failed` also prunes a vanished test
        // while keeping another file's still-failing test.
        let other = root.join("Other.test.ts");
        std::fs::write(
            &other,
            r#"import { test } from "nsh/test";
test("still fails", () => { throw new Error("nope"); });
"#,
        )
        .unwrap();
        assert_eq!(
            test(
                &[file.clone(), other.clone()],
                &entry,
                Vec::new(),
                false,
                None,
                0,
                None,
                false,
                false,
                false,
                false,
                Reporter::Default,
                None,
                std::num::NonZeroUsize::new(2),
                None,
                None,
                None,
                None,
                None,
                false,
                false,
                None,
            )
            .unwrap(),
            ExitCode::FAILURE
        );
        std::fs::write(
            &file,
            r#"import { test } from "nsh/test";
test("renamed", () => {});
"#,
        )
        .unwrap();
        assert_eq!(
            test(
                &[file.clone(), other.clone()],
                &entry,
                Vec::new(),
                true,
                None,
                0,
                None,
                false,
                false,
                false,
                false,
                Reporter::Default,
                None,
                std::num::NonZeroUsize::new(2),
                None,
                None,
                None,
                None,
                None,
                false,
                false,
                None,
            )
            .unwrap(),
            ExitCode::FAILURE
        );
        let loaded = failed::load(&work_dir, &root).unwrap().unwrap();
        assert!(!loaded.contains_key(&file));
        assert_eq!(loaded.get(&other), Some(&vec!["still fails".to_owned()]));

        let _ = std::fs::remove_dir_all(&root);
    }
}
