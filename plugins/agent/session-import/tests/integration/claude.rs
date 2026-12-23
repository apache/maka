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
use maka_agent_facts::history_snapshot::HistoricalRole;
use maka_capabilities::filesystem::{OpenFile, ReadRoot, database};
use maka_session_import::{
    Error, ExactMessage, ExactRecord, ExactSink, access::ReadSource, claude,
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

#[tokio::test]
async fn claude_exact_reads_forked_history_and_skips_auxiliary_records() {
    let directory = tempfile::tempdir().unwrap();
    let bytes = lines(vec![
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
    ]);
    std::fs::write(directory.path().join("session-1.jsonl"), &bytes).unwrap();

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
    let transcript = claude::read_exact(&NoopSource, &file, "session-1", &mut sink)
        .await
        .unwrap();
    file.close().await.unwrap();
    owner.finish().await.unwrap();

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
