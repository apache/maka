use std::path::Path;

/// A follow-end list pauses while a drag owns the offset and follows
/// again when the gesture ends near the end, exercising the scroll
/// lifecycle events the core mounts for itself end to end.
#[test]
fn a_held_drag_owns_a_follow_end_lists_offset_until_it_lets_go() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testing/scroll-ownership");
    let results = nsh_testing::run_file(
        &super::test_run(None),
        &dir.join("App.test.tsx"),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(results.len(), 2);
    let failed: Vec<_> = results.iter().filter(|r| r.failure.is_some()).collect();
    assert!(failed.is_empty(), "{failed:#?}");
}
