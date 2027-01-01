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

use super::{MockDesktopSource, owner, query, write};
use futures_util::future::BoxFuture;
use maka_agent_facts::{import::Content, model::ModelPart, tool_output::ToolOutput};
use maka_capabilities::filesystem::ReadRoot;
use maka_session_import::{
    Error, ExactContent, ExactMessage, ExactPart, ExactRecord, ExactSink,
    catalog::Query,
    source::{Location, Selection, Source},
};
use serde_json::{Value, json};

struct Harness {
    root: tempfile::TempDir,
    scope: maka_capabilities::call::Scope,
    views: MockDesktopSource,
    source: Source,
}

impl Harness {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let scope = owner();
        let views = MockDesktopSource {
            view: ReadRoot::open(root.path())
                .await
                .unwrap()
                .bind_scope(&scope),
        };
        let source = Source {
            id: uuid::Uuid::new_v4(),
            name: "DSH".into(),
            location: Location::DeepseekHarness {
                root: root.path().to_string_lossy().into_owned(),
            },
        };
        Self {
            root,
            scope,
            views,
            source,
        }
    }

    fn log(&self, id: &str, file: &str, bytes: &[u8]) -> Selection {
        let path = format!("sessions/project/{id}/{file}");
        write(self.root.path(), &path, bytes, 20);
        Selection {
            source_id: self.source.id,
            source_revision: 1,
            session_id: id.into(),
            path,
        }
    }
}

fn lines(rows: &[Value]) -> String {
    rows.iter().map(|row| format!("{row}\n")).collect()
}

#[derive(Default)]
struct Messages(Vec<ExactMessage>);
impl ExactSink for Messages {
    fn record(&mut self, record: ExactRecord) -> BoxFuture<'_, Result<(), Error>> {
        self.0.extend(record.messages);
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn keeps_parallel_calls_together_and_ignores_pruned_replacements() {
    let h = Harness::new().await;
    let log = lines(&[
        json!({"type":"session","version":4,"id":"parallel","delegationDepth":0}),
        json!({"type":"turn/start","data":{"turn":1}}),
        json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"Read both"}]}}),
        json!({"type":"assistant/message","data":{"message":{"id":"reply","content":[
            {"type":"text","text":"Reading"},
            {"type":"tool-call","id":"a","name":"Read","arguments":"{}"},
            {"type":"tool-call","id":"b","name":"List","arguments":"{}"}
        ]}}}),
        json!({"type":"tool/result","seq":3,"data":{"message":{"id":"b1","toolCallId":"b","content":[{"type":"text","text":"files"}]}}}),
        json!({"type":"tool/result","seq":4,"data":{"message":{"id":"a1","toolCallId":"a","content":[{"type":"text","text":"original"}]}}}),
        json!({"type":"turn/start","data":{"turn":2}}),
        json!({"type":"compaction/prune","data":{"shadowedSeqs":[4]}}),
        json!({"type":"tool/result","surfaceOp":{"op":"replace","startSeq":4,"endSeq":4},"data":{"message":{"id":"a1","toolCallId":"a","content":[{"type":"text","text":"short"}]}}}),
        json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"continue"}]}}),
    ]);
    let selection = h.log("parallel", "session.v4.jsonl", log.as_bytes());
    let mut messages = Messages::default();
    h.source
        .read_exact(&h.views, &selection, &mut messages)
        .await
        .unwrap();
    assert_eq!(messages.0.len(), 5);
    let [
        ExactPart::Model {
            part: ModelPart::Text { .. },
        },
        ExactPart::Model {
            part: ModelPart::ToolCall { call: a },
        },
        ExactPart::Model {
            part: ModelPart::ToolCall { call: b },
        },
    ] = messages.0[1].parts.as_slice()
    else {
        panic!("one assistant reply with both tool calls")
    };
    for (index, call, body) in [(2, b, "files"), (3, a, "original")] {
        assert!(
            matches!(&messages.0[index].parts[..],[ExactPart::ToolReturn{call_id,name,output:ToolOutput::Text(text),..}] if call_id==&call.id && name==&call.name && text==body)
        );
    }
    assert_eq!(
        h.source
            .read(&h.views, &selection)
            .await
            .unwrap()
            .records
            .len(),
        7
    );
    h.scope.finish().await.unwrap();
}

#[tokio::test]
async fn closes_only_unanswered_calls_in_assistant_order_without_changing_source_bytes() {
    let h = Harness::new().await;
    let log = lines(&[
        json!({"type":"session","version":4,"id":"interrupted","delegationDepth":0}),
        json!({"type":"turn/start","data":{"turn":1}}),
        json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"read files"}]}}),
        json!({"type":"assistant/message","data":{"message":{"content":[
            {"type":"tool-call","id":"z","name":"Read","arguments":"{}"},
            {"type":"tool-call","id":"b","name":"List","arguments":"{}"},
            {"type":"tool-call","id":"a","name":"Search","arguments":"{}"}
        ]}}}),
        json!({"type":"tool/call","data":{"callId":"z"}}),
        json!({"type":"tool/result","data":{"message":{"toolCallId":"b","content":[{"type":"text","text":"done"}]}}}),
    ]);
    let mut torn = zstd::encode_all(&b"{\"type\":\"tool/result\"}\n"[..], 1).unwrap();
    torn.truncate(torn.len() / 2);
    let next = lines(&[
        json!({"type":"turn/start","data":{"turn":2}}),
        json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"continue"}]}}),
    ]);
    for tail in [vec![], torn, zstd::encode_all(next.as_bytes(), 1).unwrap()] {
        let mut bytes = zstd::encode_all(log.as_bytes(), 1).unwrap();
        bytes.extend(tail);
        let selection = h.log("interrupted", "session.v4.jsonl.zstd", &bytes);
        let transcript = h.source.read(&h.views, &selection).await.unwrap();
        assert_eq!(transcript.fingerprint.bytes, bytes.len() as u64);
        let calls = transcript
            .records
            .iter()
            .filter_map(|r| match &r.content {
                Content::ToolCall { call_id, .. } => Some(call_id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 3);
        for (i, call, expected, error) in [
            (4, 1, "done", false),
            (5, 0, "TOOL_OUTCOME_UNKNOWN", true),
            (6, 2, "TOOL_NOT_STARTED", true),
        ] {
            let result = &transcript.records[i];
            assert_eq!(result.source_turn_id, "turn:1");
            assert!(
                matches!(&result.content, Content::ToolResult{call_id,output,is_error}
                if call_id==calls[call] && *is_error==error && output.as_str().unwrap().contains(expected))
            );
        }
        assert_eq!(
            transcript
                .records
                .iter()
                .filter(|r| matches!(r.content, Content::ToolResult { .. }))
                .count(),
            3
        );
    }
    h.scope.finish().await.unwrap();
}

#[tokio::test]
async fn preserves_the_position_of_each_page_label_in_a_document_tool_result() {
    let h = Harness::new().await;
    let image = |name: &str| json!({"type":"image","attachment":{"name":name,"attachmentId":format!("sha256:{}", "a".repeat(64)),"mediaType":"image/png"}});
    let log = lines(&[
        json!({"type":"session","version":4,"id":"pages","delegationDepth":0}),
        json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"render"}]}}),
        json!({"type":"assistant/message","data":{"message":{"content":[{"type":"tool-call","id":"r","name":"Render","arguments":"{}"}]}}}),
        json!({"type":"tool/result","data":{"message":{"toolCallId":"r","content":[
            {"type":"text","text":"Page 1"}, image("one.png"),
            {"type":"text","text":"Page 2"}, image("two.png")
        ]}}}),
    ]);
    let selection = h.log("pages", "session.v4.jsonl", log.as_bytes());
    let mut messages = Messages::default();
    h.source
        .read_exact(&h.views, &selection, &mut messages)
        .await
        .unwrap();
    let ExactPart::ToolReturn {
        projection,
        output: ToolOutput::Text(text),
        ..
    } = &messages.0[2].parts[0]
    else {
        panic!("document result")
    };
    assert_eq!(text, "Page 1\nPage 2");
    let labels = projection
        .iter()
        .map(|block| match block {
            ExactContent::Text(text) => text.as_str(),
            ExactContent::Media(media) => &media.name,
        })
        .collect::<Vec<_>>();
    assert_eq!(labels, ["Page 1", "one.png", "Page 2", "two.png"]);
    h.scope.finish().await.unwrap();
}

#[tokio::test]
async fn reads_released_v0_steering_assistant_and_tool_history() {
    let h = Harness::new().await;
    let log = lines(&[
        json!({"type":"session","version":0,"id":"old","delegationDepth":0}),
        json!({"type":"turn/start","data":{"turn":1}}),
        json!({"type":"steering/message","data":{"turn":1,"message":{"id":"wrapped","role":"user","source":{"kind":"user"},"content":[{"type":"text","text":"first"}]}}}),
        json!({"type":"steering/message","data":{"turn":1,"source":{"kind":"user"},"content":[{"type":"text","text":"second"}]}}),
        json!({"type":"assistant/message","data":{"turn":1,"step":1,"provenance":{"model":"test"},"content":[{"type":"tool-call","id":"a","name":"Read","arguments":"{}"}]}}),
        json!({"type":"tool/result","data":{"callId":"a","content":[{"type":"text","text":"full"}],"isError":false}}),
        json!({"type":"tool/result","surfaceOp":{"op":"replace","start":4,"end":4},"data":{"callId":"a","content":[{"type":"text","text":"pruned"}],"isError":false}}),
        json!({"type":"assistant/message","data":{"turn":1,"step":2,"provenance":{"model":"test"},"content":[{"type":"text","text":"done"}]}}),
    ]);
    let selection = h.log("old", "session.jsonl", log.as_bytes());
    let history = h.source.read(&h.views, &selection).await.unwrap();
    assert_eq!(history.records.len(), 5);
    assert_eq!(history.records[0].source_message_id, "wrapped");
    assert!(matches!(&history.records[1].content, Content::User{text} if text=="second"));
    let Content::ToolCall { call_id, .. } = &history.records[2].content else {
        panic!("missing call")
    };
    assert!(
        matches!(&history.records[3].content, Content::ToolResult{call_id:id,output,..} if id==call_id && output=="full")
    );
    assert!(
        matches!(&history.records[4].content, Content::Assistant{text,model,..} if text=="done" && model.as_deref()==Some("test"))
    );
    let page = h.source.catalog(&h.views, query()).await.unwrap();
    assert_eq!(page.entries[0].title, "first");
    h.scope.finish().await.unwrap();
}

#[tokio::test]
async fn lists_the_same_long_session_title_and_workspace_as_preview_and_filters_archives() {
    let h = Harness::new().await;
    let prompt =
        json!({"source":{"kind":"user"},"content":[{"type":"text","text":"a".repeat(260*1024)}]});
    let log = lines(&[
        json!({"type":"session","version":4,"id":"long","delegationDepth":0,"cwd":"/old"}),
        json!({"type":"agent/inbox/spliced","data":{"inserted":[prompt]}}),
        json!({"type":"user/message","data":prompt}),
        json!({"type":"session/title","data":{"title":"First"}}),
        json!({"type":"tool/result","data":{"message":{"toolCallId":"x","content":[{"type":"text","text":"b".repeat(550*1024)}]}}}),
        json!({"type":"session/title","data":{"title":"Renamed"}}),
        json!({"type":"workspace-root/change","data":{"cwd":"/new"}}),
        json!({"type":"working-directory/change","data":{"cwd":"/ignored"}}),
    ]);
    let compressed = zstd::encode_all(log.as_bytes(), 1).unwrap();
    let selection = h.log("long", "session.v4.jsonl.zstd", &compressed);
    let query = Query {
        text: "renamed".into(),
        cwd: Some("/new".into()),
        ..query()
    };
    let cache = std::sync::Arc::new(maka_session_import::catalog::SummaryCache::default());
    let page = h
        .source
        .catalog_with_cache(&h.views, query.clone(), Some(cache.clone()))
        .await
        .unwrap();
    assert_eq!(page.entries.len(), 1);
    let entry = &page.entries[0];
    assert_eq!(entry.title, "Renamed");
    assert_eq!(entry.cwd.as_deref(), Some("/new"));
    let mut messages = Messages::default();
    let exact = h
        .source
        .read_exact(&h.views, &selection, &mut messages)
        .await
        .unwrap();
    assert_eq!(entry.title, exact.title);
    assert_eq!(entry.cwd, exact.cwd);
    write(h.root.path(),"storages/workspace.json",br#"{"unit":{"name":"workspace","version":3},"global":{"archivedSessionIds":["long"]},"tables":{}}"#,21);
    assert!(
        h.source
            .catalog_with_cache(&h.views, query.clone(), Some(cache.clone()))
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    let all = h
        .source
        .catalog_with_cache(
            &h.views,
            Query {
                include_archived: true,
                ..query.clone()
            },
            Some(cache.clone()),
        )
        .await
        .unwrap();
    assert!(all.entries[0].archived);
    let mut appended = compressed;
    let renamed = lines(&[json!({"type":"session/title","data":{"title":"Renamed again"}})]);
    appended.extend(zstd::encode_all(renamed.as_bytes(), 1).unwrap());
    h.log("long", "session.v4.jsonl.zstd", &appended);
    let updated = h
        .source
        .catalog_with_cache(
            &h.views,
            Query {
                include_archived: true,
                ..query
            },
            Some(cache.clone()),
        )
        .await
        .unwrap();
    assert_eq!(updated.entries[0].title, "Renamed again");
    let sessions = h.root.path().join("sessions");
    let direct = Source {
        id: uuid::Uuid::new_v4(),
        name: "Sessions only".into(),
        location: Location::DeepseekHarness {
            root: sessions.to_string_lossy().into_owned(),
        },
    };
    let views = MockDesktopSource {
        view: ReadRoot::open(&sessions)
            .await
            .unwrap()
            .bind_scope(&h.scope),
    };
    let relative = direct
        .catalog_with_cache(
            &views,
            Query {
                include_archived: true,
                ..super::query()
            },
            Some(cache.clone()),
        )
        .await
        .unwrap();
    assert!(relative.archive_status_unknown);
    let hidden = direct.catalog(&views, super::query()).await.unwrap();
    assert!(hidden.entries.is_empty() && hidden.archive_status_unknown);
    assert_eq!(
        relative.entries[0].path,
        "project/long/session.v4.jsonl.zstd"
    );
    write(
        h.root.path(),
        "sessions/.segments/fc66f021c67d064c1490a12b5a4d4d2f5167ca692a16ca12f1f3a4cda29a6fa9.json",
        br#"{"id":"long","database":"sessions.sqlite"}"#,
        22,
    );
    let direct_selection = Selection {
        source_id: direct.id,
        path: relative.entries[0].path.clone(),
        ..selection.clone()
    };
    for (source, view, selected) in [
        (&h.source, &h.views, &selection),
        (&direct, &views, &direct_selection),
    ] {
        let all = Query {
            include_archived: true,
            ..super::query()
        };
        let page = source
            .catalog_with_cache(view, all, Some(cache.clone()))
            .await
            .unwrap();
        assert!(page.entries.is_empty());
        assert!(matches!(
            source
                .read_exact(view, selected, &mut Messages::default())
                .await,
            Err(Error::Invalid(_))
        ));
    }
    h.scope.finish().await.unwrap();
}

#[tokio::test]
async fn requires_archive_opt_in_when_the_registry_is_unreadable_and_recovers_after_repair() {
    let h = Harness::new().await;
    let log = lines(&[
        json!({"type":"session","version":4,"id":"archive","delegationDepth":0}),
        json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"hello"}]}}),
    ]);
    h.log("archive", "session.v4.jsonl", log.as_bytes());
    for registry in ["", "{", r#"{"global":{"archivedSessionIds":4}}"#] {
        write(
            h.root.path(),
            "storages/workspace.json",
            registry.as_bytes(),
            22,
        );
        let page = h.source.catalog(&h.views, query()).await.unwrap();
        assert!(page.entries.is_empty() && page.archive_status_unknown);
        let all = h
            .source
            .catalog(
                &h.views,
                Query {
                    include_archived: true,
                    ..query()
                },
            )
            .await
            .unwrap();
        assert!(all.archive_status_unknown);
        assert_eq!(all.entries[0].id, "archive");
    }
    write(
        h.root.path(),
        "storages/workspace.json",
        br#"{"global":{"archivedSessionIds":[]}}"#,
        23,
    );
    let page = h.source.catalog(&h.views, query()).await.unwrap();
    assert!(!page.archive_status_unknown);
    assert_eq!(page.entries.len(), 1);
    h.scope.finish().await.unwrap();
}

#[tokio::test]
async fn refreshes_cached_titles_workspaces_and_exclusions_after_an_equal_length_rewrite() {
    let h = Harness::new().await;
    let cache = std::sync::Arc::new(maka_session_import::catalog::SummaryCache::default());
    for (depth, title) in [
        (1, "Child"),
        (0, "Early"),
        (0, "First"),
        (0, "Later"),
        (1, "Child"),
    ] {
        let log = lines(&[
            json!({"type":"session","version":4,"id":"refresh","delegationDepth":depth}),
            json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"test"}]}}),
            json!({"type":"session/title","data":{"title":title}}),
            json!({"type":"workspace-root/change","data":{"cwd":format!("/{title}")}}),
        ]);
        h.log("refresh", "session.v4.jsonl", log.as_bytes());
        // A file that has just changed isn't cached yet. "First" and "Later" stay long enough
        // for that, the others are replaced at once.
        let waits: &[u64] = match title {
            "First" | "Later" => &[0, 100],
            _ => &[0],
        };
        for &wait in waits {
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            let page = h
                .source
                .catalog_with_cache(&h.views, query(), Some(cache.clone()))
                .await
                .unwrap();
            if depth == 0 {
                assert_eq!(page.entries[0].title, title);
                assert_eq!(page.entries[0].cwd, Some(format!("/{title}")));
            } else {
                assert!(page.entries.is_empty());
            }
        }
    }
    h.scope.finish().await.unwrap();
}

#[tokio::test]
async fn recovers_only_committed_rows_from_torn_writes_and_rejects_corruption() {
    let h = Harness::new().await;
    for (id, file) in [
        ("plain", "session.v4.jsonl"),
        ("frames", "session.v4.jsonl.zstd"),
    ] {
        let rows = lines(&[
            json!({"type":"session","version":4,"id":id,"delegationDepth":0}),
            json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"hello"}]}}),
        ]);
        let tail = json!({"type":"session/title","data":{"title":"uncommitted"}}).to_string();
        let mut bytes;
        if id == "plain" {
            bytes = format!("{rows}{tail}").into_bytes();
        } else {
            bytes = zstd::encode_all(rows.as_bytes(), 1).unwrap();
            let mut frame = zstd::encode_all(tail.as_bytes(), 1).unwrap();
            frame.truncate(frame.len() - 4);
            bytes.extend(frame);
        }
        let selection = h.log(id, file, &bytes);
        let history = h.source.read(&h.views, &selection).await.unwrap();
        assert!(history.fingerprint.incomplete_tail);
        assert_eq!(history.title, "hello");
        assert_eq!(history.records.len(), 1);
        let page = h.source.catalog(&h.views, query()).await.unwrap();
        assert!(
            page.entries
                .iter()
                .any(|entry| entry.id == id && entry.title == "hello")
        );
        let mut bad = rows.into_bytes();
        bad.extend_from_slice(b"{oops}\n");
        if id == "frames" {
            bad = zstd::encode_all(bad.as_slice(), 1).unwrap();
        }
        h.log(id, file, &bad);
        assert!(h.source.read(&h.views, &selection).await.is_err());
    }
    h.scope.finish().await.unwrap();
}

#[tokio::test]
async fn keeps_complete_rows_inside_a_torn_frame_but_rejects_bad_checksums() {
    use std::io::Write;
    let h = Harness::new().await;
    let header = lines(&[json!({"type":"session","version":4,"id":"recover","delegationDepth":0})]);
    let prefix = zstd::encode_all(header.as_bytes(), 1).unwrap();
    let mut frame = zstd::stream::Encoder::new(Vec::new(), 1).unwrap();
    frame.include_checksum(true).unwrap();
    let row = lines(&[
        json!({"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"committed"}]}}),
    ]);
    frame.write_all(row.as_bytes()).unwrap();
    frame.flush().unwrap();
    let mut complete = frame.finish().unwrap();
    let mut torn = prefix.clone();
    torn.extend_from_slice(&complete[..complete.len() - 2]);
    let selection = h.log("recover", "session.v4.jsonl.zstd", &torn);
    let history = h.source.read(&h.views, &selection).await.unwrap();
    assert_eq!(history.title, "committed");
    assert!(history.fingerprint.incomplete_tail);
    let mut unterminated = prefix.clone();
    unterminated
        .extend(zstd::encode_all(format!("{row}{{\"type\":\"turn/end\"}}").as_bytes(), 1).unwrap());
    h.log("recover", "session.v4.jsonl.zstd", &unterminated);
    assert!(h.source.read(&h.views, &selection).await.is_err());
    assert!(
        h.source
            .catalog(&h.views, query())
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    *complete.last_mut().unwrap() ^= 1;
    let mut corrupt = prefix;
    corrupt.extend(complete);
    h.log("recover", "session.v4.jsonl.zstd", &corrupt);
    assert!(h.source.read(&h.views, &selection).await.is_err());
    h.scope.finish().await.unwrap();
}
