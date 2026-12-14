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
use std::collections::HashSet;

use maka_agent_facts::configuration::ApiProtocol;
use maka_agent_facts::configuration::ConnectionEffectFailureClass;
use maka_agent_facts::configuration::ModelCapabilities;
use maka_agent_facts::configuration::ModelInfo;
use maka_agent_facts::configuration::ModelModality;
use serde_json::Value;

use crate::catalog::{modalities, token_limit};
use crate::metadata::thinking_levels;

type Failure = ConnectionEffectFailureClass;

/// Provider-specific JSON ends here; catalog normalization operates on typed rows.
pub(super) fn from_rows<'a>(
    provider: &str,
    wire: ApiProtocol,
    rows: impl IntoIterator<Item = &'a Value>,
) -> Result<Vec<ModelInfo>, Failure> {
    let mut models = Vec::new();
    for row in rows {
        let Some(mut model) = model_info(provider, row)? else {
            continue;
        };
        if wire != ApiProtocol::AnthropicMessages
            && let Some(tiers) = row.get("service_tiers").filter(|tiers| !tiers.is_null())
        {
            model.service_tiers =
                serde::Deserialize::deserialize(tiers).map_err(|_| Failure::InvalidResponse)?;
        }
        if provider == "magpie" && row["kind"] != "image" {
            model.capabilities.get_or_insert_default().web_search =
                Some(row["web_search"] == "native");
        }
        models.push(model);
    }
    normalize(models)
}

pub(super) fn normalize(models: Vec<ModelInfo>) -> Result<Vec<ModelInfo>, Failure> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for mut model in models {
        let id = model.id.trim_matches(model_whitespace);
        if id.is_empty()
            || id.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
            || !seen.insert(id.to_owned())
        {
            continue;
        }
        model.id = id.to_owned();
        model.validate().map_err(|_| Failure::InvalidResponse)?;
        normalized.push(model);
    }
    Ok(normalized)
}

fn optional_array(value: Option<&Value>) -> Result<&[Value], Failure> {
    match value {
        None => Ok(&[]),
        Some(Value::Array(values)) => Ok(values),
        _ => Err(Failure::InvalidResponse),
    }
}

fn object_array(value: Option<&Value>) -> Result<&[Value], Failure> {
    let values = optional_array(value)?;
    if values.iter().any(|v| !v.is_object()) {
        return Err(Failure::InvalidResponse);
    }
    Ok(values)
}

fn contains(values: &[Value], expected: &str) -> bool {
    values.iter().any(|v| v.as_str() == Some(expected))
}

fn model_info(provider: &str, row: &Value) -> Result<Option<ModelInfo>, Failure> {
    let Some(id) = row
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    if provider == "openrouter" {
        return crate::catalog::openrouter::model(row)
            .map(Some)
            .map_err(|_| Failure::InvalidResponse);
    }
    let input = row
        .pointer("/modalities/input")
        .or_else(|| row.get("input_modalities"));
    let output = row
        .pointer("/modalities/output")
        .or_else(|| row.get("output_modalities"));
    let input_values = optional_array(input)?;
    optional_array(output)?;
    let modalities = modalities(input, output).map_err(|_| Failure::InvalidResponse)?;
    let tags = optional_array(row.get("tags"))?;
    let providers = object_array(row.get("providers"))?;
    let parameters = optional_array(row.get("supported_parameters"))?;
    let supports_image = row.get("supports_image_in").and_then(Value::as_bool);
    let vision = row.pointer("/capabilities/vision").and_then(Value::as_bool);
    let mut capabilities = ModelCapabilities {
        vision: (supports_image == Some(true) || vision == Some(true) || contains(tags, "vision"))
            .then_some(true)
            .or(supports_image)
            .or(vision)
            .or_else(|| {
                let has_image = modalities
                    .as_ref()
                    .is_some_and(|m| m.input.contains(&ModelModality::Image));
                input_values
                    .iter()
                    .any(Value::is_string)
                    .then_some(has_image)
            }),
        reasoning: row
            .get("supports_reasoning")
            .and_then(Value::as_bool)
            .or_else(|| row.get("reasoning").and_then(Value::as_bool))
            .or_else(|| {
                row.pointer("/capabilities/reasoning")
                    .and_then(Value::as_bool)
            }),
        function_calling: row
            .get("tool_call")
            .and_then(Value::as_bool)
            .or_else(|| {
                row.get("providers").map(|_| {
                    providers.iter().any(|provider| {
                        provider.get("status").and_then(Value::as_str) == Some("live")
                            && provider.get("supports_tools").and_then(Value::as_bool) == Some(true)
                    })
                })
            })
            .or_else(|| {
                (contains(tags, "tool-use") || contains(parameters, "tools")).then_some(true)
            }),
        ..Default::default()
    };
    if contains(tags, "reasoning") {
        capabilities.reasoning = Some(true);
    }
    let endpoint_types = optional_array(row.get("supported_endpoint_types"))?;
    let is_image_kind = row.get("kind").and_then(Value::as_str) == Some("image");
    let has_image_endpoint = contains(endpoint_types, "image-generation");
    let outputs_image = modalities
        .as_ref()
        .is_some_and(|m| m.output.contains(&ModelModality::Image));
    let outputs_only_non_text = modalities
        .as_ref()
        .is_some_and(|m| !m.output.is_empty() && !m.output.contains(&ModelModality::Text));
    if outputs_only_non_text || is_image_kind {
        capabilities.chat = Some(false);
    }
    if outputs_image || is_image_kind || has_image_endpoint {
        capabilities.image_generation = Some(true);
    }
    let mut model = ModelInfo::new(id);
    model.display_name = match row
        .get("display_name")
        .filter(|value| !value.is_null())
        .or(row.get("name"))
    {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()),
        _ => return Err(Failure::InvalidResponse),
    };
    model.context_window =
        token_limit(row.get("context_length")).or_else(|| token_limit(row.get("context_window")));
    model.input_limit = token_limit(row.get("max_input_tokens"));
    model.max_output_tokens =
        token_limit(row.get("max_output_tokens")).or_else(|| token_limit(row.get("max_tokens")));
    if let Some(levels) = row
        .get("reasoning_levels")
        .or_else(|| row.get("supported_reasoning_levels"))
    {
        model.thinking_levels = Some(thinking_levels(
            optional_array(Some(levels))?
                .iter()
                .filter_map(|value| value.as_str().or_else(|| value.get("effort")?.as_str())),
        ));
    }
    model.modalities = modalities;
    if capabilities != ModelCapabilities::default() {
        model.capabilities = Some(capabilities);
    }
    Ok(Some(model))
}

fn model_whitespace(c: char) -> bool {
    matches!(c, '\u{9}'..='\u{d}' | '\u{20}' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}'
        | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
