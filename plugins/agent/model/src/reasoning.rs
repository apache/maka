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
    ProviderKind,
    prompt::{AssistantPart, Message},
};
use maka_agent_facts::model::PlaintextReasoningReplay;
use maka_agent_facts::model::PlaintextResponses;
use maka_provider_protocol::anthropic::request::profile::Profile;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Host-earned metadata contains boundaries, not a second copy of reasoning text.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SummaryState {
    version: u8,
    profile: String,
    item_id: String,
    summary_part_lengths: Vec<usize>,
}

fn summary(options: &Value, text: &str, contract: PlaintextResponses) -> Option<Value> {
    let state: SummaryState = serde_json::from_value(options.get("makaResponses")?.clone()).ok()?;
    if state.version != 1
        || state.profile != contract.profile()
        || state.item_id.is_empty()
        || state.item_id.bytes().any(|byte| byte.is_ascii_control())
    {
        return None;
    }
    // Persisted summary lengths use UTF-16 units; never split a Unicode scalar.
    let mut remaining = text;
    let mut parts = Vec::with_capacity(state.summary_part_lengths.len());
    for length in &state.summary_part_lengths {
        let mut units = 0;
        let mut bytes = 0;
        for ch in remaining.chars() {
            if units >= *length {
                break;
            }
            units += ch.len_utf16();
            bytes += ch.len_utf8();
        }
        if units != *length {
            return None;
        }
        parts.push(json!({"type":"summary_text","text":&remaining[..bytes]}));
        remaining = &remaining[bytes..];
    }
    if !remaining.is_empty() {
        return None;
    }
    Some(json!({
        "makaResponses": state,
        "openResponses": {"itemId":state.item_id,"reasoningSummary":parts,"reasoningContent":null}
    }))
}

/// Persisted views are normalized and measured once by their projection owner.
/// Small explicit requests normalize eagerly; a mismatched persisted policy must
/// be recaptured rather than silently changing its exact count and metering.
pub fn normalize(
    prompt: crate::prompt::Prompt,
    provider: &ProviderKind,
) -> Result<crate::prompt::Prompt, crate::ModelError> {
    if !matches!(provider, ProviderKind::OpenResponses(_))
        || prompt.normalization() == Some(provider)
    {
        return Ok(prompt);
    }
    let messages = prompt.memory_messages().ok_or_else(|| {
        crate::ModelError::Adapter(
            "prompt reasoning policy does not match captured provider".into(),
        )
    })?;
    Ok(
        crate::prompt::Prompt::from_messages(project(messages.to_vec(), provider))
            .with_normalization(provider.clone()),
    )
}

/// Project before recording the request digest. This is idempotent so direct model
/// callers also receive the same contract enforcement at the adapter boundary.
pub fn project(mut messages: Vec<Message>, provider: &ProviderKind) -> Vec<Message> {
    let ProviderKind::OpenResponses(contract) = provider else {
        return messages;
    };
    for message in &mut messages {
        let Message::Assistant { content, .. } = message else {
            continue;
        };
        content.retain_mut(|part| {
            let AssistantPart::Reasoning {
                text,
                provider_options,
            } = part
            else {
                return true;
            };
            match contract.reasoning_replay {
                PlaintextReasoningReplay::PlaintextContent => {
                    *provider_options = None;
                    !text.is_empty()
                }
                PlaintextReasoningReplay::PlaintextSummary => {
                    let Some(options) = provider_options
                        .as_ref()
                        .and_then(|value| summary(value, text, *contract))
                    else {
                        return false;
                    };
                    *provider_options = Some(options);
                    true
                }
            }
        });
    }
    messages.retain(
        |message| !matches!(message, Message::Assistant { content, .. } if content.is_empty()),
    );
    messages
}

fn responses_effort_str(level: maka_agent_facts::execution::ThinkingLevel) -> &'static str {
    use maka_agent_facts::execution::ThinkingLevel;
    match level {
        ThinkingLevel::Off => "none",
        ThinkingLevel::Minimal => "minimal",
        ThinkingLevel::Low => "low",
        ThinkingLevel::Medium => "medium",
        ThinkingLevel::High => "high",
        ThinkingLevel::Xhigh => "xhigh",
        ThinkingLevel::Max => "max",
        ThinkingLevel::Ultra => "ultra",
    }
}

fn anthropic_effort_str(level: maka_agent_facts::execution::ThinkingLevel) -> Option<&'static str> {
    use maka_agent_facts::execution::ThinkingLevel;
    match level {
        ThinkingLevel::Off => None,
        ThinkingLevel::Minimal | ThinkingLevel::Low => Some("low"),
        ThinkingLevel::Medium => Some("medium"),
        ThinkingLevel::High => Some("high"),
        ThinkingLevel::Xhigh => Some("xhigh"),
        ThinkingLevel::Max | ThinkingLevel::Ultra => Some("max"),
    }
}

fn parse_effort_str(effort: &str) -> Option<maka_agent_facts::execution::ThinkingLevel> {
    use maka_agent_facts::execution::ThinkingLevel;
    match effort {
        "none" => Some(ThinkingLevel::Off),
        "minimal" => Some(ThinkingLevel::Minimal),
        "low" => Some(ThinkingLevel::Low),
        "medium" => Some(ThinkingLevel::Medium),
        "high" => Some(ThinkingLevel::High),
        "xhigh" => Some(ThinkingLevel::Xhigh),
        "max" => Some(ThinkingLevel::Max),
        "ultra" => Some(ThinkingLevel::Ultra),
        _ => None,
    }
}

/// Returns true when the wire protocol supports cache-safe mid-conversation
/// effort directives without mutating top-level request options.
pub fn supports_ephemeral_effort(kind: &ProviderKind) -> bool {
    matches!(
        kind,
        ProviderKind::OpenaiResponses | ProviderKind::Anthropic
    )
}

/// Claude rejects its later thinking once a directive sent before it is gone.
pub fn keeps_effort_directives(kind: &ProviderKind) -> bool {
    matches!(kind, ProviderKind::Anthropic)
}

/// Reads the top-level reasoning effort anchor encoded in `options`, if any.
pub fn anchor_thinking_level(
    kind: &ProviderKind,
    options: &Value,
) -> Option<maka_agent_facts::execution::ThinkingLevel> {
    let effort = match kind {
        ProviderKind::OpenaiResponses => configured_responses_effort(options, "openai"),
        ProviderKind::OpenResponses(_) => configured_responses_effort(options, "openResponses"),
        ProviderKind::Anthropic => options["anthropic"]["effort"].as_str(),
        ProviderKind::BuiltinLocal => options["builtinLocal"]["thinkingLevel"].as_str(),
        ProviderKind::OpenaiChatCompletions | ProviderKind::OpenaiCompatible { .. } => None,
    }?;
    parse_effort_str(effort)
}

pub fn claude_default_effort(model: &str) -> maka_agent_facts::execution::ThinkingLevel {
    use maka_agent_facts::execution::ThinkingLevel;
    if Profile::for_model(model).medium_effort_by_default {
        ThinkingLevel::Medium
    } else {
        ThinkingLevel::High
    }
}

/// Build an ephemeral mid-conversation effort directive message for protocols
/// that support cache-safe effort changes without mutating top-level options.
/// Returns `None` when the protocol lacks mid-conversation effort support or
/// when `level` already matches the effort in `options`.
fn configured_responses_effort<'a>(options: &'a Value, namespace: &str) -> Option<&'a str> {
    let space = options.get(namespace)?;
    space
        .get("reasoningEffort")
        .filter(|value| !value.is_null())
        .or_else(|| {
            space
                .get("reasoning_effort")
                .filter(|value| !value.is_null())
        })
        .and_then(Value::as_str)
}

pub fn ephemeral_effort_directive(
    kind: &ProviderKind,
    options: &Value,
    level: maka_agent_facts::execution::ThinkingLevel,
) -> Option<Message> {
    match kind {
        ProviderKind::OpenaiResponses => {
            let effort = responses_effort_str(level);
            if configured_responses_effort(options, "openai") == Some(effort) {
                return None;
            }
            Some(Message::System {
                content: String::new(),
                provider_options: Some(json!({ "openai": { "reasoningEffort": effort } })),
            })
        }
        ProviderKind::Anthropic => {
            let effort = anthropic_effort_str(level)?;
            if options["anthropic"]["effort"].as_str() == Some(effort) {
                return None;
            }
            Some(Message::System {
                content: String::new(),
                provider_options: Some(json!({ "anthropic": { "effort": effort } })),
            })
        }
        ProviderKind::OpenResponses(_)
        | ProviderKind::OpenaiChatCompletions
        | ProviderKind::OpenaiCompatible { .. }
        | ProviderKind::BuiltinLocal => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::execution::ThinkingLevel;

    #[test]
    fn builds_cache_safe_ephemeral_effort_directives() {
        let openai_high = json!({ "openai": { "reasoningEffort": "high" } });
        assert!(
            ephemeral_effort_directive(
                &ProviderKind::OpenaiResponses,
                &openai_high,
                ThinkingLevel::High
            )
            .is_none()
        );
        let low = ephemeral_effort_directive(
            &ProviderKind::OpenaiResponses,
            &openai_high,
            ThinkingLevel::Low,
        )
        .expect("responses low directive");
        assert!(matches!(
            low,
            Message::System { content, provider_options: Some(opts) }
                if content.is_empty() && opts == json!({ "openai": { "reasoningEffort": "low" } })
        ));

        let anthropic_high = json!({ "anthropic": { "effort": "high" } });
        assert!(
            ephemeral_effort_directive(
                &ProviderKind::Anthropic,
                &anthropic_high,
                ThinkingLevel::High
            )
            .is_none()
        );
        assert!(
            ephemeral_effort_directive(
                &ProviderKind::Anthropic,
                &anthropic_high,
                ThinkingLevel::Off
            )
            .is_none()
        );
        let anthropic_low = ephemeral_effort_directive(
            &ProviderKind::Anthropic,
            &anthropic_high,
            ThinkingLevel::Minimal,
        )
        .expect("anthropic low directive");
        assert!(matches!(
            anthropic_low,
            Message::System { content, provider_options: Some(opts) }
                if content.is_empty() && opts == json!({ "anthropic": { "effort": "low" } })
        ));

        assert!(supports_ephemeral_effort(&ProviderKind::OpenaiResponses));
        assert!(supports_ephemeral_effort(&ProviderKind::Anthropic));
        assert!(!supports_ephemeral_effort(
            &ProviderKind::OpenaiChatCompletions
        ));
        assert_eq!(
            anchor_thinking_level(&ProviderKind::OpenaiResponses, &openai_high),
            Some(ThinkingLevel::High)
        );
        assert_eq!(
            anchor_thinking_level(&ProviderKind::Anthropic, &anthropic_high),
            Some(ThinkingLevel::High)
        );
        assert_eq!(
            anchor_thinking_level(
                &ProviderKind::OpenaiResponses,
                &json!({ "openai": { "reasoningEffort": "none" } })
            ),
            Some(ThinkingLevel::Off)
        );
        assert_eq!(
            anchor_thinking_level(&ProviderKind::OpenaiChatCompletions, &openai_high),
            None
        );
        assert_eq!(
            anchor_thinking_level(
                &ProviderKind::BuiltinLocal,
                &json!({ "builtinLocal": { "disableThinking": true, "thinkingLevel": "none" } })
            ),
            Some(ThinkingLevel::Off)
        );
        assert_eq!(
            anchor_thinking_level(
                &ProviderKind::BuiltinLocal,
                &json!({ "builtinLocal": { "disableThinking": false, "thinkingLevel": "medium" } })
            ),
            Some(ThinkingLevel::Medium)
        );
        assert!(!supports_ephemeral_effort(&ProviderKind::BuiltinLocal));

        assert!(
            ephemeral_effort_directive(
                &ProviderKind::OpenaiChatCompletions,
                &openai_high,
                ThinkingLevel::Low
            )
            .is_none()
        );

        let openai_snake = json!({ "openai": { "reasoning_effort": "high" } });
        assert!(
            ephemeral_effort_directive(
                &ProviderKind::OpenaiResponses,
                &openai_snake,
                ThinkingLevel::High
            )
            .is_none()
        );
        let openai_null_camel =
            json!({ "openai": { "reasoningEffort": null, "reasoning_effort": "high" } });
        assert!(
            ephemeral_effort_directive(
                &ProviderKind::OpenaiResponses,
                &openai_null_camel,
                ThinkingLevel::High
            )
            .is_none()
        );
        let open_responses =
            ProviderKind::OpenResponses(maka_agent_facts::model::PlaintextResponses {
                reasoning_replay: PlaintextReasoningReplay::PlaintextContent,
                compatibility: None,
            });
        let open_responses_snake = json!({ "openResponses": { "reasoning_effort": "medium" } });
        assert!(!supports_ephemeral_effort(&open_responses));
        assert!(
            ephemeral_effort_directive(
                &open_responses,
                &open_responses_snake,
                ThinkingLevel::Medium
            )
            .is_none()
        );
        assert!(
            ephemeral_effort_directive(&open_responses, &open_responses_snake, ThinkingLevel::Low)
                .is_none()
        );
    }
}
