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
    Error, ExactContent, ExactMessage, ExactPart, ExactRecord,
    source::{Location, Selection, Source},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};

const V0_1: &str = include_str!("maka02/0.1.11.sql");
const CHAT_OF_0_1: &str = "a412a4a6-c946-4a42-ae06-ba654b95d822";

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

    fn with_empty_chat() -> Self {
        let schema: Vec<_> = V0_1
            .lines()
            .filter(|line| line.starts_with("CREATE"))
            .collect();
        let old = Self::new(&schema.join("\n"));
        old.execute(
            "INSERT INTO session_metadata (session_id,payload_json,created_at,name,is_flagged,is_archived,has_unread,backend,llm_connection_slug,model,metadata_version,committed_at) VALUES ('chat','{}',0,'chat',0,0,0,'','','',1,0)",
        );
        old
    }

    fn execute(&self, statements: &str) {
        let queries: Vec<_> = statements
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with("--"))
            .map(|sql| database::Query {
                sql: sql.into(),
                parameters: vec![],
            })
            .collect();
        database::query::execute_fixture(&self.root.join("runtime.sqlite"), &queries).unwrap();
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

fn outline(message: &ExactMessage) -> Value {
    let mut parts = vec![json!(message.role)];
    for part in &message.parts {
        match part {
            ExactPart::Input { content, media } => {
                parts.push(match json!(content) {
                    extended if *content != content.text.clone().into() => extended,
                    _ => json!(content.text),
                });
                assert!(media.is_empty());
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
                    ExactContent::Media(_) => panic!("0.2 stored a file"),
                }));
            }
            _ => panic!("0.2 stored no such part"),
        }
    }
    Value::Array(parts)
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
async fn reads_a_chat_of_0_1() {
    let old = OldFolder::new(V0_1);
    old.execute("DROP TABLE session_message_chunks");
    let chat = old.read(CHAT_OF_0_1).await.unwrap();
    assert_eq!(chat.title, "Is the parser fine?");
    assert_eq!(chat.cwd.as_deref(), Some("/work"));
    assert_eq!(
        chat.archived_tables,
        ["session_metadata", "session_messages"]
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
            json!(["tool", "maka02_0_0_1", "[image]"]),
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

const UNKNOWN: &str = "TOOL_OUTCOME_UNKNOWN: The session was interrupted. The tool may have run, but its result was not recorded.";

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
