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

use maka_agent_facts::configuration::{ConnectionCatalogEntry, ModelInfo, ModelOverride};
use maka_agent_facts::execution::ThinkingLevel;
use std::sync::Arc;

pub(crate) fn reasoning_effort(effort: &str) -> Option<ThinkingLevel> {
    use ThinkingLevel::*;
    Some(match effort {
        "none" | "off" => Off,
        "minimal" => Minimal,
        "low" => Low,
        "medium" => Medium,
        "high" => High,
        "xhigh" => Xhigh,
        "max" => Max,
        "ultra" => Ultra,
        _ => return None,
    })
}

pub(crate) fn thinking_levels<'a>(
    efforts: impl IntoIterator<Item = &'a str>,
) -> Vec<ThinkingLevel> {
    let mut advertised = [false; ThinkingLevel::ALL.len()];
    for level in efforts.into_iter().filter_map(reasoning_effort) {
        if let Some(index) = ThinkingLevel::ALL.iter().position(|&known| known == level) {
            advertised[index] = true;
        }
    }
    ThinkingLevel::ALL
        .into_iter()
        .zip(advertised)
        .filter_map(|(level, supported)| supported.then_some(level))
        .collect()
}

pub fn model_request(
    row: &ConnectionCatalogEntry,
    model: &str,
    overrides: Option<ModelOverride>,
) -> maka_agent_ports::provider::Resolve {
    maka_agent_ports::provider::Resolve {
        service_tier: None,
        connection: maka_agent_ports::provider::Connection {
            id: row.connection_id.clone(),
            revision: row.revision,
            configuration: row.configuration.clone(),
        },
        model: row
            .models
            .iter()
            .find(|info| info.id == model)
            .cloned()
            .unwrap_or_else(|| ModelInfo::new(model)),
        overrides,
        thinking_level: None,
    }
}
pub async fn model_metadata(
    row: &ConnectionCatalogEntry,
    model: &str,
    overrides: Option<ModelOverride>,
    snapshot: Arc<crate::catalog::Snapshot>,
) -> Result<crate::api::ModelMetadata, String> {
    let request = model_request(row, model, overrides);
    if row.provider.package_id == crate::codex::ID
        || row.provider.package_id == crate::builtin_local::ID
    {
        let override_default = request
            .overrides
            .as_ref()
            .and_then(|o| o.default_thinking_level);
        let resolved = crate::definition(&row.provider, snapshot.clone())?
            .prepare(request)
            .await
            .map_err(|error| error.to_string())?;
        let default_thinking_level = override_default.or_else(|| {
            resolved
                .info
                .default_thinking_level
                .filter(|level| resolved.thinking_levels.contains(level))
        });
        Ok(crate::api::ModelMetadata {
            info: resolved.info,
            thinking_levels: resolved.thinking_levels,
            default_thinking_level,
        })
    } else {
        crate::api::ApiProviders::model_metadata(
            &row.provider.name,
            snapshot,
            request.connection,
            request.model,
            request.overrides,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::provider::Identity;

    #[tokio::test]
    async fn builtin_local_model_metadata_exposes_off_default_and_honors_override() {
        let model_info = crate::builtin_local::builtin_local_model_info(
            &crate::builtin_local::BUILTIN_LOCAL_MODELS[0],
        );
        let provider: Identity = serde_json::from_value(serde_json::json!({
            "packageId": crate::builtin_local::ID,
            "entryId": crate::builtin_local::ID,
            "scope": "profile",
            "name": crate::builtin_local::NAME,
        }))
        .expect("builtin provider identity");
        let row = ConnectionCatalogEntry {
            connection_id: crate::builtin_local::CONNECTION_ID.into(),
            revision: 1,
            slug: crate::builtin_local::CONNECTION_SLUG.into(),
            name: crate::builtin_local::CONNECTION_NAME.into(),
            provider,
            configuration: serde_json::json!({}),
            enabled: true,
            enabled_model_ids: vec![model_info.id.clone()],
            models: vec![model_info.clone()],
            model_overrides: None,
            request_body_overlay: None,
            model_source: None,
            models_fetched_at: None,
            last_test: None,
        };
        let snapshot = Arc::new(crate::catalog::Snapshot::bundled().expect("bundled snapshot"));

        let meta = model_metadata(&row, &model_info.id, None, Arc::clone(&snapshot))
            .await
            .expect("builtin local metadata");
        assert_eq!(
            meta.thinking_levels,
            crate::builtin_local::SUPPORTED_THINKING_LEVELS
        );
        assert_eq!(meta.default_thinking_level, Some(ThinkingLevel::Off));

        let custom = ModelOverride {
            default_thinking_level: Some(ThinkingLevel::Medium),
            ..Default::default()
        };
        let overridden = model_metadata(&row, &model_info.id, Some(custom), snapshot)
            .await
            .expect("overridden builtin local metadata");
        assert_eq!(
            overridden.default_thinking_level,
            Some(ThinkingLevel::Medium)
        );
    }
}
