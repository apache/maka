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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectoryReference {
    pub host_id: String,
    pub path: String,
}
/// Non-empty user comment attached to a quoted excerpt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub struct QuoteNote(String);

impl QuoteNote {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for QuoteNote {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.trim().is_empty() {
            Err("quote note cannot be blank")
        } else {
            Ok(Self(value))
        }
    }
}

impl From<QuoteNote> for String {
    fn from(value: QuoteNote) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuoteRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_message_id: Option<String>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_turn_id: Option<String>,
    /// Complete source text for outbox-backed messages whose quoted excerpt may be partial.
    /// The Host fills this from the canonical Baka outbox before persisting the user input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_snapshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<SessionQuoteSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<QuoteNote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<Box<super::ForwardedTranscript>>,
    /// True when this quote represents a single-target direct reply to a specific message
    /// (distinct from ordinary multi-passage quotes and comments).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_reply: bool,
}

/// Display provenance of an immutable excerpt, never authority to read its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionQuoteSource {
    pub session_id: String,
    pub session_name: String,
    pub captured_at: CaptureTime,
    pub truncated: bool,
}

/// JavaScript epoch milliseconds, preserving fractional timestamps within Date's range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(try_from = "serde_json::Number", into = "serde_json::Number")]
#[schemars(with = "f64")]
pub struct CaptureTime(serde_json::Number);

impl TryFrom<serde_json::Number> for CaptureTime {
    type Error = &'static str;

    fn try_from(value: serde_json::Number) -> Result<Self, Self::Error> {
        if value
            .as_f64()
            .is_some_and(|value| (0.0..=8_640_000_000_000_000.0).contains(&value))
        {
            Ok(Self(value))
        } else {
            Err("invalid Session quote capture time")
        }
    }
}

impl From<CaptureTime> for serde_json::Number {
    fn from(value: CaptureTime) -> Self {
        value.0
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InlineReference {
    pub kind: InlineReferenceKind,
    pub value: String,
    pub label: String,
    pub start: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InlineReferenceKind {
    Skill,
    WorkspaceFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionReferenceKind {
    Room,
    Conversation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReference {
    pub kind: SessionReferenceKind,
    pub label: String,
    pub session_id: String,
    /// True only when written as an explicit `[@Name](maka://session/<id>)` mention token.
    /// Plain `[Name](maka://session/<id>)` links remain navigable references without waking Agents.
    pub explicit_mention: bool,
}

/// Extract [#Room](maka://session/<id>) and [@Conversation](maka://session/<id>) links.
pub fn extract_session_references(text: &str) -> Vec<SessionReference> {
    extract_references(text, false)
}

/// Extract Room mention tokens, including Root-qualified conversation targets.
pub fn extract_room_session_references(text: &str) -> Vec<SessionReference> {
    extract_references(text, true)
}

/// Rewrite explicit Room `@mention` link URIs using the shared reference parser,
/// returning `text` unchanged without allocation when no URI changes.
pub fn rewrite_room_explicit_mention_uris(
    text: String,
    mut rewrite: impl FnMut(&str) -> Option<String>,
) -> String {
    if !text.contains("maka://") {
        return text;
    }
    let mut last_copied = 0;
    let mut out: Option<String> = None;
    visit_session_references(&text, true, |hit| {
        if hit.kind != SessionReferenceKind::Conversation || !hit.explicit_mention {
            return;
        }
        let Some(replacement) = rewrite(hit.candidate) else {
            return;
        };
        if text[hit.uri_range.clone()] == replacement {
            return;
        }
        let buf = out.get_or_insert_with(|| String::with_capacity(text.len() + 32));
        buf.push_str(&text[last_copied..hit.uri_range.start]);
        buf.push_str(&replacement);
        last_copied = hit.uri_range.end;
    });
    match out {
        Some(mut buf) => {
            buf.push_str(&text[last_copied..]);
            buf
        }
        None => text,
    }
}

struct ReferenceHit<'a> {
    kind: SessionReferenceKind,
    explicit_mention: bool,
    label: String,
    candidate: &'a str,
    uri_range: std::ops::Range<usize>,
}

fn extract_references(text: &str, allow_qualified: bool) -> Vec<SessionReference> {
    let mut found: Vec<SessionReference> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    visit_session_references(text, allow_qualified, |hit| {
        if let Some(&idx) = seen.get(hit.candidate) {
            if hit.explicit_mention && !found[idx].explicit_mention {
                found[idx].kind = hit.kind;
                found[idx].explicit_mention = true;
                found[idx].label = hit.label;
            }
        } else {
            seen.insert(hit.candidate.to_owned(), found.len());
            found.push(SessionReference {
                kind: hit.kind,
                label: hit.label,
                session_id: hit.candidate.to_owned(),
                explicit_mention: hit.explicit_mention,
            });
        }
    });
    found
}

fn visit_session_references<'a>(
    text: &'a str,
    allow_qualified: bool,
    mut on_hit: impl FnMut(ReferenceHit<'a>),
) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'[' {
            i += 1;
            continue;
        }
        let label_start = i + 1;
        let mut j = label_start;
        let mut raw_label = String::new();
        let mut closed = false;
        let mut nested_open = None;
        while j < bytes.len() {
            let ch = text[j..].chars().next().unwrap();
            if ch == '\\' && j + 1 < bytes.len() {
                let next = text[j + 1..].chars().next().unwrap();
                raw_label.push(next);
                j += 1 + next.len_utf8();
                continue;
            }
            if ch == '[' {
                nested_open = Some(j);
                break;
            }
            if ch == ']' {
                closed = true;
                j += 1;
                break;
            }
            if ch == '\n' || ch == '\r' {
                break;
            }
            raw_label.push(ch);
            j += ch.len_utf8();
        }
        if let Some(next_bracket) = nested_open {
            i = next_bracket;
            continue;
        }
        let id_start = match &text[j..] {
            suffix if closed && suffix.starts_with("(maka://session/") => {
                j + "(maka://session/".len()
            }
            suffix if closed && allow_qualified && suffix.starts_with("(maka://root/") => j + 1,
            _ => {
                i += 1;
                continue;
            }
        };
        let Some(rel_end) = text[id_start..].find(')') else {
            i += 1;
            continue;
        };
        let uri_end = id_start + rel_end;
        let candidate = text[id_start..uri_end].trim_end_matches('/');
        let qualified_session = || {
            use crate::read::ResourceAddress;
            let Ok(Some(ResourceAddress::RootSession(address))) = ResourceAddress::parse(candidate)
            else {
                return false;
            };
            matches!(
                address.into_parts().1,
                ResourceAddress::Session {
                    through: None,
                    before: None,
                    ..
                }
            )
        };
        if crate::interaction::entity_id(candidate).is_ok()
            || (allow_qualified && qualified_session())
        {
            let (kind, explicit_mention, clean_label) =
                if let Some(rest) = raw_label.strip_prefix('#') {
                    (SessionReferenceKind::Room, false, rest.trim().to_owned())
                } else if let Some(rest) = raw_label.strip_prefix('@') {
                    (
                        SessionReferenceKind::Conversation,
                        true,
                        rest.trim().to_owned(),
                    )
                } else {
                    (
                        SessionReferenceKind::Conversation,
                        false,
                        raw_label.trim().to_owned(),
                    )
                };
            let label = if clean_label.is_empty() {
                candidate.to_owned()
            } else {
                clean_label
            };
            on_hit(ReferenceHit {
                kind,
                explicit_mention,
                label,
                candidate,
                uri_range: (j + 1)..uri_end,
            });
        }
        i = uri_end + 1;
    }
}

pub(super) fn escape_xml_json(json: &str, out: &mut String) {
    for ch in json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            _ => out.push(ch),
        }
    }
}

pub(super) fn append_escaped_quote(output: &mut String, value: &str, attribute: bool) {
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' if attribute => output.push_str("&quot;"),
            '\n' if attribute => output.push_str("&#10;"),
            '\r' if attribute => output.push_str("&#13;"),
            _ => output.push(character),
        }
    }
}

fn append_source_snapshot(output: &mut String, quote: &QuoteRef) {
    let Some(snapshot) = &quote.source_snapshot else {
        return;
    };
    output.push_str("<source_message");
    if let Some(message_id) = &quote.source_message_id {
        output.push_str(" message_id=\"");
        append_escaped_quote(output, message_id, true);
        output.push('"');
    }
    if let Some(turn_id) = &quote.source_turn_id {
        output.push_str(" turn_id=\"");
        append_escaped_quote(output, turn_id, true);
        output.push('"');
    }
    output.push_str(">\n");
    append_escaped_quote(output, snapshot, false);
    output.push_str("\n</source_message>\n");
}

pub fn render_quotes(
    quotes: &[QuoteRef],
    language: crate::language::Language,
) -> Result<String, String> {
    let mut text = String::new();
    let mut rendered_snapshots = std::collections::HashSet::new();
    for (index, quote) in quotes.iter().enumerate() {
        if index != 0 {
            text.push('\n');
        }
        if let Some(transcript) = &quote.transcript {
            transcript.render(&mut text, quote.note.as_ref())?;
            continue;
        }
        if quote.is_reply {
            text.push_str("<reply_to_message");
            if let Some(message_id) = &quote.source_message_id {
                text.push_str(" message_id=\"");
                append_escaped_quote(&mut text, message_id, true);
                text.push('"');
            }
            if let Some(turn_id) = &quote.source_turn_id {
                text.push_str(" turn_id=\"");
                append_escaped_quote(&mut text, turn_id, true);
                text.push('"');
            }
            if let Some(label) = &quote.label {
                text.push_str(" label=\"");
                append_escaped_quote(&mut text, label, true);
                text.push('"');
            }
            text.push_str(">\n");
            if let Some(source) = &quote.source {
                let provenance = serde_json::to_string(source).map_err(|e| e.to_string())?;
                text.push_str(crate::i18n::session::quote_provenance_prefix(language));
                escape_xml_json(&provenance, &mut text);
                text.push('\n');
            }
            if let Some(note) = &quote.note {
                text.push_str("<excerpt>\n");
                append_escaped_quote(&mut text, &quote.text, false);
                text.push_str("\n</excerpt>\n<user_comment>\n");
                append_escaped_quote(&mut text, note.as_str(), false);
                text.push_str("\n</user_comment>\n</reply_to_message>");
            } else {
                append_escaped_quote(&mut text, &quote.text, false);
                text.push_str("\n</reply_to_message>");
            }
            continue;
        }
        let publication = quote.source_message_id.as_deref().map(|message_id| {
            (
                quote
                    .source
                    .as_ref()
                    .map(|source| source.session_id.as_str()),
                message_id,
            )
        });
        let render_snapshot = quote.source_snapshot.is_some()
            && publication
                .as_ref()
                .is_none_or(|key| rendered_snapshots.insert(*key));
        let Some(note) = &quote.note else {
            text.push_str("<quoted_excerpt");
            if let Some(label) = &quote.label {
                text.push_str(" label=\"");
                append_escaped_quote(&mut text, label, true);
                text.push('"');
            }
            text.push_str(">\n");
            if let Some(source) = &quote.source {
                let provenance = serde_json::to_string(source).map_err(|e| e.to_string())?;
                text.push_str(crate::i18n::session::quote_provenance_prefix(language));
                escape_xml_json(&provenance, &mut text);
                text.push('\n');
            }
            if render_snapshot {
                append_source_snapshot(&mut text, quote);
                text.push_str("<excerpt>\n");
                append_escaped_quote(&mut text, &quote.text, false);
                text.push_str("\n</excerpt>");
            } else {
                append_escaped_quote(&mut text, &quote.text, false);
            }
            text.push_str("\n</quoted_excerpt>");
            continue;
        };
        text.push_str("<annotated_excerpt");
        if let Some(label) = &quote.label {
            text.push_str(" label=\"");
            append_escaped_quote(&mut text, label, true);
            text.push('"');
        }
        text.push_str(">\n");
        if let Some(source) = &quote.source {
            let provenance = serde_json::to_string(source).map_err(|e| e.to_string())?;
            text.push_str(crate::i18n::session::quote_provenance_prefix(language));
            escape_xml_json(&provenance, &mut text);
            text.push('\n');
        }
        if render_snapshot {
            append_source_snapshot(&mut text, quote);
        }
        text.push_str("<excerpt>\n");
        append_escaped_quote(&mut text, &quote.text, false);
        text.push_str("\n</excerpt>\n<user_comment>\n");
        append_escaped_quote(&mut text, note.as_str(), false);
        text.push_str("\n</user_comment>\n</annotated_excerpt>");
    }
    Ok(text)
}

/// Lightweight pointer to the user's active Stage document for a single turn.
/// Recorded on that turn's MessageInput so model prompt prefix caching across prior turns
/// stays 100% intact and UI chat bubbles stay uncluttered. Metadata grants no read authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "StageContextRef")]
pub struct StageContextRef {
    #[schemars(length(min = 1, max = 64))]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 512))]
    pub uri: Option<String>,
    #[schemars(length(min = 1, max = 256))]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 64))]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 128))]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 2048))]
    pub selection: Option<String>,
}

fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= max_bytes {
        return Some(trimmed.to_owned());
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let cut = trimmed[..end].trim_end();
    if cut.is_empty() {
        None
    } else {
        Some(cut.to_owned())
    }
}

impl StageContextRef {
    /// Sanitizes and bounds an optional Stage pointer on UTF-8 char boundaries
    /// so an oversized title or excerpt never blocks sending a normal message.
    pub fn normalize(self) -> Option<Self> {
        let kind = truncate_utf8_bytes(&self.kind, 64)?;
        let title = truncate_utf8_bytes(&self.title, 256)?;
        Some(Self {
            kind,
            title,
            uri: self
                .uri
                .as_deref()
                .and_then(|u| truncate_utf8_bytes(u, 512)),
            scope: self
                .scope
                .as_deref()
                .and_then(|s| truncate_utf8_bytes(s, 64)),
            revision: self
                .revision
                .as_deref()
                .and_then(|r| truncate_utf8_bytes(r, 128)),
            selection: self
                .selection
                .as_deref()
                .and_then(|s| truncate_utf8_bytes(s, 2048)),
        })
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.kind.trim().is_empty() || self.kind.len() > 64 {
            return Err("invalid stage context kind");
        }
        if self.title.trim().is_empty() || self.title.len() > 256 {
            return Err("invalid stage context title");
        }
        if self
            .uri
            .as_deref()
            .is_some_and(|u| u.trim().is_empty() || u.len() > 512)
        {
            return Err("invalid stage context uri");
        }
        if self
            .scope
            .as_deref()
            .is_some_and(|s| s.trim().is_empty() || s.len() > 64)
        {
            return Err("invalid stage context scope");
        }
        if self
            .revision
            .as_deref()
            .is_some_and(|r| r.trim().is_empty() || r.len() > 128)
        {
            return Err("invalid stage context revision");
        }
        if self
            .selection
            .as_deref()
            .is_some_and(|s| s.trim().is_empty() || s.len() > 2048)
        {
            return Err("invalid stage context selection");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecommendedTool {
    pub name: String,
    pub declaration: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecommendedSkill {
    pub reference: String,
    pub name: String,
    pub description: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_tool: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnRecommendations {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<RecommendedTool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<RecommendedSkill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_load_tool_declaration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<crate::execution::ThinkingLevel>,
}

impl TurnRecommendations {
    pub fn is_empty(&self) -> bool {
        !self.has_prompt_recommendations() && self.thinking_level.is_none()
    }

    pub fn has_prompt_recommendations(&self) -> bool {
        !self.tools.is_empty() || !self.skills.is_empty()
    }

    pub fn text_bytes(&self) -> usize {
        let tool_bytes = self.tools.iter().fold(0usize, |acc, tool| {
            acc.saturating_add(tool.name.len())
                .saturating_add(tool.declaration.len())
        });
        let loader_bytes = self
            .skill_load_tool_declaration
            .as_ref()
            .map_or(0, String::len);
        self.skills
            .iter()
            .fold(tool_bytes.saturating_add(loader_bytes), |acc, skill| {
                acc.saturating_add(skill.reference.len())
                    .saturating_add(skill.name.len())
                    .saturating_add(skill.description.len())
                    .saturating_add(skill.revision.len())
                    .saturating_add(skill.load_tool.as_ref().map_or(0, String::len))
            })
    }
}

fn push_escaped_declaration(declaration: &str, out: &mut String) {
    // Neutralize XML closing tags in third-party MCP descriptions without mangling TS generics.
    let mut rest = declaration.trim_end();
    while let Some(pos) = rest.find("</") {
        out.push_str(&rest[..pos]);
        out.push_str("<\\/");
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
}

pub fn render_turn_recommendations(recommendations: &TurnRecommendations) -> Option<String> {
    if !recommendations.has_prompt_recommendations() {
        return None;
    }
    let mut sections = Vec::new();
    if !recommendations.tools.is_empty() {
        let mut block = String::from(
            "<recommended_tools>\nDeferred Code Mode tools likely relevant to this turn (callable directly via tools.<name>(input) without inspecting ALL_TOOLS):\n",
        );
        for (index, tool) in recommendations.tools.iter().enumerate() {
            if index > 0 && !block.ends_with('\n') {
                block.push('\n');
            }
            push_escaped_declaration(&tool.declaration, &mut block);
            block.push('\n');
        }
        block.push_str("</recommended_tools>");
        sections.push(block);
    }
    if !recommendations.skills.is_empty() {
        let mut block = String::from(
            "<recommended_skills>\nSkills likely relevant to this turn (if applicable, call the tool named in \"loadTool\" with name = exact \"ref\" and revision = \"revision\" below):\n",
        );
        if let Some(loader_decl) = &recommendations.skill_load_tool_declaration {
            push_escaped_declaration(loader_decl, &mut block);
            block.push('\n');
        }
        for skill in &recommendations.skills {
            let entry = serde_json::json!({
                "ref": skill.reference,
                "name": skill.name,
                "revision": skill.revision,
                "description": skill.description,
                "loadTool": skill.load_tool,
            });
            if let Ok(line) = serde_json::to_string(&entry) {
                escape_xml_json(&line, &mut block);
                block.push('\n');
            }
        }
        block.push_str("</recommended_skills>");
        sections.push(block);
    }
    (!sections.is_empty()).then(|| sections.join("\n\n"))
}

pub fn render_stage_context(ctx: &StageContextRef) -> Result<String, String> {
    ctx.validate().map_err(str::to_owned)?;
    let mut meta = serde_json::Map::new();
    meta.insert("kind".into(), serde_json::Value::String(ctx.kind.clone()));
    meta.insert("title".into(), serde_json::Value::String(ctx.title.clone()));
    if let Some(uri) = &ctx.uri {
        meta.insert("uri".into(), serde_json::Value::String(uri.clone()));
    }
    if let Some(scope) = &ctx.scope {
        meta.insert("scope".into(), serde_json::Value::String(scope.clone()));
    }
    if let Some(revision) = &ctx.revision {
        meta.insert(
            "revision".into(),
            serde_json::Value::String(revision.clone()),
        );
    }
    let meta_json = serde_json::to_string(&meta).map_err(|e| e.to_string())?;
    let mut text = String::from(
        "<active_stage_context>\nPointer to the user's open Stage view for this turn (metadata grants no read authority; read full content via NoteRead or Read when needed):\n",
    );
    escape_xml_json(&meta_json, &mut text);
    if let Some(selection) = &ctx.selection {
        text.push_str("\n<selection>\n");
        append_escaped_quote(&mut text, selection, false);
        text.push_str("\n</selection>");
    }
    text.push_str("\n</active_stage_context>");
    Ok(text)
}

pub fn render_directory_references(
    references: &[DirectoryReference],
    language: crate::language::Language,
) -> Result<String, String> {
    let json = serde_json::to_string(references).map_err(|e| e.to_string())?;
    let mut text = String::from("<directory_references>\n");
    text.push_str(crate::i18n::session::directory_references_intro(language));
    escape_xml_json(&json, &mut text);
    text.push_str("\n</directory_references>");
    Ok(text)
}

pub fn render_session_references(
    message_text: &str,
    language: crate::language::Language,
) -> Option<String> {
    let refs = extract_session_references(message_text);
    if refs.is_empty() {
        return None;
    }
    let mut out = String::from("<session_references>\n");
    out.push_str(crate::i18n::session::session_references_intro(language));
    for r in refs {
        let kind_label = match r.kind {
            SessionReferenceKind::Room => crate::i18n::session::reference_kind_room(language),
            SessionReferenceKind::Conversation => {
                crate::i18n::session::reference_kind_conversation(language)
            }
        };
        let read_arg = serde_json::json!({"path": format!("maka://session/{}", r.session_id)});
        let label = serde_json::to_string(&r.label).expect("label string");
        out.push_str(&format!("- {kind_label} {label}: Read({read_arg})\n"));
    }
    out.push_str("</session_references>");
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteReference {
    pub label: String,
    pub note_id: String,
}

fn decode_note_uri_segment(raw: &str) -> String {
    let without_fragment = raw.split(['#', '?']).next().unwrap_or(raw);
    let bytes = without_fragment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[idx + 1]), hex(bytes[idx + 2]))
        {
            out.push((hi << 4) | lo);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| without_fragment.to_owned())
}

/// Extract `[@Title](note://<id>)` and `[Title](note://<id>)` links in message text.
pub fn extract_note_references(text: &str) -> Vec<NoteReference> {
    const PREFIX: &str = "](note://";
    let mut found: Vec<NoteReference> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while let Some(rel) = text[i..].find(PREFIX) {
        let marker = i + rel;
        let id_start = marker + PREFIX.len();
        let Some(rel_end) = text[id_start..].find(')') else {
            break;
        };
        let encoded_id = text[id_start..id_start + rel_end].trim();
        let decoded_id = decode_note_uri_segment(encoded_id);
        let valid_id = !encoded_id.is_empty()
            && !decoded_id.is_empty()
            && decoded_id.len() <= 512
            && !encoded_id.chars().any(char::is_whitespace);
        if valid_id && seen.insert(decoded_id.clone()) {
            // Walk back to the opening '[' on the same line, skipping escaped '\]'.
            let mut open = marker;
            let mut label_start = None;
            while open > 0 {
                open -= 1;
                if bytes[open] == b'\n' || bytes[open] == b'\r' {
                    break;
                }
                if bytes[open] == b'[' && (open == 0 || bytes[open - 1] != b'\\') {
                    label_start = Some(open + 1);
                    break;
                }
            }
            let raw_label = label_start.map_or("", |s| &text[s..marker]);
            let unescaped = raw_label.replace("\\]", "]").replace("\\\\", "\\");
            let clean = unescaped
                .trim()
                .strip_prefix('@')
                .unwrap_or(unescaped.trim())
                .trim();
            let label = if clean.is_empty() {
                decoded_id.clone()
            } else {
                clean.to_owned()
            };
            found.push(NoteReference {
                label,
                note_id: decoded_id,
            });
        }
        i = id_start + rel_end + 1;
    }
    found
}

pub fn render_note_references(message_text: &str) -> Option<String> {
    let refs = extract_note_references(message_text);
    if refs.is_empty() {
        return None;
    }
    let mut out = String::from(
        "<note_references>\nReferenced personal Notes (metadata grants no read authority; read via NoteRead when needed):\n",
    );
    for r in refs {
        let read_arg = serde_json::json!({"id": r.note_id});
        let label = serde_json::to_string(&r.label).expect("label string");
        out.push_str(&format!("- Note {label}: NoteRead({read_arg})\n"));
    }
    out.push_str("</note_references>");
    Some(out)
}

#[cfg(test)]
mod note_ref_tests {
    use super::*;

    #[test]
    fn extracts_and_renders_note_mentions_deduplicated() {
        let msg = "Compare [@Architecture](note://specs/arch) with [Draft](note://Meeting%20Notes/v1%20%28draft%29) and [@Architecture](note://specs/arch).";
        let refs = extract_note_references(msg);
        assert_eq!(
            refs,
            vec![
                NoteReference {
                    label: "Architecture".into(),
                    note_id: "specs/arch".into(),
                },
                NoteReference {
                    label: "Draft".into(),
                    note_id: "Meeting Notes/v1 (draft)".into(),
                },
            ]
        );
        let rendered = render_note_references(msg).unwrap();
        assert!(rendered.contains("<note_references>"));
        assert!(rendered.contains(r#"NoteRead({"id":"specs/arch"})"#));
        assert!(rendered.contains(r#"NoteRead({"id":"Meeting Notes/v1 (draft)"})"#));
    }

    #[test]
    fn render_quotes_emits_structured_reply_target_and_validate_enforces_single_reply() {
        let reply = QuoteRef {
            source_message_id: Some("bot/42".into()),
            text: "## Summary\nSecond build failed on macOS.".into(),
            label: Some("Baka · macOS CI".into()),
            source_turn_id: Some("turn-9".into()),
            source_snapshot: Some("direct replies never render snapshots".into()),
            source: None,
            note: None,
            transcript: None,
            is_reply: true,
        };
        let ordinary = QuoteRef {
            source_message_id: Some("bot/41".into()),
            text: "Ordinary excerpt".into(),
            label: Some("Baka".into()),
            source_turn_id: Some("turn-9".into()),
            source_snapshot: None,
            source: None,
            note: None,
            transcript: None,
            is_reply: false,
        };
        super::super::validate_quotes(&[reply.clone(), ordinary.clone()]).unwrap();

        let rendered = render_quotes(&[reply.clone(), ordinary], crate::language::Language::EN)
            .expect("render quotes");
        assert!(
            rendered.contains(
                r#"<reply_to_message message_id="bot/42" turn_id="turn-9" label="Baka · macOS CI">"#
            ),
            "unexpected reply rendering: {rendered}"
        );
        assert!(rendered.contains("Second build failed on macOS."));
        assert!(rendered.contains("</reply_to_message>"));
        assert!(!rendered.contains("direct replies never render snapshots"));
        assert!(rendered.contains(r#"<quoted_excerpt label="Baka">"#));

        // Multiple is_reply entries must be rejected.
        let err = super::super::validate_quotes(&[reply.clone(), reply]).unwrap_err();
        assert_eq!(err, "at most one reply target is allowed");
    }

    #[test]
    fn render_quotes_separates_outbox_source_from_selected_excerpt_and_comment() {
        let plain = QuoteRef {
            source_message_id: Some("baka/7".into()),
            text: "chosen <excerpt>".into(),
            label: Some("Baka".into()),
            source_turn_id: Some("turn-7".into()),
            source_snapshot: Some("Original <summary> & details".into()),
            source: None,
            note: None,
            transcript: None,
            is_reply: false,
        };
        let mut annotated = plain.clone();
        annotated.note = Some(QuoteNote::try_from("Why & how?".to_owned()).unwrap());
        let rendered = render_quotes(&[plain, annotated.clone()], crate::language::Language::EN)
            .expect("render quotes");
        let source = concat!(
            "<source_message message_id=\"baka/7\" turn_id=\"turn-7\">\n",
            "Original &lt;summary&gt; &amp; details\n",
            "</source_message>\n",
            "<excerpt>\n",
            "chosen &lt;excerpt&gt;\n",
            "</excerpt>"
        );
        assert!(rendered.contains(&format!(
            "<quoted_excerpt label=\"Baka\">\n{source}\n</quoted_excerpt>"
        )));
        assert!(rendered.contains(
            "<annotated_excerpt label=\"Baka\">\n<excerpt>\nchosen &lt;excerpt&gt;\n</excerpt>\n<user_comment>\nWhy &amp; how?\n</user_comment>\n</annotated_excerpt>"
        ));
        assert_eq!(rendered.matches("<source_message").count(), 1);
        assert_eq!(
            rendered
                .matches("Original &lt;summary&gt; &amp; details")
                .count(),
            1
        );
        let mut invalid = annotated;
        invalid.source_snapshot = Some("  ".into());
        assert_eq!(
            super::super::validate_quotes(&[invalid]),
            Err("invalid draft quotes")
        );
    }

    #[test]
    fn rewrite_room_explicit_mention_uris_rewrites_only_explicit_mentions_and_avoids_noop_clone() {
        let plain = String::from("no links at all");
        let plain_ptr = plain.as_ptr();
        let kept = rewrite_room_explicit_mention_uris(plain, |_| Some("maka://session/x".into()));
        assert_eq!(kept.as_ptr(), plain_ptr);

        let unchanged =
            String::from("ping [@Guest](maka://session/guest_agent_1) [notes](maka://session/s1)");
        let unchanged_ptr = unchanged.as_ptr();
        let same = rewrite_room_explicit_mention_uris(unchanged, |candidate| {
            (candidate == "guest_agent_1").then(|| "maka://session/guest_agent_1".into())
        });
        assert_eq!(same.as_ptr(), unchanged_ptr);

        let root = "a".repeat(64);
        let input = format!(
            "ping [@Local](maka://session/s1) [@Qualified](maka://root/{root}/session/s1) [notes](maka://session/s1)"
        );
        let rewritten = rewrite_room_explicit_mention_uris(input, |_| {
            Some("maka://session/agent_projected".into())
        });
        assert_eq!(
            rewritten,
            "ping [@Local](maka://session/agent_projected) [@Qualified](maka://session/agent_projected) [notes](maka://session/s1)"
        );
    }
}
