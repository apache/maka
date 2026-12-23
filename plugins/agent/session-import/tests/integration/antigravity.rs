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
use maka_agent_facts::{
    history_snapshot::{HistoricalRole, ImportedTurnOrdinal},
    import::Content,
    model::{ModelPart, TextKind},
};
use maka_capabilities::filesystem::{
    OpenFile, ReadDirectory, ReadError, ReadRoot, Symlinks, database,
};
use maka_session_import::{
    Error, ExactContent, ExactMessage, ExactPart, ExactRecord, ExactSink, MediaBody,
    access::ReadSource,
    antigravity,
    catalog::{self, Format, Query},
    source::{Location, Selection, Source},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct DirSource {
    root_path: PathBuf,
    view: ReadDirectory,
}

impl ReadSource for DirSource {
    fn open_file(
        &self,
        path: String,
    ) -> BoxFuture<'_, Result<maka_capabilities::filesystem::PinnedFile, Error>> {
        Box::pin(async move {
            let relative = Path::new(&path)
                .strip_prefix(&self.root_path)
                .ok()
                .and_then(|p| {
                    let parts: Option<Vec<&str>> = p
                        .components()
                        .map(|c| match c {
                            std::path::Component::Normal(s) => s.to_str(),
                            _ => None,
                        })
                        .collect();
                    parts
                        .filter(|parts| !parts.is_empty())
                        .map(|parts| parts.join("/"))
                })
                .ok_or(Error::Invalid("outside source root"))?;
            Ok(self
                .view
                .open_file(OpenFile {
                    path: relative,
                    symlinks: Symlinks::Reject,
                })
                .await?)
        })
    }

    fn directory(&self, _path: String) -> BoxFuture<'_, Result<ReadDirectory, Error>> {
        Box::pin(async { Ok(self.view.clone()) })
    }

    fn query_database(
        &self,
        _input: database::Read,
    ) -> BoxFuture<'_, Result<Vec<database::Table>, database::Error>> {
        Box::pin(async { Err(database::Error::Denied) })
    }
}

#[derive(Default)]
struct MemorySink {
    raw_bytes: Vec<u8>,
    raw_records: usize,
    messages: Vec<ExactMessage>,
}

impl ExactSink for MemorySink {
    fn record(&mut self, record: ExactRecord) -> BoxFuture<'_, Result<(), Error>> {
        self.raw_records += 1;
        self.raw_bytes.extend_from_slice(&record.raw_record);
        self.messages.extend(record.messages);
        Box::pin(async { Ok(()) })
    }
}

fn lines(values: Vec<Value>) -> Vec<u8> {
    let mut result = Vec::new();
    for value in values {
        serde_json::to_writer(&mut result, &value).unwrap();
        result.push(b'\n');
    }
    result
}

fn write_file(root: &Path, rel: &str, bytes: &[u8], mtime: u64) {
    let path = root.join(rel);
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
async fn antigravity_catalog_discovers_root_conversations_prefers_full_and_skips_subagents() {
    let directory = tempfile::tempdir().unwrap();
    let root_id = "8924dec8-4dae-495b-93f4-dc888f416585";
    let compact_only_id = "5697f263-7c45-4d11-a4fb-6e0f17d77bfe";
    let subagent_id = "07b79fa9-85c5-4f17-ba2c-530bdc33add0";

    let root_bytes = lines(vec![
        json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:42Z",
            "content": "<USER_REQUEST>\nFix Windows import preview\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nlocal time\n</ADDITIONAL_METADATA>"
        }),
        json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:49Z",
            "content": "Sure, inspecting now."
        }),
    ]);
    write_file(
        directory.path(),
        &format!("brain/{root_id}/.system_generated/logs/transcript.jsonl"),
        &root_bytes,
        10_000,
    );
    write_file(
        directory.path(),
        &format!("brain/{root_id}/.system_generated/logs/transcript_full.jsonl"),
        &root_bytes,
        20_000,
    );

    let compact_bytes = lines(vec![json!({
        "step_index": 0,
        "source": "USER_EXPLICIT",
        "type": "USER_INPUT",
        "status": "DONE",
        "created_at": "2026-12-20T10:00:00Z",
        "content": "<USER_REQUEST>\nCompact fallback title\n</USER_REQUEST>"
    })]);
    write_file(
        directory.path(),
        &format!("brain/{compact_only_id}/.system_generated/logs/transcript.jsonl"),
        &compact_bytes,
        15_000,
    );

    let subagent_bytes = lines(vec![
        json!({
            "step_index": 0,
            "source": "SYSTEM",
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "created_at": "2026-12-20T19:05:52Z",
            "content": "Review commit HEAD"
        }),
        json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-20T19:05:53Z",
            "content": "Looks good."
        }),
    ]);
    write_file(
        directory.path(),
        &format!("brain/{subagent_id}/.system_generated/logs/transcript_full.jsonl"),
        &subagent_bytes,
        30_000,
    );

    // Non-UUID directories like tempmediaStorage should be ignored cleanly.
    write_file(
        directory.path(),
        "brain/tempmediaStorage/note.txt",
        b"ignored",
        40_000,
    );

    let owner = owner();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let view = root.bind_scope(&owner);
    let page = catalog::list(&view, Format::Antigravity, query())
        .await
        .unwrap();
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].id, root_id);
    assert_eq!(page.entries[0].title, "Fix Windows import preview");
    assert_eq!(
        page.entries[0].path,
        format!("brain/{root_id}/.system_generated/logs/transcript_full.jsonl")
    );
    assert_eq!(page.entries[1].id, compact_only_id);
    assert_eq!(page.entries[1].title, "Compact fallback title");
    assert_eq!(
        page.entries[1].path,
        format!("brain/{compact_only_id}/.system_generated/logs/transcript.jsonl")
    );

    // Pointing directly at the `brain` folder also works.
    let brain_root = ReadRoot::open(directory.path().join("brain"))
        .await
        .unwrap();
    let brain_view = brain_root.bind_scope(&owner);
    let brain_page = catalog::list(&brain_view, Format::Antigravity, query())
        .await
        .unwrap();
    assert_eq!(brain_page.entries.len(), 2);
    assert_eq!(
        brain_page.entries[0].path,
        format!("{root_id}/.system_generated/logs/transcript_full.jsonl")
    );
    owner.finish().await.unwrap();
}

#[tokio::test]
async fn antigravity_exact_and_legacy_readers_dedup_steps_pair_tools_and_handle_media() {
    let directory = tempfile::tempdir().unwrap();
    let id = "1ef7fd32-b97d-4601-b3ec-9491774ee8d6";
    let canonical_root = directory.path().canonicalize().unwrap();
    let upload_rel = format!("brain/{id}/.user_uploaded/shot.png");
    let tool_img_rel = format!("brain/{id}/.system_generated/logs/media/step_2_media_0.png");
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    write_file(directory.path(), &upload_rel, png_bytes, 10_000);
    write_file(directory.path(), &tool_img_rel, png_bytes, 10_000);

    let upload_abs = canonical_root.join(upload_rel);
    let tool_img_abs = canonical_root.join(tool_img_rel);
    let missing_abs = canonical_root.join(format!("brain/{id}/.user_uploaded/missing.png"));
    let video_abs =
        canonical_root.join(format!("brain/{id}/.system_generated/logs/media/clip.mp4"));

    let transcript_bytes = lines(vec![
        // Duplicate step_index 0: earlier snapshot should be superseded.
        json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "RUNNING",
            "created_at": "2026-12-21T02:06:42Z",
            "content": "<USER_REQUEST>\nDuplicate earlier prompt\n</USER_REQUEST>"
        }),
        json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:43Z",
            "content": "<USER_REQUEST>\nInspect the screenshot\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>",
            "media": [
                {"mime_type": "image/png", "uri": upload_abs.to_string_lossy()},
                {"mime_type": "image/png", "uri": missing_abs.to_string_lossy()}
            ]
        }),
        json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:45Z",
            "model": "gemini-4-neon-xhigh",
            "thinking": "Let me inspect the workspace.",
            "tool_calls": [
                {"name": "run_command", "args": {"CommandLine": "git status"}}
            ]
        }),
        json!({
            "step_index": 2,
            "source": "MODEL",
            "type": "GENERIC",
            "status": "DONE",
            "exit_code": 0,
            "created_at": "2026-12-21T02:06:46Z",
            "content": "On branch main",
            "media": [
                {"mime_type": "image/png", "uri": tool_img_abs.to_string_lossy()},
                {"mime_type": "video/mp4", "uri": video_abs.to_string_lossy()}
            ]
        }),
        json!({
            "step_index": 3,
            "source": "SYSTEM",
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:47Z",
            "content": "[Notice] Internal wakeup"
        }),
        json!({
            "step_index": 4,
            "source": "SYSTEM",
            "type": "CHECKPOINT",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:48Z",
            "content": "compacted summary"
        }),
        json!({
            "step_index": 5,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-21T02:06:50Z",
            "model": "gemini-4-neon-xhigh",
            "content": "Everything looks clean."
        }),
    ]);

    let transcript_rel = format!("brain/{id}/.system_generated/logs/transcript_full.jsonl");
    write_file(directory.path(), &transcript_rel, &transcript_bytes, 20_000);

    let owner = owner();
    let root = ReadRoot::open(&canonical_root).await.unwrap();
    let view = root.bind_scope(&owner);
    let source = DirSource {
        root_path: canonical_root.clone(),
        view: view.clone(),
    };
    let file = view
        .open_file(OpenFile {
            path: transcript_rel,
            symlinks: Symlinks::Reject,
        })
        .await
        .unwrap();

    let mut sink = MemorySink::default();
    let exact = antigravity::read_exact(&source, &file, id, &mut sink)
        .await
        .unwrap();
    assert_eq!(exact.source.adapter, "antigravity");
    assert_eq!(exact.source.session_id, id);
    assert_eq!(exact.title, "Inspect the screenshot");
    assert_eq!(sink.raw_records, 7);
    assert_eq!(sink.raw_bytes, transcript_bytes);

    // Messages: User(1), Thinking(1), ToolCall(1), ToolReturn(1), Checkpoint(1), Assistant(1) = 6
    assert_eq!(sink.messages.len(), 6);
    assert_eq!(sink.messages[0].role, HistoricalRole::User);
    assert_eq!(sink.messages[0].turn_ordinal, ImportedTurnOrdinal(0));
    match &sink.messages[0].parts[0] {
        ExactPart::Input { content, media } => {
            assert!(content.text.contains("Inspect the screenshot"));
            assert!(content.text.contains("[missing.png; image/png]"));
            assert_eq!(media.len(), 1);
            assert_eq!(media[0].name, "shot.png");
            assert_eq!(media[0].mime_type, "image/png");
            if let MediaBody::File(opened) = &media[0].body {
                assert_eq!(opened.info().length, png_bytes.len() as u64);
            } else {
                panic!("expected MediaBody::File");
            }
        }
        _ => panic!("expected user input part"),
    }

    assert_eq!(sink.messages[1].role, HistoricalRole::Assistant);
    assert!(matches!(
        &sink.messages[1].parts[0],
        ExactPart::Model {
            part: ModelPart::Text {
                text_kind: TextKind::Thinking,
                ..
            }
        }
    ));

    let call_id = match &sink.messages[2].parts[0] {
        ExactPart::Model {
            part: ModelPart::ToolCall { call },
        } => {
            assert_eq!(call.name, "run_command");
            call.id.clone()
        }
        _ => panic!("expected tool call"),
    };

    assert_eq!(sink.messages[3].role, HistoricalRole::Tool);
    match &sink.messages[3].parts[0] {
        ExactPart::ToolReturn {
            call_id: ret_id,
            name,
            is_error,
            projection,
            ..
        } => {
            assert_eq!(ret_id, &call_id);
            assert_eq!(name, "run_command");
            assert!(!is_error);
            // Text ("On branch main"), Media(step_2_media_0.png), Text("[clip.mp4; video/mp4]")
            assert_eq!(projection.len(), 3);
            assert!(
                matches!(&projection[1], ExactContent::Media(m) if m.name == "step_2_media_0.png")
            );
            assert!(
                matches!(&projection[2], ExactContent::Text(t) if t == "[clip.mp4; video/mp4]")
            );
        }
        _ => panic!("expected tool return"),
    }

    assert_eq!(sink.messages[4].role, HistoricalRole::Context);
    assert_eq!(sink.messages[5].role, HistoricalRole::Assistant);

    // Close opened media files before closing owner.
    for msg in sink.messages {
        for part in msg.parts {
            match part {
                ExactPart::Input { media, .. } => {
                    for m in media {
                        if let MediaBody::File(f) = m.body {
                            f.close().await.unwrap();
                        }
                    }
                }
                ExactPart::ToolReturn { projection, .. } => {
                    for item in projection {
                        if let ExactContent::Media(m) = item
                            && let MediaBody::File(f) = m.body
                        {
                            f.close().await.unwrap();
                        }
                    }
                }
                ExactPart::Model { .. } => {}
            }
        }
    }

    // Legacy transcript reader also works cleanly.
    let legacy = antigravity::read(&file, id).await.unwrap();
    assert_eq!(legacy.title, "Inspect the screenshot");
    assert!(
        legacy
            .records
            .iter()
            .any(|r| matches!(&r.content, Content::Assistant { text, .. } if text == "Everything looks clean."))
    );

    file.close().await.unwrap();
    owner.finish().await.unwrap();
}

struct FailingMediaSource {
    dir: DirSource,
    error_kind: fn() -> Error,
}

impl ReadSource for FailingMediaSource {
    fn open_file(
        &self,
        _path: String,
    ) -> BoxFuture<'_, Result<maka_capabilities::filesystem::PinnedFile, Error>> {
        let error = (self.error_kind)();
        Box::pin(async move { Err(error) })
    }
    fn directory(&self, path: String) -> BoxFuture<'_, Result<ReadDirectory, Error>> {
        self.dir.directory(path)
    }
    fn query_database(
        &self,
        input: database::Read,
    ) -> BoxFuture<'_, Result<Vec<database::Table>, database::Error>> {
        self.dir.query_database(input)
    }
}

#[tokio::test]
async fn antigravity_enforces_path_binding_handles_edge_cases_and_large_catalog_summaries() {
    let directory = tempfile::tempdir().unwrap();
    let canonical_root = directory.path().canonicalize().unwrap();
    let root_id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
    let other_id = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
    let subagent_id = "cccccccc-cccc-cccc-cccc-cccccccccccc";
    let large_id = "dddddddd-dddd-dddd-dddd-dddddddddddd";
    let system_large_id = "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee";

    let shot_rel = format!("brain/{root_id}/.user_uploaded/sniffed.png");
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    write_file(directory.path(), &shot_rel, png_bytes, 10_000);
    let shot_abs = canonical_root.join(shot_rel);

    // 1. Root transcript exercising:
    // - step_index 0 dedup (catalog summary title must match final DONE snapshot)
    // - null tool_calls/media arrays, empty mime_type (sniffs PNG), empty error string
    // - unreturned tool call before a new USER_INPUT (FIFO resets cleanly)
    // - ERROR_MESSAGE, exit_code != 0, status == "ERROR"
    // - provider_metadata stripped of thinking/tool_calls/error/media
    let root_bytes = lines(vec![
        json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "RUNNING",
            "created_at": "2026-12-21T02:00:00Z",
            "content": "<USER_REQUEST>\nStale draft title\n</USER_REQUEST>"
        }),
        json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-12-21T02:00:01Z",
            "content": "<USER_REQUEST>\nFinal deduped title\n</USER_REQUEST>",
            "tool_calls": null,
            "media": [{"mime_type": "   ", "uri": shot_abs.to_string_lossy()}]
        }),
        json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-21T02:00:02Z",
            "thinking": "Large reasoning blob",
            "tool_calls": [{"name": "abandoned_tool", "args": {"k": 1}}],
            "media": null
        }),
        json!({
            "step_index": 2,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-12-21T02:00:03Z",
            "content": "<USER_REQUEST>\nSecond turn without closing tag\n<ADDITIONAL_METADATA>ignored</ADDITIONAL_METADATA>"
        }),
        json!({
            "step_index": 3,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-21T02:00:04Z",
            "tool_calls": [
                {"name": "second_tool", "args": {}},
                {"name": "third_tool", "args": {}}
            ]
        }),
        json!({
            "step_index": 4,
            "source": "MODEL",
            "type": "GENERIC",
            "status": "DONE",
            "exit_code": 0,
            "error": "",
            "created_at": "2026-12-21T02:00:05Z",
            "content": "clean output"
        }),
        json!({
            "step_index": 5,
            "source": "MODEL",
            "type": "GENERIC",
            "status": "ERROR",
            "exit_code": 2,
            "created_at": "2026-12-21T02:00:06Z",
            "content": "failed output"
        }),
        json!({
            "step_index": 6,
            "source": "SYSTEM",
            "type": "ERROR_MESSAGE",
            "status": "ERROR",
            "created_at": "2026-12-21T02:00:07Z",
            "content": "quota exhausted"
        }),
    ]);
    write_file(
        directory.path(),
        &format!("brain/{root_id}/.system_generated/logs/transcript_full.jsonl"),
        &root_bytes,
        50_000,
    );

    // 2. Subagent transcript (only SYSTEM_MESSAGE)
    let subagent_bytes = lines(vec![json!({
        "step_index": 0,
        "source": "SYSTEM",
        "type": "SYSTEM_MESSAGE",
        "status": "DONE",
        "created_at": "2026-12-21T02:00:00Z",
        "content": "Subagent task"
    })]);
    write_file(
        directory.path(),
        &format!("brain/{subagent_id}/.system_generated/logs/transcript_full.jsonl"),
        &subagent_bytes,
        40_000,
    );

    // 3. Large >256 KB transcript: leading 270 KB SYSTEM_MESSAGE followed by USER_INPUT
    let big_pad = "x".repeat(270 * 1024);
    let large_bytes = lines(vec![
        json!({
            "step_index": 0,
            "source": "SYSTEM",
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "created_at": "2026-12-21T02:00:00Z",
            "content": big_pad
        }),
        json!({
            "step_index": 1,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-12-21T02:00:01Z",
            "content": "<USER_REQUEST>\nTail discovered title\n</USER_REQUEST>"
        }),
    ]);
    write_file(
        directory.path(),
        &format!("brain/{large_id}/.system_generated/logs/transcript_full.jsonl"),
        &large_bytes,
        30_000,
    );

    // 4. Large >256 KB system-only USER_INPUT whose "source":"SYSTEM" appears after huge content
    // Must NOT be falsely admitted into the catalog!
    let huge_system_line = format!(
        "{{\"type\":\"USER_INPUT\",\"content\":\"{}\",\"source\":\"SYSTEM\"}}\n",
        "y".repeat(270 * 1024)
    );
    write_file(
        directory.path(),
        &format!("brain/{system_large_id}/.system_generated/logs/transcript_full.jsonl"),
        huge_system_line.as_bytes(),
        20_000,
    );

    // 5. Non-regular directory named transcript_full.jsonl falls back to transcript.jsonl cleanly
    std::fs::create_dir_all(directory.path().join(format!(
        "brain/{other_id}/.system_generated/logs/transcript_full.jsonl"
    )))
    .unwrap();
    write_file(
        directory.path(),
        &format!("brain/{other_id}/.system_generated/logs/transcript.jsonl"),
        &lines(vec![json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-12-21T02:00:00Z",
            "content": "<USER_REQUEST>\nFallback after non-regular full\n</USER_REQUEST>"
        })]),
        10_000,
    );

    let owner = owner();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let view = root.bind_scope(&owner);

    // Catalog checks
    let page = catalog::list(&view, Format::Antigravity, query())
        .await
        .unwrap();
    assert_eq!(page.entries.len(), 3);
    assert_eq!(page.entries[0].id, root_id);
    assert_eq!(page.entries[0].title, "Final deduped title");
    assert_eq!(page.entries[1].id, large_id);
    assert_eq!(page.entries[1].title, "Tail discovered title");
    assert_eq!(page.entries[2].id, other_id);
    assert_eq!(page.entries[2].title, "Fallback after non-regular full");

    // cwd filter short-circuits cleanly
    let mut cwd_query = query();
    cwd_query.cwd = Some(canonical_root.to_string_lossy().into_owned());
    let filtered = catalog::list(&view, Format::Antigravity, cwd_query)
        .await
        .unwrap();
    assert!(filtered.entries.is_empty());

    // Source::read_exact enforces session_id <-> path binding and rejects subagents
    let source = Source {
        id: Uuid::new_v4(),
        name: "Antigravity".into(),
        location: Location::Antigravity {
            root: canonical_root.to_string_lossy().into_owned(),
        },
    };
    let dir_source = DirSource {
        root_path: canonical_root.clone(),
        view: view.clone(),
    };
    let mismatched = Selection {
        source_id: source.id,
        source_revision: 1,
        session_id: other_id.into(),
        path: format!("brain/{root_id}/.system_generated/logs/transcript_full.jsonl"),
    };
    let mut sink = MemorySink::default();
    assert!(matches!(
        source.read_exact(&dir_source, &mismatched, &mut sink).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        source.read(&dir_source, &mismatched).await,
        Err(Error::Invalid(_))
    ));

    let subagent_sel = Selection {
        source_id: source.id,
        source_revision: 1,
        session_id: subagent_id.into(),
        path: format!("brain/{subagent_id}/.system_generated/logs/transcript_full.jsonl"),
    };
    assert!(matches!(
        source
            .read_exact(&dir_source, &subagent_sel, &mut sink)
            .await,
        Err(Error::Invalid(_))
    ));

    // ReadError::Retired and open-file capacity exhaustion propagate instead of degrading to placeholder text.
    let retiring = FailingMediaSource {
        dir: DirSource {
            root_path: canonical_root.clone(),
            view: view.clone(),
        },
        error_kind: || ReadError::Retired.into(),
    };
    let valid_sel = Selection {
        source_id: source.id,
        source_revision: 1,
        session_id: root_id.into(),
        path: format!("brain/{root_id}/.system_generated/logs/transcript_full.jsonl"),
    };
    let mut retired_sink = MemorySink::default();
    assert!(matches!(
        source
            .read_exact(&retiring, &valid_sel, &mut retired_sink)
            .await,
        Err(Error::Read(ReadError::Retired))
    ));
    let exhausted = FailingMediaSource {
        dir: DirSource {
            root_path: canonical_root.clone(),
            view: view.clone(),
        },
        error_kind: || {
            ReadError::Invalid("open-file capacity exceeded; close unused files".into()).into()
        },
    };
    let mut exhausted_sink = MemorySink::default();
    assert!(matches!(
        source
            .read_exact(&exhausted, &valid_sel, &mut exhausted_sink)
            .await,
        Err(Error::Read(ReadError::Invalid(_)))
    ));

    // Full exact read verifies sniffing, FIFO reset, error flags, metadata stripping
    let mut exact_sink = MemorySink::default();
    let exact = source
        .read_exact(&dir_source, &valid_sel, &mut exact_sink)
        .await
        .unwrap();
    assert_eq!(exact.title, "Final deduped title");
    // Check PNG was sniffed despite whitespace mime_type
    match &exact_sink.messages[0].parts[0] {
        ExactPart::Input { media, .. } => {
            assert_eq!(media.len(), 1);
            assert_eq!(media[0].mime_type, "image/png");
        }
        _ => panic!("expected user input"),
    }
    // Check provider_metadata stripped large fields on planner step
    let planner_meta = exact_sink.messages[1]
        .provider_metadata
        .as_object()
        .unwrap();
    assert!(!planner_meta.contains_key("thinking"));
    assert!(!planner_meta.contains_key("tool_calls"));
    assert!(!planner_meta.contains_key("media"));
    assert!(!planner_meta.contains_key("error"));

    // Check unclosed <USER_REQUEST> stripped cleanly on turn 2
    match &exact_sink.messages[3].parts[0] {
        ExactPart::Input { content, .. } => {
            assert_eq!(content.text, "Second turn without closing tag");
        }
        _ => panic!("expected turn 2 user input"),
    }

    // Check FIFO reset: GENERIC step 4 pairs with second_tool (NOT abandoned_tool) & empty error => is_error=false
    match &exact_sink.messages[6].parts[0] {
        ExactPart::ToolReturn {
            call_id,
            name,
            is_error,
            ..
        } => {
            assert_eq!(call_id, "step:3:call:0");
            assert_eq!(name, "second_tool");
            assert!(!is_error);
        }
        _ => panic!("expected first tool return of turn 2"),
    }
    // Step 5 pairs with third_tool & status=ERROR/exit_code=2 => is_error=true
    match &exact_sink.messages[7].parts[0] {
        ExactPart::ToolReturn {
            call_id,
            name,
            is_error,
            ..
        } => {
            assert_eq!(call_id, "step:3:call:1");
            assert_eq!(name, "third_tool");
            assert!(is_error);
        }
        _ => panic!("expected second tool return of turn 2"),
    }
    // Step 6 ERROR_MESSAGE falls back to content
    assert_eq!(exact_sink.messages[8].role, HistoricalRole::System);
    match &exact_sink.messages[8].parts[0] {
        ExactPart::Input { content, .. } => assert_eq!(content.text, "quota exhausted"),
        _ => panic!("expected error message input"),
    }

    // Close opened media files cleanly
    for msg in exact_sink.messages {
        for part in msg.parts {
            if let ExactPart::Input { media, .. } = part {
                for m in media {
                    if let MediaBody::File(f) = m.body {
                        f.close().await.unwrap();
                    }
                }
            }
        }
    }

    owner.finish().await.unwrap();
}
