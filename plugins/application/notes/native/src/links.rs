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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use maka_notes_api::{
    BacklinksInput, BacklinksOutput, NoteBacklink, NoteLinkMatchKind, NoteLinkSyntax,
    ResolveLinkInput, ResolveLinkOutput,
};

use crate::{SummaryMap, ax, scan_summaries_sync, split_frontmatter};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExtractedNoteLink {
    pub(crate) syntax: NoteLinkSyntax,
    pub(crate) target: String,
}

#[derive(Clone, Debug)]
struct InboundLinkRecord {
    source_id: String,
    matched_targets: Vec<String>,
    match_kind: NoteLinkMatchKind,
}

#[derive(Default)]
pub(crate) struct LinkIndex {
    by_id_lower: HashMap<String, Vec<String>>,
    by_title_lower: HashMap<String, Vec<String>>,
    by_leaf_lower: HashMap<String, Vec<String>>,
    inbound_by_id: HashMap<String, Vec<InboundLinkRecord>>,
}

pub(crate) struct CachedLinkIndex {
    snapshot: SummaryMap,
    index: Arc<LinkIndex>,
}

pub(crate) type LinkIndexCache = Arc<Mutex<Option<CachedLinkIndex>>>;

pub(crate) fn new_link_index_cache() -> LinkIndexCache {
    Arc::new(Mutex::new(None))
}

fn snapshots_match(left: &SummaryMap, right: &SummaryMap) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right.iter())
        .all(|((lk, lv), (rk, rv))| lk == rk && Arc::ptr_eq(lv, rv))
}

fn match_kind_rank(kind: NoteLinkMatchKind) -> u8 {
    match kind {
        NoteLinkMatchKind::ExactId => 0,
        NoteLinkMatchKind::Title => 1,
        NoteLinkMatchKind::UniqueLeafId => 2,
    }
}

fn sort_summaries(summaries: &mut [maka_notes_api::NoteSummary]) {
    summaries.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn collect_summaries(summaries: &SummaryMap, ids: &[String]) -> Vec<maka_notes_api::NoteSummary> {
    let mut out: Vec<_> = ids
        .iter()
        .filter_map(|id| summaries.get(id).map(|entry| entry.summary.clone()))
        .collect();
    sort_summaries(&mut out);
    out
}

impl LinkIndex {
    pub(crate) fn build(summaries: &SummaryMap) -> Self {
        let mut by_id_lower: HashMap<String, Vec<String>> = HashMap::with_capacity(summaries.len());
        let mut by_title_lower: HashMap<String, Vec<String>> =
            HashMap::with_capacity(summaries.len());
        let mut by_leaf_lower: HashMap<String, Vec<String>> =
            HashMap::with_capacity(summaries.len());

        for (id, cached) in summaries {
            by_id_lower
                .entry(id.to_lowercase())
                .or_default()
                .push(id.clone());
            let title = cached.summary.title.trim();
            if !title.is_empty() {
                by_title_lower
                    .entry(title.to_lowercase())
                    .or_default()
                    .push(id.clone());
            }
            if let Some(leaf) = id.rsplit('/').next().filter(|s| !s.is_empty()) {
                by_leaf_lower
                    .entry(leaf.to_lowercase())
                    .or_default()
                    .push(id.clone());
            }
        }

        let mut index = Self {
            by_id_lower,
            by_title_lower,
            by_leaf_lower,
            inbound_by_id: HashMap::new(),
        };

        let mut inbound_map: HashMap<String, BTreeMap<String, (Vec<String>, NoteLinkMatchKind)>> =
            HashMap::new();

        for (source_id, cached) in summaries {
            for link in &cached.link_refs {
                let resolved = index.resolve_id(summaries, &link.target, link.syntax);
                if let ResolveIdOutcome::Resolved {
                    id: target_id,
                    matched_by,
                } = resolved
                {
                    if target_id == *source_id {
                        continue;
                    }
                    let entry = inbound_map
                        .entry(target_id)
                        .or_default()
                        .entry(source_id.clone())
                        .or_insert_with(|| (Vec::new(), matched_by));
                    if !entry
                        .0
                        .iter()
                        .any(|existing| existing.to_lowercase() == link.target.to_lowercase())
                    {
                        entry.0.push(link.target.clone());
                    }
                    if match_kind_rank(matched_by) < match_kind_rank(entry.1) {
                        entry.1 = matched_by;
                    }
                }
            }
        }

        for (target_id, sources) in inbound_map {
            let mut records: Vec<InboundLinkRecord> = sources
                .into_iter()
                .map(
                    |(source_id, (matched_targets, match_kind))| InboundLinkRecord {
                        source_id,
                        matched_targets,
                        match_kind,
                    },
                )
                .collect();
            records.sort_by(|a, b| {
                let a_ts = summaries
                    .get(&a.source_id)
                    .map_or(0, |s| s.summary.updated_at);
                let b_ts = summaries
                    .get(&b.source_id)
                    .map_or(0, |s| s.summary.updated_at);
                b_ts.cmp(&a_ts).then_with(|| a.source_id.cmp(&b.source_id))
            });
            index.inbound_by_id.insert(target_id, records);
        }

        index
    }

    fn resolve_id(
        &self,
        summaries: &SummaryMap,
        raw_target: &str,
        syntax: NoteLinkSyntax,
    ) -> ResolveIdOutcome {
        let has_note_scheme = has_note_uri_scheme(raw_target);
        let effective_syntax = match syntax {
            NoteLinkSyntax::Auto => {
                if has_note_scheme {
                    NoteLinkSyntax::NoteUri
                } else {
                    NoteLinkSyntax::Wikilink
                }
            }
            explicit => explicit,
        };

        let normalized = if has_note_scheme {
            normalize_note_uri_target(raw_target)
        } else {
            let cleaned = raw_target.trim().trim_matches('/');
            (!cleaned.is_empty()).then(|| cleaned.to_owned())
        };

        let Some(normalized) = normalized else {
            return ResolveIdOutcome::Missing {
                normalized_target: String::new(),
            };
        };

        if summaries.contains_key(&normalized) {
            return ResolveIdOutcome::Resolved {
                id: normalized,
                matched_by: NoteLinkMatchKind::ExactId,
            };
        }

        let lower = normalized.to_lowercase();
        if let Some(ids) = self.by_id_lower.get(&lower) {
            if ids.len() == 1 {
                return ResolveIdOutcome::Resolved {
                    id: ids[0].clone(),
                    matched_by: NoteLinkMatchKind::ExactId,
                };
            }
            if ids.len() > 1 {
                return ResolveIdOutcome::Ambiguous {
                    normalized_target: normalized,
                    ids: ids.clone(),
                    matched_by: NoteLinkMatchKind::ExactId,
                };
            }
        }

        if effective_syntax == NoteLinkSyntax::NoteUri {
            return ResolveIdOutcome::Missing {
                normalized_target: normalized,
            };
        }

        if let Some(ids) = self.by_title_lower.get(&lower) {
            if ids.len() == 1 {
                return ResolveIdOutcome::Resolved {
                    id: ids[0].clone(),
                    matched_by: NoteLinkMatchKind::Title,
                };
            }
            if ids.len() > 1 {
                return ResolveIdOutcome::Ambiguous {
                    normalized_target: normalized,
                    ids: ids.clone(),
                    matched_by: NoteLinkMatchKind::Title,
                };
            }
        }

        if !lower.contains('/')
            && let Some(ids) = self.by_leaf_lower.get(&lower)
        {
            if ids.len() == 1 {
                return ResolveIdOutcome::Resolved {
                    id: ids[0].clone(),
                    matched_by: NoteLinkMatchKind::UniqueLeafId,
                };
            }
            if ids.len() > 1 {
                return ResolveIdOutcome::Ambiguous {
                    normalized_target: normalized,
                    ids: ids.clone(),
                    matched_by: NoteLinkMatchKind::UniqueLeafId,
                };
            }
        }

        ResolveIdOutcome::Missing {
            normalized_target: normalized,
        }
    }

    pub(crate) fn resolve(
        &self,
        summaries: &SummaryMap,
        target: &str,
        syntax: NoteLinkSyntax,
    ) -> ResolveLinkOutput {
        match self.resolve_id(summaries, target, syntax) {
            ResolveIdOutcome::Resolved { id, matched_by } => {
                if let Some(cached) = summaries.get(&id) {
                    ResolveLinkOutput::Resolved {
                        note: cached.summary.clone(),
                        matched_by,
                    }
                } else {
                    ResolveLinkOutput::Missing {
                        normalized_target: id,
                    }
                }
            }
            ResolveIdOutcome::Ambiguous {
                normalized_target,
                ids,
                matched_by,
            } => ResolveLinkOutput::Ambiguous {
                normalized_target,
                candidates: collect_summaries(summaries, &ids),
                matched_by,
            },
            ResolveIdOutcome::Missing { normalized_target } => {
                ResolveLinkOutput::Missing { normalized_target }
            }
        }
    }

    pub(crate) fn backlinks(&self, summaries: &SummaryMap, raw_id: &str) -> BacklinksOutput {
        let normalized = normalize_note_uri_target(raw_id)
            .unwrap_or_else(|| raw_id.trim().trim_matches('/').to_owned());
        if normalized.is_empty() {
            return BacklinksOutput {
                target_id: String::new(),
                backlinks: Vec::new(),
            };
        }

        let target_id = if summaries.contains_key(&normalized) {
            normalized
        } else if let Some(ids) = self.by_id_lower.get(&normalized.to_lowercase())
            && ids.len() == 1
        {
            ids[0].clone()
        } else {
            normalized
        };

        let backlinks = self
            .inbound_by_id
            .get(&target_id)
            .map(|records| {
                records
                    .iter()
                    .filter_map(|record| {
                        let summary = summaries.get(&record.source_id)?.summary.clone();
                        Some(NoteBacklink {
                            note: summary,
                            matched_targets: record.matched_targets.clone(),
                            match_kind: record.match_kind,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        BacklinksOutput {
            target_id,
            backlinks,
        }
    }
}

enum ResolveIdOutcome {
    Resolved {
        id: String,
        matched_by: NoteLinkMatchKind,
    },
    Ambiguous {
        normalized_target: String,
        ids: Vec<String>,
        matched_by: NoteLinkMatchKind,
    },
    Missing {
        normalized_target: String,
    },
}

fn load_link_index_sync(
    notes_dir: &Path,
    summary_cache: &Mutex<SummaryMap>,
    link_index_cache: &LinkIndexCache,
) -> Result<(SummaryMap, Arc<LinkIndex>), String> {
    let (summaries, _folders) = scan_summaries_sync(notes_dir, summary_cache)?;
    if let Ok(guard) = link_index_cache.lock()
        && let Some(cached) = guard.as_ref()
        && snapshots_match(&cached.snapshot, &summaries)
    {
        return Ok((summaries, Arc::clone(&cached.index)));
    }
    let built = Arc::new(LinkIndex::build(&summaries));
    if let Ok(mut guard) = link_index_cache.lock() {
        *guard = Some(CachedLinkIndex {
            snapshot: summaries.clone(),
            index: Arc::clone(&built),
        });
    }
    Ok((summaries, built))
}

pub(crate) fn resolve_link_sync(
    notes_dir: &Path,
    summary_cache: &Mutex<SummaryMap>,
    link_index_cache: &LinkIndexCache,
    input: &ResolveLinkInput,
) -> Result<ResolveLinkOutput, String> {
    let (summaries, index) = load_link_index_sync(notes_dir, summary_cache, link_index_cache)?;
    Ok(index.resolve(&summaries, &input.target, input.syntax))
}

pub(crate) fn backlinks_sync(
    notes_dir: &Path,
    summary_cache: &Mutex<SummaryMap>,
    link_index_cache: &LinkIndexCache,
    input: &BacklinksInput,
) -> Result<BacklinksOutput, String> {
    let (summaries, index) = load_link_index_sync(notes_dir, summary_cache, link_index_cache)?;
    Ok(index.backlinks(&summaries, &input.id))
}

fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    let ch = *bytes.get(i)?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let start = i;
    while i < bytes.len() && bytes[i] == ch {
        i += 1;
    }
    let len = i - start;
    if len < 3 {
        return None;
    }
    if ch == b'`' && line[i..].contains('`') {
        return None;
    }
    Some((ch, len))
}

fn closes_fence(line: &str, marker: (u8, usize)) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i] == marker.0 {
        i += 1;
    }
    if i - start < marker.1 {
        return false;
    }
    bytes[i..].iter().all(|b| *b == b' ' || *b == b'\t')
}

fn advance_escaped(line: &str, backslash_idx: usize) -> usize {
    if backslash_idx + 1 < line.len() {
        let next_len = line[backslash_idx + 1..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        backslash_idx + 1 + next_len
    } else {
        line.len()
    }
}

fn find_closing_backtick_run(
    bytes: &[u8],
    start: usize,
    run_len: usize,
    unclosed_lens: &mut HashSet<usize>,
) -> Option<usize> {
    if unclosed_lens.contains(&run_len) {
        return None;
    }
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - run_start == run_len {
                return Some(i);
            }
        } else {
            i += 1;
        }
    }
    unclosed_lens.insert(run_len);
    None
}

fn has_note_uri_scheme(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"note://")
}

fn contains_note_scheme(line: &str) -> bool {
    line.as_bytes()
        .windows(7)
        .any(|w| w.eq_ignore_ascii_case(b"note://"))
}

fn match_line_brackets(line: &str) -> HashMap<usize, usize> {
    let mut unclosed_backticks = HashSet::new();
    let bytes = line.as_bytes();
    let mut stack = Vec::new();
    let mut matches = HashMap::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i = advance_escaped(line, i);
            }
            b'`' => {
                let run_start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let run_len = i - run_start;
                if let Some(after) =
                    find_closing_backtick_run(bytes, i, run_len, &mut unclosed_backticks)
                {
                    i = after;
                }
            }
            b'[' => {
                stack.push(i);
                i += 1;
            }
            b']' => {
                if let Some(open_idx) = stack.pop() {
                    matches.insert(open_idx, i);
                }
                i += 1;
            }
            _ => {
                let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
        }
    }
    matches
}

pub(crate) fn normalize_note_uri_target(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !has_note_uri_scheme(trimmed) {
        return None;
    }
    let rest = &trimmed[7..];
    let without_query = rest.split(['#', '?']).next().unwrap_or(rest);
    let decoded = ax::percent_decode(without_query);
    let cleaned = decoded.trim().trim_matches('/');
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_owned())
    }
}

fn parse_markdown_link_destination(bytes: &[u8], open_paren: usize) -> Option<(String, usize)> {
    let mut i = open_paren + 1;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'<' {
        let start = i + 1;
        i = start;
        while i < bytes.len() && bytes[i] != b'>' && bytes[i] != b'\n' && bytes[i] != b'\r' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'>' {
            return None;
        }
        let dest = std::str::from_utf8(&bytes[start..i])
            .ok()?
            .trim()
            .to_owned();
        i += 1;
        while i < bytes.len() && bytes[i] != b')' {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b')' {
            return Some((dest, i + 1));
        }
        return None;
    }
    let start = i;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                if depth == 0 {
                    let dest = std::str::from_utf8(&bytes[start..i])
                        .ok()?
                        .trim()
                        .to_owned();
                    return Some((dest, i + 1));
                }
                depth -= 1;
                i += 1;
            }
            b' ' | b'\t' => {
                let dest = std::str::from_utf8(&bytes[start..i])
                    .ok()?
                    .trim()
                    .to_owned();
                let mut end = i;
                while end < bytes.len() && bytes[end] != b')' {
                    end += 1;
                }
                if end < bytes.len() && bytes[end] == b')' {
                    return Some((dest, end + 1));
                }
                return None;
            }
            _ => i += 1,
        }
    }
    None
}

pub(crate) fn extract_note_links(raw: &str) -> Vec<ExtractedNoteLink> {
    let (_, body) = split_frontmatter(raw);
    let mut out: Vec<ExtractedNoteLink> = Vec::new();
    let mut seen: HashSet<(NoteLinkSyntax, String)> = HashSet::new();
    let mut active_fence: Option<(u8, usize)> = None;

    for line in body.lines() {
        if let Some(marker) = active_fence {
            if closes_fence(line, marker) {
                active_fence = None;
            }
            continue;
        }
        if let Some(marker) = opening_fence(line) {
            active_fence = Some(marker);
            continue;
        }

        let bytes = line.as_bytes();
        let has_note = contains_note_scheme(line);
        let bracket_matches = if has_note {
            match_line_brackets(line)
        } else {
            HashMap::new()
        };
        let mut unclosed_backticks = HashSet::new();
        let mut no_double_close = false;
        let mut next_double_close: Option<usize> = None;

        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => {
                    i = advance_escaped(line, i);
                }
                b'`' => {
                    let run_start = i;
                    while i < bytes.len() && bytes[i] == b'`' {
                        i += 1;
                    }
                    let run_len = i - run_start;
                    if let Some(after) =
                        find_closing_backtick_run(bytes, i, run_len, &mut unclosed_backticks)
                    {
                        i = after;
                    }
                }
                b'[' if i + 1 < bytes.len() && bytes[i + 1] == b'[' => {
                    let content_start = i + 2;
                    if !no_double_close {
                        let close_pos = match next_double_close {
                            Some(pos) if pos >= content_start => Some(pos),
                            _ => match line[content_start..].find("]]") {
                                Some(rel_end) => {
                                    let abs = content_start + rel_end;
                                    next_double_close = Some(abs);
                                    Some(abs)
                                }
                                None => {
                                    no_double_close = true;
                                    next_double_close = None;
                                    None
                                }
                            },
                        };
                        if let Some(close_pos) = close_pos {
                            let inner = &line[content_start..close_pos];
                            if !inner.contains('[') {
                                let target = inner.split('|').next().unwrap_or("").trim();
                                if !target.is_empty()
                                    && seen
                                        .insert((NoteLinkSyntax::Wikilink, target.to_lowercase()))
                                {
                                    out.push(ExtractedNoteLink {
                                        syntax: NoteLinkSyntax::Wikilink,
                                        target: target.to_owned(),
                                    });
                                }
                                i = close_pos + 2;
                                continue;
                            }
                        }
                    }
                    i += 1;
                }
                b'[' if has_note => {
                    let is_image = i > 0 && bytes[i - 1] == b'!';
                    if !is_image
                        && let Some(&close_idx) = bracket_matches.get(&i)
                        && close_idx + 1 < bytes.len()
                        && bytes[close_idx + 1] == b'('
                        && let Some((dest, after_paren)) =
                            parse_markdown_link_destination(bytes, close_idx + 1)
                        && has_note_uri_scheme(&dest)
                    {
                        if let Some(target) = normalize_note_uri_target(&dest)
                            && seen.insert((NoteLinkSyntax::NoteUri, target.to_lowercase()))
                        {
                            out.push(ExtractedNoteLink {
                                syntax: NoteLinkSyntax::NoteUri,
                                target,
                            });
                        }
                        i = after_paren;
                        continue;
                    }
                    i += 1;
                }
                _ => {
                    let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                }
            }
        }
    }

    out
}

pub(crate) fn dedup_link_targets(links: &[ExtractedNoteLink]) -> Vec<String> {
    let mut out = Vec::with_capacity(links.len());
    let mut seen = HashSet::new();
    for link in links {
        if seen.insert(link.target.to_lowercase()) {
            out.push(link.target.clone());
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn extract_wikilinks(raw: &str) -> Vec<String> {
    dedup_link_targets(&extract_note_links(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct FixtureFile {
        cases: Vec<FixtureCase>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FixtureCase {
        name: String,
        markdown: String,
        expected_links: Vec<String>,
        expected_typed: Vec<FixtureTypedLink>,
    }

    #[derive(Deserialize)]
    struct FixtureTypedLink {
        syntax: NoteLinkSyntax,
        target: String,
    }

    #[test]
    fn shared_fixture_contract_matches_rust_extraction() {
        let fixture: FixtureFile =
            serde_json::from_str(include_str!("../../link-extraction.fixtures.json"))
                .expect("valid shared link extraction fixtures");
        assert!(!fixture.cases.is_empty());

        for case in fixture.cases {
            let actual_links = extract_wikilinks(&case.markdown);
            assert_eq!(
                actual_links, case.expected_links,
                "links mismatch for case: {}",
                case.name
            );

            let actual_typed: Vec<(NoteLinkSyntax, String)> = extract_note_links(&case.markdown)
                .into_iter()
                .map(|item| (item.syntax, item.target))
                .collect();
            let expected_typed: Vec<(NoteLinkSyntax, String)> = case
                .expected_typed
                .into_iter()
                .map(|item| (item.syntax, item.target))
                .collect();
            assert_eq!(
                actual_typed, expected_typed,
                "typed links mismatch for case: {}",
                case.name
            );
        }
    }

    #[test]
    fn unclosed_and_nested_double_brackets_scan_in_linear_time() {
        let unclosed = "[[".repeat(40_000);
        assert!(extract_note_links(&unclosed).is_empty());

        let nested_with_valid = format!(
            "{}valid]] and [Note](note://projects/ok)",
            "[[".repeat(40_000)
        );
        assert_eq!(
            extract_note_links(&nested_with_valid),
            vec![
                ExtractedNoteLink {
                    syntax: NoteLinkSyntax::Wikilink,
                    target: "valid".into(),
                },
                ExtractedNoteLink {
                    syntax: NoteLinkSyntax::NoteUri,
                    target: "projects/ok".into(),
                },
            ]
        );
    }
}
