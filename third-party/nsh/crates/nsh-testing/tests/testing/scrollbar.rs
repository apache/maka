use std::path::Path;

#[test]
fn a_zoomable_view_has_no_built_in_bar_until_it_stops_zooming() {
    let run = nsh_testing::TestRun {
        ui_sets: vec![nsh_base::registry()],
        compile: nsh_testing::compiler(vec![nsh_base::registry()]),
        ..super::test_run(None)
    };
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/scrollbar/App.test.tsx");
    let results = nsh_testing::run_file(&run, &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].failure, None, "{:?}", results[0]);
}
