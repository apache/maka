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
    source,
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

struct SqliteCodexDbSource {
    view: ReadDirectory,
}

impl ReadSource for SqliteCodexDbSource {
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
        Box::pin(async move {
            input.validate()?;
            let cancel = CancellationToken::new();
            let stop = CancellationToken::new();
            database::query::read(Path::new(&input.path), input.queries, &cancel, &stop)
        })
    }
}

fn write_codex_state_db(path: &Path, queries: &[database::Query]) {
    database::query::execute_fixture(path, queries).unwrap();
}

/// The title that the preview offers, which has to be the same in both readers.
async fn imported_title(
    views: &SqliteCodexDbSource,
    location: source::Location,
    session_id: &str,
    path: &str,
) -> String {
    let source = source::Source {
        id: uuid::Uuid::nil(),
        name: "Source".into(),
        location,
    };
    let selection = source::Selection {
        source_id: source.id,
        source_revision: 0,
        session_id: session_id.into(),
        path: path.into(),
    };
    let mut sink = CountSink::default();
    let exact = source
        .read_exact(views, &selection, &mut sink)
        .await
        .unwrap();
    let plain = source.read(views, &selection).await.unwrap();
    assert_eq!(exact.title, plain.title);
    exact.title
}

#[tokio::test]
async fn codex_import_keeps_the_name_of_a_chat_but_not_a_title_codex_made() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner();
    let view = ReadRoot::open(directory.path())
        .await
        .unwrap()
        .bind_scope(&owner);
    let root = directory.path().canonicalize().unwrap();
    let location = || source::Location::Codex {
        root: root.to_str().unwrap().into(),
    };
    // The user took back the first prompt, so the next one is the first that the chat has.
    let prompt =
        |text: &str| json!({"type":"event_msg","payload":{"type":"user_message","message":text}});
    let rows = [
        json!({"type":"session_meta","payload":{"id":"chat","cwd":"/work","source":"cli"}}),
        prompt("Old prompt"),
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}}),
        prompt("New prompt"),
    ];
    let path = "sessions/2026/12/rollout-2026-12-01T00-00-00-chat.jsonl";
    let bytes: String = rows.iter().map(|row| format!("{row}\n")).collect();
    write(&root, path, bytes.as_bytes(), 1_000);
    let views = SqliteCodexDbSource { view };
    let database = root.join("state_5.sqlite");

    // (history mode, name, title) as Codex stores them, and the title of the import.
    for (mode, name, title, expected) in [
        (
            "paginated",
            Some("Tax  rounding"),
            "Old prompt",
            "Tax rounding",
        ),
        ("paginated", None, "Old prompt", "New prompt"),
        // Codex shows the title of a paginated chat nowhere, so it isn't a name.
        ("paginated", None, "Search text", "New prompt"),
        ("legacy", None, "Tax rounding", "Tax rounding"),
        ("legacy", None, "Old prompt", "New prompt"),
        (
            "legacy",
            Some("Imported session"),
            "Old prompt",
            "New prompt",
        ),
    ] {
        let _ = std::fs::remove_file(&database);
        let text = |text: &str| database::Cell::Text(text.into());
        write_codex_state_db(
            &database,
            &[
                database::Query {
                    sql: "CREATE TABLE threads (id TEXT, rollout_path TEXT, name TEXT, title TEXT, first_user_message TEXT, history_mode TEXT)".into(),
                    parameters: vec![],
                },
                database::Query {
                    sql: "INSERT INTO threads VALUES ('other', '', 'Other chat', '', '', 'paginated'), ('chat', ?1, ?2, ?3, 'Old prompt', ?4)".into(),
                    parameters: vec![
                        text(root.join(path).to_str().unwrap()),
                        name.map_or(database::Cell::Null, text),
                        text(title),
                        text(mode),
                    ],
                },
            ],
        );
        assert_eq!(
            imported_title(&views, location(), "chat", path).await,
            expected,
            "{mode} {name:?} {title}"
        );
    }

    // Without a usable database the list may still show the old prompt.
    for bytes in [None, Some(b"not a database")] {
        std::fs::remove_file(&database).unwrap_or_default();
        if let Some(bytes) = bytes {
            std::fs::write(&database, bytes).unwrap();
        }
        let page = catalog::codex(&views, root.to_str().unwrap().into(), query())
            .await
            .unwrap();
        assert_eq!(page.entries[0].title, "Old prompt");
        assert_eq!(
            imported_title(&views, location(), "chat", path).await,
            "New prompt"
        );
    }
    owner.finish().await.unwrap();
}

#[tokio::test]
async fn claude_import_finds_a_custom_title_that_the_list_did_not_read() {
    let directory = tempfile::tempdir().unwrap();
    let owner = owner();
    let view = ReadRoot::open(directory.path())
        .await
        .unwrap()
        .bind_scope(&owner);
    let root = directory.path().canonicalize().unwrap();
    let prompt = |number: usize, text: &str| json!({"type":"user","uuid":format!("u{number}"),"sessionId":"aa-bb","cwd":"/work","message":{"role":"user","content":text}});
    let filler = "x".repeat(300 * 1024);
    let rows = [
        prompt(1, "First prompt"),
        prompt(2, &filler),
        json!({"type":"custom-title","sessionId":"aa-bb","customTitle":"Tax rounding"}),
        prompt(3, &filler),
        prompt(4, "Last prompt"),
    ];
    let path = "projects/work/aa-bb.jsonl";
    let bytes: String = rows.iter().map(|row| format!("{row}\n")).collect();
    write(&root, path, bytes.as_bytes(), 1_000);
    let views = SqliteCodexDbSource { view };
    let page = catalog::list(&views.view, catalog::Format::ClaudeCode, query())
        .await
        .unwrap();
    assert_eq!(page.entries[0].title, "First prompt");
    let location = source::Location::ClaudeCode {
        root: root.to_str().unwrap().into(),
    };
    assert_eq!(
        imported_title(&views, location, "aa-bb", path).await,
        "Tax rounding"
    );
    owner.finish().await.unwrap();
}

#[tokio::test]
async fn codex_catalog_discovers_zst_rollouts_via_sqlite_and_filesystem() {
    let directory = tempfile::tempdir().unwrap();
    let root_path = directory.path().canonicalize().unwrap();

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

    // 2. Database-backed catalog against an older 7-column schema (omitting `name`,
    // `preview`, `first_user_message`, `created_at*`, `updated_at_ms`) resolves `.jsonl`
    // DB paths to `.jsonl.zst` on disk and accepts `.jsonl.zst` DB paths directly.
    let db_path_a = root_path
        .join("sessions/2026/12/rollout-2026-12-01-aaa.jsonl")
        .to_string_lossy()
        .into_owned();
    let db_path_b = root_path
        .join("sessions/2026/12/rollout-2026-12-02-bbb.jsonl.zst")
        .to_string_lossy()
        .into_owned();
    let insert_legacy_row = |id: &str, rollout_path: String, title: &str, updated_at: i64| {
        database::Query {
            sql: "INSERT INTO threads (id, rollout_path, cwd, title, updated_at, archived, source) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)".into(),
            parameters: vec![
                database::Cell::Text(id.into()),
                database::Cell::Text(rollout_path),
                database::Cell::Text("/work".into()),
                database::Cell::Text(title.into()),
                database::Cell::Integer(updated_at),
                database::Cell::Integer(0),
                database::Cell::Text("vscode".into()),
            ],
        }
    };
    write_codex_state_db(
        &root_path.join("state_5.sqlite"),
        &[
            database::Query {
                sql: "CREATE TABLE threads (id TEXT NOT NULL, rollout_path TEXT NOT NULL, cwd TEXT, title TEXT, updated_at INTEGER, archived INTEGER, source TEXT)".into(),
                parameters: vec![],
            },
            insert_legacy_row("aaa", db_path_a, "Compressed A", 1_790_000_001),
            insert_legacy_row("bbb", db_path_b, "Compressed B", 1_790_000_002),
        ],
    );
    let db_source = SqliteCodexDbSource { view: view.clone() };
    let db_page = catalog::codex(
        &db_source,
        root_path.to_string_lossy().into_owned(),
        query(),
    )
    .await
    .unwrap();
    assert_eq!(db_page.entries.len(), 2);
    assert_eq!(db_page.entries[0].id, "bbb");
    assert_eq!(db_page.entries[0].title, "Compressed B");
    assert_eq!(
        db_page.entries[0].path,
        "sessions/2026/12/rollout-2026-12-02-bbb.jsonl.zst"
    );
    assert_eq!(db_page.entries[1].id, "aaa");
    assert_eq!(db_page.entries[1].title, "Compressed A");
    assert_eq!(
        db_page.entries[1].path,
        "sessions/2026/12/rollout-2026-12-01-aaa.jsonl.zst"
    );

    owner.finish().await.unwrap();
}

struct MockDesktopSource {
    view: ReadDirectory,
}

impl ReadSource for MockDesktopSource {
    fn open_file(
        &self,
        _path: String,
    ) -> BoxFuture<'_, Result<maka_capabilities::filesystem::PinnedFile, Error>> {
        Box::pin(async { Err(Error::Invalid("unexpected open_file")) })
    }

    fn directory(&self, _path: String) -> BoxFuture<'_, Result<ReadDirectory, Error>> {
        let view = self.view.clone();
        Box::pin(async move { Ok(view) })
    }

    fn query_database(
        &self,
        _input: database::Read,
    ) -> BoxFuture<'_, Result<Vec<database::Table>, database::Error>> {
        Box::pin(async { Err(database::Error::Denied) })
    }
}

#[derive(Default)]
struct CountSink {
    messages: usize,
}

impl maka_session_import::ExactSink for CountSink {
    fn record(
        &mut self,
        record: maka_session_import::ExactRecord,
    ) -> BoxFuture<'_, Result<(), Error>> {
        self.messages += record.messages.len();
        Box::pin(async { Ok(()) })
    }
}

fn claude_desktop_transcript(session_id: &str, cwd: &str, user_text: &str) -> Vec<u8> {
    format!(
        "{}\n{}\n",
        json!({
            "type": "user",
            "sessionId": session_id,
            "uuid": "u-1",
            "cwd": cwd,
            "timestamp": "2026-12-23T03:00:00Z",
            "message": {"role": "user", "content": user_text}
        }),
        json!({
            "type": "assistant",
            "sessionId": session_id,
            "uuid": "a-1",
            "parentUuid": "u-1",
            "timestamp": "2026-12-23T03:00:05Z",
            "message": {"id": "msg-1", "role": "assistant", "content": [{"type": "text", "text": "Done."}]}
        }),
    )
    .into_bytes()
}

#[tokio::test]
async fn claude_desktop_catalog_discovers_local_agent_mode_sessions_and_applies_metadata() {
    let directory = tempfile::tempdir().unwrap();
    let profile = "local-agent-mode-sessions/org-1/00000000";

    // Session 1: active, with userSelectedFolders, plus stale previous JSONL, audit.jsonl, and subagent sidechain.
    let cli_1 = "aa111111-1111-4111-8111-111111111111";
    let stale_1 = "bb222222-2222-4222-8222-222222222222";
    write(
        directory.path(),
        &format!("{profile}/local_8a020e9a-9140-4083-ab8e-15578ecc8486.json"),
        serde_json::to_vec(&json!({
            "sessionId": "local_8a020e9a-9140-4083-ab8e-15578ecc8486",
            "cliSessionId": cli_1,
            "title": "Workspace workhub notes",
            "cwd": "/Users/dev/Library/Application Support/Claude/local-agent-mode-sessions/org-1/00000000/8a020e9a/outputs",
            "userSelectedFolders": ["/workspace/baka"],
            "isArchived": false,
            "lastActivityAt": 20_000
        }))
        .unwrap()
        .as_slice(),
        20_000,
    );
    write(
        directory.path(),
        &format!("{profile}/8a020e9a/.claude/projects/session/{cli_1}.jsonl"),
        &claude_desktop_transcript(
            cli_1,
            "/Users/dev/Library/Application Support/Claude/local-agent-mode-sessions/org-1/00000000/8a020e9a/host-cwd",
            "Raw first prompt",
        ),
        20_000,
    );
    write(
        directory.path(),
        &format!("{profile}/8a020e9a/.claude/projects/session/{stale_1}.jsonl"),
        &claude_desktop_transcript(stale_1, "/workspace/baka", "Stale previous session"),
        25_000,
    );
    write(
        directory.path(),
        &format!("{profile}/8a020e9a/audit.jsonl"),
        b"{\"type\":\"audit\",\"sessionId\":\"audit\"}\n",
        25_000,
    );
    write(
        directory.path(),
        &format!("{profile}/8a020e9a/.claude/projects/session/{cli_1}/subagents/agent-1.jsonl"),
        &claude_desktop_transcript(cli_1, "/workspace/baka", "Subagent"),
        25_000,
    );

    // Session 2: active, no userSelectedFolders (internal host-cwd should be cleared to None).
    let cli_2 = "cc333333-3333-4333-8333-333333333333";
    write(
        directory.path(),
        &format!("{profile}/local_c5c114f6-5f8a-4d17-8897-d23a54a05554.json"),
        serde_json::to_vec(&json!({
            "sessionId": "local_c5c114f6-5f8a-4d17-8897-d23a54a05554",
            "cliSessionId": cli_2,
            "title": "PR architecture walkthrough",
            "cwd": "C:\\Users\\dev\\AppData\\Local\\Claude-3p\\local-agent-mode-sessions\\org-1\\00000000\\c5c114f6\\outputs",
            "userSelectedFolders": [],
            "isArchived": false,
            "lastActivityAt": 30_000
        }))
        .unwrap()
        .as_slice(),
        30_000,
    );
    write(
        directory.path(),
        &format!("{profile}/c5c114f6/.claude/projects/session/{cli_2}.jsonl"),
        &claude_desktop_transcript(
            cli_2,
            "C:\\Users\\dev\\AppData\\Local\\Claude-3p\\local-agent-mode-sessions\\org-1\\00000000\\c5c114f6\\host-cwd",
            "Walk through PR",
        ),
        30_000,
    );

    // Session 3: archived session.
    let cli_3 = "dd444444-4444-4444-8444-444444444444";
    write(
        directory.path(),
        &format!("{profile}/local_f34a12f7-88a9-4910-91f9-eaa299450700.json"),
        serde_json::to_vec(&json!({
            "sessionId": "local_f34a12f7-88a9-4910-91f9-eaa299450700",
            "cliSessionId": cli_3,
            "title": "Archived chat",
            "userSelectedFolders": ["/workspace/old"],
            "isArchived": true,
            "lastActivityAt": 40_000
        }))
        .unwrap()
        .as_slice(),
        40_000,
    );
    write(
        directory.path(),
        &format!("{profile}/f34a12f7/.claude/projects/session/{cli_3}.jsonl"),
        &claude_desktop_transcript(cli_3, "/workspace/old", "Old chat"),
        40_000,
    );

    let owner = owner();
    // 1. Scanning parent root (containing `local-agent-mode-sessions/`) works.
    let parent_root = ReadRoot::open(directory.path()).await.unwrap();
    let parent_view = parent_root.bind_scope(&owner);
    let page = catalog::list(&parent_view, Format::ClaudeCode, query())
        .await
        .unwrap();
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].id, cli_2);
    assert_eq!(page.entries[0].title, "PR architecture walkthrough");
    assert_eq!(page.entries[0].cwd, None);
    assert!(!page.entries[0].archived);
    assert_eq!(page.entries[1].id, cli_1);
    assert_eq!(page.entries[1].title, "Workspace workhub notes");
    assert_eq!(page.entries[1].cwd.as_deref(), Some("/workspace/baka"));

    // 2. Scanning `local-agent-mode-sessions` directly works, respects `include_archived`, cwd filter, and pagination.
    let direct_path = directory.path().join("local-agent-mode-sessions");
    let direct_root = ReadRoot::open(&direct_path).await.unwrap();
    let direct_view = direct_root.bind_scope(&owner);

    let with_archived = catalog::list(
        &direct_view,
        Format::ClaudeCode,
        Query {
            include_archived: true,
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        with_archived
            .entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry.archived))
            .collect::<Vec<_>>(),
        vec![(cli_3, true), (cli_2, false), (cli_1, false)]
    );

    let scoped = catalog::list(
        &direct_view,
        Format::ClaudeCode,
        Query {
            cwd: Some("/workspace/baka".into()),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(scoped.entries.len(), 1);
    assert_eq!(scoped.entries[0].id, cli_1);

    let page_1 = catalog::list(
        &direct_view,
        Format::ClaudeCode,
        Query {
            limit: 1,
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(page_1.entries.len(), 1);
    assert_eq!(page_1.entries[0].id, cli_2);
    let page_2 = catalog::list(
        &direct_view,
        Format::ClaudeCode,
        Query {
            limit: 1,
            cursor: page_1.next,
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(page_2.entries.len(), 1);
    assert_eq!(page_2.entries[0].id, cli_1);
    assert!(page_2.next.is_none());

    // 3. `Source::read_exact` and `Source::read` apply Claude Desktop title & cwd metadata.
    let source_id = uuid::Uuid::new_v4();
    let source = maka_session_import::source::Source {
        id: source_id,
        name: "Claude Desktop".into(),
        location: maka_session_import::source::Location::ClaudeCode {
            root: direct_path.to_string_lossy().into_owned(),
        },
    };
    let mock_source = MockDesktopSource {
        view: direct_view.clone(),
    };
    let mut sink = CountSink::default();
    let exact_1 = source
        .read_exact(
            &mock_source,
            &maka_session_import::source::Selection {
                source_id,
                source_revision: 1,
                session_id: cli_1.into(),
                path: page_2.entries[0].path.clone(),
            },
            &mut sink,
        )
        .await
        .unwrap();
    assert_eq!(exact_1.title, "Workspace workhub notes");
    assert_eq!(exact_1.cwd.as_deref(), Some("/workspace/baka"));
    assert_eq!(sink.messages, 2);

    let exact_2 = source
        .read_exact(
            &mock_source,
            &maka_session_import::source::Selection {
                source_id,
                source_revision: 1,
                session_id: cli_2.into(),
                path: page_1.entries[0].path.clone(),
            },
            &mut CountSink::default(),
        )
        .await
        .unwrap();
    assert_eq!(exact_2.title, "PR architecture walkthrough");
    assert_eq!(exact_2.cwd, None);

    let legacy_1 = source
        .read(
            &mock_source,
            &maka_session_import::source::Selection {
                source_id,
                source_revision: 1,
                session_id: cli_1.into(),
                path: page_2.entries[0].path.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(legacy_1.title, "Workspace workhub notes");
    assert_eq!(legacy_1.cwd.as_deref(), Some("/workspace/baka"));

    // 4. Edge cases: explicit null fields, non-`session` project directory, forked parent rows,
    // corrupt JSON, oversized (>1 MiB) metadata, and hybrid root with both `projects/` and `local-agent-mode-sessions/`.
    let cli_4 = "ee555555-5555-4555-8555-555555555555";
    write(
        directory.path(),
        &format!("{profile}/local_11112222-3333-4444-8555-666677778888.json"),
        serde_json::to_vec(&json!({
            "sessionId": "local_11112222-3333-4444-8555-666677778888",
            "cliSessionId": cli_4,
            "title": "Forked custom project",
            "cwd": null,
            "userSelectedFolders": null,
            "isArchived": null,
            "lastActivityAt": "2026-12-23T03:05:00Z"
        }))
        .unwrap()
        .as_slice(),
        50_000,
    );
    let forked = format!(
        "{}\n{}\n",
        json!({
            "type": "user",
            "sessionId": "parent-0000",
            "uuid": "p-1",
            "cwd": "/Users/dev/Library/Application Support/Claude/local-agent-mode-sessions/org-1/00000000/11112222/host-cwd",
            "timestamp": "2026-12-23T03:04:00Z",
            "message": {"role": "user", "content": "Parent turn"}
        }),
        json!({
            "type": "user",
            "sessionId": cli_4,
            "uuid": "u-4",
            "parentUuid": "p-1",
            "cwd": "/Users/dev/Library/Application Support/Claude/local-agent-mode-sessions/org-1/00000000/11112222/host-cwd",
            "timestamp": "2026-12-23T03:05:00Z",
            "message": {"role": "user", "content": "Child turn"}
        }),
    );
    write(
        directory.path(),
        &format!(
            "{profile}/11112222-3333-4444-8555-666677778888/.claude/projects/custom-dir/{cli_4}.jsonl"
        ),
        forked.as_bytes(),
        50_000,
    );
    write(
        directory.path(),
        &format!("{profile}/local_bad00000-0000-4000-8000-000000000000.json"),
        b"{not-valid-json",
        60_000,
    );
    let oversized = format!(
        "{{\"cliSessionId\":\"ff666666-6666-4666-8666-666666666666\",\"pad\":\"{}\"}}",
        "x".repeat(1_100_000)
    );
    write(
        directory.path(),
        &format!("{profile}/local_big00000-0000-4000-8000-000000000000.json"),
        oversized.as_bytes(),
        60_000,
    );
    // Also add a standard Claude CLI session under `projects/` in the same parent root.
    let cli_std = "ff777777-7777-4777-8777-777777777777";
    write(
        directory.path(),
        &format!("projects/-workspace-cli/{cli_std}.jsonl"),
        &claude_desktop_transcript(cli_std, "/workspace/cli", "Standard CLI session"),
        55_000,
    );

    let hybrid = catalog::list(&parent_view, Format::ClaudeCode, query())
        .await
        .unwrap();
    assert_eq!(
        hybrid
            .entries
            .iter()
            .map(|entry| (
                entry.id.as_str(),
                entry.title.as_str(),
                entry.cwd.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![
            (cli_std, "Standard CLI session", Some("/workspace/cli")),
            (cli_4, "Forked custom project", None),
            (cli_2, "PR architecture walkthrough", None),
            (cli_1, "Workspace workhub notes", Some("/workspace/baka")),
        ]
    );

    // Deleting local_*.json still clears internal desktop host-cwd on read_exact.
    std::fs::remove_file(directory.path().join(format!(
        "{profile}/local_c5c114f6-5f8a-4d17-8897-d23a54a05554.json"
    )))
    .unwrap();
    let exact_without_meta = source
        .read_exact(
            &mock_source,
            &maka_session_import::source::Selection {
                source_id,
                source_revision: 1,
                session_id: cli_2.into(),
                path: page_1.entries[0].path.clone(),
            },
            &mut CountSink::default(),
        )
        .await
        .unwrap();
    assert_eq!(exact_without_meta.cwd, None);

    // 5. Top-level scan_root surfaces access errors on direct roots and does not fall back to
    // scanning parent directories when `local-agent-mode-sessions` itself is rejected.
    let denied_parent_dir = tempfile::tempdir().unwrap();
    let denied_desktop_dir = denied_parent_dir.path().join("local-agent-mode-sessions");
    std::fs::create_dir_all(&denied_desktop_dir).unwrap();
    let denied_desktop_dir = denied_desktop_dir.canonicalize().unwrap();
    let decoy_cli = "aa999999-9999-4999-8999-999999999999";
    write(
        denied_parent_dir.path(),
        "decoy-org/00000000/local_99999999-9999-4999-8999-999999999999.json",
        serde_json::to_vec(&json!({
            "sessionId": "local_99999999-9999-4999-8999-999999999999",
            "cliSessionId": decoy_cli,
            "title": "Should not be scanned via fallback",
            "isArchived": false
        }))
        .unwrap()
        .as_slice(),
        70_000,
    );
    write(
        denied_parent_dir.path(),
        &format!("decoy-org/00000000/99999999/.claude/projects/session/{decoy_cli}.jsonl"),
        &claude_desktop_transcript(decoy_cli, "/workspace/decoy", "Decoy"),
        70_000,
    );

    let denied_desktop_policy = std::sync::Arc::new(
        maka_sandbox::filesystem::Policy {
            default: maka_sandbox::filesystem::Access::Read,
            rules: vec![maka_sandbox::filesystem::Rule::subtree(
                maka_sandbox::policy_path_from_resolved(&denied_desktop_dir).unwrap(),
                maka_sandbox::filesystem::Access::Deny,
            )],
            deny_globs: vec![],
        }
        .compile()
        .unwrap(),
    );
    let restricted_parent = ReadRoot::open(denied_parent_dir.path())
        .await
        .unwrap()
        .restrict(denied_desktop_policy.clone())
        .unwrap();
    let restricted_parent_view = restricted_parent.bind_scope(&owner);
    assert!(
        catalog::list(&restricted_parent_view, Format::ClaudeCode, query())
            .await
            .is_err(),
        "rejected local-agent-mode-sessions must return Err instead of falling back to parent"
    );

    let restricted_direct = ReadRoot::open(&denied_desktop_dir)
        .await
        .unwrap()
        .restrict(denied_desktop_policy)
        .unwrap();
    let restricted_direct_view = restricted_direct.bind_scope(&owner);
    assert!(
        catalog::list(&restricted_direct_view, Format::ClaudeCode, query())
            .await
            .is_err(),
        "rejected direct local-agent-mode-sessions root must return Err"
    );

    owner.finish().await.unwrap();
}

#[tokio::test]
async fn codex_catalog_skips_imported_session_placeholder_title_and_keeps_forked_rollouts() {
    let directory = tempfile::tempdir().unwrap();
    let root_path = directory.path().canonicalize().unwrap();

    write(
        directory.path(),
        "sessions/2026/08/rollout-2026-08-19-old1.jsonl",
        &rollout("old1", Some("/work/sssa-guardrail"), "Filesystem rollout 1"),
        10_000,
    );
    write(
        directory.path(),
        "sessions/2026/08/rollout-2026-08-19-old2.jsonl",
        &rollout("old2", Some("/work/sssa-guardrail"), "Filesystem rollout 2"),
        20_000,
    );

    // Full 13-column schema including `preview` and `first_user_message`.
    let insert_full_row = |parameters: Vec<database::Cell>| {
        database::Query {
        sql: "INSERT INTO threads (id, rollout_path, cwd, name, title, preview, first_user_message, created_at_ms, created_at, updated_at_ms, updated_at, archived, source) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)".into(),
        parameters,
    }
    };
    write_codex_state_db(
        &root_path.join("state_5.sqlite"),
        &[
            database::Query {
                sql: "CREATE TABLE threads (id TEXT NOT NULL, rollout_path TEXT NOT NULL, cwd TEXT, name TEXT, title TEXT, preview TEXT, first_user_message TEXT, created_at_ms INTEGER, created_at INTEGER, updated_at_ms INTEGER, updated_at INTEGER, archived INTEGER, source TEXT)".into(),
                parameters: vec![],
            },
            insert_full_row(vec![
                database::Cell::Text("old1".into()),
                database::Cell::Text(
                    root_path
                        .join("sessions/2026/08/rollout-2026-08-19-old1.jsonl")
                        .to_string_lossy()
                        .into_owned(),
                ),
                database::Cell::Text("/work/sssa-guardrail".into()),
                database::Cell::Null,
                database::Cell::Text("Imported session".into()),
                database::Cell::Text("Real preview title".into()),
                database::Cell::Text("Fallback first prompt".into()),
                database::Cell::Null,
                database::Cell::Null,
                database::Cell::Null,
                database::Cell::Integer(1_760_000_000),
                database::Cell::Integer(0),
                database::Cell::Text("cli".into()),
            ]),
            insert_full_row(vec![
                database::Cell::Text("old2".into()),
                database::Cell::Text(
                    root_path
                        .join("sessions/2026/08/rollout-2026-08-19-old2.jsonl")
                        .to_string_lossy()
                        .into_owned(),
                ),
                database::Cell::Text("/work/sssa-guardrail".into()),
                database::Cell::Null,
                database::Cell::Text("  imported   session  ".into()),
                database::Cell::Text("".into()),
                database::Cell::Text("From first user message".into()),
                database::Cell::Null,
                database::Cell::Null,
                database::Cell::Null,
                database::Cell::Integer(1_760_000_010),
                database::Cell::Integer(0),
                database::Cell::Text("cli".into()),
            ]),
        ],
    );

    let call_owner = owner();
    let dir_root = ReadRoot::open(directory.path()).await.unwrap();
    let dir_view = dir_root.bind_scope(&call_owner);
    let db = SqliteCodexDbSource { view: dir_view };

    let page = catalog::codex(
        &db,
        root_path.to_string_lossy().into_owned(),
        catalog::Query {
            cwd: None,
            text: String::new(),
            include_archived: false,
            limit: 10,
            cursor: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].id, "old2");
    assert_eq!(page.entries[0].title, "From first user message");
    assert_eq!(page.entries[1].id, "old1");
    assert_eq!(page.entries[1].title, "Real preview title");

    // Filesystem fallback keeps forked sessions with ancestor session_meta rows.
    let fs_dir = tempfile::tempdir().unwrap();
    let forked = [
        serde_json::json!({
            "type": "session_meta",
            "payload": {
                "id": "fork-child",
                "forked_from_id": "fork-parent",
                "cwd": "/work/fork",
                "source": "cli"
            }
        })
        .to_string(),
        serde_json::json!({
            "type": "session_meta",
            "payload": {
                "id": "fork-parent",
                "cwd": "/work/parent",
                "source": "cli"
            }
        })
        .to_string(),
        serde_json::json!({
            "type": "event_msg",
            "payload": {
                "type": "user_message",
                "message": "Forked rollout prompt"
            }
        })
        .to_string(),
    ]
    .join("\n")
        + "\n";
    write(
        fs_dir.path(),
        "sessions/2026/08/rollout-2026-08-19-fork-child.jsonl",
        forked.as_bytes(),
        30_000,
    );
    let fs_root = ReadRoot::open(fs_dir.path()).await.unwrap();
    let fs_view = fs_root.bind_scope(&call_owner);
    let fs_page = catalog::list(
        &fs_view,
        catalog::Format::Codex,
        catalog::Query {
            cwd: None,
            text: String::new(),
            include_archived: false,
            limit: 10,
            cursor: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(fs_page.entries.len(), 1);
    assert_eq!(fs_page.entries[0].id, "fork-child");
    assert_eq!(fs_page.entries[0].title, "Forked rollout prompt");
    assert_eq!(fs_page.entries[0].cwd.as_deref(), Some("/work/fork"));
}

#[tokio::test]
async fn deepseek_harness_discovers_only_current_root_logs_and_reads_both_encodings() {
    use maka_agent_facts::import::Content;
    use maka_session_import::source::{Location, Selection, Source};
    let directory = tempfile::tempdir().unwrap();
    let log = |id: &str, version: u64, depth: u64| {
        let result = json!({
            "toolCallId": "c1", "content": [{"type": "text", "text": "ok"}], "isError": false
        });
        let tool_message = if version == 0 {
            let mut wrapper = result;
            wrapper["type"] = json!("tool-result");
            json!({"role": "user", "content": [wrapper]})
        } else {
            result
        };
        [
            json!({"type": "session", "id": id, "version": version, "delegationDepth": depth, "cwd": "/repo"}),
            json!({"type": "turn/start", "data": {"turn": 1}}),
            json!({"type": "user/message", "data": {
                "source": {"kind": "runtime-context"},
                "content": [{"type": "text", "text": "injected"}]
            }}),
            json!({"type": "user/message", "time": 1_700_000_000_000u64, "data": {
                "id": "u1", "source": {"kind": "user"},
                "content": [{"type": "text", "text": "Find the bug"}]
            }}),
            json!({"type": "session/title", "data": {"title": "Issue triage"}}),
            json!({"type": "assistant/message", "data": {"message": {
                "id": "a1",
                "content": [{"type": "tool-call", "id": "c1", "name": "Read", "arguments": "{}"}]
            }}}),
            json!({"type": "tool/call", "data": {"callId": "c1", "name": "Read", "arguments": "{}"}}),
            json!({"type": "tool/result", "data": {"message": tool_message}}),
            json!({"type": "assistant/message", "data": {"message": {
                "id": "a2", "source": {"model": "deepseek"},
                "content": [{"type": "text", "text": "Done"}]
            }}}),
        ]
        .into_iter()
        .map(|v| format!("{v}\n"))
        .collect::<String>()
    };
    let root = directory.path();
    let current = "sessions/project/s1/session.v4.jsonl.zstd";
    let bytes = log("s1", 4, 0);
    let frames = bytes
        .lines()
        .flat_map(|s| zstd::encode_all(format!("{s}\n").as_bytes(), 1).unwrap())
        .collect::<Vec<_>>();
    write(root, current, &frames, 20);
    write(
        root,
        "sessions/project/s1/session.jsonl",
        log("s1", 0, 0).as_bytes(),
        30,
    );
    write(
        root,
        "sessions/project/s2/session.jsonl",
        log("s2", 0, 0).as_bytes(),
        10,
    );
    write(
        root,
        "sessions/project/sub/session.jsonl",
        log("sub", 0, 1).as_bytes(),
        50,
    );
    write(
        root,
        "sessions/project/other/session.jsonl",
        log("wrong", 0, 0).as_bytes(),
        60,
    );
    write(
        root,
        "sessions/project/bad/session.v4.jsonl.zstd",
        b"corrupt",
        70,
    );
    let owner = owner();
    let views = MockDesktopSource {
        view: ReadRoot::open(root).await.unwrap().bind_scope(&owner),
    };
    let source = Source {
        id: uuid::Uuid::new_v4(),
        name: "DeepSeek Harness".into(),
        location: Location::DeepseekHarness {
            root: root.to_string_lossy().into_owned(),
        },
    };
    let page = source
        .catalog(
            &views,
            Query {
                cwd: Some("/repo".into()),
                text: "triage".into(),
                ..query()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        page.entries
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["s1", "s2"]
    );
    assert_eq!(page.entries[0].path, current);
    for entry in page.entries {
        let mut selection = Selection {
            source_id: source.id,
            source_revision: 1,
            session_id: entry.id,
            path: entry.path,
        };
        let history = source.read(&views, &selection).await.unwrap();
        assert_eq!(history.records.len(), 4);
        assert_eq!(history.records[0].timestamp, Some(1700000000000));
        assert!(
            matches!(&history.records[0].content, Content::User { text } if text == "Find the bug")
        );
        let Content::ToolCall { call_id, name, .. } = &history.records[1].content else {
            panic!("expected a call")
        };
        assert_eq!(name, "Read");
        assert!(
            matches!(&history.records[2].content, Content::ToolResult { call_id: id, output, .. } if id == call_id && output == "ok")
        );
        assert!(
            matches!(&history.records[3].content, Content::Assistant { text, .. } if text == "Done")
        );
        let mut sink = CountSink::default();
        let exact = source
            .read_exact(&views, &selection, &mut sink)
            .await
            .unwrap();
        assert_eq!(sink.messages, 4);
        assert_eq!(exact.title, "Issue triage");
        assert_eq!(exact.cwd.as_deref(), Some("/repo"));
        assert_eq!(history.fingerprint, exact.fingerprint);
        if selection.session_id == "s1" {
            selection.path = "sessions/project/s1/session.jsonl".into();
            assert!(source.read(&views, &selection).await.is_err());
        }
        selection.session_id = "wrong".into();
        assert!(
            source
                .read_exact(&views, &selection, &mut sink)
                .await
                .is_err()
        );
    }
    let sessions = root.join("sessions");
    let direct = Source {
        location: Location::DeepseekHarness {
            root: sessions.to_string_lossy().into_owned(),
        },
        ..source
    };
    let views = MockDesktopSource {
        view: ReadRoot::open(&sessions).await.unwrap().bind_scope(&owner),
    };
    let page = direct.catalog(&views, query()).await.unwrap();
    assert!(page.entries.is_empty() && page.archive_status_unknown);
    let page = direct
        .catalog(
            &views,
            Query {
                include_archived: true,
                ..query()
            },
        )
        .await
        .unwrap();
    assert!(page.archive_status_unknown);
    assert_eq!(page.entries.len(), 2);
    let entry = &page.entries[0];
    assert_eq!(entry.path, "project/s1/session.v4.jsonl.zstd");
    let selection = Selection {
        source_id: direct.id,
        source_revision: 1,
        session_id: entry.id.clone(),
        path: entry.path.clone(),
    };
    let mut sink = CountSink::default();
    direct
        .read_exact(&views, &selection, &mut sink)
        .await
        .unwrap();
    assert_eq!(sink.messages, 4);
    owner.finish().await.unwrap();
}

mod deepseek_harness;
