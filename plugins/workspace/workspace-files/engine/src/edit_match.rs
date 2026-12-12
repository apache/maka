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

use crate::{
    edit_index::{Index, js_space, starts},
    failed,
};
use maka_agent_facts::tools::ToolError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditMatchStrategy {
    #[serde(rename = "exact")]
    Exact,
    #[serde(rename = "line-trimmed")]
    LineTrimmed,
    #[serde(rename = "whitespace")]
    Whitespace,
    #[serde(rename = "escape")]
    Escape,
}

fn lines(s: &str) -> usize {
    1 + s.bytes().filter(|b| *b == b'\n').count()
}
fn trimmed_len(s: &str) -> usize {
    s.trim_matches(js_space).encode_utf16().count()
}

struct NormalizedSource {
    text: String,
    /// Maps each byte offset in `text` (`0..=text.len()`) back to its exact
    /// byte offset in the original `source`.
    map: Vec<usize>,
}

fn normalize_crlf(source: &str) -> NormalizedSource {
    let bytes = source.as_bytes();
    let mut text = String::with_capacity(source.len());
    let mut map = Vec::with_capacity(source.len() + 1);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            map.push(i);
            text.push('\n');
            i += 2;
        } else {
            let ch = source[i..].chars().next().expect("valid UTF-8 boundary");
            let len = ch.len_utf8();
            for offset in 0..len {
                map.push(i + offset);
            }
            text.push(ch);
            i += len;
        }
    }
    map.push(bytes.len());
    NormalizedSource { text, map }
}

fn use_crlf_for_replacement(source: &str, span: &Range<usize>) -> bool {
    let matched = &source[span.clone()];
    if matched.contains("\r\n") {
        return true;
    }
    if matched.contains('\n') {
        return false;
    }
    if let Some(rel) = source[span.end..].find('\n') {
        let nl = span.end + rel;
        return nl > 0 && source.as_bytes()[nl - 1] == b'\r';
    }
    if let Some(prev_nl) = source[..span.start].rfind('\n') {
        return prev_nl > 0 && source.as_bytes()[prev_nl - 1] == b'\r';
    }
    if let Some(first_nl) = source.find('\n') {
        return first_nl > 0 && source.as_bytes()[first_nl - 1] == b'\r';
    }
    false
}

fn to_crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.bytes().filter(|b| *b == b'\n').count());
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            if i > 0 && bytes[i - 1] == b'\r' {
                i += 1;
                continue;
            }
            out.push_str(&text[start..i]);
            out.push_str("\r\n");
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[start..]);
    out
}

fn find_span(source: &str, old: &str) -> Result<(Range<usize>, EditMatchStrategy), ToolError> {
    let found = source.find(old);
    // Comparing first and last starts also detects overlapping occurrences.
    if found.is_some() && source.rfind(old) != found {
        return Err(failed("Edit exact match is not unique"));
    }
    if let Some(offset) = found {
        Ok((offset..offset + old.len(), EditMatchStrategy::Exact))
    } else {
        if trimmed_len(old) < 5 {
            return Err(failed("Edit old_string is too short for a non-exact match"));
        }
        if source.contains('\0') {
            return Err(failed("Edit refuses non-exact match in binary text"));
        }
        fuzzy(source, old)
    }
}

pub(crate) fn replace(
    source: &str,
    old: &str,
    new: &str,
    path: &str,
) -> Result<(String, Value), ToolError> {
    if old.is_empty() || old == new {
        return Err(failed("Edit requires nonempty, different old_string"));
    }
    let normalize_match = source.contains("\r\n")
        && !old.contains('\r')
        && (!new.contains('\r') || normalize_crlf(new).text != old);
    let (span, strategy) = if normalize_match {
        let normalized = normalize_crlf(source);
        let (norm_span, strategy) = find_span(&normalized.text, old)?;
        (
            normalized.map[norm_span.start]..normalized.map[norm_span.end],
            strategy,
        )
    } else {
        find_span(source, old)?
    };
    let replacement: Cow<'_, str> = if normalize_match
        && !new.contains('\r')
        && new.contains('\n')
        && use_crlf_for_replacement(source, &span)
    {
        Cow::Owned(to_crlf(new))
    } else {
        Cow::Borrowed(new)
    };
    let length = source.len() - span.len() + replacement.len();
    let mut content = String::with_capacity(length);
    content.push_str(&source[..span.start]);
    content.push_str(&replacement);
    content.push_str(&source[span.end..]);
    let start = lines(&source[..span.start]);
    let matched = &source[span];
    let end = start + lines(matched) - usize::from(matched.ends_with('\n')) - 1;
    Ok((
        content,
        json!({"ok":true,"path":path,"replacements":1,"matchedVia":strategy,"startLine":start,"endLine":end}),
    ))
}

// Full-span candidates are generated by indexed equality, never anchors or
// hashes. Each stage scans once. Candidate uniqueness needs only two full-file
// searches: any repeated candidate is already fatal, including overlapping ones.
fn fuzzy(source: &str, old: &str) -> Result<(Range<usize>, EditMatchStrategy), ToolError> {
    let text_lines: Vec<_> = source.split('\n').collect();
    let mut offsets = Vec::with_capacity(text_lines.len());
    let mut offset = 0;
    for line in &text_lines {
        offsets.push(offset);
        offset += line.len() + 1;
    }
    let line_content_len = |idx: usize| -> usize {
        let line = text_lines[idx];
        if idx + 1 < text_lines.len() && line.ends_with('\r') && !old.ends_with('\r') {
            line.len() - 1
        } else {
            line.len()
        }
    };
    let mut old_lines: Vec<_> = old.split('\n').collect();
    if old.ends_with('\n') {
        old_lines.pop();
    }
    let trimmed: Vec<_> = text_lines
        .iter()
        .map(|s| s.trim_matches(js_space))
        .collect();
    let pattern: Vec<_> = old_lines.iter().map(|s| s.trim_matches(js_space)).collect();
    let hits = starts(&trimmed, &pattern);
    let mut candidate = None;
    for (i, hit) in hits.iter().enumerate().take(text_lines.len()) {
        if !hit || i + pattern.len() > text_lines.len() {
            continue;
        }
        let last = i + pattern.len() - 1;
        if old.ends_with('\n') && last + 1 == text_lines.len() {
            continue;
        }
        let end = if old.ends_with('\n') {
            offsets[last] + text_lines[last].len() + 1
        } else {
            offsets[last] + line_content_len(last)
        };
        consider(source, &mut candidate, offsets[i]..end)?;
    }
    if let Some(span) = candidate {
        return guarded(source, old, span, EditMatchStrategy::LineTrimmed);
    }
    for escape in [false, true] {
        let index = Index::new(source, escape);
        let old_index = Index::new(old, escape);
        let pattern = if escape {
            old_index.text.as_str()
        } else {
            old_index.text.trim_matches(' ')
        };
        let hits = starts(index.text.as_bytes(), pattern.as_bytes());
        let short_hits = if escape && pattern.ends_with('\\') {
            Some(starts(
                index.text.as_bytes(),
                &pattern.as_bytes()[..pattern.len() - 1],
            ))
        } else {
            None
        };
        if escape {
            // The source permits a direct unescaped substring, as well as blocks.
            if let Some(start) = source.find(pattern) {
                consider(source, &mut candidate, start..start + pattern.len())?;
            }
        }
        let count = if escape { lines(pattern) } else { lines(old) };
        if count <= text_lines.len() && !pattern.is_empty() {
            for i in 0..=text_lines.len() - count {
                let last = i + count - 1;
                let end = offsets[last] + line_content_len(last);
                let (a, b, dangling) = index.window(offsets[i], end, escape);
                let matches = if dangling {
                    short_hits
                        .as_ref()
                        .is_some_and(|hits| b - a + 1 == pattern.len() && hits[a])
                } else {
                    b - a == pattern.len() && hits[a]
                };
                if matches {
                    consider(source, &mut candidate, offsets[i]..end)?;
                }
            }
        }
        if let Some(span) = candidate {
            let strategy = if escape {
                EditMatchStrategy::Escape
            } else {
                EditMatchStrategy::Whitespace
            };
            return guarded(source, old, span, strategy);
        }
    }
    Err(failed("Edit old_string not found"))
}

fn consider(
    source: &str,
    candidate: &mut Option<Range<usize>>,
    span: Range<usize>,
) -> Result<(), ToolError> {
    if span.is_empty() || candidate.as_ref() == Some(&span) {
        return Ok(());
    }
    if candidate.is_some() {
        return Err(failed(
            "Edit fuzzy match has different candidates; provide more exact context",
        ));
    }
    let text = &source[span.clone()];
    let first = source.find(text).expect("candidate is a source span");
    if source.rfind(text) != Some(first) {
        return Err(failed(
            "Edit fuzzy span occurs more than once; provide more exact context",
        ));
    }
    *candidate = Some(first..first + text.len());
    Ok(())
}

fn guarded(
    source: &str,
    old: &str,
    span: Range<usize>,
    strategy: EditMatchStrategy,
) -> Result<(Range<usize>, EditMatchStrategy), ToolError> {
    let matched = &source[span.clone()];
    let old_lines = lines(old);
    if lines(matched) >= (old_lines + 3).max(old_lines * 2)
        || (old_lines > 1
            && trimmed_len(matched) > (trimmed_len(old) + 500).max(trimmed_len(old) * 4))
    {
        return Err(failed(
            "Edit fuzzy matched span is much larger than old_string",
        ));
    }
    Ok((span, strategy))
}
