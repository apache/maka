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

fn extract_references(text: &str, allow_qualified: bool) -> Vec<SessionReference> {
    let mut found: Vec<SessionReference> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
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
        let candidate = text[id_start..id_start + rel_end].trim_end_matches('/');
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
            if let Some(&idx) = seen.get(candidate) {
                // Upgrade an earlier plain link if an explicit @mention for the same session appears later.
                if explicit_mention && !found[idx].explicit_mention {
                    found[idx].kind = kind;
                    found[idx].explicit_mention = true;
                    found[idx].label = label;
                }
            } else {
                seen.insert(candidate.to_owned(), found.len());
                found.push(SessionReference {
                    kind,
                    label,
                    session_id: candidate.to_owned(),
                    explicit_mention,
                });
            }
        }
        i = id_start + rel_end + 1;
    }
    found
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomMentionTarget {
    pub display_name: String,
    pub target: Option<String>,
    pub preferred: bool,
}

enum MentionResolution {
    Resolved(String),
    Ignored,
}

struct CompiledMentionCandidate {
    name: String,
    resolution: MentionResolution,
}

pub fn normalize_plain_room_mentions(text: &str, targets: &[RoomMentionTarget]) -> String {
    if !text.contains('@') || targets.is_empty() {
        return text.to_owned();
    }
    let candidates = compile_mention_candidates(targets);
    if candidates.is_empty() {
        return text.to_owned();
    }

    let bytes = text.as_bytes();
    let mut i = 0;
    let mut last_copied = 0;
    let mut out: Option<String> = None;
    let mut at_line_start = true;
    let mut scan = MentionScanState::default();

    while i < bytes.len() {
        if at_line_start && let Some(end) = skip_fenced_code_block(text, i) {
            i = end;
            at_line_start = true;
            continue;
        }
        if bytes[i] == b'\n' {
            i += 1;
            at_line_start = true;
            continue;
        }
        at_line_start = false;

        if bytes[i] == b'`' {
            if let Some(end) = inline_code_span_end(text, i, &mut scan) {
                at_line_start = end > 0 && bytes[end - 1] == b'\n';
                i = end;
            } else {
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
            }
            continue;
        }

        if bytes[i] == b'[' {
            if let Some(end) = markdown_link_end(text, i, &mut scan) {
                at_line_start = end > 0 && bytes[end - 1] == b'\n';
                i = end;
                continue;
            }
            i += 1;
            continue;
        }

        if bytes[i] == b'\\' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'\\' | b'@') {
            i += 2;
            continue;
        }

        if bytes[i] == b'@' {
            let blocked_left = text[..i]
                .chars()
                .next_back()
                .is_some_and(is_blocked_mention_left);
            if !blocked_left {
                let rest = &text[i + 1..];
                let mut matched = false;
                for candidate in &candidates {
                    let Some(after) = rest.strip_prefix(candidate.name.as_str()) else {
                        continue;
                    };
                    let blocked_right = candidate
                        .name
                        .chars()
                        .next_back()
                        .is_some_and(is_ascii_ident_char)
                        && after.chars().next().is_some_and(is_ascii_ident_char);
                    if blocked_right {
                        continue;
                    }
                    match &candidate.resolution {
                        MentionResolution::Resolved(uri) => {
                            let buf =
                                out.get_or_insert_with(|| String::with_capacity(text.len() + 32));
                            buf.push_str(&text[last_copied..i]);
                            buf.push_str("[@");
                            append_escaped_mention_label(&candidate.name, buf);
                            buf.push_str("](");
                            buf.push_str(uri);
                            buf.push(')');
                            i += 1 + candidate.name.len();
                            last_copied = i;
                        }
                        MentionResolution::Ignored => {
                            i += 1 + candidate.name.len();
                        }
                    }
                    matched = true;
                    break;
                }
                if matched {
                    continue;
                }
            }
            i += 1;
            continue;
        }

        i += 1;
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&text[last_copied..]);
            buf
        }
        None => text.to_owned(),
    }
}

fn compile_mention_candidates(targets: &[RoomMentionTarget]) -> Vec<CompiledMentionCandidate> {
    let mut grouped: std::collections::HashMap<&str, Vec<(Option<String>, bool)>> =
        std::collections::HashMap::new();
    for entry in targets {
        let name = entry.display_name.trim();
        if name.is_empty() || name.contains(['\n', '\r']) {
            continue;
        }
        let uri = match &entry.target {
            Some(raw) => {
                let Some(formatted) = format_room_mention_uri(raw) else {
                    continue;
                };
                Some(formatted)
            }
            None => None,
        };
        let preferred = uri.is_some() && entry.preferred;
        let list = grouped.entry(name).or_default();
        if let Some(existing) = list
            .iter_mut()
            .find(|(existing_uri, _)| *existing_uri == uri)
        {
            existing.1 |= preferred;
        } else {
            list.push((uri, preferred));
        }
    }

    let mut candidates: Vec<CompiledMentionCandidate> = grouped
        .into_iter()
        .map(|(name, entries)| {
            let resolution = if entries.len() == 1 {
                match entries.into_iter().next().unwrap().0 {
                    Some(uri) => MentionResolution::Resolved(uri),
                    None => MentionResolution::Ignored,
                }
            } else {
                let mut preferred = entries
                    .into_iter()
                    .filter_map(|(uri, pref)| pref.then_some(uri).flatten());
                match (preferred.next(), preferred.next()) {
                    (Some(uri), None) => MentionResolution::Resolved(uri),
                    _ => MentionResolution::Ignored,
                }
            };
            CompiledMentionCandidate {
                name: name.to_owned(),
                resolution,
            }
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.name
            .len()
            .cmp(&a.name.len())
            .then_with(|| a.name.cmp(&b.name))
    });
    candidates
}

fn format_room_mention_uri(target: &str) -> Option<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("maka://session/") || trimmed.starts_with("maka://root/") {
        Some(trimmed.to_owned())
    } else {
        Some(format!("maka://session/{trimmed}"))
    }
}

#[derive(Default)]
struct MentionScanState {
    unclosed_code_lens: std::collections::HashSet<usize>,
    code_scan_steps: usize,
    code_runs_by_len: Option<std::collections::HashMap<usize, Vec<usize>>>,
    no_close_bracket_before: usize,
    no_close_paren_before: usize,
    paren_line_index: Option<(usize, usize, std::collections::HashMap<usize, usize>)>,
}

fn is_ascii_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn is_blocked_mention_left(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-' | '+' | '/')
}

fn append_escaped_mention_label(label: &str, out: &mut String) {
    for ch in label.chars() {
        match ch {
            '\\' | '[' | ']' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
}

fn skip_fenced_code_block(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut pos = start;
    let mut indent = 0;
    while pos < bytes.len() && bytes[pos] == b' ' && indent < 3 {
        pos += 1;
        indent += 1;
    }
    if pos >= bytes.len() || (bytes[pos] != b'`' && bytes[pos] != b'~') {
        return None;
    }
    let fence_byte = bytes[pos];
    let fence_start = pos;
    while pos < bytes.len() && bytes[pos] == fence_byte {
        pos += 1;
    }
    let fence_len = pos - fence_start;
    if fence_len < 3 {
        return None;
    }
    let line_end = text[pos..]
        .find('\n')
        .map_or(text.len(), |rel| pos + rel + 1);
    if fence_byte == b'`' && text[pos..line_end].contains('`') {
        return None;
    }

    let mut cursor = line_end;
    while cursor < bytes.len() {
        let next_end = text[cursor..]
            .find('\n')
            .map_or(text.len(), |rel| cursor + rel + 1);
        if is_fence_closer(&text[cursor..next_end], fence_byte, fence_len) {
            return Some(next_end);
        }
        cursor = next_end;
    }
    Some(text.len())
}

fn is_fence_closer(line: &str, fence_byte: u8, fence_len: usize) -> bool {
    let bytes = line.as_bytes();
    let mut pos = 0;
    let mut indent = 0;
    while pos < bytes.len() && bytes[pos] == b' ' && indent < 3 {
        pos += 1;
        indent += 1;
    }
    let start = pos;
    while pos < bytes.len() && bytes[pos] == fence_byte {
        pos += 1;
    }
    if pos - start < fence_len {
        return false;
    }
    bytes[pos..]
        .iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}

fn index_backtick_runs(text: &str) -> std::collections::HashMap<usize, Vec<usize>> {
    let bytes = text.as_bytes();
    let mut runs: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    let mut pos = 0;
    while pos < bytes.len() {
        if bytes[pos] == b'`' {
            let run_start = pos;
            while pos < bytes.len() && bytes[pos] == b'`' {
                pos += 1;
            }
            runs.entry(pos - run_start).or_default().push(run_start);
        } else {
            pos += 1;
        }
    }
    runs
}

fn inline_code_span_end(text: &str, start: usize, state: &mut MentionScanState) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut pos = start;
    while pos < bytes.len() && bytes[pos] == b'`' {
        pos += 1;
    }
    let ticks = pos - start;
    if state.unclosed_code_lens.contains(&ticks) {
        return None;
    }
    if state.code_runs_by_len.is_none() && state.code_scan_steps >= text.len() {
        state.code_runs_by_len = Some(index_backtick_runs(text));
    }
    if let Some(runs) = &state.code_runs_by_len {
        let positions = runs.get(&ticks)?;
        let idx = positions.partition_point(|&run_start| run_start <= start);
        if let Some(&close_start) = positions.get(idx) {
            return Some(close_start + ticks);
        }
        state.unclosed_code_lens.insert(ticks);
        return None;
    }

    while pos < bytes.len() {
        state.code_scan_steps += 1;
        if state.code_scan_steps > text.len() {
            let runs = index_backtick_runs(text);
            let matched = runs.get(&ticks).and_then(|positions| {
                let idx = positions.partition_point(|&run_start| run_start <= start);
                positions.get(idx).map(|&close_start| close_start + ticks)
            });
            state.code_runs_by_len = Some(runs);
            if matched.is_none() {
                state.unclosed_code_lens.insert(ticks);
            }
            return matched;
        }
        if bytes[pos] == b'`' {
            let run_start = pos;
            while pos < bytes.len() && bytes[pos] == b'`' {
                pos += 1;
            }
            if pos - run_start == ticks {
                return Some(pos);
            }
        } else {
            pos += 1;
        }
    }
    state.unclosed_code_lens.insert(ticks);
    None
}

fn index_paren_matches_in_line(
    text: &str,
    line_start: usize,
    line_end: usize,
) -> std::collections::HashMap<usize, usize> {
    let bytes = text.as_bytes();
    let mut stack = Vec::new();
    let mut matches = std::collections::HashMap::new();
    let mut pos = line_start;
    while pos < line_end {
        match bytes[pos] {
            b'\\' if pos + 1 < line_end => {
                if let Some(next) = text[pos + 1..line_end].chars().next() {
                    pos += 1 + next.len_utf8();
                } else {
                    break;
                }
            }
            b'(' => {
                stack.push(pos);
                pos += 1;
            }
            b')' => {
                pos += 1;
                if let Some(open) = stack.pop() {
                    matches.insert(open, pos);
                }
            }
            _ => {
                pos += 1;
            }
        }
    }
    matches
}

fn markdown_link_end(text: &str, start: usize, state: &mut MentionScanState) -> Option<usize> {
    if start < state.no_close_bracket_before {
        return None;
    }
    let bytes = text.as_bytes();
    let mut j = start + 1;
    let mut closed = false;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' if j + 1 < bytes.len() => {
                let next = text[j + 1..].chars().next()?;
                j += 1 + next.len_utf8();
            }
            b'`' => {
                if let Some(end) = inline_code_span_end(text, j, state) {
                    j = end;
                } else {
                    while j < bytes.len() && bytes[j] == b'`' {
                        j += 1;
                    }
                }
            }
            b'\n' => {
                let rest = &text[j + 1..];
                if rest.starts_with('\n') || rest.starts_with("\r\n") {
                    state.no_close_bracket_before = state.no_close_bracket_before.max(j);
                    return None;
                }
                j += 1;
            }
            b'[' => return None,
            b']' => {
                j += 1;
                closed = true;
                break;
            }
            _ => {
                j += 1;
            }
        }
    }
    if !closed {
        state.no_close_bracket_before = bytes.len();
        return None;
    }
    if j >= bytes.len() || bytes[j] != b'(' {
        return None;
    }
    if j < state.no_close_paren_before {
        return None;
    }
    if let Some((line_start, line_end, matches)) = &state.paren_line_index
        && j >= *line_start
        && j < *line_end
    {
        return matches.get(&j).copied();
    }

    let mut k = j + 1;
    let mut paren_depth = 1usize;
    let mut saw_close_paren = false;
    while k < bytes.len() {
        match bytes[k] {
            b'\\' if k + 1 < bytes.len() => {
                let next = text[k + 1..].chars().next()?;
                k += 1 + next.len_utf8();
            }
            b'\n' | b'\r' => {
                if !saw_close_paren {
                    state.no_close_paren_before = state.no_close_paren_before.max(k);
                } else {
                    let matches = index_paren_matches_in_line(text, j, k);
                    state.paren_line_index = Some((j, k, matches));
                }
                return None;
            }
            b'(' => {
                paren_depth += 1;
                k += 1;
            }
            b')' => {
                saw_close_paren = true;
                paren_depth -= 1;
                k += 1;
                if paren_depth == 0 {
                    return Some(k);
                }
            }
            _ => {
                k += 1;
            }
        }
    }
    if !saw_close_paren {
        state.no_close_paren_before = bytes.len();
    } else {
        let matches = index_paren_matches_in_line(text, j, bytes.len());
        state.paren_line_index = Some((j, bytes.len(), matches));
    }
    None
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

pub fn render_quotes(
    quotes: &[QuoteRef],
    language: crate::language::Language,
) -> Result<String, String> {
    let mut text = String::new();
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
            append_escaped_quote(&mut text, &quote.text, false);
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
        assert!(rendered.contains(r#"<quoted_excerpt label="Baka">"#));

        // Multiple is_reply entries must be rejected.
        let err = super::super::validate_quotes(&[reply.clone(), reply]).unwrap_err();
        assert_eq!(err, "at most one reply target is allowed");
    }
}

#[cfg(test)]
mod plain_room_mention_tests {
    use super::*;

    fn target(name: &str, id: &str) -> RoomMentionTarget {
        RoomMentionTarget {
            display_name: name.into(),
            target: Some(id.into()),
            preferred: false,
        }
    }

    fn preferred_target(name: &str, id: &str) -> RoomMentionTarget {
        RoomMentionTarget {
            display_name: name.into(),
            target: Some(id.into()),
            preferred: true,
        }
    }

    #[test]
    fn normalizes_chinese_english_and_remote_targets_with_longest_match_first() {
        let remote_uri = format!("maka://root/{}/session/s_remote_dev", "a".repeat(64));
        let targets = vec![
            target("开发工程师", "s_dev"),
            target("开发工程师 · 开发团队", &remote_uri),
            target("产品经理", "s_pm"),
            target("Alice", "s_alice"),
        ];

        let input =
            "请@产品经理帮忙，@开发工程师 · 开发团队 先看接口，@开发工程师 补单测，@Alice! 复查。";
        let normalized = normalize_plain_room_mentions(input, &targets);
        assert_eq!(
            normalized,
            format!(
                "请[@产品经理](maka://session/s_pm)帮忙，[@开发工程师 · 开发团队]({remote_uri}) 先看接口，[@开发工程师](maka://session/s_dev) 补单测，[@Alice](maka://session/s_alice)! 复查。"
            )
        );

        let refs = extract_room_session_references(&normalized);
        assert_eq!(refs.len(), 4);
        assert!(refs.iter().all(|r| r.explicit_mention));
        assert_eq!(refs[0].session_id, "s_pm");
        assert_eq!(refs[1].session_id, remote_uri);
        assert_eq!(refs[2].session_id, "s_dev");
        assert_eq!(refs[3].session_id, "s_alice");
    }

    #[test]
    fn skips_fenced_code_blocks_inline_code_and_existing_markdown_links() {
        let targets = vec![target("产品经理", "s_pm"), target("PM", "s_en_pm")];
        let input = concat!(
            "Existing [@产品经理](maka://session/s_pm) and [see @产品经理](https://example.com/a_(b))\n",
            "[紧急] @产品经理 请看一下\n",
            "Inline `@产品经理` and ``keep `@PM` raw`` and stray ` @PM\n",
            "   ```rust\n",
            "// @产品经理 inside backtick fence\n",
            "   ```\n",
            "~~~~\n",
            "@PM inside tilde fence\n",
            "~~~\n",
            "still inside 4-tilde fence @产品经理\n",
            "~~~~\n",
            "After fence @PM ready",
        );

        let normalized = normalize_plain_room_mentions(input, &targets);
        let expected = concat!(
            "Existing [@产品经理](maka://session/s_pm) and [see @产品经理](https://example.com/a_(b))\n",
            "[紧急] [@产品经理](maka://session/s_pm) 请看一下\n",
            "Inline `@产品经理` and ``keep `@PM` raw`` and stray ` [@PM](maka://session/s_en_pm)\n",
            "   ```rust\n",
            "// @产品经理 inside backtick fence\n",
            "   ```\n",
            "~~~~\n",
            "@PM inside tilde fence\n",
            "~~~\n",
            "still inside 4-tilde fence @产品经理\n",
            "~~~~\n",
            "After fence [@PM](maka://session/s_en_pm) ready",
        );
        assert_eq!(normalized, expected);
    }

    #[test]
    fn respects_left_and_right_ascii_boundaries_and_avoids_emails() {
        let targets = vec![target("PM", "s_pm"), target("example", "s_ex")];
        let input = "mail user@example.com foo_@PM @PMO @PM2 @PM_lead @PM, (@PM) 中文@PM";
        let normalized = normalize_plain_room_mentions(input, &targets);
        assert_eq!(
            normalized,
            "mail user@example.com foo_@PM @PMO @PM2 @PM_lead [@PM](maka://session/s_pm), ([@PM](maka://session/s_pm)) 中文[@PM](maka://session/s_pm)"
        );
    }

    #[test]
    fn fails_closed_on_ambiguous_duplicates_unless_single_preferred_target() {
        let ambiguous = vec![
            target("开发工程师", "s_dev_1"),
            target("开发工程师", "s_dev_2"),
            target("开发", "s_dev_short"),
        ];
        assert_eq!(
            normalize_plain_room_mentions("请@开发工程师 排查", &ambiguous),
            "请@开发工程师 排查"
        );

        let disambiguated = vec![
            target("开发工程师", "s_dev_1"),
            preferred_target("开发工程师", "s_dev_2"),
        ];
        assert_eq!(
            normalize_plain_room_mentions("请@开发工程师 排查", &disambiguated),
            "请[@开发工程师](maka://session/s_dev_2) 排查"
        );

        let double_preferred = vec![
            preferred_target("开发工程师", "s_dev_1"),
            preferred_target("开发工程师", "s_dev_2"),
        ];
        assert_eq!(
            normalize_plain_room_mentions("请@开发工程师 排查", &double_preferred),
            "请@开发工程师 排查"
        );
    }

    #[test]
    fn escapes_brackets_and_backslashes_so_extract_round_trips() {
        let targets = vec![target(r"Dev [Core]\1", "s_core")];
        let normalized = normalize_plain_room_mentions(r"Hi @Dev [Core]\1 check this", &targets);
        assert_eq!(
            normalized,
            r"Hi [@Dev \[Core\]\\1](maka://session/s_core) check this"
        );

        let refs = extract_room_session_references(&normalized);
        assert_eq!(
            refs,
            vec![SessionReference {
                kind: SessionReferenceKind::Conversation,
                label: r"Dev [Core]\1".into(),
                session_id: "s_core".into(),
                explicit_mention: true,
            }]
        );
    }

    #[test]
    fn fast_paths_when_no_at_or_no_targets() {
        let targets = vec![target("Alice", "s_alice")];
        assert_eq!(
            normalize_plain_room_mentions("plain text without mention", &targets),
            "plain text without mention"
        );
        assert_eq!(
            normalize_plain_room_mentions("@Alice hello", &[]),
            "@Alice hello"
        );
    }

    #[test]
    fn skips_email_punctuation_bare_urls_and_escaped_at() {
        let targets = vec![
            target("example", "s_ex"),
            target("Alice", "s_alice"),
            target("Dev", "s_dev"),
            target("产品经理", "s_pm"),
        ];
        let input = r"first.last@example.com a+b@example.com foo.@Dev foo-@Dev foo+@Dev https://x.com/@Alice \@产品经理 \\@产品经理 (@Alice)";
        let normalized = normalize_plain_room_mentions(input, &targets);
        assert_eq!(
            normalized,
            r"first.last@example.com a+b@example.com foo.@Dev foo-@Dev foo+@Dev https://x.com/@Alice \@产品经理 \\[@产品经理](maka://session/s_pm) ([@Alice](maka://session/s_alice))"
        );
    }

    #[test]
    fn scales_linearly_on_pathological_unclosed_markdown_and_backticks() {
        let targets = vec![target("Dev", "s_dev")];
        let token = "[@Dev](maka://session/s_dev)";

        let unclosed_brackets = format!("{}@Dev", "[x ".repeat(20_000));
        assert_eq!(
            normalize_plain_room_mentions(&unclosed_brackets, &targets),
            format!("{}{token}", "[x ".repeat(20_000))
        );

        let nested_brackets = format!("{}] @Dev", "[[[".repeat(20_000));
        assert_eq!(
            normalize_plain_room_mentions(&nested_brackets, &targets),
            format!("{}] {token}", "[[[".repeat(20_000))
        );

        let unclosed_parens = format!("{}@Dev", "[a]((".repeat(20_000));
        assert_eq!(
            normalize_plain_room_mentions(&unclosed_parens, &targets),
            format!("{}{token}", "[a]((".repeat(20_000))
        );

        let unbalanced_with_valid_link = format!("{}{token} @Dev", "[a]((() ".repeat(20_000));
        assert_eq!(
            normalize_plain_room_mentions(&unbalanced_with_valid_link, &targets),
            format!("{}{token} {token}", "[a]((() ".repeat(20_000))
        );

        let many_backticks = format!("{}@Dev", "` ".repeat(20_000));
        assert_eq!(
            normalize_plain_room_mentions(&many_backticks, &targets),
            format!("{}{token}", "` ".repeat(20_000))
        );

        let mut varying_unclosed = String::new();
        for len in 1..=200 {
            for _ in 0..len {
                varying_unclosed.push('`');
            }
            varying_unclosed.push(' ');
        }
        let varying_input = format!("{varying_unclosed}@Dev");
        assert_eq!(
            normalize_plain_room_mentions(&varying_input, &targets),
            format!("{varying_unclosed}{token}")
        );
    }
}
