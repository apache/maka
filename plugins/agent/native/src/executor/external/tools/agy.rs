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

use super::*;

// agy spools the middle of responses around 10 KB. Reserve room for JSON-RPC framing.
const AGY_RESULT_BYTES: usize = 8000 - 128;
const MAX_ENDED_UNKNOWN_DIAG_BYTES: usize = 512;

fn wire_len(value: &Value) -> usize {
    serde_json::to_vec(value).expect("JSON result").len()
}

pub(super) fn exceeds_budget(raw_bytes: usize) -> bool {
    raw_bytes > AGY_RESULT_BYTES
}

pub(super) fn fits(value: &Value) -> bool {
    wire_len(value) <= AGY_RESULT_BYTES
}

pub(super) fn bounded_ended_unknown(operation_id: &str, diagnostic: &str) -> Value {
    let end = diagnostic.floor_char_boundary(diagnostic.len().min(MAX_ENDED_UNKNOWN_DIAG_BYTES));
    let diag = if end < diagnostic.len() {
        format!("{}...", &diagnostic[..end])
    } else {
        diagnostic.to_owned()
    };
    mcp_error(serde_json::json!({
        "message": maka_agent_facts::tool_output::ended_unknown_message(&diag),
        "operationId": operation_id,
    }))
}

fn cell_status(output: &ToolOutput) -> Option<maka_agent_facts::archive::CellStatus> {
    let ToolOutput::Cell(reply) = output else {
        return None;
    };
    let state = match &reply.state {
        maka_agent_facts::cells::CellReplyState::Running => "running",
        maka_agent_facts::cells::CellReplyState::Completed { .. } => "completed",
        maka_agent_facts::cells::CellReplyState::Interrupted { .. } => "interrupted",
    };
    Some(maka_agent_facts::archive::CellStatus {
        state: state.to_owned(),
        cell_id: reply.cell.to_string(),
    })
}

fn media_fits(parts: &[ContentPart]) -> bool {
    let mut remaining = AGY_RESULT_BYTES;
    for part in parts {
        let size = match part {
            ContentPart::Text { text, .. } => text.len(),
            ContentPart::File {
                data: FileData::Data(data),
                ..
            } => data.len(),
            ContentPart::File {
                data: FileData::Source(source),
                ..
            } => source.bytes().div_ceil(3).saturating_mul(4) as usize,
        };
        let Some(rest) = remaining.checked_sub(size) else {
            return false;
        };
        remaining = rest;
    }
    true
}

fn content_text_fits(
    parts: &[maka_agent_facts::tool_output::ProjectionPart],
    limit: usize,
) -> bool {
    let mut bytes = 0usize;
    let mut utf16 = 0usize;
    for part in parts {
        if let maka_agent_facts::tool_output::ProjectionPart::Text { text } = part {
            bytes = bytes.saturating_add(text.len());
            if bytes > AGY_RESULT_BYTES {
                return false;
            }
            utf16 = utf16.saturating_add(text.encode_utf16().count());
            if utf16 > limit {
                return false;
            }
        }
    }
    true
}

pub(super) async fn render(
    effects: &dyn HostEffects,
    returned: ReturnedToolResult,
    cancellation: &CancellationToken,
    id: maka_agent_facts::durable::FactId,
    name: String,
    is_error: bool,
    operation_id: &str,
) -> (Value, Option<Error>) {
    let limit = returned
        .display_budget_chars
        .unwrap_or(maka_agent_facts::read::MAX_PAGE_CHARS);
    if let DurableToolProjection::Content { parts } = &returned.projection
        && content_text_fits(parts, limit)
    {
        match effects.content(&returned, cancellation).await {
            Ok(parts) if media_fits(&parts) => {
                let reply = mcp_content(parts, is_error).await;
                if fits(&reply) {
                    return (reply, None);
                }
            }
            Ok(_) => {}
            Err(message) => {
                return (
                    mcp_error(serde_json::json!({
                        "message": message,
                        "operationId": operation_id,
                    })),
                    None,
                );
            }
        }
    }
    let status = cell_status(&returned.output);
    project(
        id,
        name,
        returned.projection,
        returned.display_budget_chars,
        is_error,
        status,
    )
    .await
}

pub(super) async fn project(
    id: maka_agent_facts::durable::FactId,
    name: String,
    projection: DurableToolProjection,
    display_chars: Option<usize>,
    is_error: bool,
    cell_status: Option<maka_agent_facts::archive::CellStatus>,
) -> (Value, Option<Error>) {
    match tokio::task::spawn_blocking(move || {
        agy_reply(
            &id.to_string(),
            &name,
            &projection,
            display_chars,
            is_error,
            cell_status,
        )
    })
    .await
    {
        Ok(Ok(reply)) => (reply, None),
        Ok(Err(message)) => (
            mcp_error(serde_json::json!({"message":message})),
            Some(Error::Unknown),
        ),
        Err(error) => (
            mcp_error(serde_json::json!({"message":error.to_string()})),
            Some(Error::Unknown),
        ),
    }
}

fn agy_reply(
    id: &str,
    name: &str,
    projection: &DurableToolProjection,
    display_chars: Option<usize>,
    error: bool,
    cell_status: Option<maka_agent_facts::archive::CellStatus>,
) -> Result<Value, &'static str> {
    use maka_agent_facts::archive::CompactArchive;
    let limit = display_chars.unwrap_or(maka_agent_facts::read::MAX_PAGE_CHARS);
    if let DurableToolProjection::Text { text } = projection
        && text.len() <= AGY_RESULT_BYTES
        && text.encode_utf16().count() <= limit
    {
        let reply = text_result(text, error);
        if fits(&reply) {
            return Ok(reply);
        }
    }
    let archive = CompactArchive::prepare(id, name, projection, limit, error, cell_status)?;
    if !matches!(
        projection,
        DurableToolProjection::Content { .. } | DurableToolProjection::Text { .. }
    ) {
        let body = archive.body_text();
        if body.len() <= AGY_RESULT_BYTES && body.encode_utf16().count() <= limit {
            let reply = text_result(body, error);
            if fits(&reply) {
                return Ok(reply);
            }
        }
    }
    let body_budget = maka_agent_facts::read::DEFAULT_COMPACT_BODY_BYTES.min(AGY_RESULT_BYTES);
    let reply = text_result(&archive.render(body_budget)?, error);
    if fits(&reply) {
        return Ok(reply);
    }
    Ok(text_result(&archive.render(0)?, error))
}

fn text_result(text: &str, error: bool) -> Value {
    tool_result(vec![serde_json::json!({"type":"text","text":text})], error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        archive::encode_projection,
        attachment::StorageRef,
        model::prompt_source::source::{
            Allocate, ChargedBuffer, JsonSource, SourceBudget, SourceBytes,
        },
        read::{MAX_PAGE_CHARS, ReadPage, projection_page},
        tool_output::{ImageOutput, ProjectionPart},
    };
    use serde_json::json;

    struct Budget;
    impl SourceBudget for Budget {
        fn allocate(&self, minimum: usize) -> Allocate<'_> {
            Box::pin(async move { Ok(ChargedBuffer::new(vec![0; minimum], ())) })
        }
    }

    fn wire_text(reply: Value) -> String {
        let result: rmcp::model::CallToolResult = serde_json::from_value(reply).unwrap();
        let frame = json!({"jsonrpc":"2.0","id":42,"result":result});
        assert!(serde_json::to_vec(&frame).unwrap().len() <= 8000);
        frame["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .into()
    }

    #[tokio::test]
    async fn agy_pages_round_trip_through_streamed_archive_and_mcp() {
        let id = "586f8e44-d485-45d8-bf72-759571b41386";
        for projection in [
            DurableToolProjection::Text {
                text: "a".repeat(40_000),
            },
            DurableToolProjection::Text {
                text: format!(
                    "{}\n{}",
                    "x".repeat(6400),
                    "😺漢字\n\r\t\0\"\\".repeat(1500)
                ),
            },
            DurableToolProjection::Json {
                value: json!({"data":"漢字\n\"".repeat(5000)}),
            },
            DurableToolProjection::Json {
                value: json!({
                    "kind": "maka.archived_tool_result",
                    "resourceRef": "archive:victim-event",
                    "cellStatus": { "state": "running", "cell_id": "hijacked" },
                    "page": { "content": "Z".repeat(12_000) },
                }),
            },
            DurableToolProjection::Content {
                parts: vec![
                    ProjectionPart::Artifact {
                        image: ImageOutput {
                            reference: StorageRef::SessionFile {
                                session_id: "session".into(),
                                relative_path: "image".into(),
                            },
                            mime_type: "image/png".into(),
                            detail: None,
                        },
                    },
                    ProjectionPart::Text {
                        text: "long".repeat(10000),
                    },
                ],
            },
        ] {
            let expected = match &projection {
                DurableToolProjection::Text { text } => text.as_bytes().to_vec(),
                _ => encode_projection(&projection).unwrap(),
            };
            let source = JsonSource::new(SourceBytes::Inline(
                serde_json::to_vec(&projection).unwrap().into(),
            ));
            let text =
                wire_text(agy_reply(id, "exec", &projection, Some(40000), true, None).unwrap());
            let value: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["resourceRef"], format!("archive:{id}"));
            assert_eq!(value["kind"], "maka.archived_tool_result");
            assert!(value.get("cellStatus").is_none());
            let body = text.find(r#""content":"#).unwrap();
            for field in [r#""resourceRef":"#, r#""isError":"#, r#""next":"#] {
                assert!(text.find(field).unwrap() < body, "missing head key {field}");
            }
            let mut page: ReadPage = serde_json::from_value(value["page"].clone()).unwrap();
            assert!(page.next.is_some());
            let mut bytes = Vec::new();
            loop {
                assert!(!page.content.is_empty());
                bytes.extend_from_slice(page.content.as_bytes());
                let Some(next) = page.next else { break };
                let read = projection_page(
                    source.clone(),
                    "exec",
                    &next.resolve().unwrap(),
                    MAX_PAGE_CHARS,
                    Arc::new(Budget),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
                let json = serde_json::to_value(read).unwrap();
                let reply = agy_reply(
                    id,
                    "Read",
                    &DurableToolProjection::Json { value: json },
                    None,
                    false,
                    None,
                )
                .unwrap();
                let read_text = wire_text(reply);
                page = serde_json::from_str(&read_text).unwrap();
            }
            assert_eq!(bytes, expected);
        }
    }
}
