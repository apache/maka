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

use super::ToolMode;
use serde::{Deserialize, Serialize};

/// Interpreter used only for model-facing Code Mode cells.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CodeLanguage {
    #[default]
    #[serde(rename = "javascript")]
    JavaScript,
    Python,
}
impl CodeLanguage {
    pub fn is_javascript(&self) -> bool {
        *self == Self::JavaScript
    }
}

impl ToolMode {
    pub fn from_override(enabled: Option<bool>) -> Self {
        if enabled == Some(false) {
            Self::Direct
        } else {
            Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditingTools {
    #[default]
    Structured,
    ApplyPatch,
}

impl EditingTools {
    /// Deliberately independent of Code Mode: coding and patch proficiency differ.
    pub fn for_model(model_id: &str, request_url: &str, enabled: Option<bool>) -> Self {
        let enabled = enabled.unwrap_or_else(|| {
            let model = model_id.to_ascii_lowercase();
            model.contains("gpt-") || model.contains("deepseek") || deepseek_endpoint(request_url)
        });
        if enabled {
            Self::ApplyPatch
        } else {
            Self::Structured
        }
    }
}

fn deepseek_endpoint(request_url: &str) -> bool {
    url::Url::parse(request_url).ok().is_some_and(|url| {
        matches!(url.scheme(), "https" | "http") && url.host_str() == Some("api.deepseek.com")
    })
}
