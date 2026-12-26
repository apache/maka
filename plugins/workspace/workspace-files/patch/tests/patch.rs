/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use apply_patch::{PatchOperation, apply_update, parse_patch};

fn try_update(source: &str, diff: &str) -> Result<String, apply_patch::PatchError> {
    let patch = format!("*** Begin Patch\n*** Update File: target\n{diff}\n*** End Patch");
    let operations = parse_patch(&patch).unwrap();
    let [PatchOperation::Update { chunks, .. }] = operations.as_slice() else {
        panic!("expected single update operation");
    };
    apply_update(source, chunks)
}

fn update(source: &str, diff: &str) -> String {
    try_update(source, diff).unwrap()
}

#[test]
fn exact_context_and_multiple_chunks() {
    assert_eq!(
        update("a\nb\nc\nd\n", "@@\n a\n-b\n+B\n@@ c\n-d\n+D"),
        "a\nB\nc\nD\n"
    );
    assert_eq!(update("foo\nbar\n", " foo\n-bar\n+baz"), "foo\nbaz\n");
}

#[test]
fn utf8_bom_stays_at_the_file_boundary_during_updates() {
    let bom = '\u{feff}';
    for eol in ["\r\n", "\n", "\r"] {
        let source = format!("{bom}old{eol}old{eol}");
        assert_eq!(
            update(&source, "@@\n-old\n+new"),
            format!("{bom}new{eol}old{eol}")
        );
        assert_eq!(
            update(&source, "@@\n old\n-old\n+new"),
            format!("{bom}old{eol}new{eol}")
        );
        assert_eq!(
            update(&source, "@@ old\n-old\n+new"),
            format!("{bom}old{eol}new{eol}")
        );
    }
    assert_eq!(update("\u{feff}old", "@@\n-old"), "\u{feff}");
    assert_eq!(update("\u{feff}", "@@\n+new"), "\u{feff}new\n");
    assert_eq!(
        update("\u{feff}old\r\n", "@@\n-\u{feff}old\n+\u{feff}new"),
        "\u{feff}new\r\n"
    );
    assert_eq!(
        update(
            "\u{feff}old\n\u{feff}old\n",
            "@@\n- \u{feff}old\n+\u{feff}new"
        ),
        "\u{feff}new\n\u{feff}old\n"
    );
    assert_eq!(
        update("\u{feff}old\r\n", "@@\n-old\n+\u{feff}new"),
        "\u{feff}new\r\n"
    );
    assert_eq!(
        update("\u{feff}a\n\u{feff}b\n", "@@\n-a"),
        "\u{feff}\u{feff}b\n"
    );

    assert_eq!(
        update("\u{feff}old\r\n", "@@\n-old\n@@\n+\u{feff}new"),
        "\u{feff}new\r\n"
    );
    assert!(try_update("first\n\u{feff}old\n", "@@\n-old\n+new").is_err());
}

#[test]
fn fuzzy_matching_preserves_original_context() {
    assert_eq!(
        update(
            "  heading  \nvalue – old\n",
            "@@\n heading\n-value - old\n+new"
        ),
        "  heading  \nnew\n"
    );
    assert_eq!(update("value\t \n", "@@\n-value\n+new"), "new\n");
    assert_eq!(update("“quoted”\n", "@@\n-\"quoted\"\n+new"), "new\n");
}

#[test]
fn preserves_mixed_endings_and_terminates_last_line() {
    assert_eq!(update("a\r\nb\nc\r", "@@\n a\n-b\n+B\n c"), "a\r\nB\r\nc\r");
    assert_eq!(update("a\r\nb", "@@\n a\n-b\n+B"), "a\r\nB\r\n");
    assert_eq!(update("a", "@@\n a\n+b"), "a\nb\n");
    assert_eq!(update("", "@@\n+new"), "new\n");
}

#[test]
fn eof_targets_final_occurrence_and_rejects_backtracking() {
    assert_eq!(
        update("x\ny\nx\n", "@@\n-x\n+z\n*** End of File"),
        "x\ny\nz\n"
    );
    assert!(try_update("x\ny\n", "@@\n-y\n+Y\n@@\n-x\n+X\n*** End of File").is_err());
    assert_eq!(update("a\nb\n", "@@\n-b\n+z\n "), "a\nz\n");
}

#[test]
fn replacing_a_blank_line_requires_a_match() {
    let diff = "@@\n-\n+end\n*** End of File";
    assert_eq!(update("a\n\n", diff), "a\nend\n");
    for source in ["a\n", "a\r\n", "a", ""] {
        assert!(try_update(source, diff).is_err(), "{source:?}");
    }
    assert!(try_update("a\nb\n", "@@ a\n-\n+end").is_err());
    assert!(try_update("a\nb\n", "@@\n a\n-\n+end").is_err());
    assert!(try_update("a\nb\n", "@@\n a\n \n+end").is_err());
}

#[test]
fn additions_and_removals_do_not_shift_later_chunks() {
    assert_eq!(
        update("a\nb\nc\n", "@@\n+tail\n@@\n a\n-b\n-c\n+B"),
        "a\nB\ntail\n"
    );
    assert_eq!(update("a\n", "@@\n-a"), "");
}

#[test]
fn paths_are_data_and_operations_retain_source_order() {
    let operations = parse_patch("*** Begin Patch\n*** Add File: ../outside\n+hello\n*** Delete File: /absolute\n*** End Patch").unwrap();
    assert!(
        matches!(&operations[0], PatchOperation::Add{path, content} if path.to_str()==Some("../outside") && content=="hello\n")
    );
    assert!(
        matches!(&operations[1], PatchOperation::Delete{path} if path.to_str()==Some("/absolute"))
    );
    assert!(
        parse_patch("*** Begin Patch\n*** Delete File: x\n*** Delete File: ./x\n*** End Patch")
            .is_ok()
    );
    assert!(
        parse_patch("*** Begin Patch\n*** Delete File: x\n*** Add File: x\n+x\n*** End Patch")
            .is_ok()
    );
}

#[test]
fn malformed_move_empty_and_invalid_operations_fail() {
    for patch in [
        "",
        "*** Begin Patch\n*** End Patch",
        "*** Begin Patch\n*** Update File: x\n@@\n*** End Patch",
        "*** Begin Patch\n*** Add File: x\ntext\n*** End Patch",
        "*** Begin Patch\n*** Update File: x\n*** Move to: y\n@@\n+x\n*** End Patch",
        "*** Begin Patch\n*** Delete File: \n*** End Patch",
        "*** Begin Patch\n*** Delete File: x\0y\n*** End Patch",
        "*** Begin Patch\n*** Environment ID: remote\n*** Delete File: x\n*** End Patch",
    ] {
        assert!(parse_patch(patch).is_err(), "{patch:?}");
    }
}

#[test]
fn creates_and_crlf_envelopes() {
    assert_eq!(
        parse_patch("*** Begin Patch\n*** Add File: x\n*** End Patch").unwrap(),
        vec![PatchOperation::Add {
            path: "x".into(),
            content: String::new()
        }]
    );
    assert_eq!(
        parse_patch("*** Begin Patch\n*** Add File: x\n+a\n+b\n*** End Patch").unwrap(),
        vec![PatchOperation::Add {
            path: "x".into(),
            content: "a\nb\n".into()
        }]
    );
    assert_eq!(
        parse_patch("*** Begin Patch\r\n*** Add File: x\r\n+a\r\n*** End Patch\r\n").unwrap(),
        vec![PatchOperation::Add {
            path: "x".into(),
            content: "a\n".into()
        }]
    );
    assert!(parse_patch("*** Begin Patch\n*** Add File: x\n+a\n\n*** End Patch").is_err());
}

#[test]
fn addition_only_chunk_inserts_after_its_context_line() {
    assert_eq!(
        update(
            "fn a() {\n}\nfn b() {\n}\n",
            "@@ fn a() {\n+    // inserted"
        ),
        "fn a() {\n    // inserted\n}\nfn b() {\n}\n"
    );
    assert_eq!(update("a\nb\n", "@@\n+tail"), "a\nb\ntail\n");
}
