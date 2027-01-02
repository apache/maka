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

use std::collections::HashMap;
use std::path::Path;

use jiff::Timestamp;
use maka_agent_api::contract::HistoryPage;
use maka_agent_facts::accounting::Origin;
use maka_agent_facts::archive::{
    ArchivedPlaceholder, DEFAULT_CELL_OUTPUT_TOKENS, effective_cell_display_chars,
};
use maka_agent_facts::durable::{ModelAttemptId, RunId, StepId};
use maka_agent_facts::read::{MAX_PAGE_CHARS, json_string_body_utf16_len};
use maka_agent_facts::tool_output::DurableToolProjection;
use maka_agent_ports::session::history::{HistoryField, Role, ToolCallOrigin};
use serde_json::{Map, Value, json};

use super::{Metering, ModelCallRecord, UsageSettlement};

struct ProviderCall {
    step: usize,
    budget: usize,
    result: Option<Value>,
    children: Vec<Value>,
}

pub(super) struct ModelMetrics {
    started_at: f64,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cost_usd: Option<f64>,
}

type AttemptKey = (RunId, StepId, ModelAttemptId);

pub(super) fn model_metrics(calls: &[ModelCallRecord]) -> HashMap<AttemptKey, ModelMetrics> {
    calls
        .iter()
        .filter_map(|call| match &call.origin {
            Origin::Agent { link, .. } => Some((
                (link.run, link.step, link.attempt),
                ModelMetrics {
                    started_at: call.started_at,
                    input_tokens: call.input_tokens,
                    output_tokens: call.output_tokens,
                    cache_read_tokens: call.cache_read_tokens,
                    cost_usd: call.cost_usd,
                },
            )),
            Origin::Auxiliary { .. } => None,
        })
        .collect()
}

pub(super) fn write(
    path: &Path,
    session_id: &str,
    model_id: &str,
    pages: Vec<HistoryPage>,
    calls: HashMap<AttemptKey, ModelMetrics>,
    settlement: UsageSettlement,
) -> Result<(), String> {
    let mut steps = Vec::new();
    let mut attempts = HashMap::new();
    let mut providers = Vec::<ProviderCall>::new();
    let mut tools = HashMap::<Option<RunId>, HashMap<String, usize>>::new();
    let mut chunks = pages
        .into_iter()
        .flat_map(|page| match page {
            HistoryPage::Ready { chunks, .. } => chunks,
            HistoryPage::Room { .. } => Vec::new(),
        })
        .peekable();

    while let Some(chunk) = chunks.next() {
        let mut text = chunk.text;
        while let Some(next) = chunks.next_if(|c| {
            (c.offset, &c.position, c.field) == (text.len() as u64, &chunk.position, chunk.field)
                && c.offset < chunk.total_bytes
        }) {
            text.push_str(&next.text);
        }
        if chunk.offset != 0 || text.len() as u64 != chunk.total_bytes {
            return Err(format!("incomplete history field at {:?}", chunk.position));
        }
        let tool = chunk
            .tool
            .as_ref()
            .and_then(|tool| tool.call.as_ref().map(|call| (tool, call)));
        let indices = tools.entry(chunk.run_id).or_default();
        let provider = tool.filter(|(_, call)| call.origin == ToolCallOrigin::Provider);
        match chunk.role {
            Role::Compaction if text.is_empty() => continue,
            Role::User | Role::System | Role::Compaction => {
                let source = if chunk.role == Role::User {
                    "user"
                } else {
                    "system"
                };
                steps.push(new_step(source, text, chunk.timestamp, None));
                continue;
            }
            Role::Assistant => {}
            Role::ToolCall if provider.is_some() => {}
            Role::ToolResult => {
                let Some((tool, call)) = tool else { continue };
                let Some(result) = &tool.result else { continue };
                let id = tool.tool_use_id.as_str();
                let lookup = |id: &str| indices.get(id).copied();
                let outer = if provider.is_some() {
                    lookup(id)
                } else {
                    call.ancestor_tool_use_ids.iter().find_map(|id| lookup(id))
                };
                let Some(index) = outer else { continue };
                let outer = &mut providers[index];
                let mut extra =
                    json!({"settlement": result.settlement, "is_error": result.is_error});
                if provider.is_some() {
                    if result.images > 0 || json_string_body_utf16_len(&text) + 2 > outer.budget {
                        let projection = if result.images > 0 {
                            DurableToolProjection::Content {
                                parts: serde_json::from_str(&text).map_err(|e| {
                                    format!("invalid history media projection: {e}")
                                })?,
                            }
                        } else {
                            DurableToolProjection::Text {
                                text: std::mem::take(&mut text),
                            }
                        };
                        let event = chunk
                            .message_id
                            .as_deref()
                            .filter(|id| !id.is_empty())
                            .unwrap_or(id);
                        if let Ok(Some(bounded)) = ArchivedPlaceholder::prepare_projection(
                            event.to_owned(),
                            id.to_owned(),
                            call.name.clone(),
                            &projection,
                            outer.budget,
                        ) {
                            extra["archived"] = json!(true);
                            extra["raw_bytes"] = json!(chunk.total_bytes);
                            text = match bounded {
                                DurableToolProjection::Json { value } => value.to_string(),
                                DurableToolProjection::Content { parts } => {
                                    serde_json::to_string(&parts).map_err(|e| {
                                        format!("failed to serialize history media projection: {e}")
                                    })?
                                }
                                _ => unreachable!("archive projection is JSON or content"),
                            };
                        } else if let DurableToolProjection::Text { text: original } = projection {
                            text = original;
                        }
                    }
                    outer.result = Some(Value::Object(Map::from_iter([
                        ("source_call_id".into(), json!(id)),
                        ("extra".into(), extra),
                        ("content".into(), Value::String(text)),
                    ])));
                } else {
                    extra["name"] = json!(call.name);
                    let code = result
                        .details
                        .as_ref()
                        .and_then(|d| d.exit_code.map(i64::from));
                    if let Some(code) = code.or_else(|| shell_exit_code(&call.name, &text)) {
                        extra["exit_code"] = json!(code);
                    }
                    outer.children.push(extra);
                }
                continue;
            }
            _ => continue,
        };
        let key = chunk
            .run_id
            .zip(chunk.model_part.as_ref())
            .map(|(run, part)| (run, part.step_id, part.attempt_id));
        let next = steps.len();
        let index = key
            .map(|key| *attempts.entry(key).or_insert(next))
            .unwrap_or(next);
        if index == next {
            let call = key.and_then(|key| calls.get(&key));
            steps.push(new_step("agent", String::new(), chunk.timestamp, call));
        }
        let step = &mut steps[index];
        if let Some((tool, call)) = provider.filter(|_| chunk.role == Role::ToolCall) {
            let arguments = match serde_json::from_str::<Value>(&text) {
                Ok(args @ Value::Object(_)) => args,
                Ok(source @ Value::String(_)) => json!({"_raw": source}),
                _ => json!({"_raw": text}),
            };
            indices.insert(tool.tool_use_id.clone(), providers.len());
            providers.push(ProviderCall {
                step: index,
                budget: display_budget(&call.name, &arguments),
                result: None,
                children: Vec::new(),
            });
            push(
                &mut step["tool_calls"],
                json!({
                    "tool_call_id": tool.tool_use_id, "function_name": call.name, "arguments": arguments,
                }),
            );
        } else {
            let field = if chunk.field == HistoryField::Thinking {
                "reasoning_content"
            } else {
                "message"
            };
            match &mut step[field] {
                Value::String(message) => message.push_str(&text),
                slot => *slot = Value::String(text),
            }
        }
    }

    for provider in providers {
        if let Some(mut result) = provider.result {
            if !provider.children.is_empty() {
                result["extra"]["children"] = json!(provider.children);
            }
            push(&mut steps[provider.step]["observation"]["results"], result);
        }
    }
    if steps.is_empty() {
        return Ok(());
    }
    for (index, step) in steps.iter_mut().enumerate() {
        step["step_id"] = json!(index + 1);
    }
    let mut trajectory = json!({
        "schema_version": "ATIF-v1.8", "session_id": session_id,
        "agent": {"name": "maka-host", "version": env!("CARGO_PKG_VERSION"), "model_name": model_id},
        "final_metrics": without_nulls(json!({
            "total_steps": steps.len(),
            "total_cost_usd": match settlement.metering {
                Metering::Complete { cost_usd } => cost_usd,
                Metering::LowerBound => None,
            },
            "total_prompt_tokens": settlement.input_tokens, "total_completion_tokens": settlement.output_tokens,
            "total_cached_tokens": settlement.cache_tokens,
        })),
    });
    trajectory["steps"] = Value::Array(steps);
    let bytes = serde_json::to_vec_pretty(&trajectory)
        .map_err(|e| format!("failed to serialize trajectory: {e}"))?;
    let tmp = path.with_file_name(".trajectory.json.tmp");
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("failed to write {}: {e}", path.display())
        })
}

fn push(array: &mut Value, item: Value) {
    match array {
        Value::Array(items) => items.push(item),
        slot => *slot = Value::Array(vec![item]),
    }
}

fn shell_exit_code(name: &str, text: &str) -> Option<i64> {
    if name != "Shell" {
        return None;
    }
    serde_json::from_str::<Value>(text).ok()?["value"]["exitCode"].as_i64()
}

fn new_step(source: &str, message: String, at: Option<u64>, call: Option<&ModelMetrics>) -> Value {
    let at = call
        .filter(|call| call.started_at > 0.0)
        .map(|call| call.started_at as i64)
        .or_else(|| i64::try_from(at?).ok());
    let timestamp = at
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .map(|at| at.to_string());
    let metrics = call.map(|call| {
        without_nulls(json!({
            "prompt_tokens": call.input_tokens, "completion_tokens": call.output_tokens,
            "cached_tokens": call.cache_read_tokens, "cost_usd": call.cost_usd,
        }))
    });
    without_nulls(Value::Object(Map::from_iter([
        ("source".into(), json!(source)),
        ("timestamp".into(), json!(timestamp)),
        ("metrics".into(), metrics.unwrap_or(Value::Null)),
        ("message".into(), Value::String(message)),
    ])))
}

fn without_nulls(mut object: Value) -> Value {
    if let Value::Object(fields) = &mut object {
        fields.retain(|_, value| !value.is_null());
    }
    object
}

fn display_budget(name: &str, arguments: &Value) -> usize {
    let tokens = match name {
        "exec" => arguments
            .get("max_output_tokens")
            .map_or_else(|| exec_pragma_tokens(arguments), Value::as_u64),
        "wait" => arguments["max_tokens"].as_u64(),
        _ => return MAX_PAGE_CHARS,
    };
    effective_cell_display_chars(
        tokens
            .and_then(|tokens| usize::try_from(tokens).ok())
            .unwrap_or(DEFAULT_CELL_OUTPUT_TOKENS),
    )
}

fn exec_pragma_tokens(arguments: &Value) -> Option<u64> {
    let code = arguments["code"]
        .as_str()
        .or_else(|| arguments["_raw"].as_str())?;
    let line = code.lines().next()?.trim_start();
    let pragma = line
        .strip_prefix("// @exec:")
        .or_else(|| line.strip_prefix("# @exec:"))?;
    serde_json::from_str::<Value>(pragma).ok()?["max_output_tokens"].as_u64()
}
