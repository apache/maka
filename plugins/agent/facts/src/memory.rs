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
pub const ACTIVE_NOTES_HEADER: &str =
    "Personal notes index (IDs and titles only; read full content with NoteRead):";
pub const MAX_NOTE_INDEX_ITEMS: usize = 12;
pub const MAX_NOTE_INDEX_TITLE_CHARS: usize = 48;
pub const MAX_NOTE_INDEX_BYTES: usize = 420;

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveNoteIndexEntry {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
}

impl ActiveNoteIndexEntry {
    pub fn format_line(&self) -> String {
        let prefix = if self.pinned { "- [pinned] " } else { "- " };
        if self.title.is_empty() || self.title == self.id {
            format!("{prefix}{}", self.id)
        } else {
            format!("{prefix}{}: {}", self.id, self.title)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteIndexCandidate {
    pub id: String,
    pub title: String,
    pub status: String,
    pub tags: Vec<String>,
    pub priority: Option<String>,
    pub updated_at: u64,
}

fn normalize_note_title(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let truncated: String = chars.by_ref().take(MAX_NOTE_INDEX_TITLE_CHARS).collect();
    if chars.next().is_some() {
        let head: String = truncated
            .chars()
            .take(MAX_NOTE_INDEX_TITLE_CHARS.saturating_sub(1))
            .collect();
        format!("{head}…")
    } else {
        truncated
    }
}

fn is_note_pinned(candidate: &NoteIndexCandidate) -> bool {
    candidate.status.eq_ignore_ascii_case("pinned")
        || candidate
            .tags
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case("pinned"))
        || candidate
            .priority
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case("pinned"))
}

fn is_note_inactive(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "archived" | "archive" | "deleted" | "trash" | "done" | "completed"
    )
}

pub fn build_note_index(mut candidates: Vec<NoteIndexCandidate>) -> Vec<ActiveNoteIndexEntry> {
    candidates.retain(|c| !c.id.trim().is_empty() && !is_note_inactive(&c.status));
    candidates.sort_by(|a, b| {
        is_note_pinned(b)
            .cmp(&is_note_pinned(a))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut entries = Vec::new();
    let mut used_bytes = ACTIVE_NOTES_HEADER.len();
    for candidate in candidates {
        if entries.len() >= MAX_NOTE_INDEX_ITEMS {
            break;
        }
        let id = candidate.id.trim().to_owned();
        let entry = ActiveNoteIndexEntry {
            title: normalize_note_title(&candidate.title),
            pinned: is_note_pinned(&candidate),
            id,
        };
        let line_len = 1 + entry.format_line().len();
        if !entries.is_empty() && used_bytes.saturating_add(line_len) > MAX_NOTE_INDEX_BYTES {
            break;
        }
        if entries.is_empty() && used_bytes.saturating_add(line_len) > MAX_NOTE_INDEX_BYTES {
            let short_entry = ActiveNoteIndexEntry {
                id: entry.id,
                title: String::new(),
                pinned: entry.pinned,
            };
            let short_len = 1 + short_entry.format_line().len();
            if used_bytes.saturating_add(short_len) > MAX_NOTE_INDEX_BYTES {
                break;
            }
            used_bytes = used_bytes.saturating_add(short_len);
            entries.push(short_entry);
            continue;
        }
        used_bytes = used_bytes.saturating_add(line_len);
        entries.push(entry);
    }
    entries
}

/// Persisted on RunSpec.memory_projection: a frozen hot-tier snapshot reused across warm turns
/// so the conversation prefix stays byte-identical for Prompt Cache.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryProjection {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<ActiveMemory>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_index: Vec<ActiveNoteIndexEntry>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub note_index_incomplete: bool,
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
        self.entries.is_empty() && self.note_index.is_empty()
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

    pub fn without_note_index(&self) -> Self {
        let mut trimmed = self.clone();
        trimmed.note_index.clear();
        trimmed
    }

    fn memories_only_block(&self) -> Option<String> {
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

    /// Validates active personal memories against the model window while treating
    /// `note_index` as an optional lightweight hint: when the model input window is
    /// unknown or cannot fit the optional note index on top of active memories, the
    /// returned projection drops `note_index` instead of blocking the conversation.
    pub fn fit_for_window(&self, limit: Option<u64>, fixed_tokens: u64) -> Result<Self, String> {
        if self.is_empty() {
            return Ok(self.clone());
        }
        if let Some(mem_block) = self.memories_only_block() {
            let mem_tokens =
                crate::context::measure::estimate(&[crate::model::prompt::Message::user(
                    mem_block,
                )]);
            let limit = limit.ok_or(
                "active memory requires a known model input window; configure the model window or trim memories",
            )?;
            if mem_tokens.saturating_add(fixed_tokens) >= limit {
                return Err(
                    "active memory exceeds the selected model input window; shorten or remove entries"
                        .into(),
                );
            }
            if !self.note_index.is_empty()
                && let Some(full_block) = self.active_memories_block()
            {
                let full_tokens =
                    crate::context::measure::estimate(&[crate::model::prompt::Message::user(
                        full_block,
                    )]);
                if full_tokens.saturating_add(fixed_tokens) >= limit {
                    return Ok(self.without_note_index());
                }
            }
            return Ok(self.clone());
        }

        // Note-only snapshot: never block models with unknown or tight input windows.
        let Some(limit) = limit else {
            return Ok(self.without_note_index());
        };
        if let Some(note_block) = self.active_memories_block() {
            let note_tokens =
                crate::context::measure::estimate(&[crate::model::prompt::Message::user(
                    note_block,
                )]);
            if note_tokens.saturating_add(fixed_tokens) >= limit {
                return Ok(self.without_note_index());
            }
        }
        Ok(self.clone())
    }

    pub fn fit_for_admitted_window(
        &self,
        limit: Option<u64>,
        system: Option<&crate::execution::SystemPrompt>,
        tool_tokens: u64,
    ) -> Result<Self, String> {
        if self.is_empty() {
            return Ok(self.clone());
        }
        let fixed = system.map_or(0, |system| {
            crate::context::measure::estimate(&[crate::model::prompt::Message::System {
                content: system.text.clone(),
                provider_options: None,
            }])
        });
        self.fit_for_window(limit, fixed.saturating_add(tool_tokens))
    }

    pub fn check_admitted_window(
        &self,
        limit: Option<u64>,
        system: Option<&crate::execution::SystemPrompt>,
        tool_tokens: u64,
    ) -> Result<(), String> {
        self.fit_for_admitted_window(limit, system, tool_tokens)
            .map(|_| ())
    }

    pub fn check_window(&self, limit: Option<u64>, fixed_tokens: u64) -> Result<(), String> {
        self.fit_for_window(limit, fixed_tokens).map(|_| ())
    }

    pub fn active_memories_block(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut out = String::new();
        if !self.entries.is_empty() {
            out.push_str(ACTIVE_MEMORIES_HEADER);
            for entry in &self.entries {
                out.push('\n');
                out.push_str(&entry.format_line());
            }
        }
        if !self.note_index.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(ACTIVE_NOTES_HEADER);
            for note in &self.note_index {
                out.push('\n');
                out.push_str(&note.format_line());
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        id: &str,
        title: &str,
        status: &str,
        tags: &[&str],
        updated_at: u64,
    ) -> NoteIndexCandidate {
        NoteIndexCandidate {
            id: id.into(),
            title: title.into(),
            status: status.into(),
            tags: tags.iter().map(|t| (*t).into()).collect(),
            priority: None,
            updated_at,
        }
    }

    #[test]
    fn build_note_index_prioritizes_pinned_filters_inactive_and_bounds_budget() {
        let mut candidates = vec![
            candidate("archived/old", "Old", "archived", &["pinned"], 999),
            candidate("done/task", "Done", "done", &[], 998),
            candidate("recent/a", "Recent   Title\nWith Lines", "active", &[], 200),
            candidate("pinned/top", "Pinned Spec", "active", &["pinned"], 100),
            candidate(
                "recent/long",
                &"L".repeat(MAX_NOTE_INDEX_TITLE_CHARS + 20),
                "active",
                &[],
                300,
            ),
        ];
        for i in 0..20 {
            candidates.push(candidate(
                &format!("notes/item-{i:02}"),
                &format!("Item title number {i:02}"),
                "active",
                &[],
                10 + i as u64,
            ));
        }

        let index = build_note_index(candidates);
        assert!(!index.is_empty());
        assert!(index.len() <= MAX_NOTE_INDEX_ITEMS);
        assert_eq!(index[0].id, "pinned/top");
        assert!(index[0].pinned);
        assert!(
            index
                .iter()
                .all(|n| n.id != "archived/old" && n.id != "done/task")
        );
        let long_entry = index
            .iter()
            .find(|n| n.id == "recent/long")
            .expect("long note");
        assert!(long_entry.title.chars().count() <= MAX_NOTE_INDEX_TITLE_CHARS);
        assert!(long_entry.title.ends_with('…'));
        let recent_a = index.iter().find(|n| n.id == "recent/a").expect("recent a");
        assert_eq!(recent_a.title, "Recent Title With Lines");

        let projection = MemoryProjection {
            note_index: index,
            ..Default::default()
        };
        assert!(!projection.is_empty());
        let block = projection.active_memories_block().expect("note-only block");
        assert!(block.starts_with(ACTIVE_NOTES_HEADER));
        assert!(
            block.len() <= MAX_NOTE_INDEX_BYTES,
            "block len {} > {}",
            block.len(),
            MAX_NOTE_INDEX_BYTES
        );
    }

    #[test]
    fn memory_projection_deserializes_legacy_json_and_renders_combined_block() {
        let legacy: MemoryProjection = serde_json::from_str(
            r#"{"entries":[],"dataVersion":3,"forceRefreshEpoch":1,"memoryPolicyEpoch":1,"capturedAt":10,"lastUsedAt":10}"#,
        )
        .expect("legacy projection");
        assert!(legacy.note_index.is_empty());
        assert!(legacy.is_empty());
        assert!(legacy.active_memories_block().is_none());

        let combined = MemoryProjection {
            entries: vec![ActiveMemory {
                id: "m_11223344".into(),
                content: "User prefers Rust".into(),
                pinned: true,
                created_at: 1,
                expires_at: None,
                created_date: Some("2026-12-30".into()),
                expires_date: None,
            }],
            note_index: vec![ActiveNoteIndexEntry {
                id: "plans/arch".into(),
                title: "Architecture Plan".into(),
                pinned: true,
            }],
            ..Default::default()
        };
        let block = combined.active_memories_block().expect("combined block");
        assert!(block.contains(ACTIVE_MEMORIES_HEADER));
        assert!(block.contains(ACTIVE_NOTES_HEADER));
        assert!(block.contains("- [pinned] plans/arch: Architecture Plan"));
        assert_eq!(combined.pinned_message().unwrap(), block);
    }

    #[test]
    fn optional_note_index_drops_on_unknown_or_tight_window_without_weakening_memory_gate() {
        let note = ActiveNoteIndexEntry {
            id: "specs/arch".into(),
            title: "Architecture Spec".into(),
            pinned: true,
        };
        let note_only = MemoryProjection {
            note_index: vec![note.clone()],
            ..Default::default()
        };

        // 0 active memories + 1 note + unknown window: passes and omits optional note_index.
        assert!(note_only.check_admitted_window(None, None, 0).is_ok());
        assert!(note_only.check_window(None, 0).is_ok());
        let dropped_unknown = note_only
            .fit_for_admitted_window(None, None, 0)
            .expect("unknown window must not block note-only snapshot");
        assert!(dropped_unknown.note_index.is_empty());
        assert!(dropped_unknown.active_memories_block().is_none());

        // Tight window that cannot fit optional note_index also omits it cleanly.
        assert!(note_only.check_admitted_window(Some(8), None, 0).is_ok());
        let dropped_tight = note_only
            .fit_for_window(Some(8), 0)
            .expect("tight window must drop optional note_index");
        assert!(dropped_tight.note_index.is_empty());

        // Sufficient known window keeps note_index intact.
        let kept = note_only
            .fit_for_admitted_window(Some(4_096), None, 0)
            .expect("known window keeps note_index");
        assert_eq!(kept.note_index, vec![note.clone()]);
        assert!(kept.active_memories_block().is_some());

        // Active memories still enforce hard window requirement unchanged.
        let with_memory = MemoryProjection {
            entries: vec![ActiveMemory {
                id: "m_11223344".into(),
                content: "User prefers Rust".into(),
                pinned: true,
                created_at: 1,
                expires_at: None,
                created_date: Some("2026-12-30".into()),
                expires_date: None,
            }],
            note_index: vec![note],
            ..Default::default()
        };
        assert!(with_memory.check_admitted_window(None, None, 0).is_err());
        assert!(with_memory.check_window(None, 0).is_err());

        // When active memory fits but active memory + note_index does not, keep memory and drop note_index.
        let mem_only_tokens =
            crate::context::measure::estimate(&[crate::model::prompt::Message::user(
                with_memory.memories_only_block().unwrap(),
            )]);
        let full_tokens =
            crate::context::measure::estimate(&[crate::model::prompt::Message::user(
                with_memory.active_memories_block().unwrap(),
            )]);
        assert!(full_tokens > mem_only_tokens);
        let fitted_mem_only = with_memory
            .fit_for_window(Some(mem_only_tokens + 1), 0)
            .expect("memory fits when optional note_index is omitted");
        assert_eq!(fitted_mem_only.entries.len(), 1);
        assert!(fitted_mem_only.note_index.is_empty());
        assert!(with_memory.check_window(Some(mem_only_tokens), 0).is_err());
    }
}
