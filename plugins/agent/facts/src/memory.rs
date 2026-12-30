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

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MAX_MEMORY_CONTENT_CHARS: usize = 500;
pub const MAX_PINNED_MEMORIES: usize = 20;
pub const MAX_PINNED_TOKENS: u64 = 1_000;
pub const MAX_NON_PINNED_HOT_MEMORIES: usize = 40;
pub const MAX_NON_PINNED_HOT_TOKENS: u64 = 1_500;
pub const MAX_TEMP_HOT_MEMORIES: usize = 15;
pub const MAX_HOT_MEMORIES: usize = MAX_PINNED_MEMORIES + MAX_NON_PINNED_HOT_MEMORIES;
pub const MAX_HOT_TOKENS: u64 = MAX_PINNED_TOKENS + MAX_NON_PINNED_HOT_TOKENS;
pub const HOT_MEMORY_IDLE_REFRESH_MS: u64 = 60 * 60 * 1000;

/// Format a memory ID as its canonical short handle (e.g. `m_9f3a2c10`).
pub fn short_memory_id(id: &str) -> String {
    let trimmed = id.trim();
    if let Some(rest) = trimmed.strip_prefix("m_") {
        let prefix: String = rest.chars().take(8).collect();
        return format!("m_{prefix}");
    }
    let prefix: String = trimmed.chars().filter(|ch| *ch != '-').take(8).collect();
    if prefix.is_empty() {
        trimmed.to_owned()
    } else {
        format!("m_{prefix}")
    }
}

/// Pure-UTC YYYY-MM-DD fallback for deserialized entries without a preformatted local date.
pub fn utc_date_from_ms(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    // Howard Hinnant's civil_from_days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemorySource {
    User,
    Baka,
}

impl MemorySource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Baka => "baka",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryRecord {
    pub id: String,
    pub content: String,
    pub pinned: bool,
    pub source: MemorySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryPage {
    pub entries: Vec<MemoryRecord>,
    pub total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    #[serde(default)]
    pub pinned_count: u64,
    #[serde(default)]
    pub max_pinned: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecallFact {
    pub id: String,
    pub content: String,
    pub pinned: bool,
    pub source: MemorySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub created_at: u64,
    pub updated_at: u64,
}

impl From<MemoryRecord> for RecallFact {
    fn from(record: MemoryRecord) -> Self {
        Self {
            id: record.id,
            content: record.content,
            pinned: record.pinned,
            source: record.source,
            source_session_id: record.source_session_id,
            source_message_id: record.source_message_id,
            expires_at: record.expires_at,
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoadedMemoryKind {
    Pinned,
    Active,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoadedMemory {
    pub id: String,
    pub content: String,
    pub kind: LoadedMemoryKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveMemory {
    #[serde(default)]
    pub id: String,
    #[serde(alias = "body")]
    pub content: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_date: Option<String>,
}

impl ActiveMemory {
    pub fn format_line(&self) -> String {
        let short = short_memory_id(&self.id);
        let created = self
            .created_date
            .clone()
            .unwrap_or_else(|| utc_date_from_ms(self.created_at));
        let mut meta = format!("{short} | {created}");
        if self.pinned {
            meta.push_str(" | pinned");
        }
        if let Some(exp) = self.expires_at {
            let exp_date = self
                .expires_date
                .clone()
                .unwrap_or_else(|| utc_date_from_ms(exp));
            meta.push_str(" | exp:");
            meta.push_str(&exp_date);
        }
        let body = self
            .content
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        format!("[{meta}] {body}")
    }

    pub fn estimate_tokens(&self) -> u64 {
        crate::context::measure::estimate(&[crate::model::prompt::Message::user(
            self.format_line(),
        )])
    }
}

pub const ACTIVE_MEMORIES_HEADER: &str = "Baka active memories (authoritative over older summaries; if a recent user correction conflicts with an entry, follow the user and update it):";

/// Persisted on RunSpec.memory_projection: a frozen hot-tier snapshot reused across warm turns
/// so the conversation prefix stays byte-identical for Prompt Cache.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryProjection {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<ActiveMemory>,
    #[serde(default)]
    pub data_version: u64,
    #[serde(default)]
    pub force_refresh_epoch: u64,
    #[serde(default)]
    pub memory_policy_epoch: u64,
    #[serde(default)]
    pub captured_at: u64,
    #[serde(default)]
    pub last_used_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_expiry: Option<u64>,
}

impl MemoryProjection {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn loaded(&self) -> Vec<LoadedMemory> {
        self.entries
            .iter()
            .map(|entry| LoadedMemory {
                id: entry.id.clone(),
                content: entry.content.clone(),
                kind: if entry.pinned {
                    LoadedMemoryKind::Pinned
                } else {
                    LoadedMemoryKind::Active
                },
            })
            .collect()
    }

    pub fn check_admitted_window(
        &self,
        limit: Option<u64>,
        system: Option<&crate::execution::SystemPrompt>,
        tool_tokens: u64,
    ) -> Result<(), String> {
        if self.entries.is_empty() {
            return Ok(());
        }
        let fixed = system.map_or(0, |system| {
            crate::context::measure::estimate(&[crate::model::prompt::Message::System {
                content: system.text.clone(),
                provider_options: None,
            }])
        });
        self.check_window(limit, fixed.saturating_add(tool_tokens))
    }

    pub fn check_window(&self, limit: Option<u64>, fixed_tokens: u64) -> Result<(), String> {
        let Some(block) = self.active_memories_block() else {
            return Ok(());
        };
        let message = crate::model::prompt::Message::user(block);
        let estimated = crate::context::measure::estimate(&[message]);
        let limit = limit.ok_or(
            "active memory requires a known model input window; configure the model window or trim memories",
        )?;
        if estimated.saturating_add(fixed_tokens) >= limit {
            return Err(
                "active memory exceeds the selected model input window; shorten or remove entries"
                    .into(),
            );
        }
        Ok(())
    }

    pub fn active_memories_block(&self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let mut out = String::from(ACTIVE_MEMORIES_HEADER);
        for entry in &self.entries {
            out.push('\n');
            out.push_str(&entry.format_line());
        }
        Some(out)
    }

    /// Backwards-compatible alias used by driver_model prefix assembly.
    pub fn pinned_message(&self) -> Result<String, serde_json::Error> {
        Ok(self.active_memories_block().unwrap_or_default())
    }
}

/// Persisted on RunSpec. Historical "excluded" records deserialize as Disabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryAdmission {
    #[default]
    Unknown,
    Enabled,
    #[serde(alias = "excluded")]
    Disabled,
}

impl MemoryAdmission {
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }
}
