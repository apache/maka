use std::path::Path;

#[test]
fn a_row_resized_while_spare_moves_its_neighbours_on_return() {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/list-reclaim/App.test.tsx");
    let results = nsh_testing::run_file(&super::test_run(None), &file, &mut |_| {}).unwrap();
    assert_eq!(results.len(), 2);
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
}
