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

use crate::transcript::Timestamp;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

fn null_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(super) enum Kind {
    #[serde(rename = "USER_INPUT")]
    UserInput,
    #[serde(rename = "PLANNER_RESPONSE")]
    PlannerResponse,
    #[serde(rename = "GENERIC")]
    Generic,
    #[serde(rename = "SYSTEM_MESSAGE")]
    SystemMessage,
    #[serde(rename = "CHECKPOINT")]
    Checkpoint,
    #[serde(rename = "ERROR_MESSAGE")]
    ErrorMessage,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct Header {
    #[serde(rename = "type")]
    pub kind: Kind,
    pub step_index: Option<u64>,
    pub source: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Row {
    #[serde(rename = "type")]
    pub kind: Kind,
    pub step_index: Option<u64>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub created_at: Option<Timestamp>,
    pub content: Option<String>,
    pub thinking: Option<String>,
    pub model: Option<String>,
    pub error: Option<String>,
    pub exit_code: Option<i64>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub media: Vec<Media>,
}

#[derive(Deserialize)]
pub(super) struct ToolCall {
    pub name: String,
    pub args: Option<Value>,
}

#[derive(Deserialize)]
pub(super) struct Media {
    pub mime_type: Option<String>,
    pub uri: Option<String>,
}

pub(crate) fn extract_user_request(content: &str) -> String {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    let mut trimmed = if let Some(start) = content.find(OPEN) {
        let after_open = start + OPEN.len();
        if let Some(rel_end) = content[after_open..].rfind(CLOSE) {
            return content[after_open..after_open + rel_end].trim().to_owned();
        }
        &content[after_open..]
    } else {
        content
    };
    for tag in ["<ADDITIONAL_METADATA>", "<USER_SETTINGS_CHANGE>"] {
        if let Some(pos) = trimmed.find(tag) {
            trimmed = &trimmed[..pos];
        }
    }
    trimmed.trim().to_owned()
}
