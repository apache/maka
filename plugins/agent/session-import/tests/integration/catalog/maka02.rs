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
use super::{DatabaseSource, Records, owner};
use maka_agent_facts::model::{ModelPart, TextKind, ToolInput};
use maka_capabilities::filesystem::{ReadRoot, database};
use maka_session_import::{
    Error, ExactContent, ExactPart,
    source::{Location, Selection, Source},
};
use serde_json::{Value, json};
use std::path::PathBuf;

const V0_1: &str = include_str!("maka02/0.1.11.sql");
const V0_2: &str = include_str!("maka02/0.2.2.sql");
const CHAT_OF_0_1: &str = "a412a4a6-c946-4a42-ae06-ba654b95d822";
const CHAT_OF_0_2: &str = "26464e76-acca-4c24-9925-8ec3ff87dcc1";

struct OldFolder {
    _directory: tempfile::TempDir,
    root: PathBuf,
    source: Source,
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

    /// Puts other rows into a table of the saved chat.
    fn rewrite(&self, table: &str, cells: &str, rows: Value) {
        self.execute(&format!("DELETE FROM {table}"));
        for (n, fields) in (1..).zip(rows.as_array().unwrap()) {
            let mut row = json!({"id": n.to_string(), "ts": n, "turnId": "t", "runId": "r"});
            let fields = fields.as_object().unwrap().clone();
            row.as_object_mut().unwrap().extend(fields);
            let cells = cells
                .replace("$n", &n.to_string())
                .replace("$row", &format!("'{row}'"));
            self.execute(&format!(
                "INSERT INTO {table} SELECT {cells} FROM session_metadata"
            ));
        }
    }

    async fn views(&self) -> DatabaseSource {
        DatabaseSource {
            view: ReadRoot::open(&self.root)
                .await
                .unwrap()
                .bind_scope(&owner()),
        }
    }

    async fn read(&self, session: &str) -> Result<Vec<String>, Error> {
        let mut records = Records::default();
        let selection = Selection {
            source_id: self.source.id,
            source_revision: 1,
            session_id: session.into(),
            path: "runtime.sqlite".into(),
        };
        let chat = self
            .source
            .read_exact(&self.views().await, &selection, &mut records)
            .await?;
        let mut lines = vec![format!("{} in {}", chat.title, chat.cwd.unwrap())];
        for message in records.0.iter().flat_map(|record| &record.messages) {
            let turn = message.turn_ordinal.0;
            for part in &message.parts {
                lines.push(format!("{turn} {}", line(part)));
            }
        }
        Ok(lines)
    }
}

fn line(part: &ExactPart) -> String {
    match part {
        ExactPart::Input { content, .. } => format!("asks: {}", content.text),
        ExactPart::Model {
            part: ModelPart::Text {
                text, text_kind, ..
            },
        } => match text_kind {
            TextKind::Text => format!("says: {text}"),
            TextKind::Thinking => format!("thinks: {text}"),
        },
        ExactPart::Model {
            part: ModelPart::ToolCall { call },
        } => {
            let ToolInput::Json(input) = &call.input else {
                panic!("0.2 stored parsed input");
            };
            format!("calls {}: {} {input}", call.id, call.name)
        }
        ExactPart::ToolReturn {
            call_id,
            is_error,
            projection,
            ..
        } => {
            let outcome = if *is_error { "failed" } else { "returned" };
            let output: String = projection.iter().map(shown).collect();
            format!("{call_id} {outcome}: {output}")
        }
        _ => panic!("0.2 stored no such part"),
    }
}

fn shown(content: &ExactContent) -> String {
    match content {
        ExactContent::Text(text) => match serde_json::from_str::<Value>(text) {
            Ok(result) if result["kind"] == "terminal" => {
                result["output"]["stdout"].as_str().unwrap().into()
            }
            _ => text.clone(),
        },
        ExactContent::Media(_) => panic!("0.2 stored a file"),
    }
}

const IN_CHUNKS: &str = "DROP TABLE runtime_legacy_invocation_openings
INSERT INTO session_message_payloads SELECT session_id,0,65537,'3e3033d78dae2be35073c961969a2f803d003f048784027b0ff51fa80cce704d' FROM session_messages WHERE sequence=0
INSERT INTO session_message_chunks SELECT session_id,0,0,CAST(substr(record_json,1,99) AS BLOB),printf('%064d',0) FROM session_messages WHERE sequence=0
INSERT INTO session_message_chunks SELECT session_id,0,1,CAST(substr(record_json,100) AS BLOB),printf('%064d',0) FROM session_messages WHERE sequence=0
UPDATE session_messages SET record_json='{\"$maka\":\"session-message-chunks-v1\"}' WHERE sequence=0";

#[tokio::test]
async fn reads_a_chat_of_0_1_in_every_layout_it_was_stored_in() {
    let opened_by_0_2 = "";
    let without_chunks = "DROP TABLE runtime_legacy_invocation_openings
DROP TABLE session_message_chunks";
    for layout in [opened_by_0_2, without_chunks, IN_CHUNKS] {
        let old = OldFolder::new(V0_1);
        old.execute(layout);
        assert_eq!(
            old.read(CHAT_OF_0_1).await.unwrap(),
            [
                "Is the parser fine? in /work",
                "0 asks: Is the parser fine?",
                "0 thinks: The user wants the parser fixed. Look first.",
                "0 says: I will read the parser.",
                r#"0 calls maka02_0_0_0: Read {"path":"/work/parser.py"}"#,
                r#"0 calls maka02_0_0_1: Read {"path":"/work/red.png"}"#,
                r#"0 maka02_0_0_0 returned: {"content":"def parse(x):\n    return x\n"}"#,
                "0 maka02_0_0_1 returned: [image]",
                "0 thinks: Now run it.",
                r#"0 calls maka02_0_1_0: Bash {"command":"echo hello; ls"}"#,
                "0 maka02_0_1_0 returned: hello\nparser.py\nred.png\n",
                "0 says: The parser is fine.\n\nIt returns its input.",
            ],
            "{layout}"
        );
    }
}

#[tokio::test]
async fn refuses_a_message_with_a_damaged_chunk() {
    let old = OldFolder::new(V0_1);
    old.execute(IN_CHUNKS);
    old.execute("UPDATE session_message_chunks SET data=CAST(replace(data,'fine','fire') AS BLOB)");
    assert!(matches!(
        old.read(CHAT_OF_0_1).await,
        Err(Error::Invalid("a stored Maka 0.2 message is damaged"))
    ));
}

#[tokio::test]
async fn says_how_each_stored_call_ended() {
    let old = OldFolder::new(V0_1);
    old.execute("DROP TABLE runtime_legacy_invocation_openings");
    let call = json!({"type": "tool_call", "id": "same", "toolName": "Bash", "args": {}});
    let result = |is_error: bool, text: &str| {
        json!({"type": "tool_result", "toolUseId": "same", "isError": is_error,
               "content": {"kind": "text", "text": text}})
    };
    old.rewrite(
        "session_messages",
        "session_id,$n,$n,'',0,$row",
        json!([
            {"type": "user", "text": "Go CUT"},
            call,
            result(false, "one"),
            call,
            result(true, "two"),
            {"type": "tool_call", "toolName": "Read", "args": {}, "origin": "code_mode"},
            call,
            {"type": "user", "text": "Stop"},
            {"type": "assistant", "text": "Written late", "ts": 7},
        ]),
    );
    old.execute(r"UPDATE session_messages SET record_json=replace(record_json,'CUT','\ud83d')");
    assert_eq!(
        old.read(CHAT_OF_0_1).await.unwrap()[1..],
        [
            "0 asks: Go \u{fffd}",
            "0 calls maka02_0_0_0: Bash {}",
            "0 maka02_0_0_0 returned: one",
            "0 calls maka02_0_1_0: Bash {}",
            "0 maka02_0_1_0 failed: two",
            "0 calls maka02_0_2_0: Bash {}",
            "0 maka02_0_2_0 failed: TOOL_OUTCOME_UNKNOWN: The session was interrupted. The tool may have run, but its result was not recorded.",
            "0 says: Written late",
            "0 asks: Stop",
        ]
    );
}

#[tokio::test]
async fn reads_a_chat_of_0_2() {
    let old = OldFolder::new(V0_2);
    assert_eq!(
        old.read(CHAT_OF_0_2).await.unwrap(),
        [
            "Fix the parser please in /work",
            "0 asks: Fix the parser please",
            "0 thinks: The user wants the parser fixed. Look first.",
            "0 says: I will read the parser.",
            r#"0 calls maka02_0_0_0: Read {"path":"/work/parser.py"}"#,
            r#"0 calls maka02_0_0_1: Read {"path":"/work/red.png"}"#,
            r#"0 maka02_0_0_0 returned: {"content":"def parse(x):\n    return x\n","next":null,"offset":0,"returnedLines":3,"totalLines":3}"#,
            "0 maka02_0_0_1 returned: [image]",
            "0 thinks: Now run it.",
            r#"0 calls maka02_0_1_0: Bash {"command":"echo hello; ls"}"#,
            "0 maka02_0_1_0 returned: hello\nparser.py\nred.png\n",
            "0 says: The parser is fine.\n\nIt returns its input.",
            "1 asks: And a second question",
            "1 says: Second answer.",
        ]
    );
}

#[tokio::test]
async fn says_whether_an_unfinished_call_had_started() {
    let old = OldFolder::new(V0_2);
    let called = |id: &str| {
        json!({"role": "model", "refs": {"stepId": "s"},
               "content": {"kind": "function_call", "id": id, "name": "Bash", "args": {}}})
    };
    old.rewrite(
        "runtime_events",
        "$n,session_id,'','','',$n,'',$row,0",
        json!([
            {"role": "system", "actions": {"runtimeProtocol": {"toolBoundary": "t1"}},
             "content": {"kind": "invocation_opened", "source": {"kind": "fresh"}, "lineage": {}}},
            called("a"),
            called("b"),
            {"role": "system", "actions": {"toolDispatch": {"providerToolCallId": "b"}}},
            {"role": "model", "modelVisibility": "hidden",
             "content": {"kind": "text", "text": "Both"}},
            {"role": "model", "content": {"kind": "text", "text": "Both ran"}},
            {"role": "system", "runId": "subagent", "content": {
                "kind": "invocation_opened", "source": {"kind": "fresh"},
                "lineage": {"parentRunId": "r"},
            }},
            {"role": "model", "runId": "subagent",
             "content": {"kind": "text", "text": "Not for the main chat"}},
        ]),
    );
    old.execute(
        "INSERT INTO runtime_session_event_ordinals SELECT session_id,rowid,event_id FROM runtime_events",
    );
    assert_eq!(
        old.read(CHAT_OF_0_2).await.unwrap()[1..],
        [
            "0 calls maka02_0_0_0: Bash {}",
            "0 calls maka02_0_0_1: Bash {}",
            "0 maka02_0_0_0 failed: TOOL_NOT_STARTED: The session was interrupted before the tool started.",
            "0 maka02_0_0_1 failed: TOOL_OUTCOME_UNKNOWN: The session was interrupted. The tool may have run, but its result was not recorded.",
            "0 says: Both\n\n[Response stream ended before completion]",
            "0 says: Both ran",
        ]
    );
}
