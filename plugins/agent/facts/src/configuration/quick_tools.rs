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

//! Whitelisted QuickTools desktop preferences, validation, diffing, and CAS payloads.

use crate::configuration::{Patch, present, validation};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_LAUNCHER_SHORTCUT: &str = "alt+space";
pub const MAX_ALIAS_LENGTH: usize = 32;
pub const MAX_COMMANDS: usize = 256;
pub const MAX_ENTRY_KEY_LENGTH: usize = 160;
pub const MAX_CLIENT_ID_LENGTH: usize = 128;
pub const MAX_COMMAND_TITLE_LENGTH: usize = 160;
pub const MAX_COMMAND_KEYWORDS: usize = 32;
pub const MAX_COMMAND_KEYWORD_LENGTH: usize = 64;
pub const MAX_INPUT_SOURCE_ID_LENGTH: usize = 256;

const RESERVED_APPLE: &[&str] = &["cmd+q", "cmd+h", "cmd+alt+h", "cmd+m", "cmd+ctrl+f"];
const RESERVED_OTHER: &[&str] = &["ctrl+q", "alt+f4", "f11"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum QuickToolsPlatform {
    Macos,
    Windows,
    Linux,
}

impl QuickToolsPlatform {
    pub const fn is_apple(self) -> bool {
        matches!(self, Self::Macos)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipboardHistoryLimit {
    L20 = 20,
    #[default]
    L50 = 50,
    L100 = 100,
    L200 = 200,
}

impl ClipboardHistoryLimit {
    pub const fn as_u16(self) -> u16 {
        self as u16
    }

    pub const fn from_u16(value: u16) -> Option<Self> {
        match value {
            20 => Some(Self::L20),
            50 => Some(Self::L50),
            100 => Some(Self::L100),
            200 => Some(Self::L200),
            _ => None,
        }
    }
}

impl Serialize for ClipboardHistoryLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u16(self.as_u16())
    }
}

impl<'de> Deserialize<'de> for ClipboardHistoryLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u16::deserialize(deserializer)?;
        Self::from_u16(value).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "invalid clipboardHistoryLimit {value}: expected one of 20, 50, 100, 200"
            ))
        })
    }
}

impl JsonSchema for ClipboardHistoryLimit {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("ClipboardHistoryLimit")
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "integer",
            "enum": [20, 50, 100, 200]
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ScreenshotInkColor {
    #[default]
    #[serde(rename = "#FF3B30")]
    Red,
    #[serde(rename = "#FFCC00")]
    Yellow,
    #[serde(rename = "#34C759")]
    Green,
    #[serde(rename = "#2A8FFF")]
    Blue,
    #[serde(rename = "#FFFFFF")]
    White,
    #[serde(rename = "#1C1C1E")]
    Black,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ScreenshotInkSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickToolsScreenshotPreferences {
    pub color: ScreenshotInkColor,
    pub size: ScreenshotInkSize,
    pub picture_boxes: bool,
}

impl Default for QuickToolsScreenshotPreferences {
    fn default() -> Self {
        Self {
            color: ScreenshotInkColor::Red,
            size: ScreenshotInkSize::Medium,
            picture_boxes: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickCommandChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

impl QuickCommandChoice {
    pub fn is_empty(&self) -> bool {
        self.shortcut.is_none() && self.alias.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickToolCommandInfo {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub keywords: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickToolsPreferences {
    pub tools_enabled: bool,
    pub launcher_shortcut: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_input_source: Option<String>,
    #[serde(default)]
    pub commands: BTreeMap<String, QuickCommandChoice>,
    pub clipboard_history_limit: ClipboardHistoryLimit,
    pub quick_qa_sync_questions: bool,
    pub screenshot: QuickToolsScreenshotPreferences,
}

impl Default for QuickToolsPreferences {
    fn default() -> Self {
        Self {
            tools_enabled: false,
            launcher_shortcut: DEFAULT_LAUNCHER_SHORTCUT.into(),
            default_input_source: None,
            commands: BTreeMap::new(),
            clipboard_history_limit: ClipboardHistoryLimit::default(),
            quick_qa_sync_questions: false,
            screenshot: QuickToolsScreenshotPreferences::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickToolsPreferenceChange {
    pub field: String,
    pub before: Value,
    pub after: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickCommandChoicePatch {
    /// Global shortcut for this command; pass null to clear.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub shortcut: Patch<String>,
    /// Short lowercase alias for this command; pass null to clear.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub alias: Patch<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickToolsScreenshotPreferencesPatch {
    /// Annotation ink color hex value.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<ScreenshotInkColor>")]
    pub color: Option<ScreenshotInkColor>,
    /// Annotation line width preset ("small", "medium", or "large").
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<ScreenshotInkSize>")]
    pub size: Option<ScreenshotInkSize>,
    /// Whether screenshot snapping also detects boxes inside the picture.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<bool>")]
    pub picture_boxes: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickToolsPreferencesPatch {
    /// Enable or disable desktop Quick Tools.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<bool>")]
    pub tools_enabled: Option<bool>,
    /// Global shortcut to open the quick launcher (e.g. "alt+space", "cmd+shift+space").
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<String>")]
    pub launcher_shortcut: Option<String>,
    /// Default macOS input source ID when opening the quick launcher (e.g. "com.apple.keylayout.ABC"); pass null to keep current.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub default_input_source: Patch<String>,
    /// Partial per-command patch keyed by command entryKey; unmentioned commands are kept untouched.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<BTreeMap<String, QuickCommandChoicePatch>>")]
    pub commands: Option<BTreeMap<String, QuickCommandChoicePatch>>,
    /// Maximum entries kept by clipboard history (20, 50, 100, or 200).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<ClipboardHistoryLimit>")]
    pub clipboard_history_limit: Option<ClipboardHistoryLimit>,
    /// Sync quick Q&A questions into regular conversations.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<bool>")]
    pub quick_qa_sync_questions: Option<bool>,
    /// Screenshot annotation and snapping style preferences (save folder is excluded).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[schemars(with = "Option<QuickToolsScreenshotPreferencesPatch>")]
    pub screenshot: Option<QuickToolsScreenshotPreferencesPatch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QuickToolsShortcutFailureReason {
    TakenByAnotherApp,
    RegistrationFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuickToolsShortcutFailure {
    pub field: String,
    pub shortcut: String,
    pub reason: QuickToolsShortcutFailureReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum QuickToolsSettingsAnswer {
    Applied {
        revision: u64,
        settings: QuickToolsPreferences,
        changes: Vec<QuickToolsPreferenceChange>,
    },
    Conflict {
        expected_revision: u64,
        actual_revision: u64,
        settings: QuickToolsPreferences,
        #[serde(default)]
        conflicting_fields: Vec<String>,
    },
    ShortcutFailed {
        revision: u64,
        settings: QuickToolsPreferences,
        failures: Vec<QuickToolsShortcutFailure>,
    },
    Failed {
        message: String,
    },
}

fn is_valid_key_token(token: &str) -> bool {
    if token.len() == 1 {
        let byte = token.as_bytes()[0];
        return matches!(
            byte,
            b'a'..=b'z'
                | b'0'..=b'9'
                | b','
                | b'.'
                | b'/'
                | b';'
                | b'\''
                | b'['
                | b']'
                | b'\\'
                | b'-'
                | b'`'
        );
    }
    if is_function_key(token) {
        return true;
    }
    matches!(
        token,
        "space" | "enter" | "up" | "down" | "left" | "right" | "plus"
    )
}

fn is_function_key(token: &str) -> bool {
    token
        .strip_prefix('f')
        .and_then(|num| num.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n) && token == format!("f{n}"))
}

pub fn is_recordable_shortcut(shortcut: &str, apple: bool) -> bool {
    if shortcut.is_empty() || shortcut.len() > 32 {
        return false;
    }
    let reserved = if apple {
        RESERVED_APPLE
    } else {
        RESERVED_OTHER
    };
    if reserved.contains(&shortcut) {
        return false;
    }
    let parts: Vec<&str> = shortcut.split('+').collect();
    if parts.len() == 1 {
        return is_function_key(parts[0]);
    }
    let Some((&key, modifiers)) = parts.split_last() else {
        return false;
    };
    if !is_valid_key_token(key) {
        return false;
    }
    let mut has_primary = false;
    let mut last_rank: u8 = 0;
    for &modifier in modifiers {
        let rank = match modifier {
            "cmd" => 1,
            "ctrl" => 2,
            "alt" => 3,
            "shift" => 4,
            _ => return false,
        };
        if rank <= last_rank {
            return false;
        }
        last_rank = rank;
        if rank <= 3 {
            has_primary = true;
        }
    }
    has_primary
}

pub fn is_valid_entry_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_ENTRY_KEY_LENGTH
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b':'))
}

pub fn is_valid_client_id(client_id: &str) -> bool {
    !client_id.is_empty()
        && client_id.len() <= MAX_CLIENT_ID_LENGTH
        && !client_id.chars().any(char::is_control)
        && client_id.trim() == client_id
}

pub fn validate_command_catalog(commands: &[QuickToolCommandInfo]) -> Result<(), String> {
    if commands.len() > MAX_COMMANDS {
        return Err(format!(
            "commands catalog exceeds maximum of {MAX_COMMANDS} entries"
        ));
    }
    for info in commands {
        if !is_valid_entry_key(&info.key) {
            return Err(format!("invalid command entryKey {:?}", info.key));
        }
        let title = info.title.trim();
        if title.is_empty()
            || title.chars().count() > MAX_COMMAND_TITLE_LENGTH
            || info.title.chars().any(char::is_control)
        {
            return Err(format!("invalid command title for {:?}", info.key));
        }
        if info.keywords.len() > MAX_COMMAND_KEYWORDS {
            return Err(format!(
                "command {:?} exceeds maximum of {MAX_COMMAND_KEYWORDS} keywords",
                info.key
            ));
        }
        for keyword in &info.keywords {
            if keyword.chars().count() > MAX_COMMAND_KEYWORD_LENGTH
                || keyword.chars().any(char::is_control)
            {
                return Err(format!("invalid keyword in command {:?}", info.key));
            }
        }
    }
    Ok(())
}

pub fn normalize_alias(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("command alias must be a single word without whitespace".into());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("command alias cannot contain control characters".into());
    }
    let lowered = trimmed.to_lowercase();
    if lowered.chars().count() > MAX_ALIAS_LENGTH {
        return Err(format!(
            "command alias exceeds maximum length of {MAX_ALIAS_LENGTH} characters"
        ));
    }
    Ok(Some(lowered))
}

pub fn normalize_input_source_id(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(char::is_control) {
        return Err("defaultInputSource cannot contain control characters".into());
    }
    if trimmed.chars().count() > MAX_INPUT_SOURCE_ID_LENGTH {
        return Err(format!(
            "defaultInputSource exceeds maximum length of {MAX_INPUT_SOURCE_ID_LENGTH} characters"
        ));
    }
    Ok(Some(trimmed.to_string()))
}

impl QuickToolsPreferences {
    pub fn validate(&self, platform: QuickToolsPlatform) -> Result<(), String> {
        let apple = platform.is_apple();
        if !is_recordable_shortcut(&self.launcher_shortcut, apple) {
            return Err(format!(
                "invalid launcherShortcut {:?}: must be a supported shortcut for {}",
                self.launcher_shortcut,
                if apple { "macOS" } else { "this platform" }
            ));
        }
        if let Some(source_id) = &self.default_input_source {
            if !apple {
                return Err("defaultInputSource is only supported on macOS".into());
            }
            let normalized = normalize_input_source_id(source_id)?
                .ok_or_else(|| "defaultInputSource cannot be empty".to_string())?;
            if &normalized != source_id {
                return Err("defaultInputSource cannot have leading or trailing whitespace".into());
            }
        }
        if self.commands.len() > MAX_COMMANDS {
            return Err(format!(
                "commands exceeds maximum of {MAX_COMMANDS} entries"
            ));
        }
        let mut shortcuts = BTreeSet::new();
        shortcuts.insert(self.launcher_shortcut.as_str());
        let mut aliases = BTreeSet::new();
        for (key, choice) in &self.commands {
            if !is_valid_entry_key(key) {
                return Err(format!("invalid command entryKey {key:?}"));
            }
            if choice.is_empty() {
                return Err(format!(
                    "command entry {key:?} cannot have both shortcut and alias omitted"
                ));
            }
            if let Some(shortcut) = &choice.shortcut {
                if !is_recordable_shortcut(shortcut, apple) {
                    return Err(format!("invalid shortcut {shortcut:?} for command {key:?}"));
                }
                if !shortcuts.insert(shortcut.as_str()) {
                    return Err(format!(
                        "shortcut {shortcut:?} is already assigned to another command or the quick launcher"
                    ));
                }
            }
            if let Some(alias) = &choice.alias {
                let normalized = normalize_alias(alias)?
                    .ok_or_else(|| format!("command {key:?} alias cannot be empty"))?;
                if &normalized != alias {
                    return Err(format!(
                        "command {key:?} alias {alias:?} must be lowercase without surrounding whitespace"
                    ));
                }
                if !aliases.insert(alias.as_str()) {
                    return Err(format!(
                        "alias {alias:?} is already assigned to another command"
                    ));
                }
            }
        }
        Ok(())
    }
}

impl QuickToolsPreferencesPatch {
    pub fn apply(
        &self,
        current: &QuickToolsPreferences,
        platform: QuickToolsPlatform,
        known_commands: &[QuickToolCommandInfo],
    ) -> Result<(QuickToolsPreferences, Vec<QuickToolsPreferenceChange>), String> {
        let mut next = current.clone();
        let mut changes = Vec::new();
        let apple = platform.is_apple();

        if let Some(enabled) = self.tools_enabled
            && next.tools_enabled != enabled
        {
            changes.push(QuickToolsPreferenceChange {
                field: "toolsEnabled".into(),
                before: json!(next.tools_enabled),
                after: json!(enabled),
            });
            next.tools_enabled = enabled;
        }

        if let Some(shortcut) = &self.launcher_shortcut {
            if !is_recordable_shortcut(shortcut, apple) {
                return Err(format!(
                    "invalid launcherShortcut {shortcut:?}: must be a supported shortcut"
                ));
            }
            if next.launcher_shortcut != *shortcut {
                changes.push(QuickToolsPreferenceChange {
                    field: "launcherShortcut".into(),
                    before: json!(next.launcher_shortcut),
                    after: json!(shortcut),
                });
                next.launcher_shortcut = shortcut.clone();
            }
        }

        match &self.default_input_source {
            Patch::Keep => {}
            Patch::Clear => {
                if let Some(previous) = next.default_input_source.take() {
                    changes.push(QuickToolsPreferenceChange {
                        field: "defaultInputSource".into(),
                        before: json!(previous),
                        after: Value::Null,
                    });
                }
            }
            Patch::Set(raw) => {
                let normalized = normalize_input_source_id(raw)?;
                if normalized.is_some() && !apple {
                    return Err("defaultInputSource is only supported on macOS".into());
                }
                if next.default_input_source != normalized {
                    changes.push(QuickToolsPreferenceChange {
                        field: "defaultInputSource".into(),
                        before: json!(next.default_input_source),
                        after: json!(normalized),
                    });
                    next.default_input_source = normalized;
                }
            }
        }

        if let Some(command_patches) = &self.commands {
            if command_patches.len() > MAX_COMMANDS {
                return Err(format!(
                    "commands patch exceeds maximum of {MAX_COMMANDS} entries"
                ));
            }
            for (key, patch) in command_patches {
                if !is_valid_entry_key(key) {
                    return Err(format!("invalid command entryKey {key:?}"));
                }
                let existing = next.commands.get(key).cloned().unwrap_or_default();
                let mut updated = existing.clone();
                let mut setting_value = false;

                match &patch.shortcut {
                    Patch::Keep => {}
                    Patch::Clear => {
                        updated.shortcut = None;
                    }
                    Patch::Set(shortcut) => {
                        if !is_recordable_shortcut(shortcut, apple) {
                            return Err(format!(
                                "invalid shortcut {shortcut:?} for command {key:?}"
                            ));
                        }
                        setting_value = true;
                        updated.shortcut = Some(shortcut.clone());
                    }
                }

                match &patch.alias {
                    Patch::Keep => {}
                    Patch::Clear => {
                        updated.alias = None;
                    }
                    Patch::Set(raw_alias) => {
                        let normalized = normalize_alias(raw_alias)?;
                        if normalized.is_some() {
                            setting_value = true;
                        }
                        updated.alias = normalized;
                    }
                }

                if setting_value
                    && !known_commands.is_empty()
                    && !known_commands.iter().any(|info| info.key == *key)
                {
                    return Err(format!(
                        "unknown command entryKey {key:?}; call QuickToolsSettingsGet to inspect available commands"
                    ));
                }

                if existing.shortcut != updated.shortcut {
                    changes.push(QuickToolsPreferenceChange {
                        field: format!("commands.{key}.shortcut"),
                        before: json!(existing.shortcut),
                        after: json!(updated.shortcut),
                    });
                }
                if existing.alias != updated.alias {
                    changes.push(QuickToolsPreferenceChange {
                        field: format!("commands.{key}.alias"),
                        before: json!(existing.alias),
                        after: json!(updated.alias),
                    });
                }

                if updated.is_empty() {
                    next.commands.remove(key);
                } else {
                    next.commands.insert(key.clone(), updated);
                }
            }
        }

        if let Some(limit) = self.clipboard_history_limit
            && next.clipboard_history_limit != limit
        {
            changes.push(QuickToolsPreferenceChange {
                field: "clipboardHistoryLimit".into(),
                before: json!(next.clipboard_history_limit),
                after: json!(limit),
            });
            next.clipboard_history_limit = limit;
        }

        if let Some(sync_questions) = self.quick_qa_sync_questions
            && next.quick_qa_sync_questions != sync_questions
        {
            changes.push(QuickToolsPreferenceChange {
                field: "quickQaSyncQuestions".into(),
                before: json!(next.quick_qa_sync_questions),
                after: json!(sync_questions),
            });
            next.quick_qa_sync_questions = sync_questions;
        }

        if let Some(screenshot) = &self.screenshot {
            if let Some(color) = screenshot.color
                && next.screenshot.color != color
            {
                changes.push(QuickToolsPreferenceChange {
                    field: "screenshot.color".into(),
                    before: json!(next.screenshot.color),
                    after: json!(color),
                });
                next.screenshot.color = color;
            }
            if let Some(size) = screenshot.size
                && next.screenshot.size != size
            {
                changes.push(QuickToolsPreferenceChange {
                    field: "screenshot.size".into(),
                    before: json!(next.screenshot.size),
                    after: json!(size),
                });
                next.screenshot.size = size;
            }
            if let Some(picture_boxes) = screenshot.picture_boxes
                && next.screenshot.picture_boxes != picture_boxes
            {
                changes.push(QuickToolsPreferenceChange {
                    field: "screenshot.pictureBoxes".into(),
                    before: json!(next.screenshot.picture_boxes),
                    after: json!(picture_boxes),
                });
                next.screenshot.picture_boxes = picture_boxes;
            }
        }

        next.validate(platform)?;

        for (key, choice) in &next.commands {
            if let Some(alias) = &choice.alias
                && let Some(holder) = known_commands.iter().find(|info| {
                    info.key != *key && info.keywords.iter().any(|kw| kw.to_lowercase() == *alias)
                })
            {
                return Err(format!(
                    "alias {alias:?} conflicts with built-in keyword of command {:?}",
                    holder.title
                ));
            }
        }

        Ok((next, changes))
    }
}

impl QuickToolsSettingsAnswer {
    pub fn validate_shape(&self) -> Result<(), &'static str> {
        match self {
            Self::Applied {
                revision, changes, ..
            } => {
                validation::revision(*revision, false)
                    .map_err(|_| "Invalid quick tools revision")?;
                if changes.is_empty() {
                    return Err("Applied quick tools answer requires at least one change");
                }
                Ok(())
            }
            Self::Conflict {
                expected_revision,
                actual_revision,
                ..
            } => {
                validation::revision(*expected_revision, false)
                    .map_err(|_| "Invalid quick tools expectedRevision")?;
                validation::revision(*actual_revision, false)
                    .map_err(|_| "Invalid quick tools actualRevision")?;
                Ok(())
            }
            Self::ShortcutFailed {
                revision, failures, ..
            } => {
                validation::revision(*revision, false)
                    .map_err(|_| "Invalid quick tools revision")?;
                if failures.is_empty() {
                    return Err("Shortcut failure answer requires at least one failure");
                }
                for failure in failures {
                    if failure.field.is_empty() || failure.shortcut.is_empty() {
                        return Err("Shortcut failure entry requires field and shortcut");
                    }
                }
                Ok(())
            }
            Self::Failed { message } => {
                if message.trim().is_empty() || message.chars().count() > 1024 {
                    return Err("Failed quick tools answer requires a non-empty message");
                }
                Ok(())
            }
        }
    }

    pub fn validate_for_platform(&self, platform: QuickToolsPlatform) -> Result<(), &'static str> {
        self.validate_shape()?;
        match self {
            Self::Applied { settings, .. }
            | Self::Conflict { settings, .. }
            | Self::ShortcutFailed { settings, .. } => settings
                .validate(platform)
                .map_err(|_| "Invalid quick tools settings"),
            Self::Failed { .. } => Ok(()),
        }
    }
}

pub fn format_changes_summary(changes: &[QuickToolsPreferenceChange]) -> String {
    let summary: Vec<String> = changes
        .iter()
        .map(|change| {
            format!(
                "{}: {} -> {}",
                change.field,
                serde_json::to_string(&change.before)
                    .expect("quick tools preference value is JSON-serializable"),
                serde_json::to_string(&change.after)
                    .expect("quick tools preference value is JSON-serializable"),
            )
        })
        .collect();
    format!("update[{}]", summary.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_whitelist_matches_platform_rules() {
        assert!(is_recordable_shortcut("alt+space", true));
        assert!(is_recordable_shortcut("cmd+shift+k", true));
        assert!(is_recordable_shortcut("f5", true));
        assert!(is_recordable_shortcut("f11", true));
        assert!(!is_recordable_shortcut("cmd+q", true));
        assert!(!is_recordable_shortcut("cmd+ctrl+f", true));
        assert!(is_recordable_shortcut("cmd+q", false));
        assert!(!is_recordable_shortcut("ctrl+q", false));
        assert!(!is_recordable_shortcut("alt+f4", false));
        assert!(!is_recordable_shortcut("f11", false));
        assert!(!is_recordable_shortcut("shift+a", true));
        assert!(!is_recordable_shortcut("a", true));
        assert!(!is_recordable_shortcut("shift+cmd+k", true));
        assert!(!is_recordable_shortcut("", true));
        assert!(!is_recordable_shortcut("f13", true));
    }

    #[test]
    fn rejects_excluded_fields_and_invalid_values() {
        for invalid in [
            json!({ "screenshot": { "folder": "/tmp" } }),
            json!({ "fileSearch": { "roots": ["/"] } }),
            json!({ "dictation": { "deviceId": "mic-1" } }),
            json!({ "usage": {} }),
            json!({ "historyKey": [] }),
            json!({ "clipboardHistoryLimit": 75 }),
            json!({ "screenshot": { "color": "#000000" } }),
            json!({ "screenshot": { "size": "huge" } }),
        ] {
            assert!(
                serde_json::from_value::<QuickToolsPreferencesPatch>(invalid.clone()).is_err(),
                "expected invalid patch to fail: {invalid}"
            );
        }
    }

    #[test]
    fn partial_command_patch_preserves_other_commands_and_allows_clearing() {
        let mut base = QuickToolsPreferences::default();
        base.commands.insert(
            "clipboard-history-ui/tool/clipboard".into(),
            QuickCommandChoice {
                shortcut: Some("cmd+shift+v".into()),
                alias: Some("cb".into()),
            },
        );
        base.commands.insert(
            "screenshot-ui/tool/capture".into(),
            QuickCommandChoice {
                shortcut: Some("cmd+shift+4".into()),
                alias: Some("shot".into()),
            },
        );

        let patch: QuickToolsPreferencesPatch = serde_json::from_value(json!({
            "commands": {
                "clipboard-history-ui/tool/clipboard": { "alias": null }
            }
        }))
        .expect("valid patch");

        let (next, changes) = patch
            .apply(&base, QuickToolsPlatform::Macos, &[])
            .expect("apply patch");
        assert_eq!(changes.len(), 1);
        assert_eq!(
            changes[0].field,
            "commands.clipboard-history-ui/tool/clipboard.alias"
        );
        assert_eq!(changes[0].before, json!("cb"));
        assert_eq!(changes[0].after, json!(null));
        assert_eq!(
            next.commands["clipboard-history-ui/tool/clipboard"]
                .shortcut
                .as_deref(),
            Some("cmd+shift+v")
        );
        assert_eq!(
            next.commands["clipboard-history-ui/tool/clipboard"].alias,
            None
        );
        assert_eq!(
            next.commands["screenshot-ui/tool/capture"],
            base.commands["screenshot-ui/tool/capture"]
        );
    }

    #[test]
    fn atomic_swap_of_launcher_and_command_shortcut_succeeds() {
        let mut base = QuickToolsPreferences {
            launcher_shortcut: "alt+space".into(),
            ..Default::default()
        };
        base.commands.insert(
            "clipboard-history-ui/tool/clipboard".into(),
            QuickCommandChoice {
                shortcut: Some("cmd+shift+v".into()),
                alias: None,
            },
        );

        let patch: QuickToolsPreferencesPatch = serde_json::from_value(json!({
            "launcherShortcut": "cmd+shift+v",
            "commands": {
                "clipboard-history-ui/tool/clipboard": { "shortcut": "alt+space" }
            }
        }))
        .expect("valid swap patch");

        let (next, changes) = patch
            .apply(&base, QuickToolsPlatform::Macos, &[])
            .expect("atomic swap succeeds");
        assert_eq!(changes.len(), 2);
        assert_eq!(next.launcher_shortcut, "cmd+shift+v");
        assert_eq!(
            next.commands["clipboard-history-ui/tool/clipboard"]
                .shortcut
                .as_deref(),
            Some("alt+space")
        );
    }

    #[test]
    fn rejects_unknown_entry_key_on_set_but_allows_clearing_legacy_key() {
        let known = vec![QuickToolCommandInfo {
            key: "clipboard-history-ui/tool/clipboard".into(),
            title: "Clipboard history".into(),
            keywords: vec!["cb".into(), "剪贴板".into(), "Café".into()],
        }];
        let mut base = QuickToolsPreferences::default();
        base.commands.insert(
            "legacy/tool/old".into(),
            QuickCommandChoice {
                shortcut: Some("cmd+shift+9".into()),
                alias: Some("old".into()),
            },
        );

        let unknown_set: QuickToolsPreferencesPatch = serde_json::from_value(json!({
            "commands": { "nonexistent/tool/x": { "alias": "foo" } }
        }))
        .expect("patch");
        let err = unknown_set
            .apply(&base, QuickToolsPlatform::Macos, &known)
            .expect_err("unknown key must be rejected when setting");
        assert!(err.contains("unknown command entryKey"), "{err}");

        let legacy_clear: QuickToolsPreferencesPatch = serde_json::from_value(json!({
            "commands": { "legacy/tool/old": { "shortcut": null, "alias": null } }
        }))
        .expect("clear patch");
        let (cleared, changes) = legacy_clear
            .apply(&base, QuickToolsPlatform::Macos, &known)
            .expect("clearing legacy key allowed");
        assert_eq!(changes.len(), 2);
        assert!(!cleared.commands.contains_key("legacy/tool/old"));

        // Unicode lowercase keyword collision check
        let known_two = vec![
            known[0].clone(),
            QuickToolCommandInfo {
                key: "screenshot-ui/tool/capture".into(),
                title: "Screenshot".into(),
                keywords: vec!["shot".into()],
            },
        ];
        let unicode_collision: QuickToolsPreferencesPatch = serde_json::from_value(json!({
            "commands": { "screenshot-ui/tool/capture": { "alias": "café" } }
        }))
        .expect("unicode patch");
        assert!(
            unicode_collision
                .apply(
                    &QuickToolsPreferences::default(),
                    QuickToolsPlatform::Macos,
                    &known_two
                )
                .is_err()
        );
    }

    #[test]
    fn validates_command_catalog_bounds() {
        let too_many: Vec<_> = (0..=MAX_COMMANDS)
            .map(|i| QuickToolCommandInfo {
                key: format!("tool/cmd/{i}"),
                title: format!("Cmd {i}"),
                keywords: vec![],
            })
            .collect();
        assert!(validate_command_catalog(&too_many).is_err());

        let bad_title = vec![QuickToolCommandInfo {
            key: "tool/cmd/1".into(),
            title: "   ".into(),
            keywords: vec![],
        }];
        assert!(validate_command_catalog(&bad_title).is_err());
    }

    #[test]
    fn validates_failed_apply_answer_bounds() {
        let valid = QuickToolsSettingsAnswer::Failed {
            message: "Storage quota exceeded".into(),
        };
        assert!(
            valid
                .validate_for_platform(QuickToolsPlatform::Macos)
                .is_ok()
        );

        let blank = QuickToolsSettingsAnswer::Failed {
            message: "   ".into(),
        };
        assert!(
            blank
                .validate_for_platform(QuickToolsPlatform::Macos)
                .is_err()
        );

        let oversized = QuickToolsSettingsAnswer::Failed {
            message: "x".repeat(1025),
        };
        assert!(
            oversized
                .validate_for_platform(QuickToolsPlatform::Macos)
                .is_err()
        );
    }

    #[test]
    fn default_input_source_deserializes_backward_compatibly_and_validates_platform() {
        let legacy: QuickToolsPreferences = serde_json::from_value(json!({
            "toolsEnabled": true,
            "launcherShortcut": "alt+space",
            "commands": {},
            "clipboardHistoryLimit": 50,
            "quickQaSyncQuestions": false,
            "screenshot": { "color": "#FF3B30", "size": "medium", "pictureBoxes": true }
        }))
        .expect("legacy payload without defaultInputSource should deserialize");
        assert_eq!(legacy.default_input_source, None);

        let patch: QuickToolsPreferencesPatch =
            serde_json::from_value(json!({ "defaultInputSource": "com.apple.keylayout.ABC" }))
                .expect("valid input source ID patch");
        let (next, changes) = patch
            .apply(&legacy, QuickToolsPlatform::Macos, &[])
            .expect("macOS accepts input source ID");
        assert_eq!(
            next.default_input_source.as_deref(),
            Some("com.apple.keylayout.ABC")
        );
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].field, "defaultInputSource");
        assert_eq!(changes[0].before, Value::Null);
        assert_eq!(changes[0].after, json!("com.apple.keylayout.ABC"));

        let clear_patch: QuickToolsPreferencesPatch =
            serde_json::from_value(json!({ "defaultInputSource": null }))
                .expect("null clears defaultInputSource");
        let (cleared, clear_changes) = clear_patch
            .apply(&next, QuickToolsPlatform::Macos, &[])
            .expect("clearing defaultInputSource succeeds");
        assert_eq!(cleared.default_input_source, None);
        assert_eq!(clear_changes.len(), 1);
        assert_eq!(clear_changes[0].before, json!("com.apple.keylayout.ABC"));
        assert_eq!(clear_changes[0].after, Value::Null);

        assert!(
            patch
                .apply(&legacy, QuickToolsPlatform::Windows, &[])
                .is_err(),
            "non-macOS rejects non-null defaultInputSource"
        );
        let control_patch: QuickToolsPreferencesPatch =
            serde_json::from_value(json!({ "defaultInputSource": "com.apple\n.ABC" }))
                .expect("deserializes before validation");
        assert!(
            control_patch
                .apply(&legacy, QuickToolsPlatform::Macos, &[])
                .is_err(),
            "control characters in defaultInputSource are rejected"
        );
    }
}
