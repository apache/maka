//! Output reporters for `nsh test`: human-readable terminal output (`default`)
//! and machine-readable JSON (`--reporter json`).

use std::time::Duration;

use nsh_testing::{FailureLocation, TestResult, TestStatus};
use serde::Serialize;

/// Schema version of `nsh test --reporter json`.
pub(crate) const JSON_REPORT_VERSION: u32 = 1;

/// How `nsh test` reports results.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Reporter {
    /// Human-readable terminal output on stderr.
    #[default]
    Default,
    /// Single versioned JSON document on stdout, for agents and tools.
    Json,
}

/// Aggregate test counts passed to reporters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SummaryCounts {
    pub(crate) passed: usize,
    pub(crate) failed: usize,
    pub(crate) skipped: usize,
    pub(crate) todo: usize,
    pub(crate) flaky: usize,
}

impl SummaryCounts {
    pub(crate) fn total(&self) -> usize {
        self.passed + self.failed + self.skipped + self.todo
    }
}

#[derive(Serialize)]
struct JsonReport<'a> {
    version: u32,
    ok: bool,
    summary: JsonSummary,
    files: Vec<JsonFile<'a>>,
}

#[derive(Serialize)]
struct JsonSummary {
    total: usize,
    passed: usize,
    failed: usize,
    skipped: usize,
    todo: usize,
    flaky: usize,
    elapsed_ms: u64,
}

#[derive(Serialize)]
struct JsonFile<'a> {
    file: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    tests: Vec<JsonTest<'a>>,
}

#[derive(Serialize)]
struct JsonTest<'a> {
    name: &'a str,
    status: &'static str,
    elapsed_ms: u64,
    attempts: u32,
    flaky: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<JsonFailure<'a>>,
}

#[derive(Serialize)]
struct JsonFailure<'a> {
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<&'a FailureLocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matcher: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stack: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screen: Option<&'a [String]>,
}

/// Formats the test run as a single compact versioned JSON document.
pub(crate) fn json_report(
    counts: &SummaryCounts,
    files: &[(String, Vec<TestResult>, Option<String>)],
    elapsed: Duration,
) -> String {
    let report = JsonReport {
        version: JSON_REPORT_VERSION,
        ok: counts.failed == 0,
        summary: JsonSummary {
            total: counts.total(),
            passed: counts.passed,
            failed: counts.failed,
            skipped: counts.skipped,
            todo: counts.todo,
            flaky: counts.flaky,
            elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        },
        files: files
            .iter()
            .map(|(file, results, error)| JsonFile {
                file: file.as_str(),
                error: error.as_deref(),
                tests: results
                    .iter()
                    .map(|r| JsonTest {
                        name: r.name.as_str(),
                        status: match r.status {
                            TestStatus::Passed => "passed",
                            TestStatus::Failed => "failed",
                            TestStatus::Skipped => "skipped",
                            TestStatus::Todo => "todo",
                        },
                        elapsed_ms: u64::try_from(r.elapsed.as_millis()).unwrap_or(u64::MAX),
                        attempts: r.attempts,
                        flaky: r.status == TestStatus::Passed && r.attempts > 1,
                        failure: r.failure.as_ref().map(|f| JsonFailure {
                            message: f.message.as_str(),
                            location: f.location.as_ref(),
                            code: f.code.as_deref(),
                            matcher: f.matcher.as_deref(),
                            expected: f.expected.as_deref(),
                            actual: f.actual.as_deref(),
                            path: f.path.as_deref(),
                            stack: f.stack.as_deref(),
                            screen: f.screen.as_deref(),
                        }),
                    })
                    .collect(),
            })
            .collect(),
    };
    serde_json::to_string(&report).expect("test report serializes to JSON")
}

#[cfg(test)]
mod tests {
    use nsh_testing::Failure;

    use super::*;

    fn sample_files() -> Vec<(String, Vec<TestResult>, Option<String>)> {
        let mut fail = Failure::new(
            "expected {\"items\":[{\"price\":10}]} to equal {\"items\":[{\"price\":20}]}",
        );
        fail.location = Some(FailureLocation::new("App.test.tsx", 12, Some(5)));
        fail.matcher = Some("toEqual".into());
        fail.expected = Some(r#"{"items":[{"price":20}]}"#.into());
        fail.actual = Some(r#"{"items":[{"price":10}]}"#.into());
        fail.path = Some("$.items[0].price".into());
        fail.code = Some("ERR_NSH_TEST_DISABLED".into());
        fail.stack = Some("    at <anonymous> (App.test.tsx:12:5)".into());

        let mut flaky = TestResult::new(
            "Cart › retries",
            Duration::from_millis(80),
            TestStatus::Passed,
            None,
        );
        flaky.attempts = 2;

        vec![(
            "App.test.tsx".into(),
            vec![
                TestResult::new(
                    "Cart › adds",
                    Duration::from_millis(12),
                    TestStatus::Passed,
                    None,
                ),
                flaky,
                TestResult::new(
                    "Cart › price",
                    Duration::from_millis(30),
                    TestStatus::Failed,
                    Some(fail),
                ),
                TestResult::new("Cart › skipped", Duration::ZERO, TestStatus::Skipped, None),
                TestResult::new("Cart › todo", Duration::ZERO, TestStatus::Todo, None),
            ],
            None,
        )]
    }

    #[test]
    fn json_report_contains_version_counts_attempts_and_structured_failure() {
        let counts = SummaryCounts {
            passed: 2,
            failed: 1,
            skipped: 1,
            todo: 1,
            flaky: 1,
        };
        let files = sample_files();
        let raw = json_report(&counts, &files, Duration::from_millis(150));
        let v: serde_json::Value = serde_json::from_str(&raw).expect("valid json");
        assert_eq!(v["version"], 1);
        assert_eq!(v["ok"], false);
        assert_eq!(v["summary"]["total"], 5);
        assert_eq!(v["summary"]["passed"], 2);
        assert_eq!(v["summary"]["failed"], 1);
        assert_eq!(v["summary"]["skipped"], 1);
        assert_eq!(v["summary"]["todo"], 1);
        assert_eq!(v["summary"]["flaky"], 1);
        assert_eq!(v["summary"]["elapsed_ms"], 150);

        let tests = v["files"][0]["tests"].as_array().unwrap();
        assert_eq!(tests[1]["name"], "Cart › retries");
        assert_eq!(tests[1]["status"], "passed");
        assert_eq!(tests[1]["attempts"], 2);
        assert_eq!(tests[1]["flaky"], true);

        let failure = &tests[2]["failure"];
        assert_eq!(failure["location"]["file"], "App.test.tsx");
        assert_eq!(failure["location"]["line"], 12);
        assert_eq!(failure["location"]["column"], 5);
        assert_eq!(failure["code"], "ERR_NSH_TEST_DISABLED");
        assert_eq!(failure["matcher"], "toEqual");
        assert_eq!(failure["path"], "$.items[0].price");
        assert_eq!(failure["expected"], r#"{"items":[{"price":20}]}"#);
        assert_eq!(failure["actual"], r#"{"items":[{"price":10}]}"#);
    }
}
