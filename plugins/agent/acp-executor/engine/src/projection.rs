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

use agent_client_protocol::v1::schema as acp;
use maka_agent_facts::executor::Output;
use maka_agent_ports::executor::Error;
use maka_agent_ports::executor::OutputSink;
use std::collections::BTreeMap;

pub(crate) mod v2;

// JSON escaping expands each byte at most sixfold; leave room for identities.
const CHUNK_BYTES: usize = 8 * 1024;

#[derive(Default)]
struct Tool {
    text: String,
    done: bool,
    closure_error: Option<&'static str>,
}

struct TextSpan {
    id: String,
    has_body: bool,
}

/// Projects one ACP prompt turn into committed public executor observations.
pub struct Projection {
    session_id: String,
    invocation_id: String,
    tools: BTreeMap<String, Tool>,
    span: Option<TextSpan>,
    next_span: u64,
    last_body: Option<String>,
    last_title: Option<String>,
    config_options: Option<Vec<acp::SessionConfigOption>>,
    finished: bool,
}

impl Projection {
    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn new(session_id: String, invocation_id: String) -> Self {
        Self {
            session_id,
            invocation_id,
            tools: BTreeMap::new(),
            span: None,
            next_span: 0,
            last_body: None,
            last_title: None,
            config_options: None,
            finished: false,
        }
    }

    pub fn last_body_message_id(&self) -> Option<String> {
        self.last_body.clone()
    }

    pub async fn emit_normalized_title(
        &mut self,
        title: String,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        emit_normalized_title(&mut self.last_title, title, sink).await
    }

    pub(crate) async fn emit_title(
        &mut self,
        raw: Option<&str>,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        let Some(title) = raw.and_then(maka_session_title::normalize) else {
            return Ok(());
        };
        self.emit_normalized_title(title, sink).await
    }

    async fn text(
        &mut self,
        text: &str,
        thought: bool,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        if text.is_empty() {
            return Ok(());
        }
        if self.span.is_none() {
            let id = format!(
                "{}:{}:message:{}",
                self.invocation_id.len(),
                self.invocation_id,
                self.next_span
            );
            emit(
                sink,
                Output::MessageStart {
                    message_id: id.clone(),
                },
            )
            .await?;
            self.next_span += 1;
            self.span = Some(TextSpan {
                id,
                has_body: false,
            });
        }
        let span = self.span.as_mut().expect("message start was committed");
        emit_text(text, sink, |text| {
            if thought {
                Output::ThinkingDelta {
                    message_id: span.id.clone(),
                    text,
                }
            } else {
                Output::OutputDelta {
                    message_id: span.id.clone(),
                    text,
                }
            }
        })
        .await?;
        span.has_body |= !thought;
        Ok(())
    }

    pub async fn close_message(&mut self, sink: &dyn OutputSink) -> Result<(), Error> {
        if let Some(span) = &self.span {
            emit(
                sink,
                Output::MessageEnd {
                    message_id: span.id.clone(),
                },
            )
            .await?;
            if span.has_body {
                self.last_body = Some(span.id.clone());
            }
            self.span = None;
        }
        Ok(())
    }

    pub(crate) fn take_config_options(&mut self) -> Option<Vec<acp::SessionConfigOption>> {
        self.config_options.take()
    }

    pub async fn update_json(
        &mut self,
        notification: serde_json::Value,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        let notification = serde_json::from_value(notification)
            .map_err(|error| Error::Invalid(format!("Invalid ACP session update: {error}")))?;
        self.update(notification, sink).await
    }

    pub(crate) async fn update(
        &mut self,
        notification: acp::SessionNotification,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        if notification.session_id.to_string() != self.session_id || self.finished {
            return Err(invalid("ACP update belongs to another or finished turn"));
        }
        match notification.update {
            acp::SessionUpdate::AgentMessageChunk(chunk) => {
                let text = content_text(chunk.content)?;
                self.text(&text, false, sink).await?;
            }
            acp::SessionUpdate::AgentThoughtChunk(chunk) => {
                self.text(&content_text(chunk.content)?, true, sink).await?;
            }
            acp::SessionUpdate::ToolCall(call) => {
                let fields = acp::ToolCallUpdateFields::new()
                    .title(call.title)
                    .name(call.name)
                    .status(call.status)
                    .content(call.content)
                    .raw_input(call.raw_input)
                    .raw_output(call.raw_output);
                self.tool(call.tool_call_id.to_string(), fields, sink)
                    .await?;
            }
            acp::SessionUpdate::ToolCallUpdate(call) => {
                self.tool(call.tool_call_id.to_string(), call.fields, sink)
                    .await?;
            }
            acp::SessionUpdate::Plan(plan) => {
                self.text(&json(&plan)?, true, sink).await?;
            }
            acp::SessionUpdate::ConfigOptionUpdate(update) => {
                self.config_options = Some(update.config_options);
            }
            acp::SessionUpdate::SessionInfoUpdate(info) => {
                self.emit_title(info.title.value().map(String::as_str), sink)
                    .await?;
            }
            // User echoes and session metadata do not form assistant output.
            acp::SessionUpdate::UserMessageChunk(_)
            | acp::SessionUpdate::AvailableCommandsUpdate(_)
            | acp::SessionUpdate::CurrentModeUpdate(_)
            | acp::SessionUpdate::UsageUpdate(_) => {}
            _ => return Err(invalid("unsupported ACP session update")),
        }
        Ok(())
    }

    fn tool_id(&self, id: &str) -> String {
        format!("{}:{}:{id}", self.invocation_id.len(), self.invocation_id)
    }

    async fn tool(
        &mut self,
        id: String,
        fields: acp::ToolCallUpdateFields,
        sink: &dyn OutputSink,
    ) -> Result<(), Error> {
        if id.is_empty() {
            return Err(invalid("ACP tool call ID is empty"));
        }
        // Keep terminal tombstones for this turn: late updates cannot reopen tools.
        if self.tools.get(&id).is_some_and(|tool| tool.done) {
            return Err(invalid("ACP updated a completed tool call"));
        }
        let status = fields.status.unwrap_or_default();
        let done = match status {
            acp::ToolCallStatus::Completed | acp::ToolCallStatus::Failed => true,
            acp::ToolCallStatus::Pending | acp::ToolCallStatus::InProgress => false,
            _ => return Err(invalid("unsupported ACP tool status")),
        };
        let text = match fields.content {
            Some(content) if !content.is_empty() => Some(tool_text(content)?),
            Some(_) => Some(
                fields
                    .raw_output
                    .as_ref()
                    .map(json)
                    .transpose()?
                    .unwrap_or_default(),
            ),
            None => fields.raw_output.as_ref().map(json).transpose()?,
        };
        self.close_message(sink).await?;
        let tool_call_id = self.tool_id(&id);
        if !self.tools.contains_key(&id) {
            emit(
                sink,
                Output::ToolStart {
                    tool_call_id: tool_call_id.clone(),
                    name: fields
                        .name
                        .or(fields.title)
                        .unwrap_or_else(|| "ACP tool".into()),
                    input: fields.raw_input.unwrap_or(serde_json::Value::Null),
                },
            )
            .await?;
            self.tools.insert(id.clone(), Tool::default());
        }
        let tool = self.tools.get_mut(&id).expect("tool start was committed");
        if let Some(text) = text {
            // ACP replaces content snapshots; avoid repeating an unchanged prefix.
            if !done && text != tool.text {
                let delta = text
                    .strip_prefix(&tool.text)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("\nUpdated tool output:\n{text}"));
                emit_text(&delta, sink, |text| Output::ToolProgress {
                    tool_call_id: tool_call_id.clone(),
                    text,
                })
                .await?;
            }
            tool.text = text;
        }
        if done {
            if let Err(error) = emit_result(
                sink,
                tool_call_id,
                &tool.text,
                status == acp::ToolCallStatus::Failed,
            )
            .await
            {
                tool.closure_error = Some(match &error {
                    Error::Invalid(_) => "ACP tool result contains invalid text",
                    _ => "ACP tool result could not be recorded",
                });
                return Err(error);
            }
            tool.text.clear();
            tool.done = true;
        }
        Ok(())
    }

    /// Only a confirmed normal finish completes the open text span.
    pub async fn finish(&mut self, sink: &dyn OutputSink, completed: bool) -> Result<(), Error> {
        self.finished = true;
        if completed {
            self.close_message(sink).await?;
        }
        let invocation_id = &self.invocation_id;
        for (id, tool) in &mut self.tools {
            if !tool.done {
                emit_result(
                    sink,
                    format!("{}:{invocation_id}:{id}", invocation_id.len()),
                    tool.closure_error
                        .unwrap_or("ACP turn ended before the tool reported completion"),
                    true,
                )
                .await?;
                tool.text.clear();
                tool.done = true;
            }
        }
        Ok(())
    }
}

fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}

fn json(value: &impl serde::Serialize) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|error| invalid(&error.to_string()))
}

fn content_text(content: acp::ContentBlock) -> Result<String, Error> {
    match content {
        acp::ContentBlock::Text(text) => Ok(text.text),
        _ => Err(invalid("ACP sent unsupported non-text content")),
    }
}

fn tool_text(content: Vec<acp::ToolCallContent>) -> Result<String, Error> {
    let mut text = String::new();
    for part in content {
        let part = match part {
            acp::ToolCallContent::Content(content) => match content.content {
                acp::ContentBlock::ResourceLink(resource) => {
                    format!("{} ({})", resource.name, resource.uri)
                }
                content => content_text(content)?,
            },
            acp::ToolCallContent::Diff(diff) => format!(
                "File: {}\nBefore:\n{}\nAfter:\n{}",
                diff.path.display(),
                diff.old_text.as_deref().unwrap_or(""),
                diff.new_text
            ),
            _ => return Err(invalid("ACP sent unsupported tool content")),
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&part);
    }
    Ok(text)
}

pub(crate) async fn emit_normalized_title(
    last: &mut Option<String>,
    title: String,
    sink: &dyn OutputSink,
) -> Result<(), Error> {
    if last.as_deref() == Some(title.as_str()) {
        return Ok(());
    }
    *last = Some(title.clone());
    emit(sink, Output::SessionTitle { title }).await
}

pub(crate) async fn emit(sink: &dyn OutputSink, output: Output) -> Result<(), Error> {
    output.validate().map_err(invalid)?;
    sink.emit(output).await
}

pub(crate) async fn emit_text(
    mut text: &str,
    sink: &dyn OutputSink,
    output: impl Fn(String) -> Output,
) -> Result<(), Error> {
    if text.contains('\0') {
        return Err(invalid("ACP text contains NUL"));
    }
    while !text.is_empty() {
        let mut end = CHUNK_BYTES.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        emit(sink, output(text[..end].into())).await?;
        text = &text[end..];
    }
    Ok(())
}

pub(crate) async fn emit_result(
    sink: &dyn OutputSink,
    id: String,
    text: &str,
    is_error: bool,
) -> Result<(), Error> {
    // Reloaded tool cards use the complete terminal fact, not transient progress.
    emit(
        sink,
        Output::ToolResult {
            tool_call_id: id,
            text: text.into(),
            is_error,
            details: None,
        },
    )
    .await
}
