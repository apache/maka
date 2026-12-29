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

//! The SQL files hold chats that the old apps wrote themselves.
use super::{DatabaseSource, Records, owner, query};
use maka_agent_facts::{
    history_snapshot::HistoricalRole,
    model::{ModelPart, TextKind, ToolInput},
};
use maka_capabilities::filesystem::{
    ReadRoot,
    database::{self, Cell},
};
use maka_session_import::{
    Error, ExactContent, ExactMessage, ExactPart, ExactRecord, MediaBody,
    catalog::{Page, Query},
    source::{Location, Selection, Source},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};

const V0_1: &str = include_str!("maka02/0.1.11.sql");
const V0_2: &str = include_str!("maka02/0.2.2.sql");
const V0_2_OFFLOAD: &str = include_str!("maka02/0.2.2-offload.sql");
const CHAT_OF_0_1: &str = "a412a4a6-c946-4a42-ae06-ba654b95d822";
const CHAT_OF_0_2: &str = "26464e76-acca-4c24-9925-8ec3ff87dcc1";
const IMAGE_OF_0_1: &str =
    "artifacts/a412a4a6-c946-4a42-ae06-ba654b95d822/0e92f9f0-815b-468d-8c72-de8abe8d591d-red.png";
const IMAGE_OF_0_2: &str = "context-offload-values/sha256/57/57cda64cead0869cd5f90dfebb024f4bd9a922aaea91d513de6fa3e949d88921";

struct OldFolder {
    _directory: tempfile::TempDir,
    root: PathBuf,
    source: Source,
}

struct Chat {
    title: String,
    cwd: Option<String>,
    archived_tables: Vec<String>,
    times: Vec<Option<u64>>,
    messages: Vec<Value>,
}

impl OldFolder {
    fn new(runtime: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let old = Self {
            source: Source {
                id: uuid::Uuid::new_v4(),
                name: "Maka 0.2".into(),
                location: Location::Maka02 {
                    root: root.to_str().unwrap().into(),
                },
            },
            _directory: directory,
            root,
        };
        old.execute(runtime);
        old
    }

    fn empty() -> Self {
        let schema: Vec<_> = V0_2
            .lines()
            .filter(|line| line.starts_with("CREATE"))
            .collect();
        Self::new(&schema.join("\n"))
    }

    fn with_empty_chat() -> Self {
        let old = Self::empty();
        old.session("chat", 1, None, json!({}));
        old
    }

    fn execute(&self, statements: &str) {
        self.execute_in("runtime.sqlite", statements);
    }

    fn execute_in(&self, database: &str, statements: &str) {
        let queries: Vec<_> = statements
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with("--"))
            .map(|sql| database::Query {
                sql: sql.into(),
                parameters: vec![],
            })
            .collect();
        database::query::execute_fixture(&self.root.join(database), &queries).unwrap();
    }

    fn insert(&self, table: &str, columns: &str, cells: Vec<Cell>) {
        let places = vec!["?"; cells.len()].join(",");
        database::query::execute_fixture(
            &self.root.join("runtime.sqlite"),
            &[
                database::Query {
                    sql: "PRAGMA foreign_keys=OFF".into(),
                    parameters: vec![],
                },
                database::Query {
                    sql: format!("INSERT INTO {table} ({columns}) VALUES ({places})"),
                    parameters: cells,
                },
            ],
        )
        .unwrap();
    }

    fn file(&self, path: &str, bytes: &[u8]) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn session(&self, id: &str, last_message_at: i64, root: Option<&str>, header: Value) {
        self.insert(
            "session_metadata",
            "session_id,payload_json,created_at,last_message_at,name,is_flagged,is_archived,
             revision_root_session_id,has_unread,backend,llm_connection_slug,model,
             metadata_version,committed_at",
            vec![
                text(id),
                text(&header.to_string()),
                Cell::Integer(last_message_at - 1),
                Cell::Integer(last_message_at),
                text(id),
                Cell::Integer(0),
                Cell::Integer(header["isArchived"].as_bool().unwrap_or(false).into()),
                root.map_or(Cell::Null, text),
                Cell::Integer(0),
                text(""),
                text(""),
                text(""),
                Cell::Integer(1),
                Cell::Integer(0),
            ],
        );
    }

    async fn views(&self) -> DatabaseSource {
        DatabaseSource {
            view: ReadRoot::open(&self.root)
                .await
                .unwrap()
                .bind_scope(&owner()),
        }
    }

    async fn list(&self, query: Query) -> Page {
        self.source
            .catalog(&self.views().await, query)
            .await
            .unwrap()
    }

    async fn read(&self, session: &str) -> Result<Chat, Error> {
        let mut records = Records::default();
        let transcript = self
            .source
            .read_exact(
                &self.views().await,
                &Selection {
                    source_id: self.source.id,
                    source_revision: 1,
                    session_id: session.into(),
                    path: "runtime.sqlite".into(),
                },
                &mut records,
            )
            .await?;
        assert_can_continue_and_fork(&records.0);
        let messages = || records.0.iter().flat_map(|record| &record.messages);
        let mut archived_tables: Vec<_> = records.0.iter().map(table).collect();
        archived_tables.dedup();
        Ok(Chat {
            title: transcript.title,
            cwd: transcript.cwd,
            archived_tables,
            times: messages().map(|message| message.timestamp).collect(),
            messages: messages().map(outline).collect(),
        })
    }
}

fn text(value: &str) -> Cell {
    Cell::Text(value.into())
}

fn table(record: &ExactRecord) -> String {
    let row: Value = serde_json::from_slice(&record.raw_record).unwrap();
    row["table"].as_str().unwrap().into()
}

/// A fork needs rows that belong to one turn. Providers need one result for each call.
fn assert_can_continue_and_fork(records: &[ExactRecord]) {
    let mut turn = 0;
    let mut open = BTreeSet::new();
    for message in records.iter().flat_map(|record| &record.messages) {
        assert!(message.turn_ordinal.0 >= turn);
        turn = message.turn_ordinal.0;
        for part in &message.parts {
            match part {
                ExactPart::ToolReturn { call_id, .. } => assert!(open.remove(call_id)),
                ExactPart::Model {
                    part: ModelPart::ToolCall { call },
                } => assert!(open.insert(call.id.clone())),
                _ => {}
            }
        }
        assert!(message.role != HistoricalRole::User || open.is_empty());
    }
    assert!(open.is_empty());
    for record in records {
        let turns: BTreeSet<_> = record.messages.iter().map(|m| m.turn_ordinal.0).collect();
        assert!(turns.len() <= 1);
    }
}

fn outline(message: &ExactMessage) -> Value {
    let mut parts = vec![json!(message.role)];
    for part in &message.parts {
        match part {
            ExactPart::Input { content, media } => {
                parts.push(match json!(content) {
                    extended if *content != content.text.clone().into() => extended,
                    _ => json!(content.text),
                });
                parts.extend(media.iter().map(file));
            }
            ExactPart::Model {
                part: ModelPart::Text {
                    text, text_kind, ..
                },
            } => {
                let text = json!(text);
                parts.push(match text_kind {
                    TextKind::Text => text,
                    TextKind::Thinking => json!({"thinking": text}),
                });
            }
            ExactPart::Model {
                part: ModelPart::ToolCall { call },
            } => {
                let ToolInput::Json(input) = &call.input else {
                    panic!("0.2 stored parsed input");
                };
                parts.push(json!({&call.id: {&call.name: input}}));
            }
            ExactPart::ToolReturn {
                call_id,
                is_error,
                projection,
                ..
            } => {
                parts.push(json!(call_id));
                parts.extend(is_error.then(|| json!("error")));
                parts.extend(projection.iter().map(|content| match content {
                    ExactContent::Text(text) => {
                        serde_json::from_str(text).unwrap_or_else(|_| json!(text))
                    }
                    ExactContent::Media(media) => file(media),
                }));
            }
            _ => panic!("0.2 stored no such part"),
        }
    }
    Value::Array(parts)
}

fn file(media: &maka_session_import::ExactMedia) -> Value {
    let MediaBody::File(file) = &media.body else {
        panic!("0.2 stored files");
    };
    json!({"file": media.name, "type": media.mime_type, "bytes": file.info().length})
}

fn listing(command: Option<&str>) -> Value {
    let mut result = json!({
        "cwd": "/work", "exitCode": 0, "kind": "terminal", "status": "completed",
        "output": {
            "latestStream": "stdout", "mode": "pipes", "redacted": false, "stderr": "",
            "stderrTruncated": false, "stdout": "hello\nparser.py\nred.png\n",
            "stdoutTruncated": false,
        },
    });
    if let Some(command) = command {
        result["cmd"] = json!(command);
    }
    result
}

async fn read_stored(messages: Value) -> Vec<Value> {
    let old = OldFolder::with_empty_chat();
    store(&old, messages);
    old.read("chat").await.unwrap().messages
}

fn store(old: &OldFolder, messages: Value) {
    let Value::Array(messages) = messages else {
        panic!("messages come in a list");
    };
    for (mut message, sequence) in messages.into_iter().zip(0..) {
        let fields = message.as_object_mut().unwrap();
        fields.entry("id").or_insert(json!(format!("m{sequence}")));
        fields.entry("ts").or_insert(json!(sequence));
        fields.entry("turnId").or_insert(json!("t"));
        old.insert(
            "session_messages",
            "session_id,sequence,message_id,message_type,message_ts,record_json",
            vec![
                text("chat"),
                Cell::Integer(sequence),
                text(""),
                text(""),
                Cell::Integer(0),
                text(&message.to_string()),
            ],
        );
    }
}

#[tokio::test]
async fn reads_a_chat_of_0_1_alike_before_and_after_the_update_to_0_2() {
    let old = OldFolder::new(V0_1);
    old.file(IMAGE_OF_0_1, b"image");
    let after = old.read(CHAT_OF_0_1).await.unwrap();
    old.execute("DROP TABLE runtime_legacy_invocation_openings\nDROP TABLE session_message_chunks");
    let before = old.read(CHAT_OF_0_1).await.unwrap();
    assert_eq!(
        after.archived_tables,
        [
            "session_metadata",
            "runtime_legacy_invocation_openings",
            "artifact_records",
            "runtime_events"
        ]
    );
    assert_eq!(
        before.archived_tables,
        ["session_metadata", "artifact_records", "session_messages"]
    );
    for chat in [after, before] {
        assert_eq!(chat.title, "Is the parser fine?");
        assert_eq!(chat.cwd.as_deref(), Some("/work"));
        assert!(chat.times.iter().all(Option::is_some));
        assert_eq!(
            chat.messages,
            [
                json!(["user", "Is the parser fine?"]),
                json!([
                    "assistant",
                    {"thinking": "The user wants the parser fixed. Look first."},
                    "I will read the parser.",
                    {"maka02_0_0_0": {"Read": {"path": "/work/parser.py"}}},
                    {"maka02_0_0_1": {"Read": {"path": "/work/red.png"}}},
                ]),
                json!(["tool", "maka02_0_0_0", {"content": "def parse(x):\n    return x\n"}]),
                json!(["tool", "maka02_0_0_1", {"file": "image", "type": "image/png", "bytes": 5}]),
                json!([
                    "assistant",
                    {"thinking": "Now run it."},
                    {"maka02_0_1_0": {"Bash": {"command": "echo hello; ls"}}},
                ]),
                json!(["tool", "maka02_0_1_0", listing(Some("echo hello; ls"))]),
                json!(["assistant", "The parser is fine.\n\nIt returns its input."]),
            ]
        );
    }
}

#[tokio::test]
async fn puts_stored_messages_in_order() {
    let old = OldFolder::with_empty_chat();
    store(
        &old,
        json!([
            {"type": "user", "text": "Go", "ts": 1},
            {"type": "tool_call", "id": "a", "toolName": "Bash", "args": {}, "stepId": "s"},
            {"type": "assistant", "id": "s", "text": "Sure",
             "thinking": {"text": "ab", "parts": [{"text": "a"}, {"text": "b"}]}},
            {"type": "tool_result", "toolUseId": "a", "isError": true,
             "content": {"kind": "text", "text": "bad"}},
            {"type": "assistant", "text": "Bye", "ts": 6},
            {"type": "system_note", "turnId": null},
            {"type": "user", "text": "Stop", "ts": 5},
            {"type": "user", "text": "Next", "ts": 0, "turnId": "next"},
        ]),
    );
    let chat = old.read("chat").await.unwrap();
    assert_eq!(
        chat.messages,
        [
            json!(["user", "Go"]),
            json!(["assistant", {"thinking": "a"}, {"thinking": "b"}, "Sure", {"maka02_0_0_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "error", "bad"]),
            json!(["user", "Stop"]),
            json!(["assistant", "Bye"]),
            json!(["user", "Next"]),
        ]
    );
    assert_eq!(
        chat.times,
        [Some(1), Some(1), Some(3), Some(5), Some(6), Some(0)]
    );
}

#[tokio::test]
async fn joins_a_long_message_from_its_chunks() {
    let old = OldFolder::with_empty_chat();
    store(&old, json!([{"$maka": "session-message-chunks-v1"}]));
    let long =
        json!({"type": "user", "id": "m", "turnId": "t", "ts": 0, "text": "Größe"}).to_string();
    let inside_a_letter = long.find('ö').unwrap() + 1;
    let (first, second) = long.as_bytes().split_at(inside_a_letter);
    for (data, index) in [first, second].into_iter().zip(0..) {
        old.insert(
            "session_message_chunks",
            "session_id,sequence,chunk_index,data,sha256",
            vec![
                text("chat"),
                Cell::Integer(0),
                Cell::Integer(index),
                Cell::Blob(data.into()),
                text(&"0".repeat(64)),
            ],
        );
    }
    let chat = old.read("chat").await.unwrap();
    assert_eq!(
        chat.archived_tables,
        [
            "session_metadata",
            "session_message_chunks",
            "session_messages"
        ]
    );
    assert_eq!(chat.messages, [json!(["user", "Größe"])]);
}

#[tokio::test]
async fn names_a_chat_without_a_title_after_its_id() {
    let old = OldFolder::with_empty_chat();
    store(&old, json!([{"type": "user", "text": "Go"}]));
    old.execute("UPDATE session_metadata SET name=' '");
    assert_eq!(old.read("chat").await.unwrap().title, "chat");
}

#[tokio::test]
async fn keeps_the_order_that_0_1_recorded_for_a_step() {
    let step = |order: Value| {
        read_stored(json!([
            {"type": "tool_call", "id": "a", "toolName": "Search", "args": {}, "stepId": "s"},
            {"type": "tool_result", "toolUseId": "a", "isError": false,
             "content": {"kind": "json", "value": ["found"]}},
            {"type": "assistant", "id": "s", "text": "Here", "thinking": {"text": "Look"},
             "contentOrder": order},
        ]))
    };
    let result = json!(["tool", "maka02_0_0_0", ["found"]]);
    assert_eq!(
        step(json!(["thinking", "tools", "text"])).await,
        [
            json!(["assistant", {"thinking": "Look"}, {"maka02_0_0_0": {"Search": {}}}]),
            result.clone(),
            json!(["assistant", "Here"]),
        ]
    );
    assert_eq!(
        step(json!(["text", "tools", "thinking"])).await,
        [
            json!(["assistant", "Here", {"maka02_0_0_0": {"Search": {}}}]),
            result,
            json!(["assistant", {"thinking": "Look"}]),
        ]
    );
}

#[tokio::test]
async fn keeps_calls_apart_when_a_provider_repeats_their_id() {
    let call = json!({"type": "tool_call", "id": "a", "toolName": "Bash", "args": {}});
    let result = |text: &str| {
        json!({"type": "tool_result", "toolUseId": "a", "isError": false,
            "content": {"kind": "text", "text": text}})
    };
    let messages = read_stored(json!([
        {"type": "user", "text": "Go"},
        call,
        result("one"),
        {"type": "assistant", "text": "Between"},
        call,
        result("two"),
        result("corrected"),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["user", "Go"]),
            json!(["assistant", {"maka02_0_0_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "one"]),
            json!(["assistant", "Between"]),
            json!(["assistant", {"maka02_0_2_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_2_0", "corrected"]),
        ]
    );
}

#[tokio::test]
async fn keeps_what_a_prompt_refers_to() {
    let messages = read_stored(json!([{
        "type": "user", "text": "Use the skill: check this", "displayText": "/check this",
        "quotes": [{"text": "One", "sourceTurnId": "t0"}, {"text": "Two", "label": "Answer"}],
        "inlineReferences": [{"kind": "skill", "value": "/check", "label": "check", "start": 0}],
    }]))
    .await;
    assert_eq!(
        messages,
        [json!(["user", {
            "text": "Use the skill: check this",
            "display_text": "/check this",
            "quotes": [{"text": "One", "sourceTurnId": "t0"}, {"text": "Two", "label": "Answer"}],
            "inline_references": [{"kind": "skill", "value": "/check", "label": "check", "start": 0}],
        }])]
    );
}

#[tokio::test]
async fn opens_the_uploads_of_a_prompt_and_names_missing_ones() {
    let old = OldFolder::with_empty_chat();
    old.file("artifacts/chat/plan", b"%PDF");
    for id in ["plan", "gone"] {
        old.insert(
            "artifact_records",
            "artifact_id,session_id,created_at,relative_path,record_json",
            vec![
                text(id),
                text("chat"),
                Cell::Integer(0),
                text(&format!("chat/{id}")),
                text(""),
            ],
        );
    }
    let attachments = ["plan", "gone", "deleted"].map(|id| {
        json!({"name": format!("{id}.pdf"), "mimeType": "application/pdf",
               "ref": {"kind": "session_file", "relativePath": id}})
    });
    store(
        &old,
        json!([{
            "type": "user", "text": "Use the skill: check this", "displayText": "/check this",
            "attachments": attachments,
        }]),
    );
    assert_eq!(
        old.read("chat").await.unwrap().messages,
        [json!(["user", {
            "text": "Use the skill: check this\n[gone.pdf]\n[deleted.pdf]",
            "display_text": "/check this\n[gone.pdf]\n[deleted.pdf]",
        }, {"file": "plan.pdf", "type": "application/pdf", "bytes": 4}])]
    );
}

#[tokio::test]
async fn tells_the_prompt_of_a_scheduled_task_from_one_the_user_wrote() {
    let messages = read_stored(json!([
        {"type": "user", "text": "Write the report", "displayText": "Report",
         "origin": {"kind": "scheduled_task"}},
        {"type": "user", "text": "Thanks"},
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["context", {"text": "Write the report", "display_text": "Report"}]),
            json!(["user", "Thanks"]),
        ]
    );
}

#[tokio::test]
async fn tells_a_call_that_failed_from_one_without_a_result() {
    let messages = read_stored(json!([
        {"type": "tool_call", "id": "a", "toolName": "Bash", "args": {}, "stepId": "s"},
        {"type": "tool_call", "id": "b", "toolName": "Bash", "args": {}, "stepId": "s"},
        {"type": "tool_result", "toolUseId": "a", "isError": true,
         "content": {"kind": "text", "text": "half"}},
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["assistant", {"maka02_0_0_0": {"Bash": {}}}, {"maka02_0_0_1": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "error", "half"]),
            json!(["tool", "maka02_0_0_1", "error", UNKNOWN]),
        ]
    );
}

#[tokio::test]
async fn calls_a_tool_without_a_usable_name_tool() {
    let messages = read_stored(json!([
        {"type": "tool_call", "id": "a", "toolName": "", "args": {}},
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["assistant", {"maka02_0_0_0": {"tool": {}}}]),
            json!(["tool", "maka02_0_0_0", "error", UNKNOWN]),
        ]
    );
}

#[tokio::test]
async fn leaves_out_the_calls_of_a_script_that_the_model_did_not_see() {
    let messages = read_stored(json!([
        {"type": "tool_call", "id": "a", "toolName": "exec", "args": {}, "origin": "provider"},
        {"type": "tool_call", "id": "b", "toolName": "Read", "args": {}, "origin": "code_mode"},
        {"type": "tool_result", "toolUseId": "b", "isError": false, "origin": "code_mode",
         "content": {"kind": "text", "text": "long"}},
        {"type": "tool_result", "toolUseId": "a", "isError": false, "origin": "provider",
         "content": {"kind": "text", "text": "short"}},
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["assistant", {"maka02_0_0_0": {"exec": {}}}]),
            json!(["tool", "maka02_0_0_0", "short"]),
        ]
    );
}

#[tokio::test]
async fn reads_text_that_was_cut_inside_an_emoji() {
    let old = OldFolder::with_empty_chat();
    store(&old, json!([{"type": "user", "text": "CUT"}]));
    old.execute(
        r#"UPDATE session_messages SET record_json=replace(record_json,'CUT','\ud83d\ude00 \\ud83d \ud83d')"#,
    );
    assert_eq!(
        old.read("chat").await.unwrap().messages,
        [json!(["user", "😀 \\ud83d \u{fffd}"])]
    );
}

#[tokio::test]
async fn refuses_a_chat_without_messages() {
    let old = OldFolder::with_empty_chat();
    assert!(matches!(
        old.read("chat").await,
        Err(Error::Invalid("source contains no readable conversation"))
    ));
}

#[tokio::test]
async fn opens_only_files_inside_the_data_folder() {
    let old = OldFolder::new(V0_1);
    old.file("secret", b"secret");
    std::fs::create_dir_all(old.root.join(IMAGE_OF_0_1)).unwrap();
    assert!(matches!(old.read(CHAT_OF_0_1).await, Err(Error::Read(_))));
    #[cfg(unix)]
    {
        let link = old.root.join(IMAGE_OF_0_1);
        std::fs::remove_dir(&link).unwrap();
        std::os::unix::fs::symlink(old.root.join("secret"), &link).unwrap();
        assert!(matches!(old.read(CHAT_OF_0_1).await, Err(Error::Read(_))));
    }
    old.execute("UPDATE artifact_records SET relative_path='../secret'");
    assert!(matches!(old.read(CHAT_OF_0_1).await, Err(Error::Read(_))));
}

fn ids(page: &Page) -> Vec<&str> {
    page.entries.iter().map(|entry| entry.id.as_str()).collect()
}

#[tokio::test]
async fn lists_and_reads_only_chats_that_0_2_listed() {
    let old = OldFolder::empty();
    old.session("plain", 10, None, json!({}));
    old.session("subagent", 20, None, json!({}));
    old.execute(
        "UPDATE session_metadata SET subagent_parent_session_id='plain' WHERE session_id='subagent'",
    );
    assert!(matches!(
        old.read("subagent").await,
        Err(Error::Invalid("Maka 0.2 session is missing"))
    ));
    for (id, header) in [
        ("importing", json!({"transcriptLedgerVersion": 0})),
        (
            "copying",
            json!({"conversationCopy": {"state": "preparing"}}),
        ),
        ("side", json!({"labels": ["mode:side_conversation"]})),
        ("assistant", json!({"labels": ["personal-assistant"]})),
        (
            "background",
            json!({"labels": ["personal-assistant-background"]}),
        ),
        ("workhub", json!({"role": "workhub_coordination"})),
    ] {
        old.session(id, 60, None, header);
        assert!(matches!(old.read(id).await, Err(Error::Unsupported(_))));
    }
    assert_eq!(ids(&old.list(query()).await), ["plain"]);
}

#[tokio::test]
async fn lists_the_newest_finished_version_of_an_edited_chat() {
    let old = OldFolder::empty();
    let copied = json!({"conversationCopy": {"state": "committed"}});
    for (id, last, header) in [
        ("edited", 30, json!({})),
        ("edited-2", 40, json!({"revisionState": "committed"})),
        ("edited-3", 50, json!({"revisionState": "preparing"})),
        ("edited-4", 70, copied.clone()),
    ] {
        old.session(id, last, Some("edited"), header);
    }
    old.session("branch", 3, None, copied);
    old.session("empty", 80, None, json!({}));
    old.execute(
        "UPDATE session_metadata SET last_message_at=NULL WHERE session_id IN ('branch','edited-4','empty')",
    );
    let page = old.list(query()).await;
    assert_eq!(ids(&page), ["edited-2", "branch"]);
    assert_eq!(page.entries[1].updated_at, Some(2));
}

#[tokio::test]
async fn pages_through_chats_and_keeps_a_damaged_one() {
    let old = OldFolder::empty();
    old.session("first", 30, None, json!({"cwd": "/work"}));
    old.session("archived", 20, None, json!({"isArchived": true}));
    old.session("damaged", 10, None, json!({}));
    old.execute("UPDATE session_metadata SET payload_json='{' WHERE session_id='damaged'");
    let one = || Query {
        limit: 1,
        ..query()
    };
    let page = old.list(one()).await;
    assert_eq!(ids(&page), ["first"]);
    assert_eq!(page.entries[0].cwd.as_deref(), Some("/work"));
    let page = old
        .list(Query {
            cursor: page.next,
            ..one()
        })
        .await;
    assert_eq!(ids(&page), ["damaged"]);
    assert!(page.next.is_none());
    assert!(matches!(old.read("damaged").await, Err(Error::Json(_))));
    let page = old
        .list(Query {
            include_archived: true,
            ..query()
        })
        .await;
    assert_eq!(ids(&page), ["first", "archived", "damaged"]);
    assert!(page.entries[1].archived);
}

const NOT_STARTED: &str = "TOOL_NOT_STARTED: The session was interrupted before the tool started.";
const UNKNOWN: &str = "TOOL_OUTCOME_UNKNOWN: The session was interrupted. The tool may have run, but its result was not recorded.";

#[tokio::test]
async fn reads_a_chat_of_0_2() {
    let old = OldFolder::new(V0_2);
    let expected = |image: Value| {
        [
            json!(["user", "Fix the parser please"]),
            json!([
                "assistant",
                {"thinking": "The user wants the parser fixed. Look first."},
                "I will read the parser.",
                {"maka02_0_0_0": {"Read": {"path": "/work/parser.py"}}},
                {"maka02_0_0_1": {"Read": {"path": "/work/red.png"}}},
            ]),
            json!(["tool", "maka02_0_0_0", {
                "content": "def parse(x):\n    return x\n",
                "next": null, "offset": 0, "returnedLines": 3, "totalLines": 3,
            }]),
            json!(["tool", "maka02_0_0_1", image]),
            json!([
                "assistant",
                {"thinking": "Now run it."},
                {"maka02_0_1_0": {"Bash": {"command": "echo hello; ls"}}},
            ]),
            json!(["tool", "maka02_0_1_0", listing(None)]),
            json!(["assistant", "The parser is fine.\n\nIt returns its input."]),
            json!(["user", "And a second question"]),
            json!(["assistant", "Second answer."]),
        ]
    };
    let without_the_database = old.read(CHAT_OF_0_2).await.unwrap();
    assert_eq!(without_the_database.messages, expected(json!("[image]")));

    old.execute_in("context-offload.sqlite", V0_2_OFFLOAD);
    let without_the_file = old.read(CHAT_OF_0_2).await.unwrap();
    assert_eq!(without_the_file.messages, expected(json!("[image]")));

    old.file(IMAGE_OF_0_2, b"image");
    let complete = old.read(CHAT_OF_0_2).await.unwrap();
    assert_eq!(
        complete.messages,
        expected(json!({"file": "image", "type": "image/png", "bytes": 5}))
    );
    assert_eq!(
        complete.archived_tables,
        ["session_metadata", "context_refs", "runtime_events"]
    );
}

async fn read_logged(events: Value) -> Vec<Value> {
    let old = OldFolder::with_empty_chat();
    old.execute("UPDATE session_metadata SET payload_json='{\"transcriptLedgerVersion\":1}'");
    let Value::Array(events) = events else {
        panic!("events come in a list");
    };
    for (mut event, ordinal) in events.into_iter().zip(1..) {
        let id = format!("e{ordinal}");
        let fields = event.as_object_mut().unwrap();
        fields.insert("id".into(), json!(id));
        fields.insert("ts".into(), json!(ordinal));
        fields.entry("runId").or_insert(json!("r"));
        fields.entry("turnId").or_insert(json!("t"));
        old.insert(
            "runtime_events",
            "event_id,session_id,invocation_id,run_id,turn_id,event_seq,event_kind,payload_json,committed_at",
            vec![
                text(&id),
                text("chat"),
                text(""),
                text(""),
                text(""),
                Cell::Integer(ordinal),
                text(""),
                text(&event.to_string()),
                Cell::Integer(ordinal),
            ],
        );
        old.insert(
            "runtime_session_event_ordinals",
            "session_id,ordinal,event_id",
            vec![text("chat"), Cell::Integer(ordinal), text(&id)],
        );
    }
    old.read("chat").await.unwrap().messages
}

fn opened(source: &str, lineage: Value) -> Value {
    json!({"role": "system", "content": {
        "kind": "invocation_opened", "source": {"kind": source}, "lineage": lineage,
    }})
}
fn asked(text: &str) -> Value {
    json!({"role": "user", "content": {"kind": "text", "text": text}})
}
fn said(step: &str, text: &str) -> Value {
    json!({"role": "model", "refs": {"providerEventId": step}, "content": {"kind": "text", "text": text}})
}
fn thought(step: &str, text: &str) -> Value {
    json!({"role": "model", "refs": {"providerEventId": step}, "content": {"kind": "thinking", "text": text}})
}
fn called(step: &str, id: &str) -> Value {
    json!({"role": "model", "refs": {"stepId": step}, "content": {
        "kind": "function_call", "id": id, "name": "Bash", "args": {},
    }})
}
fn returned(id: &str, text: &str) -> Value {
    json!({"role": "tool", "content": {
        "kind": "function_response", "id": id, "name": "Bash",
        "result": {"kind": "text", "text": text},
    }})
}
fn with(mut event: Value, pointer: [&str; 2], value: Value) -> Value {
    event[pointer[0]][pointer[1]] = value;
    event
}
fn of(run: &str, turn: &str, mut event: Value) -> Value {
    event["runId"] = json!(run);
    event["turnId"] = json!(turn);
    event
}
fn hidden(mut event: Value) -> Value {
    event["modelVisibility"] = json!("hidden");
    event
}

#[tokio::test]
async fn says_that_a_call_did_not_start_only_if_0_2_recorded_starts() {
    let messages = read_logged(json!([
        with(
            opened("fresh", json!({})),
            ["actions", "runtimeProtocol"],
            json!({"toolBoundary": "t1"}),
        ),
        called("s", "a"),
        called("s", "b"),
        {"role": "system", "actions": {"toolDispatch": {"providerToolCallId": "b"}}},
        with(
            called("s", "c"),
            ["content", "providerExecuted"],
            json!(true)
        ),
        of("untracked", "t", opened("fresh", json!({}))),
        of("untracked", "t", called("s", "d")),
        of(
            "untracked",
            "t",
            json!({"role": "system", "actions": {"toolDispatch": {"providerToolCallId": "a"}}})
        ),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["assistant", {"maka02_0_0_0": {"Bash": {}}}, {"maka02_0_0_1": {"Bash": {}}}, {"maka02_0_0_2": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "error", NOT_STARTED]),
            json!(["tool", "maka02_0_0_1", "error", UNKNOWN]),
            json!(["tool", "maka02_0_0_2", "error", UNKNOWN]),
            json!(["assistant", {"maka02_0_1_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_1_0", "error", UNKNOWN]),
        ]
    );
}

#[tokio::test]
async fn leaves_out_the_logged_calls_of_a_script_too() {
    let by_script = |mut event: Value| {
        event["origin"] = json!("code_mode");
        event
    };
    let messages = read_logged(json!([
        opened("fresh", json!({})),
        called("s", "a"),
        by_script(called("s", "b")),
        by_script(returned("b", "long")),
        returned("a", "short"),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["assistant", {"maka02_0_0_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "short"]),
        ]
    );
}

#[tokio::test]
async fn starts_a_new_answer_after_a_call() {
    let messages = read_logged(json!([
        opened("fresh", json!({})),
        said("step", "First"),
        thought("step", "Think"),
        called("step", "a"),
        returned("a", "found"),
        thought("step", "Good"),
        said("step", "Here"),
        called("step", "b"),
        asked("Wait"),
        returned("b", "late"),
        returned("orphan", "nothing"),
        said("step", "Done"),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["assistant", {"thinking": "Think"}, "First", {"maka02_0_0_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "found"]),
            json!(["assistant", {"thinking": "Good"}, "Here", {"maka02_0_1_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_1_0", "late"]),
            json!(["user", "Wait"]),
            json!(["assistant", "Done"]),
        ]
    );
}

#[tokio::test]
async fn follows_turns_over_runs_and_leaves_subagents_out() {
    let messages = read_logged(json!([
        opened("fresh", json!({})),
        asked("One"),
        of("r2", "t2", opened("fresh", json!({}))),
        of("r2", "t2", asked("Two")),
        of("child", "t", opened("fresh", json!({"parentRunId": "r"}))),
        of("child", "t", said("s", "Hidden")),
        of(
            "helper",
            "t",
            opened("handoff", json!({"parentRunId": "r", "agentId": "a"}))
        ),
        of("helper", "t", said("s", "Hidden")),
        called("step", "a"),
        of("next", "t", opened("handoff", json!({"parentRunId": "r"}))),
        of("next", "t", called("step", "a")),
        of("next", "t", returned("a", "second")),
        of("r2", "t2", said("s", "Bye")),
        returned("a", "first"),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["user", "One"]),
            json!(["assistant", {"maka02_0_0_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "first"]),
            json!(["assistant", {"maka02_0_1_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_1_0", "second"]),
            json!(["user", "Two"]),
            json!(["assistant", "Bye"]),
        ]
    );
}

#[tokio::test]
async fn puts_the_text_of_a_converted_step_before_its_calls() {
    let converted = |mut event: Value| {
        event["refs"] = json!({"storedMessageId": "s"});
        event
    };
    let messages = read_logged(json!([
        opened("fresh", json!({})),
        called("s", "a"),
        returned("a", "found"),
        converted(said("", "I will look.")),
        converted(thought("", "Look")),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["assistant", {"thinking": "Look"}, "I will look.", {"maka02_0_0_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "found"]),
        ]
    );
}

#[tokio::test]
async fn reads_what_only_0_2_attached_to_a_message() {
    let card = json!({"title": "Report", "items": [
        {"title": "Build", "facts": [{"label": "Status", "value": "green"}]},
    ]});
    let origin = |kind: &str| with(asked(kind), ["content", "origin"], json!({"kind": kind}));
    let messages = read_logged(json!([
        opened("fresh", json!({})),
        origin("external_connector"),
        origin("scheduled_task"),
        {"role": "user", "content": {
            "kind": "text", "text": "Check",
            "quotes": [
                {"text": "One", "comment": "Why?", "sourceSessionId": "other",
                 "sourceSessionName": "Other chat", "sourceCapturedAt": 5, "sourceTruncated": true},
                {"text": "Two", "comment": " "},
            ],
            "directoryReferences": [{"hostId": "local", "path": "/work"}],
        }},
        called("s", "a"),
        with(returned("a", "half"), ["content", "outcome"], json!("aborted")),
        with(said("s", "Done."), ["content", "card"], card),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["user", "external_connector"]),
            json!(["context", "scheduled_task"]),
            json!(["user", {
                "text": "Check",
                "display_text": null,
                "quotes": [
                    {"text": "One", "note": "Why?", "source": {
                        "sessionId": "other", "sessionName": "Other chat", "capturedAt": 5,
                        "truncated": true,
                    }},
                    {"text": "Two"},
                ],
                "directory_references": [{"hostId": "local", "path": "/work"}],
            }]),
            json!(["assistant", {"maka02_0_0_0": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "error", "half"]),
            json!(["assistant", "Done.\n\nReport\nBuild\nStatus: green"]),
        ]
    );
}

#[tokio::test]
async fn keeps_an_answer_that_broke_off_only_if_no_other_followed() {
    let mut unfinished = said("s0", "The");
    unfinished["partial"] = json!(true);
    let messages = read_logged(json!([
        opened("fresh", json!({})),
        asked("Why?"),
        unfinished,
        hidden(said("s0", "The ans")),
        hidden(thought("s1", "Because")),
        hidden(said("s1", "The answer is fo")),
        asked("Hello?"),
        said("s2", "The answer is 42."),
        of("r", "t2", asked("And then?")),
        of("r", "t2", hidden(said("s3", "Anyth"))),
        of("r", "t2", hidden(said("s4", ""))),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["user", "Why?"]),
            json!(["user", "Hello?"]),
            json!(["assistant", "The answer is 42."]),
            json!(["user", "And then?"]),
            json!([
                "assistant",
                "Anyth\n\n[Response stream ended before completion]"
            ]),
        ]
    );
}

#[tokio::test]
async fn keeps_an_answer_that_broke_off_before_the_prompt_that_followed() {
    let messages = read_logged(json!([
        opened("fresh", json!({})),
        asked("Why?"),
        hidden(said("s", "The answer is fo")),
        asked("Hello?"),
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["user", "Why?"]),
            json!([
                "assistant",
                "The answer is fo\n\n[Response stream ended before completion]"
            ]),
            json!(["user", "Hello?"]),
        ]
    );
}

#[tokio::test]
async fn shows_the_version_of_a_result_that_the_model_saw() {
    let projected = |id: &str, projection: Value| {
        with(
            returned(id, "for the user"),
            ["content", "modelProjection"],
            projection,
        )
    };
    let failure = json!({"kind": "failure", "message": "Too large"});
    let image = json!({"kind": "image", "mimeType": "image/png",
        "ref": {"kind": "session_file", "relativePath": "deleted"}});
    let messages = read_logged(json!([
        opened("fresh", json!({})),
        called("s", "short"),
        called("s", "denied"),
        called("s", "failed"),
        called("s", "image"),
        projected("short", json!({"kind": "text", "text": "short"})),
        projected("denied", json!({"kind": "execution_denied"})),
        projected("failed", failure.clone()),
        with(projected("image", failure), ["content", "result"], image),
    ]))
    .await;
    assert_eq!(
        messages[1..],
        [
            json!(["tool", "maka02_0_0_0", "short"]),
            json!(["tool", "maka02_0_0_1", "error", "The tool call was denied."]),
            json!(["tool", "maka02_0_0_2", "error", "Too large"]),
            json!(["tool", "maka02_0_0_3", "[image]"]),
        ]
    );
}
