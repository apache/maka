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

//! Preferences and localized instructions for optional composer predictions.
use crate::configuration::ModelSelection;
use crate::language::Language;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn has_controls(value: &str) -> bool {
    value
        .chars()
        .any(|c| c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "MessagePredictionSettings")]
pub struct MessagePredictionSettings {
    pub enabled: bool,
    pub ordinary_sessions_only: bool,
    #[schemars(range(min = 0, max = 100))]
    pub live_sample_percent: f64,
    #[schemars(range(min = 0, max = 100))]
    pub catch_up_sample_percent: f64,
    /// None or blank selects the localized built-in instructions.
    pub prompt: Option<String>,
    /// Optional native model used for predictions in external executor sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_model: Option<ModelSelection>,
}
impl Default for MessagePredictionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            ordinary_sessions_only: false,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 50.0,
            prompt: None,
            fallback_model: None,
        }
    }
}
impl MessagePredictionSettings {
    pub fn validate(&self) -> Result<(), String> {
        if ![self.live_sample_percent, self.catch_up_sample_percent]
            .into_iter()
            .all(|percent| (0.0..=100.0).contains(&percent))
        {
            return Err("prediction sampling must be between 0 and 100 percent".into());
        }
        if let Some(model) = &self.fallback_model {
            crate::configuration::validation::entity_id(&model.connection_id)?;
            crate::configuration::validation::text(&model.model_id)?;
            if has_controls(&model.model_id) || model.model_id.trim() != model.model_id {
                return Err("prediction fallbackModel requires non-empty trimmed modelId".into());
            }
            if let Some(tier) = &model.service_tier {
                crate::configuration::validation::text(tier)?;
                if has_controls(tier) || tier.trim() != tier {
                    return Err(
                        "prediction fallbackModel serviceTier must be non-empty and trimmed".into(),
                    );
                }
            }
        }
        Ok(())
    }
}

pub fn default_prediction_prompt(language: Language) -> &'static str {
    crate::i18n::prediction::default_prompt(language)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_json_without_fallback_model_round_trips_canonically() {
        let legacy = json!({
            "enabled": true,
            "ordinarySessionsOnly": false,
            "liveSamplePercent": 100.0,
            "catchUpSamplePercent": 50.0,
            "prompt": null
        });
        let decoded: MessagePredictionSettings = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(decoded.fallback_model, None);
        assert!(decoded.validate().is_ok());
        assert_eq!(serde_json::to_value(&decoded).unwrap(), legacy);
    }

    #[test]
    fn explicit_null_fallback_model_clears_and_omits_field() {
        let input = json!({
            "enabled": true,
            "ordinarySessionsOnly": false,
            "liveSamplePercent": 100.0,
            "catchUpSamplePercent": 50.0,
            "prompt": null,
            "fallbackModel": null
        });
        let decoded: MessagePredictionSettings = serde_json::from_value(input).unwrap();
        assert_eq!(decoded.fallback_model, None);
        let serialized = serde_json::to_value(&decoded).unwrap();
        assert!(serialized.get("fallbackModel").is_none());
    }

    #[test]
    fn fallback_model_validation_rejects_invalid_ids() {
        const VALID_CONNECTION_ID: &str = "0194f3a8-7c1d-7a00-8b2e-111111111111";
        let mut settings = MessagePredictionSettings {
            fallback_model: Some(ModelSelection {
                host_root_id: None,
                connection_id: VALID_CONNECTION_ID.into(),
                model_id: "gpt-4.1-mini".into(),
                service_tier: Some("default".into()),
            }),
            ..Default::default()
        };
        assert!(settings.validate().is_ok());

        settings.fallback_model = Some(ModelSelection {
            host_root_id: None,
            connection_id: "conn-1".into(),
            model_id: "gpt-4.1-mini".into(),
            service_tier: None,
        });
        assert!(settings.validate().is_err());

        settings.fallback_model = Some(ModelSelection {
            host_root_id: None,
            connection_id: VALID_CONNECTION_ID.into(),
            model_id: String::new(),
            service_tier: None,
        });
        assert!(settings.validate().is_err());

        settings.fallback_model = Some(ModelSelection {
            host_root_id: None,
            connection_id: VALID_CONNECTION_ID.into(),
            model_id: " gpt-4.1-mini ".into(),
            service_tier: None,
        });
        assert!(settings.validate().is_err());

        settings.fallback_model = Some(ModelSelection {
            host_root_id: None,
            connection_id: VALID_CONNECTION_ID.into(),
            model_id: "gpt-4.1-mini".into(),
            service_tier: Some(" ".into()),
        });
        assert!(settings.validate().is_err());
    }
}
