//! The headless runner of an app with Rust crates of its own: `nsh test`
//! cannot link the app's crates, so it builds a runner that does (`nsh-cli`
//! `rust_app.rs`), whose `main` is [`runner`], and runs the test files in
//! it. The runner bundles nothing (this crate without its feature
//! `bundle`): `nsh` builds the entries it asks for.
//!
//! `nsh` starts the runner with a [`TestRequest`] (JSON) as its one
//! argument. The runner writes [`RunnerMessage`]s on its standard error,
//! one JSON line each (other lines, a panic's, are shown as they are), and
//! the batches of `--trace` on its standard output. For each
//! [`RunnerMessage::Build`] it reads one [`Reply`] line on its standard
//! input.

use std::{
    collections::HashMap,
    io::{BufRead as _, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};

use nsh_core::element::{Registry, Root};
use nsh_engine::Bundle;
use serde::{Deserialize, Serialize};

use crate::run::{BailCounter, Built, Entry, TestResult, TestRun, run_file};

/// The version of the [`TestRequest`], [`RunnerMessage`] and [`Reply`]
/// formats: `nsh` and the runner it built speak the same.
pub const PROTOCOL: u32 = 7;

/// What `nsh` asks of a runner: the test files to run and how.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestRequest {
    /// [`PROTOCOL`].
    pub protocol: u32,
    /// The QuickJS build `nsh` compiles for (`nsh_js::BYTECODE_VERSION`),
    /// which must be the runner's.
    pub bytecode_version: String,
    /// The test files, in order.
    pub files: Vec<PathBuf>,
    /// Where the entries made for test files go ([`TestRun::work_dir`]).
    pub work_dir: PathBuf,
    /// Runs only the tests whose name contains any of these literal substrings
    /// (empty runs all).
    #[serde(default)]
    pub filters: Vec<String>,
    /// Per-file exact test name allowlist (`--only-failed`): when a file is
    /// present with a non-empty list, only those test names run.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub only_tests: HashMap<PathBuf, Vec<String>>,
    /// Stop running remaining tests and files once this many failures have
    /// occurred (`--bail`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bail: Option<usize>,
    /// Retry failed tests up to this many additional times (`--retry`).
    #[serde(default)]
    pub retry: u32,
    /// Prints the batches of the apps the tests open (`--trace`).
    pub trace: bool,
    /// Forwards debug lines (`nsh -v`).
    pub verbose: bool,
    /// The web page's host module ([`TestRun::page_host`]).
    pub page_host: Option<PathBuf>,
    /// Collect coverage of sources relative to this app directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_root: Option<PathBuf>,
}

/// A line a runner writes on its standard error for `nsh`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "nsh_test", rename_all = "snake_case")]
#[allow(
    clippy::large_enum_variant,
    reason = "TestResult carries structured Failure fields without breaking RunnerMessage::Result callers"
)]
pub enum RunnerMessage {
    /// A log record of the run (an app's `console.*`, `nsh::perf`).
    Log {
        /// Its level (`INFO`).
        level: String,
        /// Its target (`js`, `nsh::perf`).
        target: String,
        /// The message.
        message: String,
    },
    /// Build `entry` as `kind` says: `nsh` answers with a [`Reply`] on the
    /// runner's standard input.
    Build {
        /// The entry (an app's may be its directory).
        entry: PathBuf,
        /// What it is.
        kind: Entry,
    },
    /// A test of `file` ended.
    Result {
        /// The test file.
        file: PathBuf,
        /// How the test ended.
        result: TestResult,
    },
    /// A test or app VM stopped and handed back its coverage.
    Coverage {
        /// Sources and counters inside the VM.
        snapshot: nsh_engine::CoverageSnapshot,
    },
    /// The test file `file` could not run (it does not build, it throws as
    /// it loads).
    Failed {
        /// The test file.
        file: PathBuf,
        /// Why.
        message: String,
    },
}

impl RunnerMessage {
    /// The message as one line (no newline).
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The message `line` holds, if it is one.
    pub fn parse(line: &str) -> Option<RunnerMessage> {
        line.starts_with('{')
            .then(|| serde_json::from_str(line).ok())
            .flatten()
    }
}

/// `nsh`'s answer to [`RunnerMessage::Build`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "built", rename_all = "snake_case")]
pub enum Reply {
    /// The bytecode `nsh` compiled for the runner, and its source map.
    Js {
        /// The bytecode's file.
        bytecode: PathBuf,
        /// The source map's file.
        source_map: Option<PathBuf>,
        /// The capabilities the app declares (JSON), which it runs under.
        #[serde(default)]
        capabilities: Option<String>,
        /// The links the app claims (`nsh.json` `schemes` and `links`), as
        /// `nsh.json` writes them (checked again as read).
        #[serde(default)]
        links: nsh_core::url_scheme::AppLinks,
        /// The main window's launch options (`nsh.json` `window`, JSON).
        #[doc(hidden)]
        #[serde(default)]
        main_window: Option<String>,
        /// The app's lifecycle options (`nsh.json` `application`, JSON).
        #[doc(hidden)]
        #[serde(default)]
        application: Option<String>,
        /// The directory the bundle's `asset:/` URLs are relative to (the
        /// app's, `nsh_bundler::Bundle::asset_root`); `None` from an nsh
        /// that sends none: the entry's.
        #[serde(default)]
        asset_root: Option<PathBuf>,
    },
    /// The entry is the app's Rust root, which the runner makes.
    Root,
    /// It did not build.
    Failed {
        /// Why.
        message: String,
    },
}

/// Writes `message` on standard error.
fn send(message: &RunnerMessage) {
    let _ = writeln!(std::io::stderr().lock(), "{}", message.to_line());
}

/// Forwards log records to standard error as [`RunnerMessage::Log`].
struct ForwardLogger;

impl log::Log for ForwardLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        send(&RunnerMessage::Log {
            level: record.level().as_str().to_owned(),
            target: record.target().to_owned(),
            message: record.args().to_string(),
        });
    }

    fn flush(&self) {}
}

/// The `main` of an app's headless runner: runs the [`TestRequest`] its
/// argument holds with `ui_sets` (the mobile UI and the app's sets) and,
/// for an app of Rust only, its `root`, reporting on standard error as the
/// module docs say.
pub fn runner(ui_sets: Vec<Registry>, root: Option<fn() -> Root>) -> ExitCode {
    let fail = |message: String| {
        send(&RunnerMessage::Failed {
            file: PathBuf::new(),
            message,
        });
        ExitCode::FAILURE
    };
    let Some(arg) = std::env::args().nth(1) else {
        return fail("the runner takes nsh's request as its argument".into());
    };
    let request: TestRequest = match serde_json::from_str(&arg) {
        Ok(request) => request,
        Err(e) => return fail(format!("not a request of this runner's nsh: {e}")),
    };
    if request.protocol != PROTOCOL {
        return fail(format!(
            "a request of protocol {}, and this runner speaks {PROTOCOL}: run the nsh it was built for",
            request.protocol
        ));
    }
    if request.bytecode_version != nsh_engine::BYTECODE_VERSION {
        return fail(format!(
            "nsh compiles for {}, and this runner's QuickJS is {}",
            request.bytecode_version,
            nsh_engine::BYTECODE_VERSION
        ));
    }
    static LOGGER: ForwardLogger = ForwardLogger;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(if request.verbose {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    });
    // One build at a time: a request and its reply are a pair.
    let input = Mutex::new(std::io::BufReader::new(std::io::stdin()));
    let coverage = request.coverage_root.is_some().then(|| {
        nsh_engine::CoverageSink::new(|snapshot| send(&RunnerMessage::Coverage { snapshot }))
    });
    let compile = move |entry: &Path, kind: Entry| -> Result<Built, String> {
        let mut input = input.lock().unwrap_or_else(|e| e.into_inner());
        send(&RunnerMessage::Build {
            entry: entry.to_owned(),
            kind,
        });
        let mut line = String::new();
        input
            .read_line(&mut line)
            .map_err(|e| format!("nsh's reply: {e}"))?;
        match serde_json::from_str(&line).map_err(|e| format!("nsh's reply: {e}"))? {
            Reply::Js {
                bytecode,
                source_map,
                capabilities,
                links,
                main_window,
                application,
                asset_root,
            } => {
                let bytes = std::fs::read(&bytecode)
                    .map_err(|e| format!("read {}: {e}", bytecode.display()))?;
                let map = match source_map {
                    Some(map) => Some(
                        std::fs::read_to_string(&map)
                            .map_err(|e| format!("read {}: {e}", map.display()))?,
                    ),
                    None => None,
                };
                // SAFETY: nsh compiled it for this runner just now, for the
                // QuickJS build it links (the request's version, checked).
                let bundle = unsafe { Bundle::bytecode(bytes) }
                    .with_capabilities_json(capabilities.as_deref())?
                    .with_links(links)
                    .with_main_window(main_window.as_deref())
                    .with_application(application.as_deref())
                    .with_coverage_sink(coverage.clone());
                // An app's entry may be its directory.
                let asset_root = asset_root.unwrap_or_else(|| {
                    if entry.is_dir() {
                        entry.to_owned()
                    } else {
                        entry.parent().unwrap_or(Path::new(".")).to_owned()
                    }
                });
                Ok(Built::Js {
                    bundle: Box::new(bundle),
                    source_map: map,
                    asset_root,
                })
            }
            Reply::Root => root
                .map(|root| Built::Rust(Box::new(root())))
                .ok_or_else(|| "this app has no Rust root".to_owned()),
            Reply::Failed { message } => Err(message),
        }
    };
    let bail = request.bail.map(|limit| BailCounter::new(limit, 0));
    let base_run = TestRun {
        ui_sets,
        compile: Arc::new(compile),
        work_dir: request.work_dir,
        filters: request.filters,
        only_tests: None,
        bail: request.bail,
        retry: request.retry,
        trace: request
            .trace
            .then(|| Arc::new(Mutex::new(Box::new(std::io::stdout()) as _))),
        // On a real platform, `nsh` runs the test files itself: the apps run
        // in hosts built with the app's crates.
        host: None,
        target: None,
        page_host: request.page_host,
    };
    for file in &request.files {
        if bail.as_ref().is_some_and(BailCounter::is_reached) {
            break;
        }
        let mut run = base_run.clone();
        run.only_tests = request
            .only_tests
            .get(file)
            .filter(|names| !names.is_empty())
            .cloned();
        let mut report = |result: &TestResult| {
            send(&RunnerMessage::Result {
                file: file.clone(),
                result: result.clone(),
            });
        };
        let ran = match &bail {
            Some(counter) => counter.run_file(&run, file, &mut report),
            None => run_file(&run, file, &mut report),
        };
        if let Err(message) = ran {
            if let Some(counter) = &bail {
                counter.record_failure();
            }
            send(&RunnerMessage::Failed {
                file: file.clone(),
                message,
            });
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::run::Failure;

    #[test]
    fn messages_and_replies_survive_their_lines() {
        for message in [
            RunnerMessage::Log {
                level: "INFO".into(),
                target: "js".into(),
                message: "line one\nline two".into(),
            },
            RunnerMessage::Build {
                entry: PathBuf::from("C:\\app\\App.tsx"),
                kind: Entry::App,
            },
            RunnerMessage::Result {
                file: PathBuf::from("/app/App.test.tsx"),
                result: TestResult {
                    name: "adds".into(),
                    elapsed: Duration::from_millis(84),
                    status: crate::TestStatus::Failed,
                    failure: Some(Failure {
                        message: "expected 1 to be 2".into(),
                        stack: Some("    at <anonymous> (App.test.tsx:3:5)".into()),
                        screen: Some(vec!["1".into()]),
                        location: Some(crate::FailureLocation::new("App.test.tsx", 3, Some(5))),
                        code: Some("ERR_NSH_TEST_DISABLED".into()),
                        matcher: Some("toBe".into()),
                        expected: Some("2".into()),
                        actual: Some("1".into()),
                        path: Some("$.items[2].price".into()),
                    }),
                    attempts: 2,
                },
            },
        ] {
            let line = message.to_line();
            assert!(!line.contains('\n'), "{line}");
            assert_eq!(RunnerMessage::parse(&line), Some(message));
        }
        assert_eq!(RunnerMessage::parse("thread 'main' panicked"), None);
        assert_eq!(RunnerMessage::parse("{\"other\": 1}"), None);
        let reply = Reply::Js {
            bytecode: "/app/.nsh/test/build/1.nshc".into(),
            source_map: None,
            capabilities: Some(r#"{"network":{"hosts":["api.test"]}}"#.into()),
            links: nsh_core::url_scheme::AppLinks::from_json(&serde_json::json!({
                "schemes": ["myapp"],
                "links": [{ "host": "example.com", "paths": ["/orders/*"] }]
            })),
            main_window: Some(r#"{"defaultVisible":false}"#.into()),
            application: None,
            asset_root: Some("/app".into()),
        };
        let line = serde_json::to_string(&reply).unwrap();
        assert_eq!(serde_json::from_str::<Reply>(&line).unwrap(), reply);
        assert!(line.contains(r#""links":{"schemes":["myapp"],"links":[{"host":"example.com","paths":["/orders/*"]}]}"#), "{line}");
        // A reply from an nsh that sends no links claims none.
        let older = r#"{"built":"js","bytecode":"/b.nshc","source_map":null}"#;
        assert!(matches!(
            serde_json::from_str::<Reply>(older),
            Ok(Reply::Js { links, .. }) if links.is_empty()
        ));
    }

    fn snapshot_ok(modules: serde_json::Value) -> nsh_engine::CoverageSnapshot {
        serde_json::from_value(serde_json::json!({ "Ok": modules })).unwrap()
    }

    #[test]
    fn p5_coverage_messages_survive_line_roundtrip() {
        let cases = [
            RunnerMessage::Coverage {
                snapshot: Ok(Vec::new()),
            },
            RunnerMessage::Coverage {
                snapshot: snapshot_ok(serde_json::json!([
                    {
                        "path": "src/App.tsx",
                        "points": [[1, null], [3, "App"], [7, "(anonymous:7:20)"]],
                        "hits": [0, 1, u64::MAX],
                    },
                    {
                        "path": "dir/sub \"quoted\"\\中文.ts",
                        "points": [[2, "line1\nline2"], [5, null]],
                        "hits": [2, 0],
                    },
                ])),
            },
            RunnerMessage::Coverage {
                snapshot: Err("coverage counters do not match\n\"detail\"".into()),
            },
        ];
        for message in cases {
            let line = message.to_line();
            assert!(!line.contains('\n') && !line.contains('\r'), "{line}");
            assert_eq!(RunnerMessage::parse(&line), Some(message));
        }

        let mut only_tests = HashMap::new();
        only_tests.insert(PathBuf::from("App.test.tsx"), vec!["adds".into()]);
        let req = TestRequest {
            protocol: PROTOCOL,
            bytecode_version: "test".into(),
            files: vec![PathBuf::from("App.test.tsx")],
            work_dir: PathBuf::from(".nsh/test"),
            filters: vec!["^adds$".into(), "offline".into()],
            only_tests,
            bail: Some(2),
            retry: 1,
            trace: false,
            verbose: false,
            page_host: None,
            coverage_root: Some(PathBuf::from("/app")),
        };
        let req_json = serde_json::to_string(&req).unwrap();
        assert_eq!(serde_json::from_str::<TestRequest>(&req_json).unwrap(), req);
    }

    #[test]
    fn p5_coverage_messages_parse_when_mixed_with_stderr_noise() {
        let cov_empty = RunnerMessage::Coverage {
            snapshot: Ok(Vec::new()),
        };
        let cov_data = RunnerMessage::Coverage {
            snapshot: snapshot_ok(serde_json::json!([{
                "path": "App.tsx",
                "points": [[1, null], [2, "main"]],
                "hits": [1, 3],
            }])),
        };
        let cov_err = RunnerMessage::Coverage {
            snapshot: Err("bad coverage map".into()),
        };
        let log_msg = RunnerMessage::Log {
            level: "INFO".into(),
            target: "js".into(),
            message: r#"{"nsh_test":"coverage","snapshot":{"Ok":[]}}"#.into(),
        };
        let result_msg = RunnerMessage::Result {
            file: PathBuf::from("App.test.tsx"),
            result: TestResult {
                name: "renders".into(),
                elapsed: Duration::from_millis(12),
                status: crate::TestStatus::Passed,
                failure: None,
                attempts: 1,
            },
        };

        let expected = vec![
            cov_empty.clone(),
            log_msg.clone(),
            cov_data.clone(),
            result_msg.clone(),
            cov_err.clone(),
        ];

        let stream = [
            "",
            "thread 'main' panicked at src/main.rs:1:1",
            &cov_empty.to_line(),
            "{}",
            r#"{"other": 1}"#,
            r#"{"nsh_test":"unknown"}"#,
            r#"{"nsh_test":"coverage"}"#,
            r#"{"nsh_test":"coverage","snapshot":123}"#,
            r#"{"nsh_test":"coverage","snapshot":{"Ok":[{"path":"a.ts","points":[[1,null]],"hits":[-1]}]}}"#,
            "{not valid json",
            &format!("  {}", cov_empty.to_line()),
            &format!("stderr prefix {}", cov_data.to_line()),
            &log_msg.to_line(),
            &cov_data.to_line(),
            &result_msg.to_line(),
            &cov_err.to_line(),
            "warning: trailing stderr line",
        ];

        let parsed: Vec<RunnerMessage> = stream
            .iter()
            .filter_map(|line| RunnerMessage::parse(line))
            .collect();
        assert_eq!(parsed, expected);
    }
}
