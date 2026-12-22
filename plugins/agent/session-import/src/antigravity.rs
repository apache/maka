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

//! Antigravity JSONL transcript reader. Step snapshots sharing a `step_index`
//! resolve to their latest committed line, and subagent transcripts without
//! explicit user input are excluded as non-root conversations.
mod exact;
pub use exact::read as read_exact;
mod wire;
pub(crate) use wire::extract_user_request;

use crate::{
    Error, Fingerprint, Transcript, jsonl,
    transcript::{Records, identity, title},
};
use maka_agent_facts::import::{Content, Record, Source};
use maka_capabilities::filesystem::PinnedFile;
use std::collections::{BTreeMap, VecDeque};
use wire::{Header, Kind, Row};

#[derive(Default)]
struct StepIndex {
    latest: BTreeMap<u64, u64>,
    has_user_input: bool,
}

impl StepIndex {
    fn accept(&mut self, header: &Header, line: u64) {
        if let Some(step) = header.step_index {
            self.latest.insert(step, line);
        }
        if header.kind == Kind::UserInput && header.source.as_deref() != Some("SYSTEM") {
            self.has_user_input = true;
        }
    }

    fn keep(&self, step: Option<u64>, line: u64) -> bool {
        step.is_none_or(|step| self.latest.get(&step) == Some(&line))
    }
}

fn unchanged(expected: &Fingerprint, observed: &Fingerprint) -> Result<(), Error> {
    if expected == observed {
        Ok(())
    } else {
        Err(Error::Invalid(
            "Antigravity source changed between read passes",
        ))
    }
}

pub async fn read(file: &PinnedFile, expected_session_id: &str) -> Result<Transcript, Error> {
    identity(expected_session_id)?;
    let expected = expected_session_id.to_owned();
    let length = file.info().length;
    let (index, fingerprint) = file
        .with_reader(move |reader| {
            Ok((|| {
                let mut index = StepIndex::default();
                let fingerprint = jsonl::scan(reader, length, |line| {
                    let header: Header = line.decode()?;
                    index.accept(&header, line.number);
                    Ok(())
                })?;
                if !index.has_user_input {
                    return Err(Error::Invalid(
                        "Antigravity subagent transcripts are not root sessions",
                    ));
                }
                Ok::<_, Error>((index, fingerprint))
            })())
        })
        .await??;

    let expected_fingerprint = fingerprint.clone();
    let (records, first_title) = file
        .with_reader(move |reader| {
            Ok((|| {
                let mut records = Records::default();
                let mut pending_calls: VecDeque<String> = VecDeque::new();
                let mut turn: Option<String> = None;
                let mut first_title: Option<String> = None;
                let observed = jsonl::scan(reader, length, |line| {
                    let header: Header = line.decode()?;
                    if !index.keep(header.step_index, line.number) {
                        return Ok(());
                    }
                    let row: Row = line.decode()?;
                    let timestamp = row.created_at.as_ref().and_then(|time| time.millis());
                    let source = row
                        .step_index
                        .map(|step| format!("step:{step}"))
                        .unwrap_or_else(|| format!("line:{}", line.number));
                    match row.kind {
                        Kind::UserInput if row.source.as_deref() != Some("SYSTEM") => {
                            pending_calls.clear();
                            let mut text = row
                                .content
                                .as_deref()
                                .map(extract_user_request)
                                .unwrap_or_default();
                            if first_title.is_none() && !text.trim().is_empty() {
                                first_title = Some(title(&text));
                            }
                            if text.is_empty() && !row.media.is_empty() {
                                text = media_summary(&row.media);
                            }
                            if !text.is_empty() {
                                turn = Some(source.clone());
                                records.push(Record {
                                    source_message_id: source,
                                    source_turn_id: turn.clone().unwrap(),
                                    timestamp,
                                    content: Content::User { text },
                                })?;
                            }
                        }
                        Kind::PlannerResponse => {
                            let turn_id = turn
                                .get_or_insert_with(|| format!("turn:{}", line.number))
                                .clone();
                            let text = row.content.unwrap_or_default();
                            let thinking = row.thinking.filter(|value| !value.is_empty());
                            if !text.is_empty() || thinking.is_some() {
                                records.push(Record {
                                    source_message_id: source.clone(),
                                    source_turn_id: turn_id.clone(),
                                    timestamp,
                                    content: Content::Assistant {
                                        text,
                                        model: row.model,
                                        thinking,
                                    },
                                })?;
                            }
                            for (idx, call) in row.tool_calls.into_iter().enumerate() {
                                let name = if identity(&call.name).is_ok() {
                                    call.name
                                } else {
                                    "tool".into()
                                };
                                let call_id = format!("{source}:call:{idx}");
                                pending_calls.push_back(call_id.clone());
                                records.push(Record {
                                    source_message_id: source.clone(),
                                    source_turn_id: turn_id.clone(),
                                    timestamp,
                                    content: Content::ToolCall {
                                        call_id,
                                        name,
                                        input: Some(
                                            call.args.unwrap_or_else(|| serde_json::json!({})),
                                        ),
                                    },
                                })?;
                            }
                            if let Some(error) = row.error.filter(|e| !e.trim().is_empty()) {
                                records.push(Record {
                                    source_message_id: source,
                                    source_turn_id: turn_id,
                                    timestamp,
                                    content: Content::Note { text: error },
                                })?;
                            }
                        }
                        Kind::Generic => {
                            let turn_id = turn
                                .get_or_insert_with(|| format!("turn:{}", line.number))
                                .clone();
                            let call_id = pending_calls
                                .pop_front()
                                .unwrap_or_else(|| format!("{source}:result"));
                            let error = row.error.as_deref().filter(|e| !e.trim().is_empty());
                            let is_error = error.is_some()
                                || row.exit_code.is_some_and(|code| code != 0)
                                || row.status.as_deref() == Some("ERROR");
                            let output =
                                combine_generic_output(row.content.as_deref(), error, &row.media);
                            records.push(Record {
                                source_message_id: source,
                                source_turn_id: turn_id,
                                timestamp,
                                content: Content::ToolResult {
                                    call_id,
                                    output: serde_json::Value::String(output),
                                    is_error,
                                },
                            })?;
                        }
                        Kind::Checkpoint => {
                            let turn_id = turn
                                .get_or_insert_with(|| format!("turn:{}", line.number))
                                .clone();
                            records.push(Record {
                                source_message_id: source,
                                source_turn_id: turn_id,
                                timestamp,
                                content: Content::Note {
                                    text: "Source context compacted".into(),
                                },
                            })?;
                        }
                        Kind::ErrorMessage => {
                            if let Some(error) = row
                                .error
                                .filter(|e| !e.trim().is_empty())
                                .or_else(|| row.content.filter(|c| !c.trim().is_empty()))
                            {
                                let turn_id = turn
                                    .get_or_insert_with(|| format!("turn:{}", line.number))
                                    .clone();
                                records.push(Record {
                                    source_message_id: source,
                                    source_turn_id: turn_id,
                                    timestamp,
                                    content: Content::Note { text: error },
                                })?;
                            }
                        }
                        Kind::UserInput | Kind::SystemMessage | Kind::Other => {}
                    }
                    Ok(())
                })?;
                unchanged(&expected_fingerprint, &observed)?;
                Ok::<_, Error>((records.finish()?, first_title))
            })())
        })
        .await??;

    Ok(Transcript {
        source: Source {
            adapter: "antigravity".into(),
            session_id: expected.clone(),
        },
        cwd: None,
        title: first_title.unwrap_or(expected),
        records,
        fingerprint,
    })
}

fn media_summary(media: &[wire::Media]) -> String {
    media
        .iter()
        .map(|item| {
            let name = item
                .uri
                .as_deref()
                .and_then(|uri| uri.rsplit(['/', '\\']).next())
                .filter(|name| !name.is_empty())
                .unwrap_or("attachment");
            let mime = item
                .mime_type
                .as_deref()
                .map(str::trim)
                .filter(|mime| !mime.is_empty())
                .unwrap_or("application/octet-stream");
            format!("[{name}; {mime}]")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn combine_generic_output(
    content: Option<&str>,
    error: Option<&str>,
    media: &[wire::Media],
) -> String {
    let mut parts = Vec::new();
    if let Some(content) = content
        && !content.is_empty()
    {
        parts.push(content.to_owned());
    }
    if let Some(error) = error
        && !error.is_empty()
    {
        parts.push(error.to_owned());
    }
    if !media.is_empty() {
        parts.push(media_summary(media));
    }
    parts.join("\n")
}
