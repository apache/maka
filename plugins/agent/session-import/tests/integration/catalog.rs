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

use futures_util::future::BoxFuture;
use maka_capabilities::filesystem::{ReadDirectory, ReadRoot, database};
use maka_session_import::{
    Error,
    access::ReadSource,
    catalog::{self, Format, Query},
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;

fn write(root: &Path, path: &str, bytes: &[u8], mtime: u64) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(
            std::fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_millis(mtime)),
        )
        .unwrap();
}
fn rollout(id: &str, cwd: Option<&str>, title: &str) -> Vec<u8> {
    format!(
        "{}\n{}\n",
        json!({"type":"session_meta","payload":{"id":id,"cwd":cwd,"source":"cli"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":title}})
    )
    .into_bytes()
}
fn query() -> Query {
    Query {
        cwd: None,
        text: String::new(),
        include_archived: false,
        limit: 20,
        cursor: None,
    }
}
fn owner() -> maka_capabilities::call::Scope {
    maka_capabilities::call::Issuer::default()
        .issue(
            maka_capabilities::call::Identity::Remote {
                request_id: uuid::Uuid::new_v4(),
            },
            CancellationToken::new(),
        )
        .unwrap()
}

#[tokio::test]
async fn catalog_paging_preserves_scope_archive_and_exact_wire_continuation() {
    let directory = tempfile::tempdir().unwrap();
    write(
        directory.path(),
        "sessions/2026/09/rollout-a.jsonl",
        &rollout("a", Some("/"), "Alpha"),
        10_000,
    );
    write(
        directory.path(),
        "sessions/2026/09/rollout-b.jsonl",
        &rollout("b", Some("C:\\Cafe\u{301}\\Repo\\"), "Beta"),
        20_000,
    );
    write(
        directory.path(),
        "archived_sessions/rollout-c.jsonl",
        &rollout("c", None, "Archived"),
        30_000,
    );
    let owner = owner();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let view = root.bind_scope(&owner);
    let first = catalog::list(
        &view,
        Format::Codex,
        Query {
            limit: 1,
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(first.entries[0].id, "b");
    let cursor = first.next.unwrap();
    assert!(
        catalog::list(
            &view,
            Format::Codex,
            Query {
                cursor: Some(cursor.clone()),
                text: "another query".into(),
                ..query()
            }
        )
        .await
        .is_err()
    );
    let second = catalog::list(
        &view,
        Format::Codex,
        Query {
            cursor: Some(cursor),
            limit: 1,
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(second.entries[0].id, "a");
    assert!(second.next.is_none());
    let archived = catalog::list(
        &view,
        Format::Codex,
        Query {
            include_archived: true,
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        archived
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["c", "b", "a"]
    );
    assert!(archived.entries[0].archived);
    let scoped = catalog::list(
        &view,
        Format::Codex,
        Query {
            cwd: Some("c:/CAFÉ/repo".into()),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(scoped.entries.len(), 1);
    assert_eq!(scoped.entries[0].id, "b");
    let root_scope = catalog::list(
        &view,
        Format::Codex,
        Query {
            cwd: Some("/".into()),
            include_archived: true,
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        root_scope
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["a"]
    );

    for (id, cwd) in [("d", "C:\\"), ("e", "C:")] {
        write(
            directory.path(),
            &format!("sessions/rollout-{id}.jsonl"),
            &rollout(id, Some(cwd), "Drive"),
            40_000,
        );
    }
    let drive_root = catalog::list(
        &view,
        Format::Codex,
        Query {
            cwd: Some("c:/".into()),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        drive_root
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["d"]
    );

    // A wire page may stop before its item limit. Its next key must refer to the
    // last delivered row, not the last scanned or the first undelivered row.
    let cwd = format!("/{}", "w".repeat(54_000));
    for index in 0..20 {
        let id = if index == 0 {
            format!("large-0-{}", "x".repeat(129))
        } else {
            format!("large-{index}")
        };
        write(
            directory.path(),
            &format!("sessions/rollout-{id}.jsonl"),
            &rollout(&id, Some(&cwd), "Large"),
            40_000 + index,
        );
    }
    let mut seen = BTreeSet::new();
    let mut cursor = None;
    loop {
        let page = catalog::list(
            &view,
            Format::Codex,
            Query {
                cursor,
                text: "Large".into(),
                limit: 100,
                ..query()
            },
        )
        .await
        .unwrap();
        assert!(serde_json::to_vec(&page).unwrap().len() <= 48 * 1024 || page.entries.len() == 1);
        assert!(!page.entries.is_empty());
        for entry in page.entries {
            assert_eq!(entry.cwd.as_deref(), Some(cwd.as_str()));
            assert!(seen.insert(entry.id));
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen.len(), 20);
    assert!(seen.contains(&format!("large-0-{}", "x".repeat(129))));
    owner.finish().await.unwrap();
}

#[tokio::test]
async fn claude_catalog_uses_bounded_real_cwd_even_when_the_first_record_is_partial() {
    let directory = tempfile::tempdir().unwrap();
    let row = format!(
        "{{\"type\":\"user\",\"sessionId\":\"aa-bb\",\"cwd\":\"/workspace/my-project\",\"message\":{{\"content\":\"{}\"}}}}\n",
        "x".repeat(600_000)
    );
    write(
        directory.path(),
        "projects/-workspace-my-project/aa-bb.jsonl",
        row.as_bytes(),
        10_000,
    );
    let nested = format!(
        "{{\"type\":\"user\",\"sessionId\":\"cc-dd\",\"nested\":{{\"cwd\":\"/workspace/my-project\"}},\"message\":{{\"content\":\"{}\"}}}}\n",
        "x".repeat(600_000)
    );
    write(
        directory.path(),
        "projects/-workspace-my-project/cc-dd.jsonl",
        nested.as_bytes(),
        20_000,
    );
    let owner = owner();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let view = root.bind_scope(&owner);
    let all = catalog::list(&view, Format::ClaudeCode, query())
        .await
        .unwrap();
    assert_eq!(all.entries.len(), 2);
    let scoped = catalog::list(
        &view,
        Format::ClaudeCode,
        Query {
            cwd: Some("/workspace/my-project".into()),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(scoped.entries.len(), 1);
    assert_eq!(scoped.entries[0].id, "aa-bb");
    assert_eq!(scoped.entries[0].title, "aa-bb");
    let ambiguous = catalog::list(
        &view,
        Format::ClaudeCode,
        Query {
            cwd: Some("/workspace/my/project".into()),
            ..query()
        },
    )
    .await
    .unwrap();
    assert!(ambiguous.entries.is_empty());
    owner.finish().await.unwrap();
}

#[tokio::test]
async fn catalog_titles_follow_import_filtering_without_hiding_user_tag_mentions() {
    let directory = tempfile::tempdir().unwrap();
    let instructions = "<maka_system_instructions>\nCaptured guidance\n</maka_system_instructions>";
    let request = "Explain <maka_system_instructions> without treating it as setup.";
    let codex = format!(
        "{}\n{}\n{}\n",
        json!({"type":"session_meta","payload":{"id":"a","source":"cli"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":instructions}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":request}}),
    );
    write(
        directory.path(),
        "sessions/rollout-a.jsonl",
        codex.as_bytes(),
        10_000,
    );
    let claude = format!(
        "{}\n{}\n{}\n{}\n",
        json!({"type":"user","sessionId":"aa-aa","message":{"content":[{"type":"text","text":instructions}]}}),
        json!({"type":"assistant","sessionId":"aa-bb","message":{"content":"Hidden readiness acknowledgement"}}),
        json!({"type":"user","sessionId":"aa-bb","message":{"content":request}}),
        json!({"type":"last-prompt","sessionId":"aa-bb","lastPrompt":instructions}),
    );
    write(
        directory.path(),
        "projects/workspace/aa-bb.jsonl",
        claude.as_bytes(),
        10_000,
    );
    let owner = owner();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let view = root.bind_scope(&owner);
    for format in [Format::Codex, Format::ClaudeCode] {
        let result = catalog::list(&view, format, query()).await.unwrap();
        assert_eq!(result.entries.len(), 1);
        assert_eq!(result.entries[0].title, request);
    }
    owner.finish().await.unwrap();
}

struct MockCodexDbSource {
    view: ReadDirectory,
    rows: Vec<Vec<database::Cell>>,
}

impl ReadSource for MockCodexDbSource {
    fn open_file(
        &self,
        _path: String,
    ) -> BoxFuture<'_, Result<maka_capabilities::filesystem::PinnedFile, Error>> {
        Box::pin(async { Err(Error::Invalid("unexpected file read")) })
    }
    fn directory(&self, _path: String) -> BoxFuture<'_, Result<ReadDirectory, Error>> {
        Box::pin(async { Ok(self.view.clone()) })
    }
    fn query_database(
        &self,
        input: database::Read,
    ) -> BoxFuture<'_, Result<Vec<database::Table>, database::Error>> {
        let rows = self.rows.clone();
        Box::pin(async move {
            let sql = input
                .queries
                .first()
                .map(|q| q.sql.as_str())
                .unwrap_or_default();
            if sql.starts_with("PRAGMA table_info(threads)") {
                let cols = [
                    "id",
                    "rollout_path",
                    "cwd",
                    "title",
                    "updated_at",
                    "archived",
                    "source",
                ];
                return Ok(vec![database::Table {
                    columns: vec!["name".into()],
                    rows: cols
                        .into_iter()
                        .map(|name| vec![database::Cell::Text(name.into())])
                        .collect(),
                }]);
            }
            Ok(vec![database::Table {
                columns: vec![
                    "id".into(),
                    "rollout_path".into(),
                    "cwd".into(),
                    "name".into(),
                    "title".into(),
                    "preview".into(),
                    "first_user_message".into(),
                    "created_at_ms".into(),
                    "created_at".into(),
                    "updated_at_ms".into(),
                    "updated_at".into(),
                    "archived".into(),
                    "source".into(),
                ],
                rows,
            }])
        })
    }
}

#[tokio::test]
async fn codex_catalog_discovers_zst_rollouts_via_sqlite_and_filesystem() {
    let directory = tempfile::tempdir().unwrap();
    let root_path = directory.path().canonicalize().unwrap();

    // Write dummy state_5.sqlite marker so catalog::codex chooses database path.
    write(directory.path(), "state_5.sqlite", b"sqlite", 5_000);

    let zst_a = zstd::bulk::compress(&rollout("aaa", Some("/work/a"), "Compressed A"), 3).unwrap();
    let zst_b = zstd::bulk::compress(&rollout("bbb", Some("/work/b"), "Compressed B"), 3).unwrap();
    write(
        directory.path(),
        "sessions/2026/12/rollout-2026-12-01-aaa.jsonl.zst",
        &zst_a,
        10_000,
    );
    write(
        directory.path(),
        "sessions/2026/12/rollout-2026-12-02-bbb.jsonl.zst",
        &zst_b,
        20_000,
    );
    // Corrupt .jsonl.zst and non-zstd-magic .jsonl.zst should be skipped cleanly during filesystem scan.
    write(
        directory.path(),
        "sessions/2026/12/rollout-2026-12-03-bad.jsonl.zst",
        b"\x28\xb5\x2f\xfdcorrupt",
        30_000,
    );
    write(
        directory.path(),
        "sessions/2026/12/rollout-2026-12-04-plain.jsonl.zst",
        &rollout("plain", Some("/work/plain"), "Plain masquerading as zst"),
        31_000,
    );
    // Large > 512 KiB compressed `.jsonl.zst` exercises bounded partial-window decompression in summary::read.
    let mut big_raw = rollout("ccc", Some("/work/c"), "Large compressed C");
    let mut seed = 0xfeed_face_cafe_beefu64;
    let mut filler = String::with_capacity(900 * 1024);
    for _ in 0..(900 * 1024) {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let ch = b'!' + ((seed >> 56) as u8 % 93);
        let ch = if ch == b'"' || ch == b'\\' { b'x' } else { ch };
        filler.push(ch as char);
    }
    big_raw.extend_from_slice(
        format!(
            "{}\n",
            json!({"type":"event_msg","payload":{"type":"agent_message","message":filler}})
        )
        .as_bytes(),
    );
    let zst_c = zstd::bulk::compress(&big_raw, 1).unwrap();
    assert!(
        zst_c.len() > 512 * 1024,
        "fixture must exceed 512 KiB summary window"
    );
    write(
        directory.path(),
        "sessions/2026/12/rollout-2026-12-05-ccc.jsonl.zst",
        &zst_c,
        25_000,
    );

    let owner = owner();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let view = root.bind_scope(&owner);

    // 1. Filesystem fallback discovers `.jsonl.zst` (including >512 KiB partial window) and skips corrupt/non-zstd files.
    let fs_page = catalog::list(&view, Format::Codex, query()).await.unwrap();
    assert_eq!(fs_page.entries.len(), 3);
    assert_eq!(fs_page.entries[0].id, "ccc");
    assert_eq!(fs_page.entries[0].title, "Large compressed C");
    assert_eq!(fs_page.entries[1].id, "bbb");
    assert_eq!(fs_page.entries[1].title, "Compressed B");
    assert_eq!(
        fs_page.entries[1].path,
        "sessions/2026/12/rollout-2026-12-02-bbb.jsonl.zst"
    );
    assert_eq!(fs_page.entries[2].id, "aaa");
    assert_eq!(fs_page.entries[2].title, "Compressed A");

    // 2. Database-backed catalog resolves `.jsonl` DB paths to `.jsonl.zst` on disk
    // and accepts `.jsonl.zst` DB paths directly.
    let db_path_a = root_path
        .join("sessions/2026/12/rollout-2026-12-01-aaa.jsonl")
        .to_string_lossy()
        .into_owned();
    let db_path_b = root_path
        .join("sessions/2026/12/rollout-2026-12-02-bbb.jsonl.zst")
        .to_string_lossy()
        .into_owned();
    let row = |id: &str, rollout_path: String, title: &str, updated_at: i64| {
        vec![
            database::Cell::Text(id.into()),
            database::Cell::Text(rollout_path),
            database::Cell::Text("/work".into()),
            database::Cell::Null,
            database::Cell::Text(title.into()),
            database::Cell::Null,
            database::Cell::Null,
            database::Cell::Null,
            database::Cell::Null,
            database::Cell::Null,
            database::Cell::Integer(updated_at),
            database::Cell::Integer(0),
            database::Cell::Text("vscode".into()),
        ]
    };
    let db_source = MockCodexDbSource {
        view: view.clone(),
        rows: vec![
            row("aaa", db_path_a, "Compressed A", 1_790_000_001),
            row("bbb", db_path_b, "Compressed B", 1_790_000_002),
        ],
    };
    let db_page = catalog::codex(
        &db_source,
        root_path.to_string_lossy().into_owned(),
        query(),
    )
    .await
    .unwrap();
    assert_eq!(db_page.entries.len(), 2);
    assert_eq!(db_page.entries[0].id, "bbb");
    assert_eq!(
        db_page.entries[0].path,
        "sessions/2026/12/rollout-2026-12-02-bbb.jsonl.zst"
    );
    assert_eq!(db_page.entries[1].id, "aaa");
    assert_eq!(
        db_page.entries[1].path,
        "sessions/2026/12/rollout-2026-12-01-aaa.jsonl.zst"
    );

    owner.finish().await.unwrap();
}
