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

use maka_agent_facts::configuration::policy::ImageGenerationPolicy;
use maka_agent_facts::configuration::{ConnectionCatalogEntry, ModelInfo, ModelModality};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageWire {
    CodexImages,
    OpenAiImages,
    XaiImages,
    OpenRouterImages,
    OpenRouterChat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageCandidate {
    pub connection_id: String,
    pub connection_name: String,
    pub provider_package_id: String,
    pub provider_name: String,
    pub model_id: String,
    pub display_name: String,
    pub wire: ImageWire,
    pub supports_edits: bool,
    pub supports_mask: bool,
    pub supports_background: bool,
    pub supports_quality: bool,
}

pub fn candidates(
    connections: &[ConnectionCatalogEntry],
    snapshot: Option<&crate::catalog::Snapshot>,
) -> Vec<ImageCandidate> {
    let mut out = Vec::new();
    for row in connections {
        if !row.enabled {
            continue;
        }
        let is_codex =
            row.provider.package_id == crate::codex::ID && row.provider.name == "chatgpt";
        let mut row_candidates = Vec::new();
        for model in &row.models {
            if let Some(candidate) = candidate_for(row, model, is_codex, snapshot) {
                row_candidates.push(candidate);
            }
        }
        if is_codex && row_candidates.is_empty() {
            let builtin = crate::codex::default_image_model();
            if let Some(candidate) = candidate_for(row, &builtin, true, snapshot) {
                row_candidates.push(candidate);
            }
        }
        row_candidates.sort_by(compare_within_connection);
        out.extend(row_candidates);
    }
    out
}

pub fn resolve_from_candidates(
    policy: &ImageGenerationPolicy,
    candidates: &[ImageCandidate],
    active_connection_id: Option<&str>,
) -> Option<ImageCandidate> {
    match policy {
        ImageGenerationPolicy::Disabled => None,
        ImageGenerationPolicy::Target {
            host_root_id,
            connection_id,
            model_id,
        } => {
            if host_root_id.is_some() {
                return None;
            }
            candidates
                .iter()
                .find(|c| c.connection_id == *connection_id && c.model_id == *model_id)
                .cloned()
        }
        ImageGenerationPolicy::Auto => {
            if let Some(active) = active_connection_id
                && let Some(same_connection) = candidates
                    .iter()
                    .filter(|c| c.connection_id == active)
                    .min_by(|a, b| compare_within_connection(a, b))
                    .cloned()
            {
                return Some(same_connection);
            }
            candidates
                .iter()
                .min_by(|a, b| compare_global(a, b))
                .cloned()
        }
    }
}

pub fn resolve(
    policy: &ImageGenerationPolicy,
    connections: &[ConnectionCatalogEntry],
    active_connection_id: Option<&str>,
    snapshot: Option<&crate::catalog::Snapshot>,
) -> Option<ImageCandidate> {
    if matches!(policy, ImageGenerationPolicy::Disabled) {
        return None;
    }
    let all = candidates(connections, snapshot);
    resolve_from_candidates(policy, &all, active_connection_id)
}

fn candidate_for(
    row: &ConnectionCatalogEntry,
    model: &ModelInfo,
    is_codex: bool,
    snapshot: Option<&crate::catalog::Snapshot>,
) -> Option<ImageCandidate> {
    let public = snapshot.and_then(|s| s.get(&row.provider.name, &model.id));
    if !is_image_model(model, public) {
        return None;
    }
    let wire = wire_for(row, model, public, is_codex)?;
    let lower = model.id.to_ascii_lowercase();
    let is_dalle2 = lower.contains("dall-e-2");
    let is_dalle3 = lower.contains("dall-e-3");
    let (supports_edits, supports_mask, supports_background, supports_quality) = match wire {
        ImageWire::CodexImages | ImageWire::OpenAiImages => (
            !is_dalle3,
            !is_dalle3,
            !(is_dalle2 || is_dalle3),
            !is_dalle2,
        ),
        ImageWire::OpenRouterImages => (true, false, true, true),
        ImageWire::XaiImages | ImageWire::OpenRouterChat => (true, false, false, false),
    };
    let display_name = model
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            public
                .and_then(|p| p.display_name.as_deref())
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or(&model.id)
        .to_owned();
    Some(ImageCandidate {
        connection_id: row.connection_id.clone(),
        connection_name: row.name.clone(),
        provider_package_id: row.provider.package_id.clone(),
        provider_name: row.provider.name.clone(),
        model_id: model.id.clone(),
        display_name,
        wire,
        supports_edits,
        supports_mask,
        supports_background,
        supports_quality,
    })
}

fn is_image_model(model: &ModelInfo, public: Option<&ModelInfo>) -> bool {
    if let Some(explicit) = model.capabilities.and_then(|caps| caps.image_generation) {
        return explicit;
    }
    if let Some(modalities) = model.modalities.as_ref() {
        return modalities.output.contains(&ModelModality::Image);
    }
    public.is_some_and(|p| {
        p.capabilities
            .and_then(|caps| caps.image_generation)
            .unwrap_or(false)
            || p.modalities
                .as_ref()
                .is_some_and(|m| m.output.contains(&ModelModality::Image))
    })
}

fn wire_for(
    row: &ConnectionCatalogEntry,
    model: &ModelInfo,
    public: Option<&ModelInfo>,
    is_codex: bool,
) -> Option<ImageWire> {
    if is_codex {
        return Some(ImageWire::CodexImages);
    }
    if row.provider.package_id != crate::api::ID {
        return None;
    }
    match row.provider.name.as_str() {
        "openrouter" => {
            if matches!(model.id.as_str(), "openrouter/auto" | "openrouter/free")
                || model.id.ends_with(":batch")
            {
                return None;
            }
            let modalities = model
                .modalities
                .as_ref()
                .or_else(|| public.and_then(|p| p.modalities.as_ref()));
            let outputs_text = modalities.is_some_and(|m| m.output.contains(&ModelModality::Text));
            if outputs_text {
                Some(ImageWire::OpenRouterChat)
            } else {
                Some(ImageWire::OpenRouterImages)
            }
        }
        "xai" => Some(ImageWire::XaiImages),
        "magpie"
        | "openai"
        | "new-api"
        | "sub2api"
        | "openai-compatible"
        | "openai-responses-compatible"
        | "localai"
        | "aihubmix"
        | "siliconflow"
        | "togetherai"
        | "fireworks-ai"
        | "deepinfra"
        | "vercel"
        | "zenmux" => Some(ImageWire::OpenAiImages),
        _ => None,
    }
}

fn provider_rank(candidate: &ImageCandidate) -> u8 {
    if candidate.provider_package_id == crate::codex::ID {
        return 0;
    }
    match candidate.provider_name.as_str() {
        "magpie" => 1,
        "openai" => 2,
        "openrouter" => 3,
        "xai" => 4,
        _ => 5,
    }
}

fn model_rank(model_id: &str) -> u8 {
    let lower = model_id.to_ascii_lowercase();
    let tail = lower.rsplit('/').next().unwrap_or(&lower);
    if tail.starts_with("gpt-image-2") {
        0
    } else if tail.starts_with("gpt-image-1.5") {
        1
    } else if tail == "chatgpt-image-latest" {
        2
    } else if tail.starts_with("gpt-image-1") {
        3
    } else if tail.starts_with("gemini-3") {
        4
    } else if tail.starts_with("gpt-5") {
        5
    } else if tail.starts_with("gemini-2.5") {
        6
    } else if tail.starts_with("grok-imagine-image-2") {
        7
    } else if tail.starts_with("grok-imagine-image") {
        8
    } else if tail.starts_with("dall-e-3") {
        9
    } else {
        20
    }
}

fn compare_within_connection(a: &ImageCandidate, b: &ImageCandidate) -> Ordering {
    model_rank(&a.model_id)
        .cmp(&model_rank(&b.model_id))
        .then_with(|| a.model_id.cmp(&b.model_id))
}

fn compare_global(a: &ImageCandidate, b: &ImageCandidate) -> Ordering {
    provider_rank(a)
        .cmp(&provider_rank(b))
        .then_with(|| compare_within_connection(a, b))
        .then_with(|| a.connection_id.cmp(&b.connection_id))
}

pub fn base_url_for(row: &ConnectionCatalogEntry) -> Result<String, String> {
    let configured = row
        .configuration
        .get("baseUrl")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let facts = if row.provider.package_id == crate::api::ID {
        Some(crate::facts::provider_facts(&row.provider.name).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let raw = if let Some(url) = configured {
        url.to_owned()
    } else if row.provider.package_id == crate::codex::ID {
        "https://chatgpt.com/backend-api/codex".to_owned()
    } else {
        facts
            .ok_or_else(|| "Unsupported image provider".to_owned())?
            .base_url
            .to_owned()
    };
    let normalized = maka_agent_facts::configuration::validation::normalize_base_url(&raw)
        .map_err(|e| e.to_string())?;
    if facts.is_some_and(|f| {
        matches!(
            f.runtime_adapter,
            crate::facts::adapter::RuntimeAdapter::OpenaiResponses { .. }
        )
    }) {
        let mut url = url::Url::parse(&normalized).map_err(|e| e.to_string())?;
        let base = crate::api::responses_base(url.path()).to_owned();
        url.set_path(&base);
        return Ok(url.to_string().trim_end_matches('/').to_owned());
    }
    Ok(normalized)
}
