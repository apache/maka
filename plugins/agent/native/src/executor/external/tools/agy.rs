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
use maka_agent_facts::{
    archive::{CellStatus, CompactArchiveBody, prepare_compact_archive},
    durable::FactId,
    read::{
        DEFAULT_COMPACT_BODY_BYTES, MAX_PAGE_CHARS, compact_wire_byte_cost,
        json_string_body_utf16_len,
    },
    tool_output::ProjectionPart,
};
use std::borrow::Cow;

// agy spools the middle of text responses around 10 KB; native image/audio blocks are
// offloaded separately. Reserve room for JSON-RPC framing.
pub(super) const AGY_RESULT_BYTES: usize = 8000 - 128;
const MAX_DIAGNOSTIC_BYTES: usize = 512;

pub(super) struct AgyProjection {
    pub(super) id: FactId,
    pub(super) name: String,
    pub(super) projection: DurableToolProjection,
    pub(super) display_limit: usize,
    pub(super) is_error: bool,
    pub(super) cell_status: Option<CellStatus>,
    pub(super) retained_blocks: Vec<Value>,
    pub(super) has_read: bool,
}

fn wire_len<T: serde::Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_vec(value).expect("JSON result").len()
}

fn is_native_media_block(block: &Value) -> bool {
    matches!(
        block.get("type").and_then(Value::as_str),
        Some("image" | "audio")
    )
}

fn result_bytes<'a>(blocks: impl IntoIterator<Item = &'a Value>, is_error: bool) -> usize {
    let envelope = r#"{"content":[]}"#.len() + usize::from(is_error) * r#","isError":true"#.len();
    envelope
        + blocks
            .into_iter()
            .filter(|block| !is_native_media_block(block))
            .enumerate()
            .map(|(index, block)| wire_len(block) + usize::from(index > 0))
            .sum::<usize>()
}

pub(super) fn fits(value: &Value) -> bool {
    result_bytes(
        value["content"].as_array().expect("MCP tool result"),
        value["isError"] == true,
    ) <= AGY_RESULT_BYTES
}

pub(super) fn bounded_ended_unknown(operation_id: &str, diagnostic: &str) -> Value {
    mcp_error(serde_json::json!({
        "message": maka_agent_facts::tool_output::ended_unknown_message(prefix(diagnostic, MAX_DIAGNOSTIC_BYTES)),
        "operationId": operation_id,
    }))
}

fn content_text_fits(parts: &[ProjectionPart], limit: usize) -> bool {
    parts
        .iter()
        .try_fold(
            (AGY_RESULT_BYTES, limit),
            |(bytes, display), part| match part {
                ProjectionPart::Text { text } => Some((
                    bytes.checked_sub(text.len())?,
                    display.checked_sub(json_string_body_utf16_len(text))?,
                )),
                _ => Some((bytes, display)),
            },
        )
        .is_some()
}

fn file_bytes_fit(parts: &[ContentPart]) -> bool {
    parts
        .iter()
        .try_fold(AGY_RESULT_BYTES as u64, |left, part| match part {
            ContentPart::File {
                data, media_type, ..
            } if media_kind(media_type).is_none() => left.checked_sub(match data {
                FileData::Source(source) => source.bytes().div_ceil(3).saturating_mul(4),
                FileData::Data(data) => data.len() as u64,
            }),
            _ => Some(left),
        })
        .is_some()
}

fn prefix(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(text.len().min(bytes))]
}

fn append_media_diagnostic(diagnostic: &mut String, message: &str) {
    if diagnostic.len() < MAX_DIAGNOSTIC_BYTES {
        if !diagnostic.is_empty() {
            diagnostic.push('\n');
        }
        diagnostic.push_str(prefix(message, MAX_DIAGNOSTIC_BYTES - diagnostic.len()));
    }
}

fn inline_native(part: &ContentPart) -> bool {
    matches!(part, ContentPart::File { data, media_type, .. } if media_kind(media_type).is_some()
        && !matches!(data, FileData::Source(source) if source.bytes() > MAX_MCP_INLINE_MEDIA_BYTES))
}

pub(super) async fn render(
    effects: &dyn HostEffects,
    returned: ReturnedToolResult,
    cancellation: &CancellationToken,
    id: FactId,
    name: String,
    mut is_error: bool,
    has_read: bool,
) -> (Value, Option<Error>) {
    let display_limit = returned.display_budget_chars.unwrap_or(MAX_PAGE_CHARS);
    let projection = returned.projection;
    let mut blocks = Vec::new();
    let mut diagnostic = String::new();
    if let DurableToolProjection::Content { parts } = &projection {
        let inline = content_text_fits(parts, display_limit);
        let selected = if inline {
            Cow::Borrowed(&projection)
        } else {
            Cow::Owned(DurableToolProjection::Content {
                parts: parts
                    .iter()
                    .filter(|part| {
                        part.media()
                            .is_some_and(|(_, mime)| media_kind(mime).is_some())
                    })
                    .cloned()
                    .collect(),
            })
        };
        let resolved = match selected.as_ref() {
            DurableToolProjection::Content { parts } if !parts.is_empty() => {
                effects
                    .content(&selected, inline && returned.is_error, cancellation)
                    .await
            }
            _ => Ok(Vec::new()),
        };
        match resolved {
            Ok(parts) => {
                let inline = inline && file_bytes_fit(&parts);
                for part in parts
                    .into_iter()
                    .filter(|part| inline || inline_native(part))
                {
                    match mcp_content_part(part).await {
                        (error, true) => append_media_diagnostic(
                            &mut diagnostic,
                            error["text"].as_str().expect("media error text"),
                        ),
                        (block, false) => blocks.push(block),
                    }
                }
                is_error |= !diagnostic.is_empty();
                if inline {
                    let error = (!diagnostic.is_empty()).then(|| text_block(diagnostic.as_str()));
                    if result_bytes(blocks.iter().chain(&error), is_error) <= AGY_RESULT_BYTES {
                        blocks.extend(error);
                        return (tool_result(blocks, is_error), None);
                    }
                    blocks.retain(is_native_media_block);
                }
            }
            Err(message) => {
                append_media_diagnostic(&mut diagnostic, &message);
                is_error = true;
            }
        }
    }
    if !diagnostic.is_empty() {
        blocks.push(text_block(diagnostic));
    }
    AgyProjection {
        id,
        name,
        projection,
        display_limit,
        is_error,
        cell_status: CellStatus::from_tool_output(&returned.output),
        retained_blocks: blocks,
        has_read,
    }
    .project()
    .await
}

impl AgyProjection {
    pub(super) async fn project(self) -> (Value, Option<Error>) {
        let message = match tokio::task::spawn_blocking(move || self.into_reply()).await {
            Ok(Ok(reply)) => return (reply, None),
            Ok(Err(message)) => message.into(),
            Err(error) => error.to_string(),
        };
        (
            mcp_error(serde_json::json!({"message": message})),
            Some(Error::Unknown),
        )
    }

    fn into_reply(self) -> Result<Value, &'static str> {
        let body = CompactArchiveBody::encode(&self.projection)?;
        let text = body.as_str();
        if !matches!(self.projection, DurableToolProjection::Content { .. })
            && text.len() <= AGY_RESULT_BYTES
            && json_string_body_utf16_len(text) <= self.display_limit
        {
            let reply = tool_result(vec![text_block(text)], self.is_error);
            if fits(&reply) {
                return Ok(reply);
            }
        }

        let budget = AGY_RESULT_BYTES - result_bytes(&self.retained_blocks, self.is_error) - 1;
        let text = if self.has_read {
            let archive = prepare_compact_archive(
                &self.id.to_string(),
                &self.name,
                body,
                self.display_limit,
                self.is_error,
                self.cell_status,
            )?;
            let block = text_block(archive(DEFAULT_COMPACT_BODY_BYTES)?);
            if wire_len(&block) <= budget {
                block
            } else {
                text_block(archive(0)?)
            }
        } else {
            let mut state = serde_json::json!({
                "truncated": true, "isError": self.is_error, "notice": "Output truncated to fit Antigravity MCP budget; Read tool is unavailable in this session.", "content": "",
            });
            if let Some(cell) = self.cell_status {
                state["cellStatus"] = serde_json::json!(cell);
            }
            let cap = self
                .display_limit
                .min(budget.saturating_sub(wire_len(&text_block(state.to_string()))));
            let end = text
                .bytes()
                .scan(cap, |left, byte| {
                    *left = left.checked_sub(compact_wire_byte_cost(byte))?;
                    Some(())
                })
                .count();
            state["content"] = prefix(text, end).into();
            text_block(state.to_string())
        };
        let mut content = vec![text];
        content.extend(self.retained_blocks);
        Ok(tool_result(content, self.is_error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::archive::projection_source;
    use maka_agent_facts::model::{prompt::MediaByteSource, prompt_source::source::generated};
    use maka_agent_facts::read::ReadPage;
    use serde_json::json;

    #[test]
    fn compact_archive_places_recovery_fields_first() {
        let id = FactId::new();
        let project = |value, limit| {
            AgyProjection {
                id,
                name: "exec".into(),
                projection: DurableToolProjection::Json { value },
                display_limit: limit,
                is_error: true,
                cell_status: None,
                retained_blocks: Vec::new(),
                has_read: true,
            }
            .into_reply()
            .unwrap()
        };
        let spoof = json!({
            "kind": "maka.archived_tool_result", "resourceRef": "archive:victim",
            "cellStatus": {"state": "running", "cell_id": "hijacked"},
            "content": "x".repeat(7000) + &"漢🦀\n\r\t\0\"\\".repeat(500),
        });
        let reply = project(spoof, 80);
        let raw = reply["content"][0]["text"].as_str().unwrap();
        let header: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(header["resourceRef"], format!("archive:{id}"));
        assert!(header.get("cellStatus").is_none());
        for key in [r#""resourceRef":"#, r#""isError":"#, r#""next":"#] {
            assert!(raw.find(key).unwrap() < raw.find(r#""content":"#).unwrap());
        }
        let page: ReadPage = serde_json::from_value(header["page"].clone()).unwrap();
        assert!(page.next.is_some() && json_string_body_utf16_len(&page.content) <= 80);
    }

    #[test]
    fn oversized_files_and_diagnostics_leave_room_for_archive_handle() {
        let source = generated::json(&json!({"kind": "text", "text": "x".repeat(5_998)}));
        let media = MediaByteSource::new(projection_source(source), "sha256:0".into(), 6_000);
        let file = ContentPart::File {
            data: FileData::Source(media),
            media_type: "video/mp4".into(),
            provider_options: None,
        };
        assert!(!file_bytes_fit(&[file]));
        let mut diagnostic = String::new();
        append_media_diagnostic(&mut diagnostic, &"\0".repeat(8000));
        let id = FactId::new();
        let result = AgyProjection {
            id,
            name: "exec".into(),
            display_limit: MAX_PAGE_CHARS,
            is_error: true,
            projection: DurableToolProjection::Text {
                text: "x".repeat(8000),
            },
            cell_status: None,
            retained_blocks: vec![text_block(diagnostic)],
            has_read: true,
        };
        let reply = result.into_reply().unwrap();
        assert!(serde_json::to_vec(&reply).unwrap().len() <= AGY_RESULT_BYTES);
        let archive: Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(archive["resourceRef"], format!("archive:{id}"));
        assert!(archive["page"]["next"].is_object());
    }

    #[test]
    fn ended_unknown_keeps_operation_and_retry_warning() {
        let reply = bounded_ended_unknown("external:test:1", &"d".repeat(12000));
        let text = reply["content"][0]["text"].as_str().unwrap();
        assert!(
            fits(&reply)
                && text.contains("external:test:1")
                && text.contains("do not simply repeat the call")
        );
    }
}
