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
use maka_agent_facts::{history_snapshot::HistoricalRole, model::ModelPart};
use maka_capabilities::filesystem::{OpenFile, ReadRoot, database};
use maka_session_import::{
    Error, ExactContent, ExactMessage, ExactPart, ExactRecord, ExactSink, ExactTranscript,
    access::ReadSource, claude,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct NoopSource;

impl ReadSource for NoopSource {
    fn open_file(
        &self,
        _path: String,
    ) -> BoxFuture<'_, Result<maka_capabilities::filesystem::PinnedFile, Error>> {
        Box::pin(async { Err(Error::Invalid("unexpected file access")) })
    }

    fn directory(
        &self,
        _path: String,
    ) -> BoxFuture<'_, Result<maka_capabilities::filesystem::ReadDirectory, Error>> {
        Box::pin(async { Err(Error::Invalid("unexpected directory access")) })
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
    raw_records: usize,
    messages: Vec<ExactMessage>,
}

impl ExactSink for MemorySink {
    fn record(&mut self, record: ExactRecord) -> BoxFuture<'_, Result<(), Error>> {
        self.raw_records += 1;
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

async fn read(values: Vec<Value>) -> Result<(ExactTranscript, MemorySink), Error> {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("session-1.jsonl"), lines(values)).unwrap();

    let owner = maka_capabilities::call::Issuer::default()
        .issue(
            maka_capabilities::call::Identity::Remote {
                request_id: uuid::Uuid::new_v4(),
            },
            CancellationToken::new(),
        )
        .unwrap();
    let root = ReadRoot::open(directory.path()).await.unwrap();
    let file = root
        .bind_scope(&owner)
        .open_file(OpenFile::from("session-1.jsonl".to_owned()))
        .await
        .unwrap();

    let mut sink = MemorySink::default();
    let transcript = claude::read_exact(&NoopSource, &file, "session-1", &mut sink).await;
    file.close().await.unwrap();
    owner.finish().await.unwrap();
    transcript.map(|transcript| (transcript, sink))
}

#[tokio::test]
async fn claude_exact_reads_forked_history_and_skips_auxiliary_records() {
    let (transcript, sink) = read(vec![
        json!({
            "type": "assistant",
            "sessionId": "parent-1",
            "uuid": "f-1",
            "message": {
                "content": [{"type": "tool_use", "id": "call-1", "name": "ToolSearch", "input": {}}]
            }
        }),
        json!({
            "type": "user",
            "sessionId": "parent-1",
            "uuid": "f-2",
            "parentUuid": "f-1",
            "message": {
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "call-1",
                    "content": [{"type": "tool_reference", "tool_name": "WebFetch"}]
                }]
            }
        }),
        json!({
            "type": "api-request-blob",
            "sessionId": "session-1",
            "hash": "deadbeef",
            "message": {
                "role": "system",
                "content": "Internal API request system prompt blob"
            }
        }),
        json!({
            "type": "progress",
            "sessionId": "session-1",
            "uuid": "p-1",
            "message": {
                "role": "assistant",
                "content": "Streaming progress metadata"
            }
        }),
        json!({
            "type": "user",
            "sessionId": "session-1",
            "uuid": "u-1",
            "cwd": "/workspace/demo",
            "timestamp": "2026-10-15T10:00:00Z",
            "message": {
                "role": "user",
                "content": "Explain LayerFS"
            }
        }),
        json!({
            "type": "api-request-blob",
            "sessionId": "session-1",
            "hash": "cafebabe",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Duplicate request blob"}]
            }
        }),
        json!({
            "type": "assistant",
            "sessionId": "session-1",
            "uuid": "a-1",
            "parentUuid": "u-1",
            "timestamp": "2026-10-15T10:00:05Z",
            "message": {
                "id": "msg_1",
                "role": "assistant",
                "content": [{"type": "text", "text": "LayerFS is a layered filesystem."}]
            }
        }),
    ])
    .await
    .unwrap();

    assert_eq!(transcript.title, "Explain LayerFS");
    assert_eq!(transcript.cwd.as_deref(), Some("/workspace/demo"));
    assert_eq!(sink.raw_records, 7);
    let messages: Vec<_> = sink
        .messages
        .iter()
        .map(|message| (message.role, message.source_message_id.as_deref()))
        .collect();
    assert_eq!(
        messages,
        [
            (HistoricalRole::Assistant, Some("f-1")),
            (HistoricalRole::Tool, Some("f-2")),
            (HistoricalRole::User, Some("u-1")),
            (HistoricalRole::Assistant, Some("a-1")),
        ]
    );
}

#[tokio::test]
async fn claude_exact_keeps_only_advice_that_can_be_read() {
    let assistant = |uuid: &str, block: Value| {
        json!({
            "type": "assistant",
            "sessionId": "session-1",
            "uuid": uuid,
            "message": {"role": "assistant", "content": [block]}
        })
    };
    let call = |uuid: &str, id: &str| {
        assistant(
            uuid,
            json!({"type": "server_tool_use", "id": id, "name": "advisor", "input": {}}),
        )
    };
    let result = |uuid: &str, id: &str, content: Value| {
        assistant(
            uuid,
            json!({"type": "advisor_tool_result", "tool_use_id": id, "content": content}),
        )
    };
    let (_, sink) = read(vec![
        json!({
            "type": "user",
            "sessionId": "session-1",
            "uuid": "u-1",
            "message": {"role": "user", "content": "Plan the cache"}
        }),
        call("a-1", "srvtoolu_1"),
        result(
            "a-2",
            "srvtoolu_1",
            json!({"type": "advisor_redacted_result", "encrypted_content": "EqQBCkYI"}),
        ),
        call("a-3", "srvtoolu_2"),
        result(
            "a-4",
            "srvtoolu_2",
            json!({"type": "advisor_tool_result_error", "error_code": "overloaded"}),
        ),
        call("a-4-1", "srvtoolu_empty"),
        result(
            "a-4-2",
            "srvtoolu_empty",
            json!({"type": "advisor_result", "text": ""}),
        ),
        call("a-5", "srvtoolu_3"),
        result(
            "a-6",
            "srvtoolu_3",
            json!({"type": "advisor_result", "text": "Measure first."}),
        ),
        assistant(
            "a-7",
            json!({"type": "text", "text": "I will measure first."}),
        ),
        // the user stopped this one before the advice arrived
        call("a-8", "srvtoolu_4"),
    ])
    .await
    .unwrap();

    let messages: Vec<_> = sink
        .messages
        .iter()
        .map(|message| (message.role, message.source_message_id.as_deref()))
        .collect();
    assert_eq!(
        messages,
        [
            (HistoricalRole::User, Some("u-1")),
            (HistoricalRole::Assistant, Some("a-6")),
            (HistoricalRole::Tool, Some("a-6")),
            (HistoricalRole::Assistant, Some("a-7")),
        ]
    );
    assert!(matches!(
        &sink.messages[1].parts[..],
        [ExactPart::Model { part: ModelPart::ToolCall { call } }]
            if call.id == "srvtoolu_3" && call.name == "advisor"
    ));
    assert!(matches!(
        &sink.messages[2].parts[..],
        [ExactPart::ToolReturn { call_id, projection, .. }]
            if call_id == "srvtoolu_3"
                && matches!(&projection[..], [ExactContent::Text(text)] if text == "Measure first.")
    ));
}

#[tokio::test]
async fn claude_exact_refuses_advisor_blocks_that_do_not_fit() {
    let call =
        |id: &str| json!({"type": "server_tool_use", "id": id, "name": "advisor", "input": {}});
    let result = |id: &str, content: Value| json!({"type": "advisor_tool_result", "tool_use_id": id, "content": content});
    let advice = |id: &str| {
        result(
            id,
            json!({"type": "advisor_result", "text": "Measure first."}),
        )
    };
    let tool = |id: &str| json!({"type": "tool_use", "id": id, "name": "Read", "input": {}});
    let search = json!({"type": "server_tool_use", "id": "a", "name": "web_search", "input": {"query": "x"}});

    for (blocks, reason) in [
        (vec![search], "assistant block server_tool_use"),
        (
            vec![call("a"), result("a", json!({"type": "advisor_result"}))],
            "missing source text",
        ),
        (
            vec![
                call("a"),
                result("a", json!({"type": "advisor_result", "text": null})),
            ],
            "missing source text",
        ),
        (
            vec![
                call("a"),
                result("a", json!({"type": "advisor_result", "text": ["x"]})),
            ],
            "missing source text",
        ),
        (vec![advice("a")], "has no original call a"),
        (
            vec![call("a"), advice("a"), advice("a")],
            "has no original call a",
        ),
        (vec![tool("a"), advice("a")], "has no original call a"),
        (vec![call("a"), call("a")], "repeated Claude call id a"),
        (
            vec![call("a"), advice("a"), call("a")],
            "repeated Claude call id a",
        ),
        (vec![tool("a"), call("a")], "repeated Claude call id a"),
        (vec![call("a"), tool("a")], "repeated Claude call id a"),
        // The import takes `call_id` before `id`, and has more kinds of calls.
        (
            vec![
                call("a"),
                json!({"type": "tool_use", "id": "b", "call_id": "a", "name": "Read", "input": {}}),
            ],
            "repeated Claude call id a",
        ),
        (
            vec![
                call("a"),
                json!({"type": "function_call", "call_id": "a", "name": "read", "arguments": "{}"}),
            ],
            "repeated Claude call id a",
        ),
        (
            vec![tool("b"), call("a"), advice("a")],
            "advisor result a inside an open tool call",
        ),
    ] {
        let error = read(vec![json!({
            "type": "assistant",
            "sessionId": "session-1",
            "uuid": "a-1",
            "message": {"role": "assistant", "content": blocks}
        })])
        .await
        .err()
        .unwrap_or_else(|| panic!("accepted, expected: {reason}"));
        assert!(
            matches!(&error, Error::Unsupported(text) if text.contains(reason)),
            "{error:?}, expected: {reason}"
        );
    }
}
