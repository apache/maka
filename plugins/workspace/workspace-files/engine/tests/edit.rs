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

use cap_fs_ext::MetadataExt;
use cap_std::fs::File;
use maka_agent_facts::tools::ToolError;
use maka_agent_facts::tools::ToolExecutor;
use maka_fs_tools::{MutationExecutor, WriteCoordinator, WriteScope};
use serde_json::{Value, json};
use std::{fs, sync::Arc};
use tokio_util::sync::CancellationToken;

fn executor(root: &std::path::Path) -> MutationExecutor {
    MutationExecutor::new(
        root,
        WriteScope::Restricted {
            roots: vec![root.to_owned()],
        },
        Arc::new(WriteCoordinator::default()),
    )
    .unwrap()
}
async fn edit(executor: &MutationExecutor, input: Value) -> Result<Value, ToolError> {
    executor
        .invoke("Edit".into(), input, CancellationToken::new())
        .await
}

#[tokio::test]
async fn invalid_ambiguous_and_missing_edits_leave_bytes_intact() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let executor = executor(&root);
    let path = root.join("text");
    let cases = [
        (
            b"one one".to_vec(),
            json!({"path":"text","old_string":"one","new_string":"two"}),
        ),
        (
            b"one".to_vec(),
            json!({"path":"text","old_string":"","new_string":"two"}),
        ),
        (
            b"one".to_vec(),
            json!({"path":"text","old_string":"one","new_string":"one"}),
        ),
        (
            b"  one".to_vec(),
            json!({"path":"text","old_string":"one  ","new_string":"two"}),
        ),
        (
            vec![0xff, b'x'],
            json!({"path":"text","old_string":"x","new_string":"two"}),
        ),
        (
            b"one".to_vec(),
            json!({"path":"text","old_string":"one","new_string":"two","extra":true}),
        ),
    ];
    for (source, input) in cases {
        fs::write(&path, &source).unwrap();
        assert!(matches!(
            edit(&executor, input).await,
            Err(ToolError::Failed(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), source);
    }
    assert!(
        edit(
            &executor,
            json!({"path":"missing","old_string":"one","new_string":"two"})
        )
        .await
        .is_err()
    );
    assert!(!root.join("missing").exists());
    fs::create_dir(root.join("dir")).unwrap();
    assert!(
        edit(
            &executor,
            json!({"path":"dir","old_string":"one","new_string":"two"})
        )
        .await
        .is_err()
    );
    let denied = MutationExecutor::new(
        &root,
        WriteScope::Disabled,
        Arc::new(WriteCoordinator::default()),
    )
    .unwrap();
    assert!(
        edit(
            &denied,
            json!({"path":"text","old_string":"one","new_string":"two"})
        )
        .await
        .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), b"one");
}

#[tokio::test]
async fn overlapping_exact_matches_are_rejected_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let executor = executor(&root);
    let path = root.join("text");
    for (source, old) in [
        ("item\nitem\nitem\n", "item\nitem\n"),
        ("banana", "ana"),
        ("AAAA", "AAA"),
        ("你你你", "你你"),
    ] {
        fs::write(&path, source).unwrap();
        let result = edit(
            &executor,
            json!({"path":"text","old_string":old,"new_string":"changed"}),
        )
        .await;
        assert!(
            matches!(result, Err(ToolError::Failed(ref message)) if message == "Edit exact match is not unique"),
            "source={source:?}, result={result:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), source.as_bytes());
    }

    // A self-overlapping pattern is valid when the source contains only one occurrence.
    fs::write(&path, "前AAA后").unwrap();
    let result = edit(
        &executor,
        json!({"path":"text","old_string":"AAA","new_string":"changed"}),
    )
    .await
    .unwrap();
    assert_eq!(result["matchedVia"], "exact");
    assert_eq!(fs::read_to_string(&path).unwrap(), "前changed后");
}

#[tokio::test]
async fn exact_edit_large_utf8_source_preserves_bytes_inode_and_mode() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let executor = executor(&root);
    let prefix = "unchanged configuration value: 零一二三四五六七八九\n".repeat(20_000);
    let path = root.join("text");
    fs::write(&path, format!("{prefix}target = old\ntrailer\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    }
    fs::hard_link(&path, root.join("alias")).unwrap();
    let before = File::from_std(fs::File::open(&path).unwrap())
        .metadata()
        .unwrap();
    assert_eq!(
        edit(
            &executor,
            json!({"path":"text","old_string":"target = old","new_string":"target = 新"})
        )
        .await
        .unwrap(),
        json!({"ok":true,"path":path,"replacements":1,"matchedVia":"exact","startLine":20_001,"endLine":20_001})
    );
    assert_eq!(
        fs::read(root.join("alias")).unwrap(),
        format!("{prefix}target = 新\ntrailer\n").as_bytes()
    );
    let after = File::from_std(fs::File::open(&path).unwrap())
        .metadata()
        .unwrap();
    assert_eq!(
        (before.dev(), before.ino(), before.permissions()),
        (after.dev(), after.ino(), after.permissions())
    );
}

#[tokio::test]
async fn fuzzy_edits_report_the_original_span_and_write_replacements_literally() {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let executor = executor(&root);
    let path = root.join("text");
    for (source, old, new, strategy, expected) in [
        (
            "prefix\n  target value  \ntrailer\n",
            "target value\n",
            "$& 新\n",
            "line-trimmed",
            "prefix\n$& 新\ntrailer\n",
        ),
        (
            "prefix\nlet  value =\t旧;\ntrailer\n",
            "let value = 旧;",
            "$& 新",
            "whitespace",
            "prefix\n$& 新\ntrailer\n",
        ),
        (
            "prefix\nliteral\\tvalue\ntrailer\n",
            "literal\tvalue",
            "$& 新",
            "escape",
            "prefix\n$& 新\ntrailer\n",
        ),
    ] {
        fs::write(&path, source).unwrap();
        assert_eq!(
            edit(
                &executor,
                json!({"path":"text","old_string":old,"new_string":new})
            )
            .await
            .unwrap(),
            json!({"ok":true,"path":path,"replacements":1,"matchedVia":strategy,"startLine":2,"endLine":2})
        );
        assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
    }
}

#[tokio::test]
async fn edit_preserves_crlf_line_endings_across_exact_fuzzy_short_and_multiline_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let executor = executor(&root);
    let path = root.join("script.ps1");

    // 1. Short multi-line LF edit (< 5 trimmed UTF-16 units) matches exactly on CRLF file.
    fs::write(&path, "a\r\nb\r\nc\r\n").unwrap();
    assert_eq!(
        edit(
            &executor,
            json!({"path":"script.ps1","old_string":"a\nb","new_string":"a\nB"})
        )
        .await
        .unwrap(),
        json!({"ok":true,"path":path,"replacements":1,"matchedVia":"exact","startLine":1,"endLine":2})
    );
    assert_eq!(fs::read(&path).unwrap(), b"a\r\nB\r\nc\r\n");

    // 2. Single-line exact edit expanding into multiple lines adopts CRLF (including on last line without trailing newline).
    fs::write(&path, "first\r\n你好").unwrap();
    assert_eq!(
        edit(
            &executor,
            json!({"path":"script.ps1","old_string":"你好","new_string":"你好\n世界"})
        )
        .await
        .unwrap(),
        json!({"ok":true,"path":path,"replacements":1,"matchedVia":"exact","startLine":2,"endLine":2})
    );
    assert_eq!(fs::read(&path).unwrap(), "first\r\n你好\r\n世界".as_bytes());

    // 3. Fuzzy single-line and multi-line edits preserve trailing \r\n and convert interior \n to \r\n.
    for (source, old, new, strategy, expected, start_line, end_line) in [
        (
            "prefix\r\n  target value  \r\ntrailer\r\n",
            "target value\n",
            "replaced\n",
            "line-trimmed",
            "prefix\r\nreplaced\r\ntrailer\r\n",
            2,
            2,
        ),
        (
            "prefix\r\n  let x = 1;\r\n  let y = 2;\r\ntrailer\r\n",
            "let x = 1;\nlet y = 2;",
            "  let x = 10;\n  let y = 20;",
            "line-trimmed",
            "prefix\r\n  let x = 10;\r\n  let y = 20;\r\ntrailer\r\n",
            2,
            3,
        ),
        (
            "prefix\r\nlet  value =\t旧;\r\ntrailer\r\n",
            "let value = 旧;",
            "let value = 新;",
            "whitespace",
            "prefix\r\nlet value = 新;\r\ntrailer\r\n",
            2,
            2,
        ),
        (
            "prefix\r\nliteral\\tvalue\r\ntrailer\r\n",
            "literal\tvalue",
            "new\nvalue",
            "escape",
            "prefix\r\nnew\r\nvalue\r\ntrailer\r\n",
            2,
            2,
        ),
    ] {
        fs::write(&path, source).unwrap();
        assert_eq!(
            edit(
                &executor,
                json!({"path":"script.ps1","old_string":old,"new_string":new})
            )
            .await
            .unwrap(),
            json!({"ok":true,"path":path,"replacements":1,"matchedVia":strategy,"startLine":start_line,"endLine":end_line})
        );
        assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
    }

    // 4. Mixed line-ending files leave untouched regions byte-for-byte intact.
    fs::write(&path, "crlf_top\r\nlf_a\nlf_b\ncrlf_bot\r\n").unwrap();
    edit(
        &executor,
        json!({"path":"script.ps1","old_string":"lf_a\nlf_b","new_string":"LF_A\nLF_B"}),
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        b"crlf_top\r\nLF_A\nLF_B\ncrlf_bot\r\n"
    );

    // 5. Explicit \r\n -> \n and \n -> \r\n conversions requested by caller are honored verbatim.
    fs::write(&path, "a\r\nb\r\n").unwrap();
    edit(
        &executor,
        json!({"path":"script.ps1","old_string":"a\r\nb","new_string":"a\nb"}),
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"a\nb\r\n");

    fs::write(&path, "top\r\na\nb\ntail\r\n").unwrap();
    edit(
        &executor,
        json!({"path":"script.ps1","old_string":"a\nb","new_string":"a\r\nb"}),
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"top\r\na\r\nb\ntail\r\n");

    // 6. Explicit CRLF old_string + CRLF new_string on fuzzy paths must not swallow trailing \r.
    for (source, old, new, strategy, expected, start_line, end_line) in [
        (
            "prefix\r\n  let x = 1;\r\n  let y = 2;\r\ntrailer\r\n",
            "let x = 1;\r\nlet y = 2;",
            "  let x = 10;\r\n  let y = 20;",
            "line-trimmed",
            "prefix\r\n  let x = 10;\r\n  let y = 20;\r\ntrailer\r\n",
            2,
            3,
        ),
        (
            "prefix\r\nlet  x = 1;\r\nlet  y = 2;\r\ntrailer\r\n",
            "let x = 1;\r\nlet y = 2;",
            "let x = 10;\r\nlet y = 20;",
            "whitespace",
            "prefix\r\nlet x = 10;\r\nlet y = 20;\r\ntrailer\r\n",
            2,
            3,
        ),
    ] {
        fs::write(&path, source).unwrap();
        assert_eq!(
            edit(
                &executor,
                json!({"path":"script.ps1","old_string":old,"new_string":new})
            )
            .await
            .unwrap(),
            json!({"ok":true,"path":path,"replacements":1,"matchedVia":strategy,"startLine":start_line,"endLine":end_line})
        );
        assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
    }

    // 7. LF old_string + explicit CRLF new_string across exact, whitespace, and escape paths.
    for (source, old, new, strategy, expected, start_line, end_line) in [
        (
            "a\r\nb\r\nc\r\n",
            "a\nb",
            "a\r\nB",
            "exact",
            "a\r\nB\r\nc\r\n",
            1,
            2,
        ),
        (
            "prefix\r\nlet  value =\t旧;\r\ntrailer\r\n",
            "let value = 旧;",
            "let value = 新;\r\nlet extra = 1;",
            "whitespace",
            "prefix\r\nlet value = 新;\r\nlet extra = 1;\r\ntrailer\r\n",
            2,
            2,
        ),
        (
            "prefix\r\nliteral\\tvalue\r\ntrailer\r\n",
            "literal\tvalue",
            "new\r\nvalue",
            "escape",
            "prefix\r\nnew\r\nvalue\r\ntrailer\r\n",
            2,
            2,
        ),
    ] {
        fs::write(&path, source).unwrap();
        assert_eq!(
            edit(
                &executor,
                json!({"path":"script.ps1","old_string":old,"new_string":new})
            )
            .await
            .unwrap(),
            json!({"ok":true,"path":path,"replacements":1,"matchedVia":strategy,"startLine":start_line,"endLine":end_line})
        );
        assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
    }

    // 8. Unterminated last line in a mixed-ending file follows its nearest preceding newline.
    fs::write(&path, "top\r\nmid\nlast").unwrap();
    edit(
        &executor,
        json!({"path":"script.ps1","old_string":"last","new_string":"last\nextra"}),
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"top\r\nmid\nlast\nextra");

    // 9. Escape strategy still matches escaped \r\n against CRLF source lines.
    fs::write(&path, "first\r\nsecond\r\n").unwrap();
    assert_eq!(
        edit(
            &executor,
            json!({"path":"script.ps1","old_string":r"first\r\nsecond","new_string":"updated"})
        )
        .await
        .unwrap(),
        json!({"ok":true,"path":path,"replacements":1,"matchedVia":"escape","startLine":1,"endLine":2})
    );
    assert_eq!(fs::read(&path).unwrap(), b"updated\r\n");
}
