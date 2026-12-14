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

use bytes::Bytes;
use maka_agent_facts::{
    model::prompt_source::source::{
        Allocate, ChargedBuffer, JsonSource, SourceBudget, SourceBytes,
    },
    read::{MAX_PAGE_CHARS, ReadInput, projection_page},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct TestBudget;

impl SourceBudget for TestBudget {
    fn allocate(&self, minimum: usize) -> Allocate<'_> {
        Box::pin(async move { Ok(ChargedBuffer::new(vec![0u8; minimum.max(1)], ())) })
    }
}

fn terminal_payload(duration_ms: Option<u64>) -> Value {
    let mut payload = json!({
        "kind": "terminal",
        "cwd": "/tmp",
        "cmd": "printf ok",
        "status": "completed",
        "exitCode": 0,
        "output": {
            "mode": "pipes",
            "stdout": "ok",
            "stderr": "",
            "stdoutTruncated": false,
            "stderrTruncated": false,
            "redacted": false
        }
    });
    if let Some(duration_ms) = duration_ms {
        payload["durationMs"] = json!(duration_ms);
    }
    payload
}

#[tokio::test]
async fn archived_terminal_reads_preserve_duration_ms_and_accept_legacy_payloads() {
    let request = ReadInput {
        path: "archive:evt-1".into(),
        offset: None,
        limit: None,
    }
    .resolve()
    .unwrap();
    let budget: Arc<dyn SourceBudget> = Arc::new(TestBudget);

    for duration_ms in [Some(42), None] {
        let payload = terminal_payload(duration_ms);
        let serialized = serde_json::to_string(&payload).unwrap();

        let in_memory = request
            .tool_result_page("Shell", &serialized, MAX_PAGE_CHARS)
            .unwrap();
        assert_eq!(in_memory.content, "ok");
        let in_memory_meta = serde_json::to_value(in_memory.metadata.as_ref().unwrap()).unwrap();

        let projection = serde_json::to_vec(&json!({
            "kind": "json",
            "value": payload,
        }))
        .unwrap();
        let streamed = projection_page(
            JsonSource::new(SourceBytes::Inline(Bytes::from(projection))),
            "Shell",
            &request,
            MAX_PAGE_CHARS,
            budget.clone(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(streamed.content, "ok");
        let streamed_meta = serde_json::to_value(streamed.metadata.as_ref().unwrap()).unwrap();

        assert_eq!(in_memory_meta, streamed_meta);
        match duration_ms {
            Some(ms) => assert_eq!(streamed_meta["durationMs"], json!(ms)),
            None => assert!(streamed_meta.get("durationMs").is_none()),
        }
    }
}
