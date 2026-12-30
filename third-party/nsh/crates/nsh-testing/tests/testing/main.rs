//! `nsh test`'s runner on a test file of a small TSX app
//! (`todo/App.test.tsx`).

use std::path::Path;

use nsh_testing::{TestResult, TestRun, compiler, run_file};

fn todo() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/todo")
}

fn test_run(filter: Option<&str>) -> TestRun {
    TestRun {
        ui_sets: Vec::new(),
        compile: compiler(Vec::new()),
        work_dir: std::env::temp_dir().join(format!("nsh-testing-{}", std::process::id())),
        filters: filter.into_iter().map(str::to_owned).collect(),
        only_tests: None,
        bail: None,
        retry: 0,
        trace: None,
        host: None,
        target: None,
        page_host: None,
    }
}

#[test]
fn a_test_file_runs_its_tests_in_order_with_what_they_set_up() {
    let mut reported = Vec::new();
    let results = run_file(
        &test_run(None),
        &todo().join("App.test.tsx"),
        &mut |r: &TestResult| reported.push(r.name.clone()),
    )
    .unwrap();
    assert_eq!(
        reported,
        [
            "adds a todo",
            "is offline without the network",
            "fails with what is on screen"
        ]
    );
    assert_eq!(results[0].failure, None, "{:?}", results[0]);
    assert_eq!(results[1].failure, None, "{:?}", results[1]);
    let failure = results[2].failure.as_ref().unwrap();
    assert_eq!(
        failure.message,
        r#"expected ["offline","Add","0 left"] to contain "Nope""#
    );
    // Where it failed, in the test file.
    let stack = failure.stack.as_deref().unwrap();
    assert!(
        stack.contains("(tests/testing/todo/App.test.tsx:30:23)"),
        "{stack}"
    );
    assert_eq!(
        failure.screen.as_deref(),
        Some(&["offline".to_owned(), "Add".into(), "0 left".into()][..])
    );
}

#[test]
fn a_filter_runs_the_tests_it_names() {
    let results = run_file(
        &test_run(Some("offline")),
        &todo().join("App.test.tsx"),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].name, "is offline without the network");
}

#[test]
fn a_file_that_throws_as_it_loads_fails() {
    let error = run_file(&test_run(None), &todo().join("Broken.test.ts"), &mut |_| {}).unwrap_err();
    assert!(error.contains("the file is broken"), "{error}");
}

/// An app the file's top level opens that does not build ends the run
/// with its error, rather than leaving it waiting for tests that never
/// run (#6674).
#[test]
fn a_file_whose_top_level_open_fails_ends_with_the_error() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/broken-open");
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(run_file(
            &test_run(None),
            &dir.join("App.test.tsx"),
            &mut |_| {},
        ));
    });
    let result = ended
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the run ended");
    let error = result.unwrap_err();
    assert!(error.contains("does-not-exist"), "{error}");
}

#[test]
fn headless_preserves_environment_and_data_and_stops_on_process_exit() {
    use std::time::{Duration, Instant};

    use nsh_engine::{Bundle, EngineConfig, Os};
    use nsh_testing::Headless;

    let root = std::env::temp_dir().join(format!("nsh-trace-exit-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let expected = root.join("com.example.trace-exit");
    let source = format!(
        "import process from 'process'; import {{platform}} from 'nsh';\n\
         if (platform.os !== 'macos') throw new Error('trace OS was lost');\n\
         if (process.dataDir !== {}) throw new Error('trace data directory was lost: ' + process.dataDir);\n\
         process.exit(0);",
        serde_json::to_string(&expected.to_string_lossy()).unwrap(),
    );
    let bundle = Bundle::source(source)
        .with_app_id(Some("com.example.trace-exit"))
        .with_capabilities_json(Some(r#"{"process":{"exit":true}}"#))
        .unwrap();
    let mut config = EngineConfig::new(bundle);
    config.environment.os = Os::MacOs;
    config.support_dir = Some(root.clone());
    let started = Instant::now();
    let mut app = Headless::start(config).unwrap();
    let result = app.wait(Duration::from_secs(10));
    let elapsed = started.elapsed();
    let exited = app.screen().sent(&nsh_core::Command::ExitApp);
    drop(app);
    let _ = std::fs::remove_dir_all(root);
    result.unwrap();
    assert!(
        elapsed < Duration::from_secs(5),
        "headless ignored exit: {elapsed:?}"
    );
    assert!(exited, "process.exit did not reach the headless platform");
}

#[test]
fn a_test_sees_the_notifications_an_app_closes() {
    use std::time::Duration;

    use nsh_core::{Command, notifications::NotificationCommand};
    use nsh_engine::{Bundle, EngineConfig};
    use nsh_testing::Headless;

    let bundle = Bundle::source(
        "import { Notifications } from 'nsh';\n\
         Notifications.close('a').then(() => Notifications.closeAll());"
            .to_owned(),
    );
    let mut config = EngineConfig::new(bundle);
    // A platform that shows notifications: the core sends them its way.
    config.environment.notifications = true;
    let mut app = Headless::start(config).unwrap();
    let all = Command::Notification(NotificationCommand::CloseAll);
    app.wait_until("closeAll", Duration::from_secs(10), |s| s.sent(&all))
        .unwrap();
    assert!(
        app.screen()
            .sent(&Command::Notification(NotificationCommand::Close(
                "a".into()
            )))
    );
}

#[test]
fn headless_runs_play_the_platform_s_part() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/platform");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 15);
}

#[test]
fn selectors_find_one_view_and_steps_act_on_it() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/queries");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 11);
}

#[test]
fn open_sets_the_environment_and_routes_answer_requests() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/environment");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 22);
}

#[test]
#[ignore = "requires excluded OFL-1.1 font fixture"]
fn fonts_registered_while_the_app_runs_name_their_family() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/fonts");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

/// An entry below its app (`tests/SubApp.tsx`) names the files it imports
/// from the app's directory and reads them from there headless, as a
/// package of the app holds them (#1483).
#[test]
fn an_entry_below_its_app_reads_assets_named_from_the_app() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/asset-root");
    let results = run_file(
        &test_run(None),
        &dir.join("tests/SubApp.test.tsx"),
        &mut |_| {},
    )
    .unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

/// A test file's own imports are named from its app's directory, with or
/// without an `nsh.json`, whether the run writes the entry it makes for
/// the test file in the app's `.nsh/test` (as `nsh test` does) or in a
/// work directory outside the app (`TestRun::work_dir` is any directory).
#[test]
fn a_test_file_reads_its_imports_wherever_its_entry_is_written() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/asset-root");
    for config in [true, false] {
        let app = std::env::temp_dir().join(format!(
            "nsh-testing-assets-{config}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&app);
        for file in [
            "App.tsx",
            "notes/hello.txt",
            "tests/beside.txt",
            "tests/Assets.test.ts",
        ] {
            std::fs::create_dir_all(app.join(file).parent().unwrap()).unwrap();
            std::fs::copy(fixture.join(file), app.join(file)).unwrap();
        }
        if config {
            std::fs::write(app.join("nsh.json"), "{}").unwrap();
        }
        let outside = app.with_file_name(format!(
            "{}-work",
            app.file_name().unwrap().to_string_lossy()
        ));
        for work_dir in [app.join(".nsh/test"), outside.clone()] {
            let run = TestRun {
                work_dir: work_dir.clone(),
                ..test_run(None)
            };
            let results = run_file(&run, &app.join("tests/Assets.test.ts"), &mut |_| {})
                .unwrap_or_else(|e| panic!("nsh.json {config}, {}: {e}", work_dir.display()));
            let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
            assert!(
                failed.is_empty(),
                "nsh.json {config}, {}: {failed:#?}",
                work_dir.display()
            );
            assert_eq!(results.len(), 1);
        }
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&app);
    }
}

/// Test files of one name in different directories of an app run their
/// own tests from entries of their own in its `.nsh/test`: the parallel
/// `nsh test`s of an app never write one's entry over the other's.
#[test]
fn test_files_of_one_name_run_from_entries_of_their_own() {
    let app = std::env::temp_dir().join(format!("nsh-testing-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("nsh.json"), "{}").unwrap();
    let dirs = ["core", "state"];
    for dir in dirs {
        let file = app.join(format!("src/{dir}/typing.test.ts"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            format!("import {{ test }} from \"nsh/test\";\ntest(\"{dir}\", () => {{}});\n"),
        )
        .unwrap();
    }
    let run = TestRun {
        work_dir: app.join(".nsh/test"),
        ..test_run(None)
    };
    for dir in dirs {
        let results = run_file(
            &run,
            &app.join(format!("src/{dir}/typing.test.ts")),
            &mut |_| {},
        )
        .unwrap();
        let names: Vec<_> = results.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, [dir]);
    }
    for dir in dirs {
        let entry = app.join(format!(".nsh/test/src/{dir}/typing.test.ts.run.js"));
        let code =
            std::fs::read_to_string(&entry).unwrap_or_else(|e| panic!("{}: {e}", entry.display()));
        assert!(
            code.contains(&format!("/src/{dir}/typing.test.ts\"")),
            "{code}"
        );
    }
    std::fs::remove_dir_all(&app).unwrap();
}

#[test]
fn describe_hooks_skip_only_todo_and_timeouts_behave_as_jest_s() {
    use nsh_testing::TestStatus::{Failed, Passed, Skipped, Todo};

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/suites");
    let results = run_file(&test_run(None), &dir.join("Suites.test.ts"), &mut |_| {}).unwrap();
    let ended: Vec<_> = results
        .iter()
        .map(|r| (r.name.as_str(), r.status))
        .collect();
    assert_eq!(
        ended,
        [
            ("cart › adds", Passed),
            ("cart › again › keeps what the first test added", Passed),
            ("ran the hooks in order", Passed),
            ("is skipped", Skipped),
            ("is still to write", Todo),
            ("skipped block › is skipped too", Skipped),
            ("fails after its timeout", Failed),
            ("a failing beforeEach › fails", Failed),
            ("a failing beforeEach › still ran its afterEach", Failed),
            ("a failing beforeAll › fails", Failed),
            ("a failing beforeAll › inner › fails too", Failed),
            ("a failing afterAll › passes", Passed),
            ("a failing afterAll › afterAll", Failed),
            ("cannot declare tests", Passed),
        ],
        "{results:#?}"
    );
    let message = |name: &str| {
        let result = results.iter().find(|r| r.name == name).unwrap();
        result.failure.as_ref().unwrap().message.clone()
    };
    assert_eq!(
        message("fails after its timeout"),
        "the test did not end in 100 ms"
    );
    assert_eq!(
        message("a failing beforeEach › fails"),
        "beforeEach: no fixture"
    );
    assert_eq!(
        message("a failing beforeAll › inner › fails too"),
        "beforeAll: no server"
    );
    assert_eq!(
        message("a failing afterAll › afterAll"),
        "afterAll: left a mess"
    );

    let results = run_file(&test_run(None), &dir.join("Only.test.ts"), &mut |_| {}).unwrap();
    let ended: Vec<_> = results
        .iter()
        .map(|r| (r.name.as_str(), r.status))
        .collect();
    assert_eq!(
        ended,
        [
            ("is skipped while another is only", Skipped),
            ("runs", Passed),
            ("focused block › runs too", Passed),
            ("other block › is skipped", Skipped),
        ]
    );
}

#[test]
fn test_fails_and_to_be_close_to_behave_as_expected() {
    use nsh_testing::TestStatus::{Failed, Passed};

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/suites");
    let results = run_file(
        &test_run(None),
        &dir.join("FailsAndCloseTo.test.ts"),
        &mut |_| {},
    )
    .unwrap();
    let ended: Vec<_> = results
        .iter()
        .map(|r| (r.name.as_str(), r.status))
        .collect();
    assert_eq!(
        ended,
        [
            ("fails sync throw passes", Passed),
            ("fails async reject passes", Passed),
            ("fails assertion passes", Passed),
            ("fails unexpected pass fails", Failed),
            ("fails unexpected async pass fails", Failed),
            ("fails timeout still fails", Failed),
            ("toBeCloseTo works", Passed),
            ("cannot declare test.fails inside a test", Passed),
        ],
        "{results:#?}"
    );

    let message = |name: &str| {
        let result = results.iter().find(|r| r.name == name).unwrap();
        result.failure.as_ref().unwrap().message.clone()
    };
    assert_eq!(
        message("fails unexpected pass fails"),
        "expected test to fail, but it passed"
    );
    assert_eq!(
        message("fails unexpected async pass fails"),
        "expected test to fail, but it passed"
    );
    assert_eq!(
        message("fails timeout still fails"),
        "the test did not end in 100 ms"
    );

    let retried = run_file(
        &TestRun {
            retry: 1,
            ..test_run(None)
        },
        &dir.join("RetryFails.test.ts"),
        &mut |_| {},
    )
    .unwrap();
    let retried_summary: Vec<_> = retried
        .iter()
        .map(|r| (r.name.as_str(), r.status, r.attempts))
        .collect();
    assert_eq!(
        retried_summary,
        [
            ("retry fails passes on second attempt", Passed, 2),
            ("retry fails passes immediately", Passed, 1),
        ],
        "{retried:#?}"
    );
}

#[test]
fn the_time_a_platform_host_takes_to_start_is_not_the_test_s() {
    use std::time::Duration;

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/slow-host");
    let run = TestRun {
        host: Some(std::sync::Arc::new(|_, _| {
            std::thread::sleep(Duration::from_millis(400));
            Err("no such device".to_owned())
        })),
        ..test_run(None)
    };
    let results = run_file(&run, &dir.join("App.test.ts"), &mut |_| {}).unwrap();
    assert!(results[0].failure.is_none(), "{results:#?}");
    let hung = results[1].failure.as_ref().unwrap();
    assert_eq!(hung.message, "the test did not end in 200 ms");
    assert!(results[1].elapsed < Duration::from_secs(5), "{results:#?}");
}

fn durations(filter: &str, file: &str, tests: usize) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/durations");
    let run = TestRun {
        page_host: (file == "Host.test.tsx").then(|| dir.join("host.js")),
        ..test_run(Some(filter))
    };
    let results = run_file(&run, &dir.join(file), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{file}: {failed:#?}");
    assert_eq!(results.len(), tests, "{file}");
}

#[test]
fn test_timeout_durations_that_are_no_length_of_time_reject() {
    durations("test and hook timeouts", "Timeouts.test.ts", 1);
}

#[test]
fn clock_durations_that_are_no_length_of_time_reject() {
    durations("clock moves", "Clock.test.tsx", 1);
    durations("clock start time", "Clock.test.tsx", 1);
}

#[test]
fn network_delay_durations_that_are_no_length_of_time_reject() {
    durations("network delays", "Network.test.tsx", 1);
}

#[test]
fn long_press_delay_durations_that_are_no_length_of_time_reject() {
    durations("long-press delay", "LongPress.test.tsx", 1);
}

#[test]
fn page_host_timer_durations_too_far_out_do_not_stop_the_host() {
    durations("page-host timers", "Host.test.tsx", 1);
}

#[test]
fn a_manual_clock_moves_as_the_test_says() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/clock");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 19);
}

#[test]
fn a_press_fails_on_a_view_another_covers() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/hit");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 11);
}

#[test]
fn a_press_finds_views_where_their_transforms_draw_them() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/hit-transform");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 6);
}

#[test]
fn a_press_tells_an_overlay_where_it_went_down_outside() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/press-outside");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 15);
}

#[test]
fn a_press_reaches_a_control_under_a_tab_bar_out_of_sight() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/tab-bar-hit");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn comments_beside_flow_function_children_keep_their_accessors() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/flow-comments");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn a_press_reaches_a_header_button_above_a_large_title_page_s_content() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/header-hit");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn a_press_reaches_a_view_across_a_scroll_view_s_fold() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/scroll-hit");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn wrapped_text_scroll_width() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/wrapped-text");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].failure, None, "{:?}", results[0]);
}

#[test]
fn measure_takes_in_the_scrolls_that_keep_a_list_s_rows_in_place() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/scroll-by");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn a_list_in_a_page_of_a_hidden_tab_shows_its_rows_where_they_were() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/hidden-tab-list");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn a_list_of_a_fixed_width_in_a_page_of_a_hidden_tab_shows_its_rows_where_they_were() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/hidden-tab-fixed-width-list");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn header_right_in_a_hidden_tab_shows_and_hides_with_the_tab() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/hidden-tab-header-right");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn a_page_in_a_context_provider_or_a_fragment_is_the_stacks_page() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/wrapped-page");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn work_counts_tell_the_work_a_step_did() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/work-counts");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn a_drag_is_a_finger_on_a_phone_and_the_mouse_on_a_desktop_or_the_web() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/drag-pointer");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn a_view_removed_under_the_pointer_or_with_the_focus_hears_no_more() {
    let run = TestRun {
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/hover-removed");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn a_removed_item_whose_ref_the_app_keeps_leaves_its_group_and_menu() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/component-removed");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 4);
}

#[test]
fn a_mouse_drag_selects_in_a_selectable_view() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/text-selection");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 9);
}

#[test]
fn a_selection_across_a_lists_rows_names_the_items_of_its_ends() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/selection-items");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 14);
}

#[test]
fn an_input_that_asks_for_the_focus_has_it_once_it_mounts() {
    let run = TestRun {
        // The app runs `nsh/base`'s Input and Combobox: the registry is
        // the engine's too, not only the bundler's.
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/auto-focus");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 4);
}

#[test]
fn an_input_that_selects_on_focus_selects_its_text_as_it_takes_the_focus() {
    let run = TestRun {
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/select-on-focus");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn typing_replaces_the_range_an_app_selected() {
    let run = TestRun {
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/set-selection");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

/// Each platform reports an edit's caret and text in its own order, the
/// one an app that answers the edit sees.
#[test]
fn an_edit_reports_its_caret_and_text_in_the_platform_s_order() {
    let run = TestRun {
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/edit-order");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 6);
}

#[test]
fn escape_reaches_a_dialog_over_a_focused_field() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/dialog-escape");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 12);
}

#[test]
fn escape_leaves_a_focused_field_before_closing_its_dialog() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/field-escape");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 18);
}

#[test]
fn a_dialogs_children_are_built_once_whatever_a_sibling_shows() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/modal-children");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn a_dialog_stays_while_its_open_runs_again_and_stays_true() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/dialog-open-rerun");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn the_keys_choose_an_item_in_a_menu_the_pointer_opened() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/menu-keys");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 36);
}

#[test]
fn animations_that_loop_forever_hold_no_step() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/loops");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn steps_on_a_manual_clock_return_once_the_app_is_idle() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/idle");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 5);
}

/// The file `nsh test` runs on the web too (`.github/workflows/rust-app.yml`):
/// there the wait's clock step runs the engine on the page.
#[test]
fn a_navigation_that_lands_while_a_wait_moves_the_clock_reaches_the_wait() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/clock-navigation");
    // The app's stack is `nsh/base`'s.
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: nsh_testing::compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 8);
}

#[test]
fn the_page_s_host_answers_the_apps_tests_open() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/host");
    let run = |module: Option<&str>, file: &str| {
        let run = TestRun {
            page_host: module.map(|m| dir.join(m)),
            ..test_run(None)
        };
        let results = run_file(&run, &dir.join(file), &mut |_| {}).unwrap();
        let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
        assert!(failed.is_empty(), "{file}: {failed:#?}");
        results.len()
    };
    assert_eq!(run(Some("host.js"), "Host.test.tsx"), 10);
    assert_eq!(run(None, "NoHost.test.tsx"), 3);
    assert_eq!(run(Some("none.js"), "Broken.test.tsx"), 1);
}

#[test]
fn headless_desktops_play_the_platform_s_windows() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/windows");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 13);
}

#[test]
fn a_desktop_window_opens_at_the_size_the_test_gives() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/window-viewport");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn a_remote_host_gets_viewport_only_when_open_gives_both_sides() {
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    use nsh_core::geometry::{Points, Size};
    use nsh_dev::protocol::TestStep;
    use nsh_testing::{Host, HostOptions, HostTarget, Platform};

    struct StubHost;

    impl Host for StubHost {
        fn step(&self, step: TestStep, _timeout: Duration) -> Result<serde_json::Value, String> {
            Ok(match step {
                TestStep::Texts { .. } => serde_json::json!([]),
                _ => serde_json::Value::Null,
            })
        }
    }

    let dir = std::env::temp_dir().join(format!("nsh-remote-viewport-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("nsh.json"), "{}").unwrap();
    std::fs::write(dir.join("App.tsx"), "export {};\n").unwrap();
    let file = dir.join("App.test.ts");
    std::fs::write(
        &file,
        r#"import { open, test } from "nsh/test";

test("passes viewport only when width and height are both given", async () => {
  await open("./App.tsx", { platform: "windows", width: 900, height: 600 });
  await open("./App.tsx", { platform: "windows" });
  await open("./App.tsx", { platform: "windows", width: 900 });
});
"#,
    )
    .unwrap();

    type SeenOpenSizes = Vec<(Option<Size<Points>>, Option<[f32; 2]>)>;
    let seen: Arc<Mutex<SeenOpenSizes>> = Arc::default();
    let recorded = seen.clone();
    let mut target = HostTarget::default();
    target.name = "windows".into();
    target.platform = Platform::Windows;
    target.sized = true;

    let run = TestRun {
        work_dir: dir.join(".nsh/test"),
        host: Some(Arc::new(move |_entry: &Path, options: &HostOptions| {
            recorded
                .lock()
                .unwrap()
                .push((options.size, options.environment.viewport));
            Ok(Box::new(StubHost) as Box<dyn Host>)
        })),
        target: Some(target),
        ..test_run(None)
    };
    let results = run_file(&run, &file, &mut |_| {}).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(results.len(), 1, "{results:#?}");
    assert_eq!(results[0].failure, None, "{results:#?}");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (
                Some(Size::new(Points(900.0), Points(600.0))),
                Some([900.0, 600.0])
            ),
            (Some(Size::new(Points(390.0), Points(844.0))), None),
            (Some(Size::new(Points(900.0), Points(844.0))), None),
        ]
    );
}

#[test]
fn a_desktop_app_root_renders_in_the_implicit_first_window() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/app-root");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 8);
}

#[test]
fn the_app_hears_reopens_and_its_last_window_closing() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/lifecycle");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn menu_shortcuts_choose_the_application_menu_s_items() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/menus");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn an_app_inserts_the_pastes_it_allows_as_the_user_s_edits() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/paste");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 4);
}

#[test]
fn a_paste_goes_in_clipped_to_max_length() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/paste");
    let results = run_file(
        &test_run(None),
        &dir.join("MaxLength.test.tsx"),
        &mut |_| {},
    )
    .unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 7);
}

#[test]
fn a_paste_reads_files_from_paths_and_file_urls() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/paste");
    let results = run_file(&test_run(None), &dir.join("Files.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn a_main_window_nsh_json_starts_hidden_shows_when_the_app_asks() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/hidden-main");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn apps_run_under_the_capabilities_their_nsh_json_declares() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/capabilities");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn download_update_reads_an_abort_signal() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/updater-abort");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn a_stubbed_body_comes_in_parts_on_the_clock_and_stays_open_until_aborted() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/stream");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 5);
}

#[test]
fn sockets_and_websockets_reach_the_network_only_when_the_test_says() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/network");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn a_test_plays_the_embedding_app() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/embedding");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 6);
}

#[test]
fn span_styles_follow_id_updates_and_reject_empty_spans() {
    let file = todo().parent().unwrap().join("queries/Spans.test.tsx");
    let results = run_file(&test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn view_styles_read_background_and_opacity() {
    let file = todo().parent().unwrap().join("queries/ViewStyles.test.tsx");
    let results = run_file(&test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn view_styles_read_corner_radii_and_borders() {
    let file = todo()
        .parent()
        .unwrap()
        .join("queries/ViewStyleBorders.test.tsx");
    let results = run_file(&test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn view_styles_read_box_shadows() {
    let file = todo()
        .parent()
        .unwrap()
        .join("queries/ViewStyleShadow.test.tsx");
    let results = run_file(&test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn native_components_are_read_emit_events_and_report_commands() {
    let file = todo()
        .parent()
        .unwrap()
        .join("queries/NativeComponent.test.tsx");
    let results = run_file(&test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 4);
    for result in &results {
        assert!(result.failure.is_none(), "{result:?}");
    }
}

#[test]
fn layout_and_accessibility_read_what_is_on_screen() {
    let file = todo().parent().unwrap().join("queries/Layout.test.tsx");
    let results = run_file(&test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn texts_reads_what_each_match_shows() {
    let file = todo().parent().unwrap().join("queries/Texts.test.tsx");
    let results = run_file(&test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn layout_tree_lists_the_views_on_screen() {
    let file = todo().parent().unwrap().join("queries/LayoutTree.test.tsx");
    let results = run_file(&test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn role_selectors_and_accessibility_skip_hidden_subtrees() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let file = todo()
        .parent()
        .unwrap()
        .join("queries/AccessibilityHidden.test.tsx");
    let results = run_file(&run, &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn expect_compares_values_as_jest_does() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/expect");
    let results = run_file(&test_run(None), &dir.join("Expect.test.ts"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 8);
}

#[test]
fn forward_goes_forward_on_the_web_only() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/history");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn input_targets_report_document_values_and_do_not_edit_covering_fields() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/input-target");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    assert_eq!(results.len(), 9);
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
}

mod controlled_input;
mod drag;
mod list_reclaim;
mod region_twice;
mod scroll_ownership;
mod scrollbar;

/// #5306: a child JS moves into a new view inside a `Button` leaves the
/// button's own children.
#[test]
fn a_child_moved_into_a_wrapper_in_a_button_is_laid_out_in_it() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let file = todo()
        .parent()
        .unwrap()
        .join("queries/ReparentInButton.test.tsx");
    let results = run_file(&run, &file, &mut |_| {}).unwrap();
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

/// #7518: content JS made once keeps working as the component around it is
/// made again (`{frame(height(), content)}` with a `TitleBar`).
#[test]
fn content_kept_as_the_component_around_it_is_made_again_works() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let file = todo()
        .parent()
        .unwrap()
        .join("queries/KeptContent.test.tsx");
    let results = run_file(&run, &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 4);
    for result in &results {
        assert!(result.failure.is_none(), "{result:?}");
    }
}

/// `<Menu>{items().map(..)}</Menu>` and `<Popover>{on() ? a : b}</Popover>`:
/// the one child follows the signals its expression reads while it shows.
#[test]
fn a_lazy_component_s_lone_child_follows_its_expression() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let file = todo().parent().unwrap().join("queries/LoneChild.test.tsx");
    let results = run_file(&run, &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 2);
    for result in &results {
        assert!(result.failure.is_none(), "{result:?}");
    }
}

/// `<Sheet open={user() !== null}>{card(user()!)}</Sheet>`: the child is not
/// read again while the component goes, which `user.set(null)` starts.
#[test]
fn a_closing_component_keeps_its_lone_child() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let file = todo()
        .parent()
        .unwrap()
        .join("queries/ClosingChild.test.tsx");
    let results = run_file(&run, &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 7);
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The same of `ErrorBoundary`, `Loading`, a context's `Provider`, a
/// `NavPage` and a `Window`; what the child fails with goes to its own
/// boundary, and a `Loading` keeps showing its children.
#[test]
fn a_boundary_s_lone_child_follows_its_expression() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    for (file, tests) in [
        ("queries/LoneBoundaryChild.test.tsx", 4),
        ("queries/LoneWindowChild.test.tsx", 2),
    ] {
        let file = todo().parent().unwrap().join(file);
        let results = run_file(&run, &file, &mut |_| {}).unwrap();
        assert_eq!(results.len(), tests);
        for result in &results {
            assert!(result.failure.is_none(), "{result:?}");
        }
    }
}

#[test]
fn data_table_rows_follow_new_arrays_of_kept_and_new_rows() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let file = todo()
        .parent()
        .unwrap()
        .join("queries/DataTableRows.test.tsx");
    let results = run_file(&run, &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].failure.is_none(), "{:?}", results[0]);
}

#[test]
fn a_list_s_sticky_cells_stay_pinned_as_it_scrolls() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/sticky-list");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn a_test_presses_with_the_middle_and_side_buttons() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/press-button");
    let results = run_file(&test_run(None), &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 8);
}

#[test]
fn a_test_turns_a_mouse_wheel_with_the_keys_it_holds() {
    let run = TestRun {
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/wheel");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn a_rust_components_event_handler_runs_in_one_batch() {
    // #6525: two writes in a `Button`/`Checkbox`/`Toggle` handler ran a
    // dependent effect twice; a view's listener ran it once.
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/handler-batch");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn an_editors_line_number_texts_stand_beside_the_lines_in_view() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/editor-line-numbers");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}

#[test]
fn a_sheet_opened_from_tsx_focuses_its_first_control() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/sheet-focus");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 12);
}

#[test]
fn retry_reruns_hooks_opens_fresh_app_and_records_flaky_pass() {
    let dir = std::env::temp_dir().join(format!("nsh-testing-retry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("nsh.json"), "{}").unwrap();
    std::fs::write(
        dir.join("App.tsx"),
        r#"import { mount, signal, Text, View } from "nsh";
mount(() => {
  const count = signal(0);
  return (
    <View>
      <Text>{`Count: ${count()}`}</Text>
      <View onPress={() => count.set(count() + 1)}>
        <Text>Inc</Text>
      </View>
    </View>
  );
});
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("App.test.tsx"),
        r#"import { afterEach, beforeEach, describe, expect, open, test } from "nsh/test";

describe("retry isolation", () => {
  let beforeCount = 0;
  let afterCount = 0;
  let flakyRuns = 0;

  beforeEach(() => {
    beforeCount += 1;
  });

  afterEach(() => {
    afterCount += 1;
  });

  test("flaky passes on second attempt with fresh app and hooks", async () => {
    flakyRuns += 1;
    const app = await open("./App.tsx");
    // Fresh app instance on every attempt: never sees the previous attempt's press.
    expect(await app.texts()).toContain("Count: 0");
    await app.press("Inc");
    expect(await app.texts()).toContain("Count: 1");
    if (flakyRuns === 1) {
      expect(beforeCount).toBe(1);
      expect(afterCount).toBe(0);
      throw new Error("transient failure on attempt 1");
    }
    // Attempt 2 ran after attempt 1's afterEach and its own beforeEach.
    expect(beforeCount).toBe(2);
    expect(afterCount).toBe(1);
  });

  test("always fails exhausts retries", async () => {
    throw new Error("permanent failure");
  });

  test("normal pass runs once", async () => {
    expect(1 + 1).toBe(2);
  });
});
"#,
    )
    .unwrap();

    let run = TestRun {
        work_dir: dir.join(".nsh/test"),
        retry: 2,
        ..test_run(None)
    };
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(results.len(), 3, "{results:#?}");
    assert_eq!(results[0].status, nsh_testing::TestStatus::Passed);
    assert_eq!(results[0].attempts, 2);
    assert!(results[0].failure.is_none());

    assert_eq!(results[1].status, nsh_testing::TestStatus::Failed);
    assert_eq!(results[1].attempts, 3);
    assert!(
        results[1]
            .failure
            .as_ref()
            .unwrap()
            .message
            .contains("permanent failure")
    );

    assert_eq!(results[2].status, nsh_testing::TestStatus::Passed);
    assert_eq!(results[2].attempts, 1);
}

#[test]
fn bail_stops_remaining_tests_within_file_and_runs_after_all() {
    let dir = std::env::temp_dir().join(format!("nsh-testing-bail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("nsh.json"), "{}").unwrap();
    std::fs::write(dir.join("App.tsx"), "export {};\n").unwrap();
    std::fs::write(
        dir.join("Bail.test.ts"),
        r#"import { afterAll, beforeAll, describe, expect, test } from "nsh/test";

describe("bail", () => {
  let cleaned = false;
  beforeAll(() => {
    cleaned = false;
  });
  afterAll(() => {
    cleaned = true;
    if (!cleaned) throw new Error("unreachable");
  });

  test("first passes", () => {
    expect(1).toBe(1);
  });
  test("second fails", () => {
    throw new Error("fail 1");
  });
  test("third fails", () => {
    throw new Error("fail 2");
  });
  test("fourth never runs", () => {
    expect(true).toBe(true);
  });
});
"#,
    )
    .unwrap();

    let run1 = TestRun {
        work_dir: dir.join(".nsh/test"),
        bail: Some(1),
        ..test_run(None)
    };
    let r1 = run_file(&run1, &dir.join("Bail.test.ts"), &mut |_| {}).unwrap();
    assert_eq!(
        r1.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        ["bail › first passes", "bail › second fails"]
    );

    let run2 = TestRun {
        work_dir: dir.join(".nsh/test"),
        bail: Some(2),
        ..test_run(None)
    };
    let r2 = run_file(&run2, &dir.join("Bail.test.ts"), &mut |_| {}).unwrap();
    assert_eq!(
        r2.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        [
            "bail › first passes",
            "bail › second fails",
            "bail › third fails"
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn filters_support_repeatable_literal_substrings_and_exact_only_tests() {
    let run = TestRun {
        filters: vec!["adds".into(), "offline".into()],
        ..test_run(None)
    };
    let results = run_file(&run, &todo().join("App.test.tsx"), &mut |_| {}).unwrap();
    assert_eq!(
        results.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        ["adds a todo", "is offline without the network"]
    );

    let only_run = TestRun {
        only_tests: Some(vec!["adds a todo".into()]),
        ..test_run(None)
    };
    let only_results = run_file(&only_run, &todo().join("App.test.tsx"), &mut |_| {}).unwrap();
    assert_eq!(
        only_results
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["adds a todo"]
    );
}

#[test]
fn filters_match_slashes_and_metacharacters_literally() {
    let dir = std::env::temp_dir().join(format!("nsh-filter-literal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("nsh.json"), "{}").unwrap();
    std::fs::write(dir.join("App.tsx"), "export {};\n").unwrap();
    let file = dir.join("Literal.test.ts");
    std::fs::write(
        &file,
        r#"import { test } from "nsh/test";

test("/settings/save persists", () => {});
test("settings", () => {});
test("a.b literal", () => {});
test("axb regex traps", () => {});
test("save (draft)", () => {});
test("save draft", () => {});
"#,
    )
    .unwrap();

    let slash_run = TestRun {
        filters: vec!["/settings/save".into()],
        ..test_run(None)
    };
    let slash_results = run_file(&slash_run, &file, &mut |_| {}).unwrap();
    assert_eq!(
        slash_results
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["/settings/save persists"]
    );

    let dot_run = TestRun {
        filters: vec!["a.b".into(), "save (draft)".into()],
        ..test_run(None)
    };
    let dot_results = run_file(&dot_run, &file, &mut |_| {}).unwrap();
    assert_eq!(
        dot_results
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["a.b literal", "save (draft)"]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tree_item_press_reports_presses_with_their_clicks_from_tsx() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/tree-item-press");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 2);
}

#[test]
fn return_during_a_composition_commits_it_and_does_not_submit() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/return-composition");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 4);
}

#[test]
fn desktop_back_dismisses_overlays_before_stacks_and_dialogs() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/desktop-back");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 21);
}

#[test]
fn keymap_bindings_yield_while_an_input_method_composes() {
    let run = TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: compiler(vec![nsh_base::registry()]),
        ..test_run(None)
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/keymap-composition");
    let results = run_file(&run, &dir.join("App.test.tsx"), &mut |_| {}).unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 8);
}

#[test]
fn import_meta_url_resolves_to_file_urls_in_test_files_and_helpers() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/import-meta-url");
    let results = run_file(
        &test_run(None),
        &dir.join("tests/MetaUrl.test.ts"),
        &mut |_| {},
    )
    .unwrap();
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 3);
}

#[test]
fn import_meta_url_works_for_helpers_outside_the_app_directory() {
    let root =
        std::env::temp_dir().join(format!("nsh-testing-meta-url-ext-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let helper_dir = root.join("packages/shared");
    let app = root.join("apps/demo");
    let tests_dir = app.join("tests");
    std::fs::create_dir_all(&helper_dir).unwrap();
    std::fs::create_dir_all(&tests_dir).unwrap();
    std::fs::write(app.join("nsh.json"), "{}").unwrap();
    std::fs::write(
        helper_dir.join("helper.ts"),
        r#"import { fileURLToPath } from "url";

export const externalUrl = import.meta.url;
export const externalSibling = new URL("./sibling.txt", import.meta.url).href;
export const externalPath = fileURLToPath(import.meta.url);
"#,
    )
    .unwrap();
    let test_file = tests_dir.join("External.test.ts");
    std::fs::write(
        &test_file,
        r#"import { expect, test } from "nsh/test";
import { fileURLToPath } from "url";
import { externalPath, externalSibling, externalUrl } from "../../../packages/shared/helper.ts";

test("an imported helper outside the app gets a valid file URL", () => {
  const testUrl = new URL(import.meta.url);
  expect(testUrl.protocol).toBe("file:");
  expect(testUrl.pathname.endsWith("/apps/demo/tests/External.test.ts")).toBe(true);
  expect(
    fileURLToPath(testUrl).replace(/\\/g, "/").endsWith("/apps/demo/tests/External.test.ts")
  ).toBe(true);

  const helperUrl = new URL(externalUrl);
  expect(helperUrl.protocol).toBe("file:");
  expect(helperUrl.pathname.endsWith("/packages/shared/helper.ts")).toBe(true);

  const siblingUrl = new URL(externalSibling);
  expect(siblingUrl.protocol).toBe("file:");
  expect(siblingUrl.pathname.endsWith("/packages/shared/sibling.txt")).toBe(true);
  expect(externalPath.replace(/\\/g, "/").endsWith("/packages/shared/helper.ts")).toBe(true);
  expect(
    fileURLToPath(siblingUrl).replace(/\\/g, "/").endsWith("/packages/shared/sibling.txt")
  ).toBe(true);
});
"#,
    )
    .unwrap();
    let run = TestRun {
        work_dir: app.join(".nsh/test"),
        ..test_run(None)
    };
    let results = run_file(&run, &test_file, &mut |_| {}).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(results.len(), 1);
}
