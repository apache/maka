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

//! The SQL file holds a chat that the old app wrote itself.
use super::{DatabaseSource, Records, owner};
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
    source::{Location, Selection, Source},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};

const V0_1: &str = include_str!("maka02/0.1.11.sql");
const CHAT_OF_0_1: &str = "a412a4a6-c946-4a42-ae06-ba654b95d822";
const IMAGE_OF_0_1: &str =
    "artifacts/a412a4a6-c946-4a42-ae06-ba654b95d822/0e92f9f0-815b-468d-8c72-de8abe8d591d-red.png";

/// A data folder of the old app.
struct Old {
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

impl Old {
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
        old.execute("runtime.sqlite", runtime);
        old
    }

    fn empty() -> Self {
        let schema: Vec<_> = V0_1
            .lines()
            .filter(|line| line.starts_with("CREATE"))
            .collect();
        Self::new(&schema.join("\n"))
    }

    /// Runs one statement per line.
    fn execute(&self, database: &str, statements: &str) {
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

    /// `last` is the time of the last message. The chat is one older.
    fn session(&self, id: &str, last: i64, root: Option<&str>, header: Value) {
        self.insert(
            "session_metadata",
            "session_id,payload_json,created_at,last_message_at,name,is_flagged,is_archived,
             revision_root_session_id,has_unread,backend,llm_connection_slug,model,
             metadata_version,committed_at",
            vec![
                text(id),
                text(&header.to_string()),
                Cell::Integer(last - 1),
                Cell::Integer(last),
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

/// `[role, part, …]`, with thoughts as `{"thinking"}`, calls as `{id: {tool: input}}`, and
/// results as `{id: visible content}` or `{id, "error"}`.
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

fn listing() -> Value {
    json!({
        "cmd": "echo hello; ls", "cwd": "/work", "exitCode": 0, "kind": "terminal",
        "status": "completed",
        "output": {
            "latestStream": "stdout", "mode": "pipes", "redacted": false, "stderr": "",
            "stderrTruncated": false, "stdout": "hello\nparser.py\nred.png\n",
            "stdoutTruncated": false,
        },
    })
}

/// Reads messages of the turn `t` as 0.1 stored them, one row each.
async fn stored(messages: Value) -> Vec<Value> {
    let old = Old::empty();
    old.session("chat", 1, None, json!({}));
    store(&old, messages);
    old.read("chat").await.unwrap().messages
}

fn store(old: &Old, messages: Value) {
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
async fn reads_a_chat_of_0_1() {
    let old = Old::new(V0_1);
    old.file(IMAGE_OF_0_1, b"image");
    old.execute("runtime.sqlite", "DROP TABLE session_message_chunks");
    let chat = old.read(CHAT_OF_0_1).await.unwrap();
    assert_eq!(chat.title, "Is the parser fine?");
    assert_eq!(chat.cwd.as_deref(), Some("/work"));
    assert_eq!(
        chat.archived_tables,
        ["session_metadata", "artifact_records", "session_messages"]
    );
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
            json!(["tool", "maka02_0_1_0", listing()]),
            json!(["assistant", "The parser is fine.\n\nIt returns its input."]),
        ]
    );
}

#[tokio::test]
async fn puts_stored_messages_in_order_and_joins_long_ones() {
    let old = Old::empty();
    old.session("chat", 1, None, json!({}));
    store(
        &old,
        json!([
            {"type": "user", "text": "Go", "ts": 1},
            {"type": "tool_call", "id": "a", "toolName": "Bash", "args": {}, "stepId": "s"},
            {"$maka": "session-message-chunks-v1"},
            {"type": "tool_result", "toolUseId": "a", "isError": true,
             "content": {"kind": "text", "text": "bad"}},
            {"type": "assistant", "text": "Bye", "ts": 6},
            {"type": "system_note", "turnId": null},
            {"type": "user", "text": "Stop", "ts": 5},
            {"type": "user", "text": "Next", "ts": 0, "turnId": "next"},
        ]),
    );
    let long = json!({"type": "assistant", "id": "s", "turnId": "t", "ts": 2, "text": "Größe",
        "thinking": {"text": "ab", "parts": [{"text": "a"}, {"text": "b"}]}})
    .to_string();
    let inside_a_letter = long.find('ö').unwrap() + 1;
    let (first, second) = long.as_bytes().split_at(inside_a_letter);
    for (data, index) in [first, second].into_iter().zip(0..) {
        old.insert(
            "session_message_chunks",
            "session_id,sequence,chunk_index,data,sha256",
            vec![
                text("chat"),
                Cell::Integer(2),
                Cell::Integer(index),
                Cell::Blob(data.into()),
                text(&"0".repeat(64)),
            ],
        );
    }
    old.execute("runtime.sqlite", "UPDATE session_metadata SET name=' '");
    let chat = old.read("chat").await.unwrap();
    assert_eq!(chat.title, "chat");
    assert_eq!(
        chat.archived_tables,
        [
            "session_metadata",
            "session_message_chunks",
            "session_messages"
        ]
    );
    assert_eq!(
        chat.messages,
        [
            json!(["user", "Go"]),
            json!(["assistant", {"thinking": "a"}, {"thinking": "b"}, "Größe", {"maka02_0_0_0": {"Bash": {}}}]),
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
async fn keeps_the_order_that_0_1_recorded_for_a_step() {
    let step = |order: Value| {
        stored(json!([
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
    let messages = stored(json!([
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
    let old = Old::empty();
    old.session("chat", 1, None, json!({}));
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
            "quotes": [{"text": "One", "sourceTurnId": "t0"}, {"text": "Two", "label": "Answer"}],
            "inlineReferences": [{"kind": "skill", "value": "/check", "label": "check", "start": 0}],
        }]),
    );
    assert_eq!(
        old.read("chat").await.unwrap().messages,
        [json!(["user", {
            "text": "Use the skill: check this\n[gone.pdf]\n[deleted.pdf]",
            "display_text": "/check this\n[gone.pdf]\n[deleted.pdf]",
            "quotes": [{"text": "One", "sourceTurnId": "t0"}, {"text": "Two", "label": "Answer"}],
            "inline_references": [{"kind": "skill", "value": "/check", "label": "check", "start": 0}],
        }, {"file": "plan.pdf", "type": "application/pdf", "bytes": 4}])]
    );
}

const UNKNOWN: &str = "TOOL_OUTCOME_UNKNOWN: The session was interrupted. The tool may have run, but its result was not recorded.";

#[tokio::test]
async fn tells_who_wrote_a_prompt_and_how_a_call_ended() {
    let messages = stored(json!([
        {"type": "user", "text": "From a schedule", "origin": {"kind": "scheduled_task"}},
        {"type": "tool_call", "id": "a", "toolName": "Bash", "args": {}, "stepId": "s"},
        {"type": "tool_call", "id": "b", "toolName": "Bash", "args": {}, "stepId": "s"},
        {"type": "tool_result", "toolUseId": "a", "isError": true,
         "content": {"kind": "text", "text": "half"}},
    ]))
    .await;
    assert_eq!(
        messages,
        [
            json!(["context", "From a schedule"]),
            json!(["assistant", {"maka02_0_0_0": {"Bash": {}}}, {"maka02_0_0_1": {"Bash": {}}}]),
            json!(["tool", "maka02_0_0_0", "error", "half"]),
            json!(["tool", "maka02_0_0_1", "error", UNKNOWN]),
        ]
    );
}

#[tokio::test]
async fn reads_text_that_was_cut_inside_an_emoji() {
    let old = Old::empty();
    old.session("chat", 1, None, json!({}));
    store(&old, json!([{"type": "user", "text": "CUT"}]));
    old.execute(
        "runtime.sqlite",
        r#"UPDATE session_messages SET record_json=replace(record_json,'CUT','\ud83d\ude00 \\ud83d \ud83d')"#,
    );
    assert_eq!(
        old.read("chat").await.unwrap().messages,
        [json!(["user", "😀 \\ud83d \u{fffd}"])]
    );
}

#[tokio::test]
async fn opens_only_files_inside_the_data_folder() {
    let old = Old::new(V0_1);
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
    old.execute(
        "runtime.sqlite",
        "UPDATE artifact_records SET relative_path='../secret'",
    );
    assert!(matches!(old.read(CHAT_OF_0_1).await, Err(Error::Read(_))));
}

#[tokio::test]
async fn reads_only_chats_that_0_2_listed() {
    let old = Old::empty();
    old.session("plain", 10, None, json!({}));
    old.session("subagent", 20, None, json!({}));
    old.execute(
        "runtime.sqlite",
        "UPDATE session_metadata SET subagent_parent_session_id='plain' WHERE session_id='subagent'",
    );
    for unreadable in ["subagent", "plain"] {
        assert!(matches!(old.read(unreadable).await, Err(Error::Invalid(_))));
    }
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
}
