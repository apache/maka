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

//! Non-blocking inline choice prompts for MakaBaka: validation, plain-text channel
//! fallback formatting, explicit IM command parsing, and atomic CAS resolution
//! paired with user message dispatch.

use super::*;
use crate::contract::{
    BakaChoiceDismiss, BakaChoiceDismissActor, BakaChoiceDismissResult, BakaChoiceMode,
    BakaChoiceOption, BakaChoicePrompt, BakaChoiceResolution, BakaChoiceRespond,
    BakaChoiceRespondResult, BakaMessage, BakaOpenChoice, Send, SendDelivery, SendResult,
};
use crate::owner::send::{NativeMutation, PreparedAgentSend, PreparedSend};
use maka_agent_facts::configuration::policy::BakaChoiceAutoExpire;
use maka_agent_facts::input::QuoteRef;
use maka_agent_facts::language::Language;
use maka_agent_state::queue::QueueEdit;
use maka_event_log::{
    StoreError as RootError,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex, Weak as StdWeak};

pub(super) const MAX_CHOICE_ID_CHARS: usize = 24;
pub(super) const MAX_CHOICE_PROMPT_CHARS: usize = 400;
pub(super) const MIN_CHOICE_OPTIONS: usize = 1;
pub(super) const MAX_CHOICE_DISMISS_REASON_CHARS: usize = 240;
pub(super) const MAX_CHOICE_OPTIONS: usize = 8;
pub(super) const MAX_CHOICE_OPTION_ID_CHARS: usize = 48;
pub(super) const MAX_CHOICE_OPTION_LABEL_CHARS: usize = 120;
pub(super) const MAX_CHOICE_OPTION_DESCRIPTION_CHARS: usize = 240;
pub(super) const MAX_CHOICE_NOTE_CHARS: usize = 2_000;
/// Maximum number of recent choice resolutions retained in the outbox head ring buffer.
pub(super) const BAKA_CHOICE_RESOLUTION_HISTORY_LIMIT: usize = 16;

/// Option item accepted by `SendUser` when attaching an inline choice card.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SendUserChoiceOptionInput {
    /// Stable option identifier within this choice card (unique, 1..=48 chars).
    #[schemars(length(min = 1, max = 48))]
    pub id: String,
    /// Concise option label shown to the user (1..=120 chars).
    #[schemars(length(min = 1, max = 120))]
    pub label: String,
    /// Optional secondary description clarifying this option (up to 240 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 240))]
    pub description: Option<String>,
}

/// Structured non-blocking decision prompt accepted by `SendUser`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SendUserChoiceInput {
    /// Optional short anchor id (`^[A-Za-z0-9_-]{1,24}$`). When omitted, the Host
    /// derives `D<sequence>` automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 24))]
    pub id: Option<String>,
    /// Question or decision title shown at the top of the card (1..=400 chars).
    #[schemars(length(min = 1, max = 400))]
    pub prompt: String,
    /// `"single"` (default) or `"multi"`.
    #[serde(default)]
    pub mode: BakaChoiceMode,
    /// Between 1 and 8 distinct selectable options.
    #[schemars(length(min = 1, max = 8))]
    pub options: Vec<SendUserChoiceOptionInput>,
    /// When true, the user may add a free-text note or reply with a note alone.
    #[serde(default)]
    pub allow_other: bool,
}

/// Validated, normalized choice prompt before outbox sequence assignment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::owner) struct NormalizedChoiceInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub prompt: String,
    pub mode: BakaChoiceMode,
    pub options: Vec<BakaChoiceOption>,
    pub allow_other: bool,
}

impl NormalizedChoiceInput {
    pub(super) fn into_prompt(self, sequence: u64) -> BakaChoicePrompt {
        let id = self.id.unwrap_or_else(|| format!("D{sequence}"));
        BakaChoicePrompt {
            id,
            prompt: self.prompt,
            mode: self.mode,
            options: self.options,
            allow_other: self.allow_other,
            resolution: None,
        }
    }
}

/// Flat-object input for the Baka `DismissChoice` tool (root JSON Schema is `"type": "object"`).
#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DismissChoiceInput {
    #[schemars(length(min = 1, max = 24))]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 240))]
    pub reason: Option<String>,
}

pub(super) fn validate_dismiss_reason(raw: Option<&str>) -> Result<Option<String>, String> {
    match raw.map(str::trim) {
        Some("") | None => Ok(None),
        Some(r) if r.chars().count() > MAX_CHOICE_DISMISS_REASON_CHARS => Err(format!(
            "dismiss reason must be at most {MAX_CHOICE_DISMISS_REASON_CHARS} characters"
        )),
        Some(r) => Ok(Some(r.to_owned())),
    }
}

pub(super) fn validate_dismiss_choice_input(
    input: DismissChoiceInput,
) -> Result<(String, Option<String>), String> {
    let id = input.id.trim().to_owned();
    if !is_valid_choice_id(&id) {
        return Err(format!(
            "DismissChoice.id must match ^[A-Za-z0-9_-]{{1,{MAX_CHOICE_ID_CHARS}}}$"
        ));
    }
    Ok((id, validate_dismiss_reason(input.reason.as_deref())?))
}

fn is_valid_choice_id(id: &str) -> bool {
    let len = id.chars().count();
    (1..=MAX_CHOICE_ID_CHARS).contains(&len)
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Collapse embedded newlines, tabs, and repeated whitespace so single-line prompt/option
/// projections stay clean across IM plain-text fallback and structured user replies.
fn normalize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn validate_and_normalize_choice(
    input: &SendUserChoiceInput,
) -> Result<NormalizedChoiceInput, String> {
    let id = match input.id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(value) => {
            if !is_valid_choice_id(value) {
                return Err(format!(
                    "choices.id must match ^[A-Za-z0-9_-]{{1,{MAX_CHOICE_ID_CHARS}}}$"
                ));
            }
            Some(value.to_owned())
        }
    };

    let prompt = normalize_single_line(&input.prompt);
    if prompt.is_empty() {
        return Err("choices.prompt must not be empty".into());
    }
    if prompt.chars().count() > MAX_CHOICE_PROMPT_CHARS {
        return Err(format!(
            "choices.prompt must be at most {MAX_CHOICE_PROMPT_CHARS} characters"
        ));
    }

    if !(MIN_CHOICE_OPTIONS..=MAX_CHOICE_OPTIONS).contains(&input.options.len()) {
        return Err(format!(
            "choices.options must contain between {MIN_CHOICE_OPTIONS} and {MAX_CHOICE_OPTIONS} options"
        ));
    }

    let mut seen_ids = HashSet::with_capacity(input.options.len());
    let mut options = Vec::with_capacity(input.options.len());
    for (index, option) in input.options.iter().enumerate() {
        let opt_id = option.id.trim().to_owned();
        if opt_id.is_empty() {
            return Err(format!("choices.options[{index}].id must not be empty"));
        }
        if opt_id.chars().count() > MAX_CHOICE_OPTION_ID_CHARS {
            return Err(format!(
                "choices.options[{index}].id must be at most {MAX_CHOICE_OPTION_ID_CHARS} characters"
            ));
        }
        if !seen_ids.insert(opt_id.clone()) {
            return Err(format!("choices.options contains duplicate id '{opt_id}'"));
        }

        let label = normalize_single_line(&option.label);
        if label.is_empty() {
            return Err(format!("choices.options[{index}].label must not be empty"));
        }
        if label.chars().count() > MAX_CHOICE_OPTION_LABEL_CHARS {
            return Err(format!(
                "choices.options[{index}].label must be at most {MAX_CHOICE_OPTION_LABEL_CHARS} characters"
            ));
        }

        let description = match option.description.as_deref().map(normalize_single_line) {
            None => None,
            Some(desc) if desc.is_empty() => None,
            Some(desc) => {
                if desc.chars().count() > MAX_CHOICE_OPTION_DESCRIPTION_CHARS {
                    return Err(format!(
                        "choices.options[{index}].description must be at most {MAX_CHOICE_OPTION_DESCRIPTION_CHARS} characters"
                    ));
                }
                Some(desc)
            }
        };

        options.push(BakaChoiceOption {
            id: opt_id,
            label,
            description,
        });
    }

    Ok(NormalizedChoiceInput {
        id,
        prompt,
        mode: input.mode,
        options,
        allow_other: input.allow_other,
    })
}

fn choice_anchor_label(sequence: u64, prompt: &BakaChoicePrompt) -> String {
    let default_anchor = format!("D{sequence}");
    if prompt.id == default_anchor {
        default_anchor
    } else {
        format!("{default_anchor} / {}", prompt.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChoicePlainTextLang {
    En,
    Zh,
}

fn is_chinese_language(language: Language) -> bool {
    matches!(
        language,
        Language::ZH_CN | Language::ZH_TW | Language::ZH_HK
    )
}

fn is_cjk_han(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
    )
}

fn is_japanese_kana_or_korean_hangul(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{1100}'..='\u{11FF}'
    )
}

fn prompt_looks_chinese(prompt: &BakaChoicePrompt) -> bool {
    let mut has_han = false;
    let mut inspect = |text: &str| -> bool {
        for ch in text.chars() {
            if is_japanese_kana_or_korean_hangul(ch) {
                return false;
            }
            if is_cjk_han(ch) {
                has_han = true;
            }
        }
        true
    };
    if !inspect(&prompt.prompt) {
        return false;
    }
    for option in &prompt.options {
        if !inspect(&option.label) {
            return false;
        }
        if let Some(desc) = option.description.as_deref()
            && !inspect(desc)
        {
            return false;
        }
    }
    if let Some(resolution) = &prompt.resolution {
        for label in &resolution.selected_labels {
            if !inspect(label) {
                return false;
            }
        }
        if let Some(note) = resolution.note.as_deref()
            && !inspect(note)
        {
            return false;
        }
    }
    has_han
}

fn resolve_choice_plain_text_lang(
    explicit_language: Option<Language>,
    prompt: &BakaChoicePrompt,
) -> ChoicePlainTextLang {
    if let Some(language) = explicit_language {
        return if is_chinese_language(language) {
            ChoicePlainTextLang::Zh
        } else {
            ChoicePlainTextLang::En
        };
    }
    if prompt_looks_chinese(prompt) {
        ChoicePlainTextLang::Zh
    } else {
        ChoicePlainTextLang::En
    }
}

/// Pure plain-text fallback projection used by all IM channels and plain-text exports.
/// Hides internal `prompt.id` slugs from user-facing text and uses explicit `D<sequence>`
/// command syntax (never bare numbers) so IM replies never collide with pending approval
/// or worker-question interactive prompts.
/// When `prompt.resolution` is present, outputs the settled summary without a reply hint.
pub(in crate::owner) fn format_baka_choice_prompt_plain_text(
    sequence: u64,
    prompt: &BakaChoicePrompt,
    explicit_language: Option<Language>,
) -> String {
    let lang = resolve_choice_plain_text_lang(explicit_language, prompt);
    let code = format!("D{sequence}");
    let header = match (lang, prompt.mode) {
        (ChoicePlainTextLang::Zh, BakaChoiceMode::Single) => {
            format!("【请选择 · {code} · 单选】")
        }
        (ChoicePlainTextLang::Zh, BakaChoiceMode::Multi) => {
            format!("【请选择 · {code} · 多选】")
        }
        (ChoicePlainTextLang::En, BakaChoiceMode::Single) => {
            format!("[Choice · {code} · Single choice]")
        }
        (ChoicePlainTextLang::En, BakaChoiceMode::Multi) => {
            format!("[Choice · {code} · Multiple choice]")
        }
    };
    let mut lines = Vec::with_capacity(prompt.options.len() + 6);
    lines.push(header);
    lines.push(prompt.prompt.clone());
    lines.push(String::new());
    for (idx, option) in prompt.options.iter().enumerate() {
        let num = idx + 1;
        match (lang, option.description.as_deref().map(str::trim)) {
            (ChoicePlainTextLang::Zh, Some(desc)) if !desc.is_empty() => {
                lines.push(format!("{num}. {}：{desc}", option.label));
            }
            (ChoicePlainTextLang::En, Some(desc)) if !desc.is_empty() => {
                lines.push(format!("{num}. {} - {desc}", option.label));
            }
            _ => lines.push(format!("{num}. {}", option.label)),
        }
    }
    let mut footer = Vec::with_capacity(2);
    if let Some(resolution) = &prompt.resolution {
        if resolution.is_dismissed() {
            match (lang, resolution.note.as_deref().map(str::trim)) {
                (ChoicePlainTextLang::Zh, Some(reason)) if !reason.is_empty() => {
                    footer.push(format!("已关闭：{reason}"));
                }
                (ChoicePlainTextLang::Zh, _) => footer.push("已关闭。".into()),
                (ChoicePlainTextLang::En, Some(reason)) if !reason.is_empty() => {
                    footer.push(format!("Closed: {reason}"));
                }
                (ChoicePlainTextLang::En, _) => footer.push("Closed.".into()),
            }
        } else {
            let labels: Vec<&str> = resolution
                .selected_labels
                .iter()
                .map(String::as_str)
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .collect();
            if !labels.is_empty() {
                match lang {
                    ChoicePlainTextLang::Zh => {
                        footer.push(format!("已选择：{}", labels.join("、")));
                    }
                    ChoicePlainTextLang::En => {
                        footer.push(format!("Selected: {}", labels.join(", ")));
                    }
                }
            }
            if let Some(note) = resolution.note.as_deref().map(str::trim)
                && !note.is_empty()
            {
                match lang {
                    ChoicePlainTextLang::Zh => footer.push(format!("备注：{note}")),
                    ChoicePlainTextLang::En => footer.push(format!("Note: {note}")),
                }
            }
        }
    } else {
        let multi_sample = if prompt.options.len() >= 2 {
            "1,2"
        } else {
            "1"
        };
        let reply_hint = match (lang, prompt.mode, prompt.allow_other) {
            (ChoicePlainTextLang::Zh, BakaChoiceMode::Single, false) => {
                format!("直接回复「{code} 1」即可。")
            }
            (ChoicePlainTextLang::Zh, BakaChoiceMode::Single, true) => {
                format!(
                    "直接回复「{code} 1」即可（附备注回「{code} 1 备注」；自定义回「{code} 其他 内容」）。"
                )
            }
            (ChoicePlainTextLang::Zh, BakaChoiceMode::Multi, false) => {
                format!("直接回复「{code} {multi_sample}」即可。")
            }
            (ChoicePlainTextLang::Zh, BakaChoiceMode::Multi, true) => {
                format!(
                    "直接回复「{code} {multi_sample}」即可（附备注回「{code} {multi_sample} 备注」；自定义回「{code} 其他 内容」）。"
                )
            }
            (ChoicePlainTextLang::En, BakaChoiceMode::Single, false) => {
                format!("Reply \"{code} 1\" to choose.")
            }
            (ChoicePlainTextLang::En, BakaChoiceMode::Single, true) => {
                format!(
                    "Reply \"{code} 1\" to choose (add a note like \"{code} 1 note\", or reply \"{code} other your reply\")."
                )
            }
            (ChoicePlainTextLang::En, BakaChoiceMode::Multi, false) => {
                format!("Reply \"{code} {multi_sample}\" to choose.")
            }
            (ChoicePlainTextLang::En, BakaChoiceMode::Multi, true) => {
                format!(
                    "Reply \"{code} {multi_sample}\" to choose (add a note like \"{code} {multi_sample} note\", or reply \"{code} other your reply\")."
                )
            }
        };
        footer.push(reply_hint);
    }
    if !footer.is_empty() {
        lines.push(String::new());
        lines.extend(footer);
    }
    lines.join("\n")
}

/// Combine an outbox message's body text with its formatted inline choices (if any).
pub(in crate::owner) fn combine_baka_message_text_and_choices(
    sequence: u64,
    text: &str,
    choices: Option<&BakaChoicePrompt>,
    explicit_language: Option<Language>,
) -> String {
    let trimmed = text.trim();
    let Some(prompt) = choices else {
        return text.to_owned();
    };
    let formatted = format_baka_choice_prompt_plain_text(sequence, prompt, explicit_language);
    if trimmed.is_empty() {
        formatted
    } else {
        format!("{trimmed}\n\n---\n\n{formatted}")
    }
}

/// Structured user message delivered back into the Baka session when a choice card is submitted.
/// Always carries both readable option labels and stable option ids (`Label (id)`) to prevent
/// ambiguity when options share labels.
pub(super) fn format_baka_choice_user_message(
    sequence: u64,
    prompt: &BakaChoicePrompt,
    selected_ids: &[String],
    selected_labels: &[String],
    note: Option<&str>,
) -> String {
    let anchor = choice_anchor_label(sequence, prompt);
    let mut lines = vec![format!("[Decision {anchor}] {}", prompt.prompt)];
    if !selected_ids.is_empty() {
        let rendered: Vec<String> = selected_ids
            .iter()
            .zip(selected_labels.iter())
            .map(|(id, label)| format!("{label} ({id})"))
            .collect();
        lines.push(format!("Selected: {}", rendered.join(", ")));
    }
    if let Some(note) = note {
        lines.push(format!("Note: {note}"));
    }
    lines.join("\n")
}

/// Format selected option labels for human-facing display.
/// Disambiguation is decided per duplicate-label group: a group uses `description`
/// only when every option in that group has a non-empty, pairwise-distinct
/// `description`; otherwise the entire group falls back to `id`.
pub(super) fn format_baka_choice_display_labels(
    prompt: &BakaChoicePrompt,
    selected_ids: &[String],
    selected_labels: &[String],
) -> Vec<String> {
    let mut groups: HashMap<String, Vec<&BakaChoiceOption>> =
        HashMap::with_capacity(prompt.options.len());
    let mut by_id: HashMap<&str, &BakaChoiceOption> = HashMap::with_capacity(prompt.options.len());

    for option in &prompt.options {
        let norm_label = normalize_single_line(&option.label);
        groups.entry(norm_label).or_default().push(option);
        by_id.insert(option.id.as_str(), option);
    }

    let group_uses_description: HashMap<String, bool> = groups
        .iter()
        .filter(|(_, members)| members.len() > 1)
        .map(|(label, members)| {
            let mut seen = HashSet::with_capacity(members.len());
            let all_unique_non_empty = members.iter().all(|opt| {
                opt.description
                    .as_deref()
                    .map(normalize_single_line)
                    .filter(|d| !d.is_empty())
                    .is_some_and(|d| seen.insert(d))
            });
            (label.clone(), all_unique_non_empty)
        })
        .collect();

    selected_ids
        .iter()
        .enumerate()
        .filter_map(|(idx, id)| {
            let option = by_id.get(id.as_str()).copied();
            let raw_label = selected_labels
                .get(idx)
                .map(String::as_str)
                .or_else(|| option.map(|opt| opt.label.as_str()))?;
            let label = normalize_single_line(raw_label);
            if label.is_empty() {
                return None;
            }
            let Some(&use_description) = group_uses_description.get(&label) else {
                return Some(label);
            };
            if use_description
                && let Some(desc) = option
                    .and_then(|opt| opt.description.as_deref())
                    .map(normalize_single_line)
                    .filter(|d| !d.is_empty())
            {
                return Some(format!("{label} ({desc})"));
            }
            Some(format!("{label} ({id})"))
        })
        .collect()
}

/// Human-facing `MessageInput.display_text` persisted alongside the structured LLM message.
/// Multi-select options join with `" · "`; when both options and a note are present, the note
/// starts on a new line prefixed with `"— "` so multi-line bubbles stay clean and single-line
/// projections (Navigation Rail, queue previews) retain an explicit separator.
pub(super) fn format_baka_choice_display_text(
    prompt: &BakaChoicePrompt,
    selected_ids: &[String],
    selected_labels: &[String],
    note: Option<&str>,
) -> Option<String> {
    let labels = format_baka_choice_display_labels(prompt, selected_ids, selected_labels);
    let trimmed_note = note.map(str::trim).filter(|n| !n.is_empty());
    match (labels.is_empty(), trimmed_note) {
        (false, Some(note)) => Some(format!("{}\n— {note}", labels.join(" · "))),
        (false, None) => Some(labels.join(" · ")),
        (true, Some(note)) => Some(note.to_owned()),
        (true, None) => None,
    }
}

/// Parsed explicit IM choice card command (`D<sequence> <body>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::owner) struct BakaChoiceImCommand {
    pub sequence: u64,
    pub raw_prefix: String,
    pub body: String,
}

/// Three-way parse outcome for an IM message starting with `D<sequence>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::owner) enum BakaChoiceImSelection {
    /// Valid explicit choice selection (option number(s)/id(s) + optional note, or `other <note>`).
    Valid {
        selected_option_ids: Vec<String>,
        note: Option<String>,
    },
    /// Recognizable explicit choice command with invalid/out-of-range arguments (e.g. `D2 99`,
    /// multi-select `D1 1,2` on a single-choice card, or `D2 other` when disallowed/empty).
    InvalidSyntax,
    /// Ordinary chat text (e.g. `"D3 怎么画柱状图"`) — must NOT be intercepted as a choice reply.
    NotAChoiceReply,
}

/// Parse a candidate explicit Baka choice card prefix (`D<positive-integer> <body>`).
/// Requires a non-empty body after whitespace/colon; bare numbers (like `"1"`), bare `"D3"`,
/// and `#hex` interactive short IDs never match.
pub(in crate::owner) fn parse_baka_choice_im_command(text: &str) -> Option<BakaChoiceImCommand> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let first = trimmed.chars().next()?;
    if !matches!(first, 'D' | 'd') {
        return None;
    }
    let rest = &trimmed[first.len_utf8()..];
    let digit_end = rest
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(rest.len());
    if digit_end == 0 {
        return None;
    }
    let digits = &rest[..digit_end];
    if digits.starts_with('0') {
        return None;
    }
    let sequence = digits.parse::<u64>().ok()?;
    let after_digits = &rest[digit_end..];
    let sep = after_digits.chars().next()?;
    if !(sep.is_whitespace() || sep == ':' || sep == '：') {
        return None;
    }
    let body = after_digits
        .trim_start_matches(|ch: char| ch.is_whitespace() || ch == ':' || ch == '：')
        .trim()
        .to_owned();
    if body.is_empty() {
        return None;
    }
    let raw_prefix = trimmed[..first.len_utf8() + digit_end].to_ascii_lowercase();
    Some(BakaChoiceImCommand {
        sequence,
        raw_prefix,
        body,
    })
}

fn match_explicit_option_token<'a>(
    prompt: &'a BakaChoicePrompt,
    token: &str,
) -> Option<&'a BakaChoiceOption> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(num) = trimmed.parse::<usize>()
        && num >= 1
        && num <= prompt.options.len()
    {
        return Some(&prompt.options[num - 1]);
    }
    prompt
        .options
        .iter()
        .find(|opt| opt.id.eq_ignore_ascii_case(trimmed))
}

fn is_ascii_or_fullwidth_digit(ch: char) -> bool {
    ch.is_ascii_digit() || ('０'..='９').contains(&ch)
}

fn is_pure_digit_selector(token: &str) -> bool {
    !token.is_empty() && token.chars().all(is_ascii_or_fullwidth_digit)
}

fn strip_trailing_sentence_punct(token: &str) -> &str {
    token.trim_end_matches(|ch: char| {
        matches!(ch, '.' | '。' | '!' | '！' | '?' | '？' | ';' | '；')
    })
}

fn is_option_list_separator(ch: char) -> bool {
    matches!(ch, ',' | '，' | '、')
}

fn is_option_token_delimiter(ch: char) -> bool {
    ch.is_whitespace() || is_option_list_separator(ch) || matches!(ch, ':' | '：')
}

/// Return true when `input` begins with an ASCII clock time expression (`H:MM`, `HH:MM`,
/// `H:MM:SS`, or `HH:MM:SS`, e.g. `2:30`, `14:30`, `2:30pm`, `2:30:00`) so whitespace-separated
/// time notes do not split out option `2`, while digit-prefixed colon notes such as `2：3点发`
/// or `2:10分钟后` still split normally at the colon.
fn starts_with_ascii_time_token(input: &str) -> bool {
    let bytes = input.as_bytes();
    let hour_len = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if !(1..=2).contains(&hour_len) || bytes.get(hour_len) != Some(&b':') {
        return false;
    }
    let min_start = hour_len + 1;
    let min_len = bytes[min_start..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if min_len != 2 {
        return false;
    }
    let mut end = min_start + min_len;
    if bytes.get(end) == Some(&b':') {
        let sec_start = end + 1;
        let sec_len = bytes[sec_start..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if sec_len != 2 {
            return false;
        }
        end = sec_start + sec_len;
    }
    input[end..].chars().next().is_none_or(|ch| {
        !is_ascii_or_fullwidth_digit(ch)
            && !is_cjk_han(ch)
            && !is_japanese_kana_or_korean_hangul(ch)
    })
}

fn is_other_subcommand(head: &str) -> bool {
    head.eq_ignore_ascii_case("other") || head == "其他" || head == "其它"
}

fn has_digit_prefix_glued_to_cjk(token: &str) -> bool {
    let Some(first) = token.chars().next() else {
        return false;
    };
    if !is_ascii_or_fullwidth_digit(first) {
        return false;
    }
    let rest = token.trim_start_matches(is_ascii_or_fullwidth_digit);
    rest.chars()
        .next()
        .is_some_and(|ch| is_cjk_han(ch) || is_japanese_kana_or_korean_hangul(ch))
}

fn is_malformed_comma_tail_item(prompt: &BakaChoicePrompt, token: &str) -> bool {
    let Some(first) = token.chars().next() else {
        return true;
    };
    if is_ascii_or_fullwidth_digit(first) {
        return true;
    }
    let stripped = strip_trailing_sentence_punct(token);
    stripped != token
        && (is_pure_digit_selector(stripped)
            || match_explicit_option_token(prompt, stripped).is_some())
}

fn is_malformed_space_selector_token(prompt: &BakaChoicePrompt, token: &str) -> bool {
    if is_pure_digit_selector(token) || has_digit_prefix_glued_to_cjk(token) {
        return true;
    }
    let stripped = strip_trailing_sentence_punct(token);
    stripped != token
        && (is_pure_digit_selector(stripped)
            || match_explicit_option_token(prompt, stripped).is_some())
}

/// Strictly classify the body after `D<sequence>`:
/// - Explicit option number(s) (`1`, `1,2`, `1，2`, `1、2`, `1 2`) or explicit option `id`(s)
///   (checked BEFORE `other` / `其他` / `其它` so real option IDs are never shadowed),
///   optionally followed by a natural-language note when `allow_other` is true;
/// - Explicit `other <note>` / `其他 <note>` / `其它 <note>` subcommand when no option ID matches;
/// - Recognizable invalid/malformed selection syntax (e.g. `99`, `1 99`, `1 2` on single mode,
///   `1 2都要`, `1 99都要`, `1，，2`, `1、2。`, `1、２`, `1、2都要`) -> `InvalidSyntax`;
/// - Any other ordinary text (e.g. `"怎么画柱状图"`, `"其他人怎么看"`) -> `NotAChoiceReply` so
///   normal IM chat is never swallowed.
pub(in crate::owner) fn parse_baka_choice_im_selection(
    prompt: &BakaChoicePrompt,
    body: &str,
) -> BakaChoiceImSelection {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return BakaChoiceImSelection::NotAChoiceReply;
    }

    // 1. Match explicit option numbers / option IDs first so card-defined IDs such as
    //    `id: "其他"` or `id: "other"` are never shadowed by the free-text note command.
    let first_end = trimmed
        .find(is_option_token_delimiter)
        .unwrap_or(trimmed.len());
    let first_tok = &trimmed[..first_end];
    let first_opt = if first_tok.is_empty() {
        None
    } else {
        match_explicit_option_token(prompt, first_tok)
    };

    let Some(first_opt) = first_opt else {
        let head_split = trimmed
            .find(|ch: char| ch.is_whitespace() || ch == ':' || ch == '：')
            .unwrap_or(trimmed.len());
        let head = &trimmed[..head_split];
        let head_tail = trimmed[head_split..]
            .trim_start_matches(|ch: char| ch.is_whitespace() || ch == ':' || ch == '：')
            .trim();

        // 2. Explicit `other <note>` / `其他 <note>` / `其它 <note>` subcommand for note-only submissions.
        if is_other_subcommand(head) {
            if !prompt.allow_other
                || head_tail.is_empty()
                || head_tail.chars().count() > MAX_CHOICE_NOTE_CHARS
            {
                return BakaChoiceImSelection::InvalidSyntax;
            }
            return BakaChoiceImSelection::Valid {
                selected_option_ids: Vec::new(),
                note: Some(head_tail.to_owned()),
            };
        }

        if is_pure_digit_selector(first_tok)
            || is_pure_digit_selector(strip_trailing_sentence_punct(first_tok))
        {
            return BakaChoiceImSelection::InvalidSyntax;
        }
        return BakaChoiceImSelection::NotAChoiceReply;
    };

    let mut ids = vec![first_opt.id.clone()];
    let mut seen: HashSet<String> = HashSet::from([first_opt.id.clone()]);
    let mut rest = &trimmed[first_end..];

    // 3. Unified selection loop covering commas, Chinese commas/enumeration commas, and
    //    whitespace-separated option tokens across both `allow_other: true` and `false`,
    //    falling through to a trailing note only once clear natural-language text begins.
    loop {
        if rest.is_empty() {
            break;
        }
        let after_ws = rest.trim_start();
        let Some(next_ch) = after_ws.chars().next() else {
            rest = "";
            break;
        };

        // Explicit colon `:` / `：` begins the trailing note directly.
        if matches!(next_ch, ':' | '：') {
            rest = after_ws[next_ch.len_utf8()..].trim_start();
            break;
        }

        if is_option_list_separator(next_ch) {
            let sep = next_ch;
            let after_sep = after_ws[sep.len_utf8()..].trim_start();
            if after_sep.is_empty() {
                return BakaChoiceImSelection::InvalidSyntax;
            }
            let next_end = after_sep
                .find(is_option_token_delimiter)
                .unwrap_or(after_sep.len());
            let next_tok = &after_sep[..next_end];
            // Consecutive separators (e.g. "1,,2", "1，，2") are always invalid.
            if next_tok.is_empty() {
                return BakaChoiceImSelection::InvalidSyntax;
            }
            if let Some(next_opt) = match_explicit_option_token(prompt, next_tok) {
                if seen.insert(next_opt.id.clone()) {
                    ids.push(next_opt.id.clone());
                }
                rest = &after_sep[next_end..];
                continue;
            }
            // Enumeration comma `、` is strictly a list separator, never a note introducer.
            if sep == '、' || is_malformed_comma_tail_item(prompt, next_tok) {
                return BakaChoiceImSelection::InvalidSyntax;
            }
            // Clear non-digit-leading natural-language text after a comma (e.g. "1，下午三点后再发")
            // transitions cleanly to the trailing note.
            rest = after_sep;
            break;
        }

        // Whitespace-separated next token (e.g. "1 2", "1 2 优先跑", "1 99", "1 2:30 PM", "1 check metrics").
        if starts_with_ascii_time_token(after_ws) {
            rest = after_ws;
            break;
        }
        let next_end = after_ws
            .find(is_option_token_delimiter)
            .unwrap_or(after_ws.len());
        let next_tok = &after_ws[..next_end];
        if let Some(next_opt) = match_explicit_option_token(prompt, next_tok) {
            if seen.insert(next_opt.id.clone()) {
                ids.push(next_opt.id.clone());
            }
            rest = &after_ws[next_end..];
            continue;
        }
        if is_malformed_space_selector_token(prompt, next_tok) {
            return BakaChoiceImSelection::InvalidSyntax;
        }
        rest = after_ws;
        break;
    }

    if matches!(prompt.mode, BakaChoiceMode::Single) && ids.len() > 1 {
        return BakaChoiceImSelection::InvalidSyntax;
    }

    let tail = rest.trim();
    if tail.is_empty() {
        return BakaChoiceImSelection::Valid {
            selected_option_ids: ids,
            note: None,
        };
    }

    if !prompt.allow_other || tail.chars().count() > MAX_CHOICE_NOTE_CHARS {
        return BakaChoiceImSelection::InvalidSyntax;
    }
    BakaChoiceImSelection::Valid {
        selected_option_ids: ids,
        note: Some(tail.to_owned()),
    }
}

pub(in crate::owner) fn format_baka_choice_im_already_resolved(
    sequence: u64,
    prompt: &BakaChoicePrompt,
    resolution: &BakaChoiceResolution,
    explicit_language: Option<Language>,
) -> String {
    let lang = resolve_choice_plain_text_lang(explicit_language, prompt);
    if resolution.is_dismissed() {
        return match (lang, resolution.note.as_deref().map(str::trim)) {
            (ChoicePlainTextLang::Zh, Some(reason)) if !reason.is_empty() => {
                format!("选择项 D{sequence} 已关闭（{reason}）。")
            }
            (ChoicePlainTextLang::Zh, _) => format!("选择项 D{sequence} 已关闭。"),
            (ChoicePlainTextLang::En, Some(reason)) if !reason.is_empty() => {
                format!("Choice D{sequence} is closed ({reason}).")
            }
            (ChoicePlainTextLang::En, _) => format!("Choice D{sequence} is closed."),
        };
    }
    match lang {
        ChoicePlainTextLang::Zh => {
            let mut parts = Vec::new();
            if !resolution.selected_labels.is_empty() {
                parts.push(resolution.selected_labels.join("、"));
            }
            if let Some(note) = resolution.note.as_deref().map(str::trim)
                && !note.is_empty()
            {
                parts.push(format!("备注：{note}"));
            }
            if parts.is_empty() {
                format!("选择项 D{sequence} 已完成。")
            } else {
                format!("选择项 D{sequence} 已完成（{}）。", parts.join("；"))
            }
        }
        ChoicePlainTextLang::En => {
            let mut parts = Vec::new();
            if !resolution.selected_labels.is_empty() {
                parts.push(resolution.selected_labels.join(", "));
            }
            if let Some(note) = resolution.note.as_deref().map(str::trim)
                && !note.is_empty()
            {
                parts.push(format!("Note: {note}"));
            }
            if parts.is_empty() {
                format!("Choice D{sequence} is already resolved.")
            } else {
                format!(
                    "Choice D{sequence} is already resolved ({}).",
                    parts.join("; ")
                )
            }
        }
    }
}

pub(in crate::owner) fn format_open_choices(items: &[BakaOpenChoice]) -> String {
    let data = serde_json::to_string(items)
        .expect("choice cards serialize to JSON")
        .replace('<', "\\u003c");
    format!("<open_choices>\n{data}\n</open_choices>")
}

pub(in crate::owner) fn format_baka_choice_im_invalid(
    sequence: u64,
    prompt: &BakaChoicePrompt,
    explicit_language: Option<Language>,
) -> String {
    let lang = resolve_choice_plain_text_lang(explicit_language, prompt);
    let code = format!("D{sequence}");
    let range = if prompt.options.len() == 1 {
        "1".to_owned()
    } else {
        format!("1-{}", prompt.options.len())
    };
    let multi_sample = if prompt.options.len() >= 2 {
        "1,2"
    } else {
        "1"
    };
    match (lang, prompt.mode, prompt.allow_other) {
        (ChoicePlainTextLang::Zh, BakaChoiceMode::Single, false) => {
            format!("未识别到有效选项（{code}，可选 {range}）。请直接回复「{code} 1」。")
        }
        (ChoicePlainTextLang::Zh, BakaChoiceMode::Single, true) => {
            format!(
                "未识别到有效选项（{code}，可选 {range}）。请回复「{code} 1」、「{code} 1 备注」或「{code} 其他 内容」。"
            )
        }
        (ChoicePlainTextLang::Zh, BakaChoiceMode::Multi, false) => {
            format!(
                "未识别到有效选项（{code}，可选 {range}）。请直接回复「{code} {multi_sample}」。"
            )
        }
        (ChoicePlainTextLang::Zh, BakaChoiceMode::Multi, true) => {
            format!(
                "未识别到有效选项（{code}，可选 {range}）。请回复「{code} {multi_sample}」、「{code} {multi_sample} 备注」或「{code} 其他 内容」。"
            )
        }
        (ChoicePlainTextLang::En, BakaChoiceMode::Single, false) => {
            format!("Invalid choice for {code} ({range}). Reply \"{code} 1\" to choose.")
        }
        (ChoicePlainTextLang::En, BakaChoiceMode::Single, true) => {
            format!(
                "Invalid choice for {code} ({range}). Reply \"{code} 1\", \"{code} 1 note\", or \"{code} other your reply\"."
            )
        }
        (ChoicePlainTextLang::En, BakaChoiceMode::Multi, false) => {
            format!(
                "Invalid choice for {code} ({range}). Reply \"{code} {multi_sample}\" to choose."
            )
        }
        (ChoicePlainTextLang::En, BakaChoiceMode::Multi, true) => {
            format!(
                "Invalid choice for {code} ({range}). Reply \"{code} {multi_sample}\", \"{code} {multi_sample} note\", or \"{code} other your reply\"."
            )
        }
    }
}

pub(in crate::owner) fn format_baka_choice_im_submit_failed(
    sequence: u64,
    prompt: &BakaChoicePrompt,
    explicit_language: Option<Language>,
) -> String {
    match resolve_choice_plain_text_lang(explicit_language, prompt) {
        ChoicePlainTextLang::Zh => format!("暂时无法提交选择项 D{sequence}，请稍后再试。"),
        ChoicePlainTextLang::En => {
            format!("Could not submit choice D{sequence} right now. Try again.")
        }
    }
}

/// Per-(session, sequence) weak mutex map serializing concurrent choice submissions
/// without retaining entries once in-flight calls finish.
type BakaChoiceGuardMap = HashMap<(String, u64), StdWeak<tokio::sync::Mutex<()>>>;

#[derive(Default)]
pub(super) struct BakaChoiceLocks {
    guards: StdMutex<BakaChoiceGuardMap>,
}

impl BakaChoiceLocks {
    pub(super) async fn lock(
        &self,
        session: &str,
        sequence: u64,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let mutex = {
            let mut map = self.guards.lock().expect("baka choice locks");
            map.retain(|_, weak| weak.strong_count() > 0);
            let key = (session.to_owned(), sequence);
            if let Some(existing) = map.get(&key).and_then(StdWeak::upgrade) {
                existing
            } else {
                let created = Arc::new(tokio::sync::Mutex::new(()));
                map.insert(key, Arc::downgrade(&created));
                created
            }
        };
        mutex.lock_owned().await
    }

    pub(super) async fn lock_many(
        &self,
        session: &str,
        sequences: &[u64],
    ) -> Vec<tokio::sync::OwnedMutexGuard<()>> {
        let mut sorted: Vec<u64> = sequences.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mutexes: Vec<Arc<tokio::sync::Mutex<()>>> = {
            let mut map = self.guards.lock().expect("baka choice locks");
            map.retain(|_, weak| weak.strong_count() > 0);
            sorted
                .into_iter()
                .map(|sequence| {
                    let key = (session.to_owned(), sequence);
                    if let Some(existing) = map.get(&key).and_then(StdWeak::upgrade) {
                        existing
                    } else {
                        let created = Arc::new(tokio::sync::Mutex::new(()));
                        map.insert(key, Arc::downgrade(&created));
                        created
                    }
                })
                .collect()
        };
        let mut guards = Vec::with_capacity(mutexes.len());
        for mutex in mutexes {
            guards.push(mutex.lock_owned().await);
        }
        guards
    }
}

struct ValidatedChoiceSelection {
    selected_option_ids: Vec<String>,
    selected_labels: Vec<String>,
    note: Option<String>,
}

fn validate_choice_response(
    prompt: &BakaChoicePrompt,
    input: &BakaChoiceRespond,
) -> Result<ValidatedChoiceSelection, String> {
    if prompt.id != input.choice_id.trim() {
        return Err("baka_choice_id_mismatch".into());
    }

    let mut seen = HashSet::new();
    let mut selected_option_ids = Vec::new();
    let mut selected_labels = Vec::new();
    for raw_id in &input.selected_option_ids {
        let id = raw_id.trim();
        if id.is_empty() {
            return Err("baka_choice_option_invalid".into());
        }
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let option = prompt
            .options
            .iter()
            .find(|opt| opt.id == id)
            .ok_or_else(|| "baka_choice_option_invalid".to_owned())?;
        selected_option_ids.push(option.id.clone());
        selected_labels.push(option.label.clone());
    }

    if matches!(prompt.mode, BakaChoiceMode::Single) && selected_option_ids.len() > 1 {
        return Err("baka_choice_single_mode_violation".into());
    }

    let note = match input.note.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(value) => {
            if !prompt.allow_other {
                return Err("baka_choice_note_not_allowed".into());
            }
            if value.chars().count() > MAX_CHOICE_NOTE_CHARS {
                return Err("baka_choice_note_too_long".into());
            }
            Some(value.to_owned())
        }
    };

    if selected_option_ids.is_empty() && !(prompt.allow_other && note.is_some()) {
        return Err("baka_choice_selection_required".into());
    }

    Ok(ValidatedChoiceSelection {
        selected_option_ids,
        selected_labels,
        note,
    })
}

struct ChoiceMutationValue<T> {
    result: T,
    changed: Option<tokio::sync::watch::Sender<()>>,
}

impl<T: Serialize> Serialize for ChoiceMutationValue<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.result.serialize(serializer)
    }
}

/// Atomically enqueues the user's decision message (refreshing queue revision and active Run
/// head inside the transaction) and CAS-updates the target outbox message's `choices.resolution`
/// plus outbox head ring buffer in a single SQLite transaction.
struct CommitBakaChoice {
    voice: Option<(
        maka_agent_facts::durable::RunOwner,
        maka_agent_facts::durable::FactId,
    )>,
    baka: Arc<Baka>,
    writer: DataWriter,
    session: String,
    sequence: u64,
    choice_id: String,
    selected_option_ids: Vec<String>,
    selected_labels: Vec<String>,
    note: Option<String>,
    resolved_at: i64,
    expire_policy: BakaChoiceAutoExpire,
    message_id: String,
    send: Box<PreparedAgentSend>,
    guard: Arc<tokio::sync::OwnedMutexGuard<()>>,
}

fn read_required_in_tx<T: serde::de::DeserializeOwned>(
    storage: &maka_host_runtime::storage::Storage,
    db: &Connection,
    writer: &DataWriter,
    key: &str,
    missing_err: &str,
) -> Result<(u64, T), RootError> {
    let entry = storage
        .read_in_transaction(db, key, writer)?
        .ok_or_else(|| RootError::InvalidTransition(missing_err.into()))?;
    let value = entry
        .data
        .value()
        .ok_or_else(|| RootError::InvalidTransition(missing_err.into()))?;
    Ok((entry.revision, serde_json::from_value(value.clone())?))
}

#[allow(clippy::too_many_arguments)]
fn write_choice_outbox_in_tx(
    storage: &maka_host_runtime::storage::Storage,
    db: &Connection,
    writer: &DataWriter,
    session: &str,
    msg_key: String,
    msg_revision: u64,
    message: &BakaMessage,
    head_k: String,
    head_revision: u64,
    head: &Head,
    open_rev: Option<u64>,
    open_index: &OpenChoicesIndex,
) -> Result<Prepared<Vec<maka_plugin_core::storage::Record>>, RootError> {
    let writes = vec![
        Mutation {
            key: msg_key,
            expected_revision: Some(msg_revision),
            data: Data::Present(serde_json::to_value(message)?),
        },
        Mutation {
            key: head_k,
            expected_revision: Some(head_revision),
            data: Data::Present(serde_json::to_value(head)?),
        },
        Mutation {
            key: open_choices_key(session),
            expected_revision: open_rev,
            data: Data::Present(serde_json::to_value(open_index)?),
        },
    ];
    storage.prepare_statement(writes, writer)?.execute(db)
}

impl CommitBakaChoice {
    fn send_turn_id(&self) -> Option<String> {
        match &self.send.queue.command.edit {
            QueueEdit::Enqueue { request, .. } => Some(request.spec.turn_id.clone()),
            _ => None,
        }
    }
}

struct ChoiceRespondValue {
    result: BakaChoiceRespondResult,
    changed: Option<tokio::sync::watch::Sender<()>>,
    host_authority: Option<crate::owner::settings_tools::HostAuthorityCommit>,
}

impl Serialize for ChoiceRespondValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.result.serialize(serializer)
    }
}

impl Statement for CommitBakaChoice {
    type Value = ChoiceRespondValue;
    type Output = ();

    fn allows_optimistic_batch(&self) -> bool {
        false
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained = self.send.retain();
        retained.push(self.guard.clone());
        retained
    }

    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, RootError> {
        let msg_key = message_key(&self.session, self.sequence);
        let (msg_revision, mut message): (u64, BakaMessage) = read_required_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &msg_key,
            "baka_choice_not_found",
        )?;
        let Some(choices) = message.choices.as_mut() else {
            return Err(RootError::InvalidTransition("baka_choice_not_found".into()));
        };
        if choices.id != self.choice_id {
            return Err(RootError::InvalidTransition(
                "baka_choice_id_mismatch".into(),
            ));
        }
        if let Some((owner, id)) = &self.voice {
            maka_agent_state::Store::check_voice_choice_in_tx(
                db,
                owner,
                &self.session,
                *id,
                message.at,
            )?;
        }
        let head_k = head_key(&self.session);
        let (head_revision, mut head): (u64, Head) = read_required_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &head_k,
            "baka_outbox_head_missing",
        )?;
        if let Some(existing) = choices.resolution.clone() {
            let current_rev = head
                .choice_resolution
                .as_ref()
                .map(|update| update.revision);
            return Ok(Prepared {
                value: ChoiceRespondValue {
                    result: BakaChoiceRespondResult::AlreadyResolved {
                        sequence: self.sequence,
                        choice_id: choices.id.clone(),
                        resolution: existing,
                        choice_resolution_revision: current_rev,
                    },
                    changed: None,
                    host_authority: None,
                },
                changed: false,
                notification: Notification::NONE,
            });
        }

        let (open_rev, mut open_index) = read_open_choices_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &self.session,
            head.through,
        )?;
        if let Some(expired_reason) =
            is_baka_choice_expired(message.at, self.resolved_at, self.expire_policy)
                .then(|| format_baka_choice_expired_reason(self.expire_policy))
                .flatten()
        {
            let resolution = BakaChoiceResolution {
                utterance_id: None,
                selected_option_ids: Vec::new(),
                selected_labels: Vec::new(),
                note: Some(expired_reason),
                resolved_at: self.resolved_at,
                message_id: None,
                turn_id: None,
                dismissed_by: Some(BakaChoiceDismissActor::System),
            };
            choices.resolution = Some(resolution.clone());
            let next_revision = head.push_choice_resolution(
                self.sequence,
                message.turn_id.clone(),
                self.choice_id.clone(),
                resolution.clone(),
            );
            open_index
                .items
                .retain(|entry| entry.sequence != self.sequence);
            let outbox = write_choice_outbox_in_tx(
                &self.baka.storage,
                db,
                &self.writer,
                &self.session,
                msg_key,
                msg_revision,
                &message,
                head_k,
                head_revision,
                &head,
                open_rev,
                &open_index,
            )?;
            return Ok(Prepared {
                value: ChoiceRespondValue {
                    result: BakaChoiceRespondResult::AlreadyResolved {
                        sequence: self.sequence,
                        choice_id: self.choice_id.clone(),
                        resolution,
                        choice_resolution_revision: Some(next_revision),
                    },
                    changed: Some(self.baka.changed.clone()),
                    host_authority: None,
                },
                changed: outbox.changed,
                notification: outbox.notification,
            });
        }
        // Execute the user send inside the same transaction first, refreshing queue revision
        // and active Run head (falling back to Followup if the target Run stopped/completed).
        // If send fails (e.g. workspace changed), the transaction rolls back and the card stays open.
        let (queued, steered) = self.send.execute_for_baka_choice(db)?;

        // Always record stable `message_id`; record `turn_id` only when delivered as a
        // standalone Followup/new Turn (never a nonexistent turn_id when steered into a live Run).
        let resolution = BakaChoiceResolution {
            utterance_id: self.voice.as_ref().map(|(_, id)| *id),
            selected_option_ids: self.selected_option_ids.clone(),
            selected_labels: self.selected_labels.clone(),
            note: self.note.clone(),
            resolved_at: self.resolved_at,
            message_id: Some(self.message_id.clone()),
            turn_id: if steered { None } else { self.send_turn_id() },
            dismissed_by: None,
        };
        choices.resolution = Some(resolution.clone());
        let next_revision = head.push_choice_resolution(
            self.sequence,
            message.turn_id.clone(),
            self.choice_id.clone(),
            resolution.clone(),
        );
        open_index
            .items
            .retain(|entry| entry.sequence != self.sequence);
        let outbox = write_choice_outbox_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &self.session,
            msg_key,
            msg_revision,
            &message,
            head_k,
            head_revision,
            &head,
            open_rev,
            &open_index,
        )?;

        Ok(Prepared {
            value: ChoiceRespondValue {
                result: BakaChoiceRespondResult::Resolved {
                    sequence: self.sequence,
                    choice_id: self.choice_id.clone(),
                    resolution,
                    message_id: self.message_id.clone(),
                    choice_resolution_revision: next_revision,
                },
                changed: Some(self.baka.changed.clone()),
                host_authority: self.send.host_authority.clone(),
            },
            changed: queued.changed || outbox.changed,
            notification: queued.notification.combine(outbox.notification),
        })
    }

    fn committed(value: Self::Value) {
        if let Some(authority) = value.host_authority {
            authority.apply();
        }
        if let Some(tx) = value.changed {
            tx.send_replace(());
        }
    }

    fn isolated_rejection(error: &RootError) -> bool {
        PreparedAgentSend::isolated_rejection(error)
            || matches!(
                error.underlying(),
                RootError::InvalidTransition(_) | RootError::RevisionConflict { .. }
            )
    }
}

impl Owner {
    /// Atomically resolve a Baka inline choice card and enqueue the corresponding
    /// user decision message into the Baka session.
    pub async fn respond_baka_choice(
        self: &Arc<Self>,
        input: BakaChoiceRespond,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
        caller: Option<&maka_host_runtime::application::Caller>,
    ) -> Result<NativeMutation<BakaChoiceRespondResult>, String> {
        if !self.settings.baka {
            return Err("baka_session_unavailable".into());
        }
        self.baka.load().await.map_err(|error| error.to_string())?;
        if !self.owns(&input.session_id) || !self.baka.is(&input.session_id) {
            return Err("baka_session_unavailable".into());
        }

        let guard = Arc::new(
            self.baka
                .choice_locks
                .lock(&input.session_id, input.sequence)
                .await,
        );

        let message = self
            .baka
            .outbox_message(&input.session_id, input.sequence)
            .await?
            .ok_or_else(|| "baka_choice_not_found".to_owned())?;
        let prompt = message
            .choices
            .as_ref()
            .ok_or_else(|| "baka_choice_not_found".to_owned())?;

        if prompt.id != input.choice_id.trim() {
            return Err("baka_choice_id_mismatch".into());
        }

        if parent.identity.agent().is_some() && input.utterance_id.is_none() {
            return Err("baka_choice_user_evidence_required".into());
        }
        if let Some(existing) = prompt.resolution.clone() {
            let current_rev = self
                .baka
                .read::<Head>(&head_key(&input.session_id))
                .await
                .map_err(|error| error.to_string())?
                .1
                .and_then(|head| head.choice_resolution)
                .map(|update| update.revision);
            return Ok(NativeMutation::Returned(
                BakaChoiceRespondResult::AlreadyResolved {
                    sequence: input.sequence,
                    choice_id: prompt.id.clone(),
                    resolution: existing,
                    choice_resolution_revision: current_rev,
                },
            ));
        }

        let expire_policy = self.baka_choice_auto_expire_policy().await?;
        let now_ms = i64::try_from(now()).map_err(|_| "agent_clock_invalid")?;
        if let Some(expired_reason) = is_baka_choice_expired(message.at, now_ms, expire_policy)
            .then(|| format_baka_choice_expired_reason(expire_policy))
            .flatten()
        {
            self.baka
                .open_choices(&input.session_id)
                .await
                .map_err(|error| error.to_string())?;
            let baka = self.baka.clone();
            let session = input.session_id;
            let sequence = input.sequence;
            let choice_id = prompt.id.clone();
            let change = self
                .message_writer(parent)?
                .prepare_result(move |writer| {
                    Ok(RespondExpiredBakaChoice {
                        inner: DismissBakaChoice {
                            baka,
                            writer,
                            session,
                            sequence,
                            choice_id,
                            actor: BakaChoiceDismissActor::System,
                            reason: Some(expired_reason),
                            resolved_at: now_ms,
                            guard,
                        },
                    })
                })
                .map_err(|error| error.to_string())?;
            return Ok(NativeMutation::Computed { change });
        }

        self.baka
            .open_choices(&input.session_id)
            .await
            .map_err(|error| error.to_string())?;
        let validated = validate_choice_response(prompt, &input)?;
        let message_text = format_baka_choice_user_message(
            input.sequence,
            prompt,
            &validated.selected_option_ids,
            &validated.selected_labels,
            validated.note.as_deref(),
        );
        let display_text = format_baka_choice_display_text(
            prompt,
            &validated.selected_option_ids,
            &validated.selected_labels,
            validated.note.as_deref(),
        );
        let quote_text: String = prompt.prompt.chars().take(240).collect();
        let quote = QuoteRef {
            transcript: None,
            source_message_id: Some(format!("baka/{}", message.sequence)),
            text: quote_text,
            label: Some("Maka".to_owned()),
            source_turn_id: message.turn_id.clone(),
            source_snapshot: None,
            source: None,
            note: None,
            is_reply: false,
        };

        let send_input = Send {
            session_id: input.session_id.clone(),
            message: message_text,
            quotes: vec![quote],
            stage_context: None,
            backend: None,
            attachments: Vec::new(),
            delivery: Some(SendDelivery::Steer),
            expected_run_id: None,
            on_complete: None,
            mentions: Vec::new(),
            reply_to: None,
        };

        let send_key = self.send_key(operation, &input.session_id);
        match self
            .prepare_user_send_with_display_text(
                send_input,
                display_text,
                &send_key,
                operation,
                parent,
                caller,
            )
            .await?
        {
            PreparedSend::Returned(SendResult::Rejected { reason, .. }) => Ok(
                NativeMutation::Returned(BakaChoiceRespondResult::Rejected { reason }),
            ),
            PreparedSend::Returned(_) => Err("baka_choice_send_unexpected".into()),
            PreparedSend::Ready { value, statement } => {
                let resolved_at = i64::try_from(now()).map_err(|_| "agent_clock_invalid")?;
                let baka = self.baka.clone();
                let session = input.session_id;
                let sequence = input.sequence;
                let choice_id = prompt.id.clone();
                let message_id = value.message_id;
                let voice = input.utterance_id.map(|id| (self.run_owner(), id));
                let change = self
                    .message_writer(parent)?
                    .prepare_result(move |writer| {
                        Ok(CommitBakaChoice {
                            voice,
                            baka,
                            writer,
                            session,
                            sequence,
                            choice_id,
                            selected_option_ids: validated.selected_option_ids,
                            selected_labels: validated.selected_labels,
                            note: validated.note,
                            resolved_at,
                            expire_policy,
                            message_id,
                            send: statement,
                            guard,
                        })
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
        }
    }

    /// Close an open Baka choice card on behalf of the user without waking the Baka.
    pub async fn dismiss_baka_choice(
        self: &Arc<Self>,
        input: BakaChoiceDismiss,
        parent: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<BakaChoiceDismissResult>, String> {
        if !self.settings.baka {
            return Err("baka_session_unavailable".into());
        }
        self.baka.load().await.map_err(|error| error.to_string())?;
        if !self.owns(&input.session_id) || !self.baka.is(&input.session_id) {
            return Err("baka_session_unavailable".into());
        }
        let reason = validate_dismiss_reason(input.reason.as_deref())?;
        let guard = Arc::new(
            self.baka
                .choice_locks
                .lock(&input.session_id, input.sequence)
                .await,
        );
        self.baka
            .open_choices(&input.session_id)
            .await
            .map_err(|error| error.to_string())?;
        let resolved_at = i64::try_from(now()).map_err(|_| "agent_clock_invalid")?;
        let baka = self.baka.clone();
        let session = input.session_id;
        let sequence = input.sequence;
        let choice_id = input.choice_id.trim().to_owned();
        let change = self
            .message_writer(parent)?
            .prepare_result(move |writer| {
                Ok(DismissBakaChoice {
                    baka,
                    writer,
                    session,
                    sequence,
                    choice_id,
                    actor: BakaChoiceDismissActor::User,
                    reason,
                    resolved_at,
                    guard,
                })
            })
            .map_err(|error| error.to_string())?;
        Ok(NativeMutation::Computed { change })
    }
}

/// Single-transaction dismiss statement shared by User RPC (`dismissBakaChoice`) and Baka tool
/// (`DismissChoice`), returning `BakaChoiceDismissResult` directly.
struct RespondExpiredBakaChoice {
    inner: DismissBakaChoice,
}

impl Statement for RespondExpiredBakaChoice {
    type Value = ChoiceMutationValue<BakaChoiceRespondResult>;
    type Output = ();

    fn allows_optimistic_batch(&self) -> bool {
        self.inner.allows_optimistic_batch()
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        self.inner.retain()
    }

    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, RootError> {
        let prepared = self.inner.execute(db)?;
        let result = match prepared.value.result {
            BakaChoiceDismissResult::Dismissed {
                sequence,
                choice_id,
                resolution,
                choice_resolution_revision,
            } => BakaChoiceRespondResult::AlreadyResolved {
                sequence,
                choice_id,
                resolution,
                choice_resolution_revision: Some(choice_resolution_revision),
            },
            BakaChoiceDismissResult::AlreadyResolved {
                sequence,
                choice_id,
                resolution,
                choice_resolution_revision,
            } => BakaChoiceRespondResult::AlreadyResolved {
                sequence,
                choice_id,
                resolution,
                choice_resolution_revision,
            },
        };
        Ok(Prepared {
            value: ChoiceMutationValue {
                result,
                changed: prepared.value.changed,
            },
            changed: prepared.changed,
            notification: prepared.notification,
        })
    }

    fn committed(value: Self::Value) {
        if let Some(tx) = value.changed {
            tx.send_replace(());
        }
    }

    fn isolated_rejection(error: &RootError) -> bool {
        DismissBakaChoice::isolated_rejection(error)
    }
}

struct DismissBakaChoice {
    baka: Arc<Baka>,
    writer: DataWriter,
    session: String,
    sequence: u64,
    choice_id: String,
    actor: BakaChoiceDismissActor,
    reason: Option<String>,
    resolved_at: i64,
    guard: Arc<tokio::sync::OwnedMutexGuard<()>>,
}

impl Statement for DismissBakaChoice {
    type Value = ChoiceMutationValue<BakaChoiceDismissResult>;
    type Output = BakaChoiceDismissResult;

    fn allows_optimistic_batch(&self) -> bool {
        false
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        vec![self.guard.clone()]
    }

    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, RootError> {
        let msg_key = message_key(&self.session, self.sequence);
        let (msg_revision, mut message): (u64, BakaMessage) = read_required_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &msg_key,
            "baka_choice_not_found",
        )?;
        let Some(choices) = message.choices.as_mut() else {
            return Err(RootError::InvalidTransition("baka_choice_not_found".into()));
        };
        if choices.id != self.choice_id {
            return Err(RootError::InvalidTransition(
                "baka_choice_id_mismatch".into(),
            ));
        }
        let head_k = head_key(&self.session);
        let (head_revision, mut head): (u64, Head) = read_required_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &head_k,
            "baka_outbox_head_missing",
        )?;
        if let Some(existing) = choices.resolution.clone() {
            let current_rev = head.choice_resolution.as_ref().map(|u| u.revision);
            return Ok(Prepared {
                value: ChoiceMutationValue {
                    result: BakaChoiceDismissResult::AlreadyResolved {
                        sequence: self.sequence,
                        choice_id: choices.id.clone(),
                        resolution: existing,
                        choice_resolution_revision: current_rev,
                    },
                    changed: None,
                },
                changed: false,
                notification: Notification::NONE,
            });
        }
        let (open_rev, mut open_index) = read_open_choices_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &self.session,
            head.through,
        )?;
        let resolution = BakaChoiceResolution {
            utterance_id: None,
            selected_option_ids: Vec::new(),
            selected_labels: Vec::new(),
            note: self.reason.clone(),
            resolved_at: self.resolved_at,
            message_id: None,
            turn_id: None,
            dismissed_by: Some(self.actor),
        };
        choices.resolution = Some(resolution.clone());
        let next_revision = head.push_choice_resolution(
            self.sequence,
            message.turn_id.clone(),
            self.choice_id.clone(),
            resolution.clone(),
        );
        open_index
            .items
            .retain(|entry| entry.sequence != self.sequence);
        let outbox = write_choice_outbox_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &self.session,
            msg_key,
            msg_revision,
            &message,
            head_k,
            head_revision,
            &head,
            open_rev,
            &open_index,
        )?;
        Ok(Prepared {
            value: ChoiceMutationValue {
                result: BakaChoiceDismissResult::Dismissed {
                    sequence: self.sequence,
                    choice_id: self.choice_id.clone(),
                    resolution,
                    choice_resolution_revision: next_revision,
                },
                changed: Some(self.baka.changed.clone()),
            },
            changed: outbox.changed,
            notification: outbox.notification,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        if let Some(tx) = value.changed {
            tx.send_replace(());
        }
        value.result
    }

    fn isolated_rejection(error: &RootError) -> bool {
        matches!(
            error.underlying(),
            RootError::InvalidTransition(_) | RootError::RevisionConflict { .. }
        )
    }
}

impl Baka {
    pub(super) async fn dismiss_open_choice_by_id(
        self: &Arc<Self>,
        writer: DataWriter,
        session: &str,
        choice_id: &str,
        reason: Option<String>,
        dismissed_at: u64,
    ) -> Result<Option<BakaChoiceDismissResult>, ToolError> {
        let open = self.open_choices(session).await.map_err(storage)?;
        let matches: Vec<u64> = open
            .iter()
            .filter(|item| item.choices.id == choice_id && item.choices.is_open())
            .map(|item| item.sequence)
            .collect();
        if matches.len() > 1 {
            let seqs = matches
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(ToolError::Failed(format!(
                "Multiple open choice cards share id '{choice_id}' (sequences: {seqs})."
            )));
        }
        let Some(&sequence) = matches.first() else {
            return Ok(None);
        };
        let guard = Arc::new(self.choice_locks.lock(session, sequence).await);
        let resolved_at = i64::try_from(dismissed_at)
            .map_err(|_| ToolError::Failed("agent_clock_invalid".into()))?;
        let result = writer
            .write(DismissBakaChoice {
                baka: self.clone(),
                writer: writer.clone(),
                session: session.to_owned(),
                sequence,
                choice_id: choice_id.to_owned(),
                actor: BakaChoiceDismissActor::Baka,
                reason,
                resolved_at,
                guard,
            })
            .await
            .map_err(|error| append_root_error(&error))?;
        Ok(Some(result))
    }

    pub(in crate::owner) async fn sweep_expired_choices_for_session(
        self: &Arc<Self>,
        writer: DataWriter,
        session: &str,
        policy: BakaChoiceAutoExpire,
        now_ms: i64,
    ) -> Result<usize, StoreError> {
        let Some(reason) = format_baka_choice_expired_reason(policy) else {
            return Ok(0);
        };
        let open = self.open_choices(session).await?;
        let mut expired: Vec<(u64, String)> = open
            .into_iter()
            .filter(|item| {
                item.choices.is_open() && is_baka_choice_expired(item.at, now_ms, policy)
            })
            .map(|item| (item.sequence, item.choices.id))
            .collect();
        if expired.is_empty() {
            return Ok(0);
        }
        expired.sort_unstable_by_key(|(seq, _)| *seq);
        let mut dismissed = 0usize;
        for (chunk_idx, chunk) in expired.chunks(BAKA_CHOICE_EXPIRY_BATCH_SIZE).enumerate() {
            if chunk_idx > 0 {
                tokio::task::yield_now().await;
            }
            let sequences: Vec<u64> = chunk.iter().map(|(seq, _)| *seq).collect();
            for attempt in 0..BAKA_CHOICE_EXPIRY_RETRY_LIMIT {
                let guards = Arc::new(self.choice_locks.lock_many(session, &sequences).await);
                match writer
                    .write(DismissExpiredBakaChoicesBatch {
                        baka: self.clone(),
                        writer: writer.clone(),
                        session: session.to_owned(),
                        targets: chunk.to_vec(),
                        policy,
                        reason: reason.clone(),
                        resolved_at: now_ms,
                        guards,
                    })
                    .await
                {
                    Ok(count) => {
                        dismissed += count;
                        break;
                    }
                    Err(error)
                        if matches!(error.underlying(), RootError::RevisionConflict { .. })
                            && attempt + 1 < BAKA_CHOICE_EXPIRY_RETRY_LIMIT =>
                    {
                        continue;
                    }
                    Err(error) => return Err(StoreError::Unavailable(error.to_string())),
                }
            }
        }
        Ok(dismissed)
    }
}

struct DismissExpiredBakaChoicesBatch {
    baka: Arc<Baka>,
    writer: DataWriter,
    session: String,
    targets: Vec<(u64, String)>,
    policy: BakaChoiceAutoExpire,
    reason: String,
    resolved_at: i64,
    guards: Arc<Vec<tokio::sync::OwnedMutexGuard<()>>>,
}

impl Statement for DismissExpiredBakaChoicesBatch {
    type Value = ChoiceMutationValue<usize>;
    type Output = usize;

    fn allows_optimistic_batch(&self) -> bool {
        false
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        vec![self.guards.clone()]
    }

    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, RootError> {
        let head_k = head_key(&self.session);
        let Some(head_entry) = self
            .baka
            .storage
            .read_in_transaction(db, &head_k, &self.writer)?
        else {
            return Ok(Prepared {
                value: ChoiceMutationValue {
                    result: 0,
                    changed: None,
                },
                changed: false,
                notification: Notification::NONE,
            });
        };
        let Some(head_value) = head_entry.data.value() else {
            return Ok(Prepared {
                value: ChoiceMutationValue {
                    result: 0,
                    changed: None,
                },
                changed: false,
                notification: Notification::NONE,
            });
        };
        let head_revision = head_entry.revision;
        let mut head: Head = serde_json::from_value(head_value.clone())?;
        let (open_rev, mut open_index) = read_open_choices_in_tx(
            &self.baka.storage,
            db,
            &self.writer,
            &self.session,
            head.through,
        )?;

        let mut writes = Vec::with_capacity(self.targets.len() + 2);
        let mut settled_sequences = HashSet::with_capacity(self.targets.len());

        for (sequence, choice_id) in &self.targets {
            let msg_key = message_key(&self.session, *sequence);
            let Some(msg_entry) =
                self.baka
                    .storage
                    .read_in_transaction(db, &msg_key, &self.writer)?
            else {
                continue;
            };
            let Some(msg_value) = msg_entry.data.value() else {
                continue;
            };
            let mut message: BakaMessage = serde_json::from_value(msg_value.clone())?;
            let Some(choices) = message.choices.as_mut() else {
                continue;
            };
            if choices.id != *choice_id || choices.resolution.is_some() {
                continue;
            }
            if !is_baka_choice_expired(message.at, self.resolved_at, self.policy) {
                continue;
            }
            let resolution = BakaChoiceResolution {
                utterance_id: None,
                selected_option_ids: Vec::new(),
                selected_labels: Vec::new(),
                note: Some(self.reason.clone()),
                resolved_at: self.resolved_at,
                message_id: None,
                turn_id: None,
                dismissed_by: Some(BakaChoiceDismissActor::System),
            };
            choices.resolution = Some(resolution.clone());
            head.push_choice_resolution(
                *sequence,
                message.turn_id.clone(),
                choice_id.clone(),
                resolution,
            );
            settled_sequences.insert(*sequence);
            writes.push(Mutation {
                key: msg_key,
                expected_revision: Some(msg_entry.revision),
                data: Data::Present(serde_json::to_value(&message)?),
            });
        }

        if settled_sequences.is_empty() {
            return Ok(Prepared {
                value: ChoiceMutationValue {
                    result: 0,
                    changed: None,
                },
                changed: false,
                notification: Notification::NONE,
            });
        }

        open_index
            .items
            .retain(|entry| !settled_sequences.contains(&entry.sequence));
        writes.push(Mutation {
            key: head_k,
            expected_revision: Some(head_revision),
            data: Data::Present(serde_json::to_value(&head)?),
        });
        writes.push(Mutation {
            key: open_choices_key(&self.session),
            expected_revision: open_rev,
            data: Data::Present(serde_json::to_value(&open_index)?),
        });
        let outbox = self
            .baka
            .storage
            .prepare_statement(writes, &self.writer)?
            .execute(db)?;
        Ok(Prepared {
            value: ChoiceMutationValue {
                result: settled_sequences.len(),
                changed: Some(self.baka.changed.clone()),
            },
            changed: outbox.changed,
            notification: outbox.notification,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        if let Some(tx) = value.changed {
            tx.send_replace(());
        }
        value.result
    }

    fn isolated_rejection(error: &RootError) -> bool {
        matches!(
            error.underlying(),
            RootError::InvalidTransition(_) | RootError::RevisionConflict { .. }
        )
    }
}

pub(super) const BAKA_CHOICE_EXPIRY_BATCH_SIZE: usize = 64;
const BAKA_CHOICE_EXPIRY_MIN_SLEEP: std::time::Duration = std::time::Duration::from_secs(1);
const BAKA_CHOICE_EXPIRY_MAX_SLEEP: std::time::Duration = std::time::Duration::from_secs(15 * 60);
const BAKA_CHOICE_EXPIRY_ERROR_RETRY: std::time::Duration = std::time::Duration::from_secs(30);
const BAKA_CHOICE_EXPIRY_RETRY_LIMIT: usize = 3;

pub(in crate::owner) fn is_baka_choice_expired(
    created_at_ms: i64,
    now_ms: i64,
    policy: BakaChoiceAutoExpire,
) -> bool {
    let Some(ttl_ms) = policy.ttl_ms() else {
        return false;
    };
    now_ms.saturating_sub(created_at_ms) >= ttl_ms
}

pub(in crate::owner) fn format_baka_choice_expired_reason(
    policy: BakaChoiceAutoExpire,
) -> Option<String> {
    policy.ttl_ms()?;
    Some(format!("Expired after {}", policy.label()))
}

pub(in crate::owner) fn next_baka_choice_expiry_delay(
    open_choices: &[BakaOpenChoice],
    now_ms: i64,
    policy: BakaChoiceAutoExpire,
) -> Option<std::time::Duration> {
    let ttl_ms = policy.ttl_ms()?;
    let earliest_remaining_ms = open_choices
        .iter()
        .filter(|item| item.choices.is_open())
        .map(|item| item.at.saturating_add(ttl_ms).saturating_sub(now_ms))
        .min()?;
    let clamped_ms = earliest_remaining_ms.max(0) as u64;
    Some(
        std::time::Duration::from_millis(clamped_ms)
            .clamp(BAKA_CHOICE_EXPIRY_MIN_SLEEP, BAKA_CHOICE_EXPIRY_MAX_SLEEP),
    )
}

impl Owner {
    pub(in crate::owner) async fn baka_choice_auto_expire_policy(
        &self,
    ) -> Result<BakaChoiceAutoExpire, String> {
        self.configuration
            .runtime_policy()
            .await
            .map(|snapshot| snapshot.policy.baka_choice_auto_expire)
            .map_err(|error| error.to_string())
    }

    pub(in crate::owner) async fn sweep_expired_baka_choices_for_session(
        &self,
        session: &str,
    ) -> Result<usize, String> {
        let now_ms = i64::try_from(now()).map_err(|_| "agent_clock_invalid".to_owned())?;
        self.sweep_expired_baka_choices_at(session, now_ms).await
    }

    pub(in crate::owner) async fn sweep_expired_baka_choices_at(
        &self,
        session: &str,
        now_ms: i64,
    ) -> Result<usize, String> {
        if !self.settings.baka || self.store.checkpoint_execution().is_some() {
            return Ok(0);
        }
        let policy = self.baka_choice_auto_expire_policy().await?;
        if policy.ttl_ms().is_none() {
            return Ok(0);
        }
        let open = self
            .baka
            .open_choices(session)
            .await
            .map_err(|error| error.to_string())?;
        if !open
            .iter()
            .any(|item| item.choices.is_open() && is_baka_choice_expired(item.at, now_ms, policy))
        {
            return Ok(0);
        }
        let writer = self
            .store
            .data_writer()
            .map_err(|error| error.to_string())?;
        self.baka
            .sweep_expired_choices_for_session(writer, session, policy, now_ms)
            .await
            .map_err(|error| error.to_string())
    }

    pub(in crate::owner) async fn open_baka_choices(
        &self,
        session: &str,
    ) -> Result<Vec<BakaOpenChoice>, String> {
        let _ = self.sweep_expired_baka_choices_for_session(session).await?;
        self.baka
            .open_choices(session)
            .await
            .map_err(|error| error.to_string())
    }

    pub(in crate::owner) fn start_baka_choice_expiry(self: &Arc<Self>) {
        if !self.settings.baka {
            return;
        }
        let owner = self.clone();
        self.background(move |stop| async move {
            let mut policy_changes = owner.configuration.subscribe_runtime_policy();
            let mut baka_changes = owner.baka_changes();
            let mut previous_error: Option<String> = None;
            loop {
                policy_changes.borrow_and_update();
                baka_changes.borrow_and_update();
                if stop.is_cancelled() {
                    return;
                }
                let Some(producer) = owner.producer().await else {
                    return;
                };
                let pass = async {
                    let policy = owner.baka_choice_auto_expire_policy().await?;
                    if policy.ttl_ms().is_none() {
                        return Ok::<Option<std::time::Duration>, String>(None);
                    }
                    owner.baka.load().await.map_err(|error| error.to_string())?;
                    let Some(session) = owner.baka.session() else {
                        return Ok(None);
                    };
                    let now_ms =
                        i64::try_from(now()).map_err(|_| "agent_clock_invalid".to_owned())?;
                    let _ = owner
                        .sweep_expired_baka_choices_at(&session, now_ms)
                        .await?;
                    let remaining = owner
                        .baka
                        .open_choices(&session)
                        .await
                        .map_err(|error| error.to_string())?;
                    Ok(next_baka_choice_expiry_delay(&remaining, now_ms, policy))
                }
                .await;
                drop(producer);
                let next_sleep = match pass {
                    Ok(delay) => {
                        previous_error = None;
                        delay
                    }
                    Err(error) => {
                        if previous_error.as_ref() != Some(&error) && !stop.is_cancelled() {
                            tracing::warn!(
                                stage = "baka_choice_expiry",
                                cause = %error,
                                "Baka choice auto-expiry sweep failed"
                            );
                        }
                        previous_error = Some(error);
                        Some(BAKA_CHOICE_EXPIRY_ERROR_RETRY)
                    }
                };
                match next_sleep {
                    Some(delay) => {
                        tokio::select! {
                            () = stop.cancelled() => return,
                            () = tokio::time::sleep(delay) => {},
                            result = policy_changes.changed() => if result.is_err() { return; },
                            result = baka_changes.changed() => if result.is_err() { return; },
                        }
                    }
                    None => {
                        tokio::select! {
                            () = stop.cancelled() => return,
                            result = policy_changes.changed() => if result.is_err() { return; },
                            result = baka_changes.changed() => if result.is_err() { return; },
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_choice_input() -> SendUserChoiceInput {
        SendUserChoiceInput {
            id: None,
            prompt: "Deploy to production?".into(),
            mode: BakaChoiceMode::Single,
            options: vec![
                SendUserChoiceOptionInput {
                    id: "staging".into(),
                    label: "Staging first".into(),
                    description: Some("Verify migration on staging".into()),
                },
                SendUserChoiceOptionInput {
                    id: "prod".into(),
                    label: "Direct to production".into(),
                    description: None,
                },
            ],
            allow_other: true,
        }
    }

    #[test]
    fn choice_input_validation_enforces_bounds_and_uniqueness() {
        let normalized = validate_and_normalize_choice(&sample_choice_input()).expect("valid");
        let prompt = normalized.into_prompt(12);
        assert_eq!(prompt.id, "D12");
        assert_eq!(prompt.options.len(), 2);

        let mut custom_id = sample_choice_input();
        custom_id.id = Some("deploy_01".into());
        assert_eq!(
            validate_and_normalize_choice(&custom_id)
                .expect("valid id")
                .into_prompt(99)
                .id,
            "deploy_01"
        );

        let mut bad_id = sample_choice_input();
        bad_id.id = Some("bad id!".into());
        assert!(validate_and_normalize_choice(&bad_id).is_err());

        let mut empty_prompt = sample_choice_input();
        empty_prompt.prompt = "   ".into();
        assert!(validate_and_normalize_choice(&empty_prompt).is_err());

        let mut long_prompt = sample_choice_input();
        long_prompt.prompt = "a".repeat(MAX_CHOICE_PROMPT_CHARS + 1);
        assert!(validate_and_normalize_choice(&long_prompt).is_err());

        let mut single_action = sample_choice_input();
        single_action.options.truncate(1);
        assert_eq!(
            validate_and_normalize_choice(&single_action)
                .expect("1 option is valid")
                .options
                .len(),
            1
        );

        let mut too_few = sample_choice_input();
        too_few.options.clear();
        assert!(validate_and_normalize_choice(&too_few).is_err());

        let mut too_many = sample_choice_input();
        too_many.options = (0..9)
            .map(|i| SendUserChoiceOptionInput {
                id: format!("o{i}"),
                label: format!("Option {i}"),
                description: None,
            })
            .collect();
        assert!(validate_and_normalize_choice(&too_many).is_err());

        let mut duplicate = sample_choice_input();
        duplicate.options[1].id = "staging".into();
        assert!(validate_and_normalize_choice(&duplicate).is_err());

        // Embedded newlines and extra whitespace are collapsed into clean single lines
        let mut multiline = sample_choice_input();
        multiline.prompt = "Deploy\n  to\r\nproduction?".into();
        multiline.options[0].label = "Staging\nfirst".into();
        multiline.options[0].description = Some("Verify\r\nmigration\tfirst".into());
        let normalized_ml = validate_and_normalize_choice(&multiline)
            .expect("multiline collapsed")
            .into_prompt(3);
        assert_eq!(normalized_ml.prompt, "Deploy to production?");
        assert_eq!(normalized_ml.options[0].label, "Staging first");
        assert_eq!(
            normalized_ml.options[0].description.as_deref(),
            Some("Verify migration first")
        );
        let rendered = format_baka_choice_prompt_plain_text(3, &normalized_ml, None);
        assert_eq!(rendered.lines().count(), 7, "{rendered}");
    }

    #[test]
    fn choice_response_validation_rejects_invalid_options_and_enforces_mode() {
        let single_prompt = validate_and_normalize_choice(&sample_choice_input())
            .unwrap()
            .into_prompt(4);
        let mk_req = |ids: &[&str], note: Option<&str>| BakaChoiceRespond {
            utterance_id: None,
            session_id: "baka".into(),
            sequence: 4,
            choice_id: "D4".into(),
            selected_option_ids: ids.iter().map(|s| (*s).to_owned()).collect(),
            note: note.map(str::to_owned),
        };

        assert_eq!(
            validate_choice_response(&single_prompt, &mk_req(&["missing"], None))
                .err()
                .as_deref(),
            Some("baka_choice_option_invalid")
        );
        assert_eq!(
            validate_choice_response(&single_prompt, &mk_req(&["staging", "prod"], None))
                .err()
                .as_deref(),
            Some("baka_choice_single_mode_violation")
        );
        let dedup =
            validate_choice_response(&single_prompt, &mk_req(&["staging", "staging"], None))
                .expect("dedup ok");
        assert_eq!(dedup.selected_option_ids, vec!["staging"]);
        let note_only =
            validate_choice_response(&single_prompt, &mk_req(&[], Some("  Wait until Friday  ")))
                .expect("note only ok");
        assert!(note_only.selected_option_ids.is_empty());
        assert_eq!(note_only.note.as_deref(), Some("Wait until Friday"));
        assert_eq!(
            validate_choice_response(&single_prompt, &mk_req(&[], Some("   ")))
                .err()
                .as_deref(),
            Some("baka_choice_selection_required")
        );

        let mut multi_in = sample_choice_input();
        multi_in.mode = BakaChoiceMode::Multi;
        multi_in.allow_other = false;
        let multi_prompt = validate_and_normalize_choice(&multi_in)
            .unwrap()
            .into_prompt(4);
        let multi_ok = validate_choice_response(&multi_prompt, &mk_req(&["staging", "prod"], None))
            .expect("multi ok");
        assert_eq!(multi_ok.selected_option_ids, vec!["staging", "prod"]);
        assert_eq!(
            validate_choice_response(&multi_prompt, &mk_req(&["staging"], Some("extra")))
                .err()
                .as_deref(),
            Some("baka_choice_note_not_allowed")
        );
    }

    #[test]
    fn plain_text_fallback_hides_internal_slug_localizes_and_renders_resolved_summaries() {
        let mut single_in = sample_choice_input();
        single_in.id = Some("wechat_preview_1230".into());
        let single = validate_and_normalize_choice(&single_in)
            .unwrap()
            .into_prompt(12);
        let rendered = format_baka_choice_prompt_plain_text(12, &single, None);
        assert_eq!(
            rendered,
            concat!(
                "[Choice · D12 · Single choice]\n",
                "Deploy to production?\n",
                "\n",
                "1. Staging first - Verify migration on staging\n",
                "2. Direct to production\n",
                "\n",
                "Reply \"D12 1\" to choose (add a note like \"D12 1 note\", or reply \"D12 other your reply\")."
            )
        );
        assert!(
            !rendered.contains("wechat_preview_1230"),
            "internal choice slug must never leak in plain-text fallback: {rendered}"
        );
        assert!(!rendered.contains("<number>"), "{rendered}");

        let combined = combine_baka_message_text_and_choices(
            12,
            "Release summary ready.",
            Some(&single),
            None,
        );
        assert!(
            combined.starts_with("Release summary ready.\n\n---\n\n[Choice · D12 · Single choice]"),
            "{combined}"
        );

        let choice_only = combine_baka_message_text_and_choices(12, "   ", Some(&single), None);
        assert!(
            choice_only.starts_with("[Choice · D12 · Single choice]"),
            "{choice_only}"
        );

        // Single choice without allow_other renders a concise English reply hint.
        let mut single_no_other = single.clone();
        single_no_other.allow_other = false;
        let single_no_other_text = format_baka_choice_prompt_plain_text(12, &single_no_other, None);
        assert!(
            single_no_other_text.ends_with(r#"Reply "D12 1" to choose."#),
            "{single_no_other_text}"
        );

        // Resolved single-choice card with note renders Selected/Note and omits reply hint.
        let mut resolved_single = single.clone();
        resolved_single.resolution = Some(BakaChoiceResolution {
            utterance_id: None,
            selected_option_ids: vec!["staging".into()],
            selected_labels: vec!["Staging first".into()],
            note: Some("Check p99 latency".into()),
            resolved_at: 1_700_000_000_000,
            message_id: Some("msg-1".into()),
            turn_id: Some("turn-2".into()),
            dismissed_by: None,
        });
        let single_done = format_baka_choice_prompt_plain_text(12, &resolved_single, None);
        assert!(
            single_done.contains("Selected: Staging first"),
            "{single_done}"
        );
        assert!(
            single_done.contains("Note: Check p99 latency"),
            "{single_done}"
        );
        assert!(!single_done.contains("Reply "), "{single_done}");

        // Resolved multi-choice card hides internal slug, renders joined labels, and omits reply hint.
        let mut multi_in = sample_choice_input();
        multi_in.id = Some("qa_targets".into());
        multi_in.mode = BakaChoiceMode::Multi;
        multi_in.allow_other = false;
        let mut resolved_multi = validate_and_normalize_choice(&multi_in)
            .unwrap()
            .into_prompt(5);
        resolved_multi.resolution = Some(BakaChoiceResolution {
            utterance_id: None,
            selected_option_ids: vec!["staging".into(), "prod".into()],
            selected_labels: vec!["Staging first".into(), "Direct to production".into()],
            note: None,
            resolved_at: 1_700_000_000_001,
            message_id: Some("msg-2".into()),
            turn_id: None,
            dismissed_by: None,
        });
        let multi_done = format_baka_choice_prompt_plain_text(5, &resolved_multi, None);
        assert!(
            multi_done.starts_with("[Choice · D5 · Multiple choice]\nDeploy to production?"),
            "{multi_done}"
        );
        assert!(!multi_done.contains("qa_targets"), "{multi_done}");
        assert!(
            multi_done.contains("Selected: Staging first, Direct to production"),
            "{multi_done}"
        );
        assert!(!multi_done.contains("Note:"), "{multi_done}");
        assert!(!multi_done.contains("Reply "), "{multi_done}");

        // Chinese card auto-detects CJK Han, hides internal slug, and uses natural Chinese copy.
        let zh_single = BakaChoicePrompt {
            id: "wechat_preview_1230".into(),
            prompt: "明天中午想吃什么？".into(),
            mode: BakaChoiceMode::Single,
            options: vec![
                BakaChoiceOption {
                    id: "sichuan".into(),
                    label: "川菜".into(),
                    description: Some("辣度适中，离公司近".into()),
                },
                BakaChoiceOption {
                    id: "japanese".into(),
                    label: "日料".into(),
                    description: None,
                },
            ],
            allow_other: true,
            resolution: None,
        };
        let zh_rendered = format_baka_choice_prompt_plain_text(3285, &zh_single, None);
        assert_eq!(
            zh_rendered,
            concat!(
                "【请选择 · D3285 · 单选】\n",
                "明天中午想吃什么？\n",
                "\n",
                "1. 川菜：辣度适中，离公司近\n",
                "2. 日料\n",
                "\n",
                "直接回复「D3285 1」即可（附备注回「D3285 1 备注」；自定义回「D3285 其他 内容」）。"
            )
        );
        assert!(
            !zh_rendered.contains("wechat_preview_1230"),
            "{zh_rendered}"
        );

        let zh_combined = combine_baka_message_text_and_choices(
            3285,
            "我整理了备选方案，你看看选哪个：",
            Some(&zh_single),
            None,
        );
        assert!(
            zh_combined.starts_with(
                "我整理了备选方案，你看看选哪个：\n\n---\n\n【请选择 · D3285 · 单选】"
            ),
            "{zh_combined}"
        );

        let mut zh_multi = zh_single.clone();
        zh_multi.mode = BakaChoiceMode::Multi;
        zh_multi.allow_other = false;
        let zh_multi_rendered = format_baka_choice_prompt_plain_text(3285, &zh_multi, None);
        assert!(
            zh_multi_rendered.starts_with("【请选择 · D3285 · 多选】"),
            "{zh_multi_rendered}"
        );
        assert!(
            zh_multi_rendered.ends_with("直接回复「D3285 1,2」即可。"),
            "{zh_multi_rendered}"
        );

        // Explicit locale preference takes precedence over CJK heuristic.
        let forced_zh = format_baka_choice_prompt_plain_text(12, &single, Some(Language::ZH_CN));
        assert!(
            forced_zh.starts_with("【请选择 · D12 · 单选】\nDeploy to production?"),
            "{forced_zh}"
        );
        let forced_en = format_baka_choice_prompt_plain_text(3285, &zh_single, Some(Language::EN));
        assert!(
            forced_en.starts_with("[Choice · D3285 · Single choice]\n明天中午想吃什么？"),
            "{forced_en}"
        );

        // Japanese Kana and Korean Hangul are not misclassified as Chinese when locale is Auto.
        let ja_prompt = BakaChoicePrompt {
            id: "ja_deploy".into(),
            prompt: "本番にデプロイしますか？".into(),
            mode: BakaChoiceMode::Single,
            options: vec![BakaChoiceOption {
                id: "yes".into(),
                label: "はい".into(),
                description: None,
            }],
            allow_other: false,
            resolution: None,
        };
        let ja_rendered = format_baka_choice_prompt_plain_text(9, &ja_prompt, None);
        assert!(
            ja_rendered.starts_with("[Choice · D9 · Single choice]"),
            "{ja_rendered}"
        );

        // Localized IM invalid & already-resolved messages.
        assert_eq!(
            format_baka_choice_im_invalid(3285, &zh_single, None),
            "未识别到有效选项（D3285，可选 1-2）。请回复「D3285 1」、「D3285 1 备注」或「D3285 其他 内容」。"
        );
        assert_eq!(
            format_baka_choice_im_invalid(12, &single_no_other, None),
            r#"Invalid choice for D12 (1-2). Reply "D12 1" to choose."#
        );
        let zh_res = BakaChoiceResolution {
            utterance_id: None,
            selected_option_ids: vec!["sichuan".into()],
            selected_labels: vec!["川菜".into()],
            note: Some("少辣".into()),
            resolved_at: 1_700_000_000_002,
            message_id: Some("msg-zh".into()),
            turn_id: None,
            dismissed_by: None,
        };
        assert_eq!(
            format_baka_choice_im_already_resolved(3285, &zh_single, &zh_res, None),
            "选择项 D3285 已完成（川菜；备注：少辣）。"
        );
        let zh_dismissed = BakaChoiceResolution {
            utterance_id: None,
            selected_option_ids: vec![],
            selected_labels: vec![],
            note: Some("已过期".into()),
            resolved_at: 1_700_000_000_003,
            message_id: None,
            turn_id: None,
            dismissed_by: Some(BakaChoiceDismissActor::System),
        };
        assert_eq!(
            format_baka_choice_im_already_resolved(3285, &zh_single, &zh_dismissed, None),
            "选择项 D3285 已关闭（已过期）。"
        );
        let en_res = BakaChoiceResolution {
            utterance_id: None,
            selected_option_ids: vec!["staging".into()],
            selected_labels: vec!["Staging first".into()],
            note: Some("Check p99 latency".into()),
            resolved_at: 1_700_000_000_004,
            message_id: Some("msg-en".into()),
            turn_id: None,
            dismissed_by: None,
        };
        let en_already = format_baka_choice_im_already_resolved(12, &single, &en_res, None);
        assert_eq!(
            en_already,
            "Choice D12 is already resolved (Staging first; Note: Check p99 latency)."
        );
        assert!(!rendered.contains('\u{2014}'), "{rendered}");
        assert!(!zh_rendered.contains('\u{2014}'), "{zh_rendered}");
        assert!(!en_already.contains('\u{2014}'), "{en_already}");
    }

    #[test]
    fn user_decision_message_disambiguates_duplicate_labels_with_stable_option_ids() {
        let prompt = BakaChoicePrompt {
            id: "region_approve".into(),
            prompt: "Which region should deploy?".into(),
            mode: BakaChoiceMode::Multi,
            options: vec![
                BakaChoiceOption {
                    id: "prod_us".into(),
                    label: "Approve".into(),
                    description: Some("US East".into()),
                },
                BakaChoiceOption {
                    id: "prod_eu".into(),
                    label: "Approve".into(),
                    description: Some("EU West".into()),
                },
            ],
            allow_other: true,
            resolution: None,
        };
        let msg = format_baka_choice_user_message(
            8,
            &prompt,
            &["prod_us".into(), "prod_eu".into()],
            &["Approve".into(), "Approve".into()],
            Some("Start with US"),
        );
        assert_eq!(
            msg,
            "[Decision D8 / region_approve] Which region should deploy?\nSelected: Approve (prod_us), Approve (prod_eu)\nNote: Start with US"
        );

        // Human-facing display_text disambiguates duplicate labels via unique descriptions
        // and separates notes with an explicit em-dash line so single-line previews stay clear.
        assert_eq!(
            format_baka_choice_display_text(
                &prompt,
                &["prod_us".into(), "prod_eu".into()],
                &["Approve".into(), "Approve".into()],
                Some("Start with US"),
            )
            .as_deref(),
            Some("Approve (US East) · Approve (EU West)\n— Start with US")
        );

        // Duplicate labels with identical or missing descriptions fall back to option id.
        let colliding = BakaChoicePrompt {
            id: "dup_desc".into(),
            prompt: "Choose target".into(),
            mode: BakaChoiceMode::Multi,
            options: vec![
                BakaChoiceOption {
                    id: "a".into(),
                    label: "Approve".into(),
                    description: Some("Production".into()),
                },
                BakaChoiceOption {
                    id: "b".into(),
                    label: "Approve".into(),
                    description: Some("Production".into()),
                },
                BakaChoiceOption {
                    id: "c".into(),
                    label: "Approve".into(),
                    description: None,
                },
                BakaChoiceOption {
                    id: "d".into(),
                    label: "Reject".into(),
                    description: Some("Abort rollout".into()),
                },
            ],
            allow_other: true,
            resolution: None,
        };
        assert_eq!(
            format_baka_choice_display_text(
                &colliding,
                &["a".into(), "c".into(), "d".into()],
                &["Approve".into(), "Approve".into(), "Reject".into()],
                None,
            )
            .as_deref(),
            Some("Approve (a) · Approve (c) · Reject")
        );

        // Cross-field collision (item 1 has id="default" with no description, item 2 has
        // description="default" with id="custom"): group-level policy falls back to id for
        // the entire group so rendered labels stay distinct and consistent.
        let cross_field = BakaChoicePrompt {
            id: "cross_field".into(),
            prompt: "Deploy strategy".into(),
            mode: BakaChoiceMode::Multi,
            options: vec![
                BakaChoiceOption {
                    id: "default".into(),
                    label: "Deploy".into(),
                    description: None,
                },
                BakaChoiceOption {
                    id: "custom".into(),
                    label: "Deploy".into(),
                    description: Some("default".into()),
                },
            ],
            allow_other: false,
            resolution: None,
        };
        assert_eq!(
            format_baka_choice_display_text(
                &cross_field,
                &["default".into(), "custom".into()],
                &["Deploy".into(), "Deploy".into()],
                None,
            )
            .as_deref(),
            Some("Deploy (default) · Deploy (custom)")
        );

        // Note-only display_text keeps the note verbatim without framing noise.
        assert_eq!(
            format_baka_choice_display_text(
                &colliding,
                &[],
                &[],
                Some("Wait until Monday\nCheck metrics"),
            )
            .as_deref(),
            Some("Wait until Monday\nCheck metrics")
        );
    }

    #[test]
    fn im_command_parser_isolates_explicit_card_ids_from_bare_numbers_and_hex_short_ids() {
        // Bare numbers and #hex interactive ids must NEVER match choice cards.
        assert_eq!(parse_baka_choice_im_command("1"), None);
        assert_eq!(parse_baka_choice_im_command("1,2"), None);
        assert_eq!(parse_baka_choice_im_command("#d123 1"), None);
        assert_eq!(parse_baka_choice_im_command("#a1b2 allow"), None);
        assert_eq!(parse_baka_choice_im_command("D0 1"), None);
        assert_eq!(parse_baka_choice_im_command("Deploy now"), None);

        // Valid explicit D<seq> commands parse cleanly.
        assert_eq!(
            parse_baka_choice_im_command("D2 1"),
            Some(BakaChoiceImCommand {
                sequence: 2,
                raw_prefix: "d2".into(),
                body: "1".into(),
            })
        );
        assert_eq!(
            parse_baka_choice_im_command("d12: 1,2 watch p99"),
            Some(BakaChoiceImCommand {
                sequence: 12,
                raw_prefix: "d12".into(),
                body: "1,2 watch p99".into(),
            })
        );
        assert_eq!(
            parse_baka_choice_im_command("D7：canary"),
            Some(BakaChoiceImCommand {
                sequence: 7,
                raw_prefix: "d7".into(),
                body: "canary".into(),
            })
        );

        assert_eq!(parse_baka_choice_im_command("D3"), None);

        let single = validate_and_normalize_choice(&sample_choice_input())
            .unwrap()
            .into_prompt(2);
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1 check metrics"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("check metrics".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "prod"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["prod".into()],
                note: None,
            }
        );
        // Explicit `other <note>` / `其他 <note>` / `其它 <note>` trigger note-only settlement when allow_other=true.
        assert_eq!(
            parse_baka_choice_im_selection(&single, "other 自定义方案"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec![],
                note: Some("自定义方案".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "其他 我想吃火锅"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec![],
                note: Some("我想吃火锅".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "其他：我想吃火锅"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec![],
                note: Some("我想吃火锅".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "其它 明天再定"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec![],
                note: Some("明天再定".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1，下午三点后再发"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("下午三点后再发".into()),
            }
        );
        // Ordinary chat text (even on an allow_other=true card!) MUST NOT be hijacked.
        assert_eq!(
            parse_baka_choice_im_selection(&single, "怎么画柱状图"),
            BakaChoiceImSelection::NotAChoiceReply
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "其他人怎么看"),
            BakaChoiceImSelection::NotAChoiceReply
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1,2"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1，2"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1、2"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "other"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "其他"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1,"),
            BakaChoiceImSelection::InvalidSyntax
        );

        let mut multi_in = sample_choice_input();
        multi_in.mode = BakaChoiceMode::Multi;
        multi_in.allow_other = false;
        let multi = validate_and_normalize_choice(&multi_in)
            .unwrap()
            .into_prompt(3);
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "1,2"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "1，2"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "1、2"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "1, 2"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "1 2"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "staging, prod"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "1 extra note"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "99"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "1, 99"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "other nope"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "其他 不行"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi, "怎么画柱状图"),
            BakaChoiceImSelection::NotAChoiceReply
        );

        let mut multi_with_other = multi.clone();
        multi_with_other.allow_other = true;
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1，2 优先跑"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("优先跑".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1、 2 先做这两个"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("先做这两个".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1, 2 watch p99"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("watch p99".into()),
            }
        );

        // P1-1: space-separated multi-select works under allow_other=true, and extra/out-of-range
        // indices are rejected rather than swallowed into `note`.
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2 优先跑"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("优先跑".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 99"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1 2"),
            BakaChoiceImSelection::InvalidSyntax
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1 99"),
            BakaChoiceImSelection::InvalidSyntax
        );

        // P1-2: consecutive separators and malformed multi-select tails reject settlement
        // instead of partially settling with the remainder stuffed into `note`.
        for malformed in [
            "1，，2",
            "1,,2",
            "1、2。",
            "1、２",
            "1、2都要",
            "1，2。",
            "1，２",
            "1，2都要",
            "1 2。",
            "1 ２",
            "1 2都要",
            "1 99都要",
            "1，prod。",
            "1、下午三点后再发",
        ] {
            assert_eq!(
                parse_baka_choice_im_selection(&multi_with_other, malformed),
                BakaChoiceImSelection::InvalidSyntax,
                "malformed tail '{malformed}' must not settle partially"
            );
            assert_eq!(
                parse_baka_choice_im_selection(&single, malformed),
                BakaChoiceImSelection::InvalidSyntax,
                "malformed tail '{malformed}' must not settle single card"
            );
        }

        // Natural-language note after Chinese comma remains allowed on allow_other=true cards.
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1，2，下午三点后再发"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("下午三点后再发".into()),
            }
        );

        // Time-like notes (e.g. "2:30 PM", "2:30", "14:30", "2:30pm", "2:30:00") keep their ASCII
        // colon intact instead of splitting option 2, while digit-prefixed colon notes on the first
        // or subsequent option ("1：3点发", "1：10分钟后", "1:3点发", "1 2：3点发", "1 2:3点发")
        // still split cleanly at the colon.
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2:30 PM"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("2:30 PM".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2:30"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("2:30".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2:30:00"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("2:30:00".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1 2:30 PM"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("2:30 PM".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1: 2:30 PM"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("2:30 PM".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1：备注"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("备注".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1：3点发"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("3点发".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1：10分钟后"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("10分钟后".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&single, "1:3点发"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into()],
                note: Some("3点发".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2：3点发"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("3点发".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2:3点发"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("3点发".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2:10分钟后"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("10分钟后".into()),
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&multi_with_other, "1 2:备注"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["staging".into(), "prod".into()],
                note: Some("备注".into()),
            }
        );

        // P1-3: card-defined explicit option IDs `其他` and `other` take precedence over the
        // free-text note subcommand so valid options are never shadowed.
        let zh_other_id_prompt = BakaChoicePrompt {
            id: "D8".into(),
            prompt: "选择渠道".into(),
            mode: BakaChoiceMode::Single,
            options: vec![
                BakaChoiceOption {
                    id: "wechat".into(),
                    label: "微信".into(),
                    description: None,
                },
                BakaChoiceOption {
                    id: "其他".into(),
                    label: "其他渠道".into(),
                    description: None,
                },
            ],
            allow_other: true,
            resolution: None,
        };
        assert_eq!(
            parse_baka_choice_im_selection(&zh_other_id_prompt, "其他"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["其他".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&zh_other_id_prompt, "其他 备注"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["其他".into()],
                note: Some("备注".into()),
            }
        );
        // Non-matching alias `other` / `其它` still falls back to note-only when not an option ID.
        assert_eq!(
            parse_baka_choice_im_selection(&zh_other_id_prompt, "other 飞书"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec![],
                note: Some("飞书".into()),
            }
        );

        let en_other_id_prompt = BakaChoicePrompt {
            id: "D9".into(),
            prompt: "Pick target".into(),
            mode: BakaChoiceMode::Single,
            options: vec![
                BakaChoiceOption {
                    id: "prod".into(),
                    label: "Production".into(),
                    description: None,
                },
                BakaChoiceOption {
                    id: "other".into(),
                    label: "Other environment".into(),
                    description: None,
                },
            ],
            allow_other: true,
            resolution: None,
        };
        assert_eq!(
            parse_baka_choice_im_selection(&en_other_id_prompt, "other"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["other".into()],
                note: None,
            }
        );
        assert_eq!(
            parse_baka_choice_im_selection(&en_other_id_prompt, "other staging-eu"),
            BakaChoiceImSelection::Valid {
                selected_option_ids: vec!["other".into()],
                note: Some("staging-eu".into()),
            }
        );
    }

    #[test]
    fn baka_message_backward_compat_deserialization_and_preview_fallback() {
        let legacy = serde_json::json!({
            "sequence": 1,
            "messageId": "m-legacy",
            "index": 0,
            "text": "Hello from before choices",
            "at": 1700000000000i64
        });
        let parsed: BakaMessage =
            serde_json::from_value(legacy.clone()).expect("legacy BakaMessage");
        assert!(parsed.choices.is_none());
        assert_eq!(serde_json::to_value(&parsed).unwrap(), legacy);
        assert_eq!(preview_message(&parsed), "Hello from before choices");

        let prompt = validate_and_normalize_choice(&sample_choice_input())
            .unwrap()
            .into_prompt(7);
        let choice_only = BakaMessage {
            worker_result: None,
            discovery: None,
            sequence: 7,
            message_id: "m-choice".into(),
            index: 0,
            text: "   ".into(),
            attachments: Vec::new(),
            choices: Some(prompt),
            at: 1700000000001,
            turn_id: Some("turn-1".into()),
            handoff: None,
            reply_to_message_id: None,
        };
        assert_eq!(preview_message(&choice_only), "Deploy to production?");
    }

    #[test]
    fn baka_choice_expiry_boundary_clock_and_next_delay() {
        let ttl_24h = BakaChoiceAutoExpire::After24h.ttl_ms().unwrap();
        let ttl_3d = BakaChoiceAutoExpire::After3d.ttl_ms().unwrap();
        let ttl_7d = BakaChoiceAutoExpire::After7d.ttl_ms().unwrap();
        assert_eq!(ttl_24h, 24 * 60 * 60 * 1_000);
        assert_eq!(ttl_3d, 3 * 24 * 60 * 60 * 1_000);
        assert_eq!(ttl_7d, 7 * 24 * 60 * 60 * 1_000);
        assert_eq!(BakaChoiceAutoExpire::Off.ttl_ms(), None);

        let created = 1_700_000_000_000i64;
        assert!(!is_baka_choice_expired(
            created,
            created + ttl_7d * 10,
            BakaChoiceAutoExpire::Off
        ));
        assert!(!is_baka_choice_expired(
            created,
            created - 60_000,
            BakaChoiceAutoExpire::After24h
        ));
        assert!(!is_baka_choice_expired(
            created,
            created + ttl_24h - 1,
            BakaChoiceAutoExpire::After24h
        ));
        assert!(is_baka_choice_expired(
            created,
            created + ttl_24h,
            BakaChoiceAutoExpire::After24h
        ));

        let prompt = validate_and_normalize_choice(&sample_choice_input())
            .unwrap()
            .into_prompt(1);
        let open = vec![
            BakaOpenChoice {
                sequence: 1,
                turn_id: Some("t1".into()),
                at: created,
                choices: prompt.clone(),
            },
            BakaOpenChoice {
                sequence: 2,
                turn_id: Some("t2".into()),
                at: created + 3_600_000,
                choices: prompt,
            },
        ];

        assert_eq!(
            next_baka_choice_expiry_delay(&open, created, BakaChoiceAutoExpire::Off),
            None
        );
        assert_eq!(
            next_baka_choice_expiry_delay(&[], created, BakaChoiceAutoExpire::After24h),
            None
        );
        assert_eq!(
            next_baka_choice_expiry_delay(&open, created, BakaChoiceAutoExpire::After24h),
            Some(BAKA_CHOICE_EXPIRY_MAX_SLEEP)
        );
        assert_eq!(
            next_baka_choice_expiry_delay(
                &open,
                created + ttl_24h - 300_000,
                BakaChoiceAutoExpire::After24h
            ),
            Some(std::time::Duration::from_secs(300))
        );
        assert_eq!(
            next_baka_choice_expiry_delay(
                &open,
                created + ttl_24h + 10_000,
                BakaChoiceAutoExpire::After24h
            ),
            Some(BAKA_CHOICE_EXPIRY_MIN_SLEEP)
        );
    }
}
