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

use super::{
    StepIndex,
    wire::{Kind, Media, Row, extract_user_request},
};
use crate::{
    Error, ExactContent, ExactMedia, ExactPart, ExactRecord, ExactSink, ExactTranscript, MediaBody,
    access::ReadSource,
    exact::{
        content,
        lines::{Rows, unchanged},
    },
    jsonl,
};
use maka_agent_facts::{
    history_snapshot::HistoricalRole,
    input::MessageInput,
    model::{ModelPart, ModelToolCall, ToolInput},
    tool_output::ToolOutput,
};
use maka_capabilities::filesystem::{PinnedFile, ReadError, ReadRange};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::VecDeque, path::Path};

pub async fn read(
    views: &(impl ReadSource + ?Sized),
    file: &PinnedFile,
    expected: &str,
    sink: &mut dyn ExactSink,
) -> Result<ExactTranscript, Error> {
    crate::transcript::identity(expected)?;
    let length = file.info().length;
    let (index, fingerprint) = file
        .with_reader(move |reader| {
            Ok((|| {
                let mut index = StepIndex::default();
                let fingerprint = jsonl::scan(reader, length, |line| {
                    let row: Row = line.decode()?;
                    index.accept(&row, line.number);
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

    let mut rows = Rows::new(file);
    let mut pending_calls: VecDeque<(String, String)> = VecDeque::new();
    let mut turn = None;
    let mut first_title = None;
    let mut readable = false;

    while let Some(raw) = rows.next().await {
        let mut messages = Vec::new();
        if let Some(row_value) = &raw.value {
            let row = Row::deserialize(row_value).map_err(|source| Error::Decode {
                line: raw.number,
                source,
            })?;
            if index.keep(row.step_index, raw.number) {
                let step_id = row
                    .step_index
                    .map(|step| format!("step:{step}"))
                    .unwrap_or_else(|| format!("line:{}", raw.number));
                let timestamp = content::timestamp(row_value.get("created_at"), false)?;
                let mut parts: Vec<(HistoricalRole, ExactPart)> = Vec::new();
                let mut provider_role: Option<&'static str> = None;

                match row.kind {
                    Kind::UserInput if row.source.as_deref() != Some("SYSTEM") => {
                        pending_calls.clear();
                        provider_role = Some("user");
                        let mut text = row
                            .content
                            .as_deref()
                            .map(extract_user_request)
                            .unwrap_or_default();
                        if first_title.is_none() && !text.trim().is_empty() {
                            first_title = Some(crate::transcript::title(&text));
                        }
                        let mut media = Vec::new();
                        let mut fallbacks = Vec::new();
                        for item in &row.media {
                            match open_media(views, item).await {
                                Ok(Some(opened)) => media.push(opened),
                                Ok(None) => fallbacks.push(media_fallback(item)),
                                Err(err) => {
                                    close_media(media).await;
                                    return Err(err);
                                }
                            }
                        }
                        if !fallbacks.is_empty() {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&fallbacks.join("\n"));
                        }
                        if !text.is_empty() || !media.is_empty() {
                            turn = Some(content::next_turn(turn)?);
                            parts.push((
                                HistoricalRole::User,
                                ExactPart::Input {
                                    content: MessageInput::from(text),
                                    media,
                                },
                            ));
                        }
                    }
                    Kind::PlannerResponse => {
                        if turn.is_none() {
                            turn = Some(content::next_turn(turn)?);
                        }
                        provider_role = Some("assistant");
                        if let Some(thinking) = row.thinking.as_deref().filter(|t| !t.is_empty()) {
                            parts.push((
                                HistoricalRole::Assistant,
                                content::text(thinking, true, None),
                            ));
                        }
                        if let Some(text) = row.content.as_deref().filter(|t| !t.is_empty()) {
                            parts.push((
                                HistoricalRole::Assistant,
                                content::text(text, false, None),
                            ));
                        }
                        for (idx, call) in row.tool_calls.into_iter().enumerate() {
                            let name = if crate::transcript::identity(&call.name).is_ok() {
                                call.name
                            } else {
                                "tool".into()
                            };
                            let call_id = format!("{step_id}:call:{idx}");
                            pending_calls.push_back((call_id.clone(), name.clone()));
                            parts.push((
                                HistoricalRole::Assistant,
                                ExactPart::Model {
                                    part: ModelPart::ToolCall {
                                        call: ModelToolCall {
                                            id: call_id,
                                            name,
                                            input: ToolInput::Json(
                                                call.args.unwrap_or_else(|| json!({})),
                                            ),
                                            provider_options: None,
                                            provider_executed: false,
                                        },
                                    },
                                },
                            ));
                        }
                        if let Some(error) = row.error.filter(|e| !e.trim().is_empty()) {
                            parts.push((
                                HistoricalRole::System,
                                ExactPart::Input {
                                    content: MessageInput::from(error),
                                    media: vec![],
                                },
                            ));
                        }
                    }
                    Kind::Generic => {
                        if turn.is_none() {
                            turn = Some(content::next_turn(turn)?);
                        }
                        provider_role = Some("tool");
                        let (call_id, name) = pending_calls
                            .pop_front()
                            .unwrap_or_else(|| (format!("{step_id}:result"), "tool".into()));
                        let error = row.error.filter(|e| !e.trim().is_empty());
                        let is_error = error.is_some()
                            || row.exit_code.is_some_and(|code| code != 0)
                            || row.status.as_deref() == Some("ERROR");
                        let mut output_segments = Vec::new();
                        let mut projection = Vec::new();
                        if let Some(text) = row.content.filter(|t| !t.is_empty()) {
                            output_segments.push(text.clone());
                            projection.push(ExactContent::Text(text));
                        }
                        if let Some(error) = error {
                            output_segments.push(error.clone());
                            projection.push(ExactContent::Text(error));
                        }
                        for item in &row.media {
                            let declared_mime = item
                                .mime_type
                                .as_deref()
                                .map(str::trim)
                                .filter(|mime| !mime.is_empty());
                            let maybe_supported = declared_mime.is_none_or(|mime| {
                                mime.starts_with("image/") || mime.starts_with("audio/")
                            });
                            if maybe_supported {
                                match open_media(views, item).await {
                                    Ok(Some(opened))
                                        if opened.mime_type.starts_with("image/")
                                            || opened.mime_type.starts_with("audio/") =>
                                    {
                                        projection.push(ExactContent::Media(opened));
                                    }
                                    Ok(Some(opened)) => {
                                        if let MediaBody::File(file) = opened.body {
                                            let _ = file.close().await;
                                        }
                                        let fallback = media_fallback(item);
                                        output_segments.push(fallback.clone());
                                        projection.push(ExactContent::Text(fallback));
                                    }
                                    Ok(None) => {
                                        let fallback = media_fallback(item);
                                        output_segments.push(fallback.clone());
                                        projection.push(ExactContent::Text(fallback));
                                    }
                                    Err(err) => {
                                        close_projection(projection).await;
                                        return Err(err);
                                    }
                                }
                            } else {
                                let fallback = media_fallback(item);
                                output_segments.push(fallback.clone());
                                projection.push(ExactContent::Text(fallback));
                            }
                        }
                        let output_text = output_segments.join("\n");
                        if projection.is_empty() {
                            projection.push(ExactContent::Text(String::new()));
                        }
                        parts.push((
                            HistoricalRole::Tool,
                            ExactPart::ToolReturn {
                                call_id,
                                name,
                                output: ToolOutput::Text(output_text),
                                is_error,
                                projection,
                            },
                        ));
                    }
                    Kind::Checkpoint => {
                        if turn.is_none() {
                            turn = Some(content::next_turn(turn)?);
                        }
                        provider_role = Some("checkpoint");
                        parts.push((
                            HistoricalRole::Context,
                            ExactPart::Input {
                                content: MessageInput::from("Source context compacted".to_owned()),
                                media: vec![],
                            },
                        ));
                    }
                    Kind::ErrorMessage => {
                        if let Some(error) = row
                            .error
                            .filter(|e| !e.trim().is_empty())
                            .or_else(|| row.content.filter(|c| !c.trim().is_empty()))
                        {
                            if turn.is_none() {
                                turn = Some(content::next_turn(turn)?);
                            }
                            provider_role = Some("error");
                            parts.push((
                                HistoricalRole::System,
                                ExactPart::Input {
                                    content: MessageInput::from(error),
                                    media: vec![],
                                },
                            ));
                        }
                    }
                    Kind::UserInput | Kind::SystemMessage | Kind::Other => {}
                }

                if !parts.is_empty() {
                    let turn_ordinal = turn.expect("message establishes an imported turn group");
                    let mut evidence = content::metadata(row_value);
                    let map = evidence.as_object_mut().expect("metadata is an object");
                    for field in ["thinking", "tool_calls", "error", "media"] {
                        map.remove(field);
                    }
                    if let Some(role) = provider_role {
                        map.insert("originalProviderRole".into(), Value::String(role.into()));
                    }
                    messages = content::messages(
                        parts,
                        Some(&step_id),
                        None,
                        turn_ordinal,
                        timestamp,
                        &evidence,
                    );
                    readable |= !messages.is_empty();
                }
            }
        }
        sink.record(ExactRecord {
            raw_record: raw.raw_record,
            messages,
        })
        .await?;
    }

    unchanged(&fingerprint, rows.finish().await?)?;
    if !readable {
        return Err(Error::Invalid("source contains no readable conversation"));
    }

    Ok(ExactTranscript {
        source: maka_agent_facts::import::Source {
            adapter: "antigravity".into(),
            session_id: expected.into(),
        },
        cwd: None,
        title: first_title.unwrap_or_else(|| expected.into()),
        fingerprint,
    })
}

async fn open_media(
    views: &(impl ReadSource + ?Sized),
    item: &Media,
) -> Result<Option<ExactMedia>, Error> {
    let Some(uri) = item.uri.as_deref() else {
        return Ok(None);
    };
    let path = if let Ok(Some(file)) = content::local_file_uri_path(uri) {
        Path::new(file.as_ref()).to_path_buf()
    } else if uri.contains("://") {
        return Ok(None);
    } else {
        Path::new(uri).to_path_buf()
    };
    if !path.is_absolute() {
        return Ok(None);
    }
    let Some(filename) = path.file_name().and_then(|v| v.to_str()).map(str::to_owned) else {
        return Ok(None);
    };
    let Some(path_str) = path.to_str().map(str::to_owned) else {
        return Ok(None);
    };
    let file = match views.open_file(path_str).await {
        Ok(file) => file,
        Err(Error::Read(ReadError::Retired)) => return Err(ReadError::Retired.into()),
        Err(_) => return Ok(None),
    };
    let mut mime = item
        .mime_type
        .as_deref()
        .map(str::trim)
        .filter(|mime| !mime.is_empty())
        .map(str::to_owned);
    if mime.is_none() {
        match file
            .read(ReadRange {
                offset: 0,
                limit: 1024,
            })
            .await
        {
            Ok(prefix) => {
                mime = maka_agent_facts::attachment::sniff_binary_mime(&prefix.bytes)
                    .map(str::to_owned);
            }
            Err(ReadError::Retired) => {
                let _ = file.close().await;
                return Err(ReadError::Retired.into());
            }
            Err(_) => {}
        }
    }
    let Some(mime_type) = mime else {
        let _ = file.close().await;
        return Ok(None);
    };
    Ok(Some(ExactMedia {
        name: filename,
        mime_type,
        detail: None,
        body: MediaBody::File(file),
    }))
}

fn media_fallback(item: &Media) -> String {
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
}

async fn close_media(media: Vec<ExactMedia>) {
    for item in media {
        if let MediaBody::File(file) = item.body {
            let _ = file.close().await;
        }
    }
}

async fn close_projection(projection: Vec<ExactContent>) {
    for part in projection {
        if let ExactContent::Media(item) = part
            && let MediaBody::File(file) = item.body
        {
            let _ = file.close().await;
        }
    }
}
