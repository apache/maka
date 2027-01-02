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

use crate::{
    Error, ExactContent, ExactPart, ExactSink, ExactTranscript,
    access::ReadSource,
    exact::{
        content,
        rows::{Evidence, Row},
    },
};
use maka_agent_facts::{
    history_snapshot::HistoricalRole,
    model::{ModelPart, ModelToolCall, ToolInput},
};
use maka_capabilities::filesystem::database::{Cell, Query, Read, Table};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub async fn read(
    views: &(impl ReadSource + ?Sized),
    path: String,
    expected: &str,
    sink: &mut dyn ExactSink,
) -> Result<ExactTranscript, Error> {
    crate::transcript::identity(expected)?;
    let tables = views
        .query_database(Read {
            path,
            queries: [
                "SELECT * FROM session WHERE id=?1",
                "SELECT * FROM message WHERE session_id=?1 ORDER BY time_created,id",
                "SELECT * FROM part WHERE session_id=?1 ORDER BY message_id,id",
            ]
            .into_iter()
            .map(|sql| Query {
                sql: sql.into(),
                parameters: vec![Cell::Text(expected.into())],
            })
            .collect(),
        })
        .await?;
    let [session, messages, parts]: [Table; 3] = tables
        .try_into()
        .map_err(|_| Error::Invalid("incomplete OpenCode source snapshot"))?;
    let [session_row]: [Vec<Cell>; 1] = session
        .rows
        .try_into()
        .map_err(|_| Error::Invalid("OpenCode session missing or ambiguous"))?;
    let session = Row::new(&session.columns, &session_row);
    if session.text("id")? != expected {
        return Err(Error::Invalid(
            "OpenCode snapshot differs from selected session",
        ));
    }
    if session
        .optional_text("parent_id")?
        .is_some_and(|value| !value.is_empty())
    {
        return Err(Error::Unsupported(
            "OpenCode child session is not a root transcript".into(),
        ));
    }
    let cwd = crate::transcript::source_cwd(session.optional_text("directory")?.map(str::to_owned));
    let source_title = session
        .optional_text("title")?
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned);
    let revert = session
        .optional_text("revert")?
        .map(serde_json::from_str::<Value>)
        .transpose()?;
    let mut evidence = Evidence::new(sink);
    evidence.record("session", session, vec![]).await?;
    let mut by_message = BTreeMap::<String, Vec<Vec<Cell>>>::new();
    let mut part_ids = BTreeSet::new();
    for cells in parts.rows {
        let row = Row::new(&parts.columns, &cells);
        let id = row.text("id")?;
        crate::transcript::identity(id)?;
        if !part_ids.insert(id.to_owned()) {
            return Err(Error::Invalid("duplicate OpenCode part identity"));
        }
        let message = row.text("message_id")?.to_owned();
        by_message.entry(message).or_default().push(cells);
    }
    drop(part_ids);
    let mut turn = None;
    let mut seen = BTreeSet::new();
    let mut keep_messages = true;
    let mut saw_revert = revert.is_none();
    let mut title = source_title;
    let mut readable = false;
    for cells in messages.rows {
        let message = Row::new(&messages.columns, &cells);
        let id = message.text("id")?;
        crate::transcript::identity(id)?;
        if !seen.insert(id.to_owned()) {
            return Err(Error::Invalid("duplicate OpenCode message identity"));
        }
        let data = decode_json(message.text("data")?).await?;
        let role = content::string(&data, "role")?;
        if !matches!(role, "user" | "assistant") {
            return Err(Error::Unsupported(format!("OpenCode message role {role}")));
        }
        if role == "user" || turn.is_none() {
            turn = Some(content::next_turn(turn)?);
        }
        let turn = turn.expect("message establishes an imported turn group");
        let timestamp = if let Some(time) = data
            .get("time")
            .and_then(|time| time.get("created"))
            .filter(|time| !time.is_null())
        {
            content::timestamp(Some(time), false)?
        } else {
            message.optional_time("time_created")?
        };
        let at_revert = revert
            .as_ref()
            .is_some_and(|value| value["messageID"] == id);
        let revert_part = revert
            .as_ref()
            .filter(|_| at_revert)
            .and_then(|value| value.get("partID"))
            .and_then(Value::as_str);
        if at_revert {
            saw_revert = true;
            if revert_part.is_none() {
                keep_messages = false;
            }
        }
        evidence.record("message", message, vec![]).await?;
        let mut keep_parts = keep_messages;
        let mut saw_part = revert_part.is_none();
        for cells in by_message.remove(id).unwrap_or_default() {
            let row = Row::new(&parts.columns, &cells);
            let part_id = row.text("id")?;
            if revert_part == Some(part_id) {
                keep_parts = false;
                saw_part = true;
            }
            let mut part = decode_json(row.text("data")?).await?;
            let mut projected = Vec::new();
            if keep_parts {
                let kind = content::string(&part, "type")?;
                match kind {
                    "text" | "reasoning" => {
                        let text = content::string(&part, "text")?;
                        let options = content::options(&part)
                            .or_else(|| part.get("metadata").filter(|v| !v.is_null()).cloned());
                        let (role, value) = if role == "assistant" {
                            (
                                HistoricalRole::Assistant,
                                content::text(text, kind == "reasoning", options),
                            )
                        } else if kind == "reasoning" {
                            return Err(Error::Unsupported("OpenCode user reasoning part".into()));
                        } else {
                            (
                                if part
                                    .get("synthetic")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false)
                                {
                                    HistoricalRole::Context
                                } else {
                                    HistoricalRole::User
                                },
                                ExactPart::Input {
                                    content: text.to_owned().into(),
                                    media: vec![],
                                },
                            )
                        };
                        if title.is_none()
                            && !text.trim().is_empty()
                            && role == HistoricalRole::User
                        {
                            title = Some(crate::transcript::title(text));
                        }
                        projected.push((role, value));
                    }
                    "file" if role == "user" => projected.push((
                        HistoricalRole::User,
                        content::input(views, &part, cwd.as_deref()).await?,
                    )),
                    "tool" if role == "assistant" => {
                        let call_id = content::string(&part, "callID")?;
                        let name = content::string(&part, "tool")?;
                        let state = part
                            .get("state")
                            .ok_or(Error::Invalid("OpenCode tool state is absent"))?;
                        let status = content::string(state, "status")?;
                        if status == "pending" {
                            return Err(Error::Unsupported(
                                "OpenCode pending tool input is not a complete call".into(),
                            ));
                        }
                        let input = state
                            .get("input")
                            .cloned()
                            .ok_or(Error::Invalid("OpenCode original tool input is absent"))?;
                        projected.push((
                            HistoricalRole::Assistant,
                            ExactPart::Model {
                                part: ModelPart::ToolCall {
                                    call: ModelToolCall {
                                        id: call_id.into(),
                                        name: name.into(),
                                        input: ToolInput::Json(input),
                                        provider_options: content::options(&part).or_else(|| {
                                            part.get("metadata").filter(|v| !v.is_null()).cloned()
                                        }),
                                        provider_executed: false,
                                    },
                                },
                            },
                        ));
                        match status {
                            "completed" | "error" => {
                                let body_key = if status == "error" { "error" } else { "output" };
                                let output = state
                                    .get(body_key)
                                    .ok_or(Error::Invalid("OpenCode tool result body is absent"))?;
                                let mut result = content::tool_result(
                                    views,
                                    call_id,
                                    name.into(),
                                    output,
                                    status == "error",
                                    cwd.as_deref(),
                                )
                                .await?;
                                let ExactPart::ToolReturn { projection, .. } = &mut result else {
                                    unreachable!()
                                };
                                if let Some(attachments) =
                                    state.get("attachments").filter(|value| !value.is_null())
                                {
                                    let attachments =
                                        attachments.as_array().ok_or(Error::Invalid(
                                            "OpenCode tool attachments are not an array",
                                        ))?;
                                    for attachment in attachments {
                                        projection.push(ExactContent::Media(
                                            content::media(views, attachment, cwd.as_deref())
                                                .await?,
                                        ));
                                    }
                                }
                                let metadata =
                                    part["state"].as_object_mut().expect("validated tool state");
                                metadata.remove(body_key);
                                metadata.remove("attachments");
                                projected.push((HistoricalRole::Tool, result));
                            }
                            "running" => {}
                            _ => {
                                return Err(Error::Unsupported(format!(
                                    "OpenCode tool status {status}"
                                )));
                            }
                        }
                    }
                    "step-start" | "step-finish" | "snapshot" | "patch" | "retry"
                    | "compaction" | "agent" => {}
                    _ => return Err(Error::Unsupported(format!("OpenCode {role} part {kind}"))),
                }
            }
            let metadata = json!({"originalProviderRole":role,"sourceMessageId":id,"sourcePartId":part_id,"message":content::metadata(&data),"part":content::metadata(&part)});
            let normalized =
                content::messages(projected, Some(id), None, turn, timestamp, &metadata);
            readable |= !normalized.is_empty();
            evidence.record("part", row, normalized).await?;
        }
        if !saw_part {
            return Err(Error::Invalid("OpenCode revert part is missing"));
        }
        if at_revert {
            keep_messages = false;
        }
    }
    if !by_message.is_empty() {
        return Err(Error::Invalid("orphaned OpenCode source part"));
    }
    if !saw_revert {
        return Err(Error::Invalid("OpenCode revert message is missing"));
    }
    if !readable {
        return Err(Error::Invalid("source contains no readable conversation"));
    }
    Ok(ExactTranscript {
        source: maka_agent_facts::import::Source {
            adapter: "opencode".into(),
            session_id: expected.into(),
        },
        cwd,
        title: title.unwrap_or_else(|| expected.into()),
        fingerprint: evidence.finish(),
    })
}

async fn decode_json(data: &str) -> Result<Value, Error> {
    let data = data.to_owned();
    Ok(tokio::task::spawn_blocking(move || serde_json::from_str(&data)).await??)
}
