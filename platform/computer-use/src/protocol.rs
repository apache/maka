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

use serde::{Deserialize, Serialize};

#[cfg(feature = "native-desktop")]
pub(crate) fn timeout_duration(
    milliseconds: f64,
) -> Result<std::time::Duration, maka_agent_facts::tools::ToolError> {
    let invalid = || {
        maka_agent_facts::tools::ToolError::Failed(
            "timeoutMs is outside the supported duration range".into(),
        )
    };
    let duration =
        std::time::Duration::try_from_secs_f64(milliseconds / 1000.0).map_err(|_| invalid())?;
    tokio::time::Instant::now()
        .checked_add(duration)
        .ok_or_else(invalid)?;
    Ok(duration)
}

mod browser_filechooser;
pub use browser_filechooser::BrowserFileChooserOptions;

mod browser_download;
pub use browser_download::BrowserDownloadOptions;

pub(crate) fn deserialize_numbers<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    // Reconstruct numbers after enum buffering before decoding numeric payloads.
    let value = serde_json::Value::deserialize(deserializer)?;
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Handle {
    App(String),
    Tab(String),
}

pub use crate::browser_clipboard::{
    Entry as ClipboardEntry, Item as ClipboardItem, Items as ClipboardItems,
    Payload as ClipboardPayload, PresentationStyle as ClipboardPresentationStyle,
};

/// End-of-turn retention intent; it grants no new browser control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserTabMark {
    /// Keep custody for the same session until a later actual turn resumes it.
    Handoff,
    /// Keep the tab open while returning it to the user.
    Deliverable,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DialogAction {
    Accept,
    Dismiss,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserScreenshotOptions {
    pub full_page: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_numbers")]
    pub clip: Option<BrowserScreenshotClip>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserScreenshotClip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TabReference {
    Id(String),
    Url { url: String },
    Mention { mention: String },
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserHistoryOptions {
    pub queries: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_numbers")]
    pub limit: Option<f64>,
    pub from: Option<String>,
    pub to: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BrowserOptions {
    pub id: Option<String>,
    pub url: Option<String>,
    pub extension_instance_id: Option<String>,
}
