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

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use apply_patch::{PatchOperation, apply_update, parse_patch};
use maka_notes_api::{
    ApplyPatchChange, ApplyPatchInput, ApplyPatchOutput, NoteDocument, NoteOutlineHeading,
    NoteSearchHit, NoteSearchMatch, ReadInput, ReadMode, ReadOutput, SearchInput, SearchOutput,
    WatchEvent,
};

use crate::{
    MAX_NOTE_BYTES, SummaryMap, ensure_dirs, extract_title, mtime_ms, note_path, note_uri,
    read_sync, revision_of, scan_summaries_sync, validate_id, write_note_sync,
};

const DEFAULT_SEARCH_LIMIT: usize = 50;
const MAX_SEARCH_LIMIT: usize = 200;
const MAX_MATCHES_PER_NOTE: usize = 5;
const MAX_SNIPPET_CHARS: usize = 180;

pub(crate) fn normalize_note_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let candidate =
        if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"note://") {
            let rest = &trimmed[7..];
            let without_query = rest.split(['#', '?']).next().unwrap_or(rest);
            percent_decode(without_query)
        } else {
            trimmed.to_owned()
        };
    let cleaned = candidate.trim().trim_matches('/');
    validate_id(cleaned)?;
    Ok(cleaned.to_owned())
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn parse_markdown_outline(content: &str) -> Vec<NoteOutlineHeading> {
    let normalized = content.strip_prefix('﻿').unwrap_or(content);
    let lines: Vec<&str> = normalized.lines().collect();
    let total = lines.len();
    if total == 0 {
        return Vec::new();
    }

    let mut idx = 0usize;
    if lines[0].trim() == "---" {
        for (i, line) in lines.iter().enumerate().skip(1) {
            let trimmed = line.trim();
            if trimmed == "---" || trimmed == "..." {
                idx = i + 1;
                break;
            }
        }
    }

    let mut raw: Vec<(u8, String, usize)> = Vec::new();
    let mut in_fence = false;
    let mut fence_char = ' ';
    let mut fence_len = 0usize;

    for (i, line) in lines.iter().enumerate().skip(idx) {
        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        let indented_code = leading_spaces >= 4 || line.starts_with('\t');
        let trimmed = &line[leading_spaces..];
        if !indented_code && let Some((ch, count)) = fence_marker(trimmed) {
            if !in_fence {
                in_fence = true;
                fence_char = ch;
                fence_len = count;
                continue;
            } else if ch == fence_char && count >= fence_len && trimmed[count..].trim().is_empty() {
                in_fence = false;
                continue;
            }
        }
        if in_fence || indented_code {
            continue;
        }
        if let Some((level, text)) = parse_atx_heading(trimmed) {
            raw.push((level, text, i + 1));
        }
    }

    let mut out = Vec::with_capacity(raw.len());
    for i in 0..raw.len() {
        let (level, ref text, start_line) = raw[i];
        let mut end_line = total;
        for &(next_level, _, next_start) in raw.iter().skip(i + 1) {
            if next_level <= level {
                end_line = next_start.saturating_sub(1).max(start_line);
                break;
            }
        }
        out.push(NoteOutlineHeading {
            level,
            text: text.clone(),
            start_line,
            end_line,
        });
    }
    out
}

fn fence_marker(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    (count >= 3).then_some((first, count))
}

fn parse_atx_heading(trimmed: &str) -> Option<(u8, String)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let mut text = rest.trim();
    let without_closing = text.trim_end_matches('#');
    if without_closing.len() < text.len()
        && (without_closing.is_empty() || without_closing.ends_with([' ', '\t']))
    {
        text = without_closing.trim_end();
    }
    if text.is_empty() {
        return None;
    }
    Some((hashes as u8, text.to_owned()))
}

fn frontmatter_block(content: &str) -> String {
    let normalized = content.strip_prefix('﻿').unwrap_or(content);
    let lines: Vec<&str> = normalized.lines().collect();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return String::new();
    }
    for (i, line) in lines.iter().enumerate().skip(1) {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            return lines[..=i].join("\n");
        }
    }
    String::new()
}

pub(crate) fn read_note_sync(notes_dir: &Path, input: &ReadInput) -> Result<ReadOutput, String> {
    let id = normalize_note_id(&input.id)?;
    let base = read_sync(notes_dir, &id)?;
    let Some(mut note) = base.note else {
        return Ok(ReadOutput {
            note: None,
            outline: None,
            total_lines: None,
            start_line: None,
            end_line: None,
        });
    };

    if input.mode == ReadMode::Full
        && input.heading.is_none()
        && input.start_line.is_none()
        && input.end_line.is_none()
    {
        return Ok(ReadOutput {
            note: Some(note),
            outline: None,
            total_lines: None,
            start_line: None,
            end_line: None,
        });
    }

    let lines: Vec<&str> = note.content.lines().collect();
    let total_lines = lines.len();
    let outline = parse_markdown_outline(&note.content);

    if input.mode == ReadMode::Outline {
        note.content = frontmatter_block(&note.content);
        return Ok(ReadOutput {
            note: Some(note),
            outline: Some(outline),
            total_lines: Some(total_lines),
            start_line: None,
            end_line: None,
        });
    }

    let range = if let Some(ref wanted) = input.heading {
        let needle = wanted.trim().to_lowercase();
        if needle.is_empty() {
            return Err("notes_heading_empty".into());
        }
        let matched = outline
            .iter()
            .find(|h| h.text.to_lowercase() == needle)
            .or_else(|| {
                let partial: Vec<_> = outline
                    .iter()
                    .filter(|h| h.text.to_lowercase().contains(&needle))
                    .collect();
                (partial.len() == 1).then(|| partial[0])
            });
        let Some(hit) = matched else {
            let available: Vec<&str> = outline.iter().map(|h| h.text.as_str()).collect();
            return Err(format!(
                "notes_heading_not_found: heading `{wanted}` not found (available: {})",
                if available.is_empty() {
                    "none".to_owned()
                } else {
                    available.join(", ")
                }
            ));
        };
        Some((hit.start_line, hit.end_line))
    } else if input.start_line.is_some() || input.end_line.is_some() {
        let start = input.start_line.unwrap_or(1).max(1);
        let end = input.end_line.unwrap_or(total_lines.max(1)).max(start);
        Some((start, end))
    } else {
        None
    };

    let (start_line, end_line) = if let Some((req_start, req_end)) = range {
        if total_lines == 0 || req_start > total_lines {
            note.content = String::new();
            (Some(req_start), Some(req_start.saturating_sub(1)))
        } else {
            let clamped_end = req_end.min(total_lines);
            note.content = lines[(req_start - 1)..clamped_end].join("\n");
            (Some(req_start), Some(clamped_end))
        }
    } else {
        (
            (total_lines > 0).then_some(1),
            (total_lines > 0).then_some(total_lines),
        )
    };

    Ok(ReadOutput {
        note: Some(note),
        outline: Some(outline),
        total_lines: Some(total_lines),
        start_line,
        end_line,
    })
}

pub(crate) fn search_notes_sync(
    notes_dir: &Path,
    cache: &Mutex<SummaryMap>,
    input: &SearchInput,
) -> Result<SearchOutput, String> {
    let (summaries, all_folders) = scan_summaries_sync(notes_dir, cache)?;
    let query = input
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);
    let folder = input
        .folder
        .as_deref()
        .map(|f| f.trim().trim_matches('/'))
        .filter(|f| !f.is_empty());
    let tag = input
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase);
    let status = input
        .status
        .as_deref()
        .map(|s| crate::normalize_frontmatter_status(s, true))
        .filter(|s| !s.is_empty());
    let limit = input
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);

    let mut matched: Vec<_> = summaries
        .values()
        .filter(|cached| {
            if let Some(f) = folder {
                let prefix = format!("{f}/");
                if !cached.summary.id.starts_with(&prefix) {
                    return false;
                }
            }
            if let Some(ref t) = tag
                && !cached
                    .summary
                    .tags
                    .iter()
                    .any(|item| item.to_lowercase() == *t)
            {
                return false;
            }
            if let Some(ref s) = status
                && cached.summary.status.to_lowercase() != *s
            {
                return false;
            }
            if input.exclude_inactive
                && matches!(
                    cached.summary.status.trim().to_ascii_lowercase().as_str(),
                    "archived" | "archive" | "deleted" | "trash" | "done" | "completed"
                )
            {
                return false;
            }
            if let Some(ref q) = query
                && !cached.search_haystack.contains(q.as_str())
            {
                return false;
            }
            true
        })
        .collect();

    let is_pinned = |summary: &maka_notes_api::NoteSummary| {
        summary.status.eq_ignore_ascii_case("pinned")
            || summary
                .tags
                .iter()
                .any(|item| item.eq_ignore_ascii_case("pinned"))
            || summary
                .priority
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case("pinned"))
    };
    matched.sort_by(|a, b| {
        let pinned_ord = if input.pinned_first {
            is_pinned(&b.summary).cmp(&is_pinned(&a.summary))
        } else {
            std::cmp::Ordering::Equal
        };
        pinned_ord
            .then_with(|| b.summary.updated_at.cmp(&a.summary.updated_at))
            .then_with(|| a.summary.id.cmp(&b.summary.id))
    });

    let offset = input.offset.unwrap_or(0);
    let total_matches = matched.len();
    let truncated = total_matches > offset.saturating_add(limit);

    let notes = matched
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|cached| {
            let matches = match query.as_deref() {
                Some(q) => {
                    collect_line_matches(&note_path(notes_dir, &cached.summary.id), q, cached.len)
                }
                None => Vec::new(),
            };
            NoteSearchHit {
                summary: cached.summary.clone(),
                matches,
            }
        })
        .collect();

    let folders = match folder {
        Some(f) => {
            let prefix = format!("{f}/");
            all_folders
                .into_iter()
                .filter(|item| item == f || item.starts_with(&prefix))
                .collect()
        }
        None => all_folders,
    };

    Ok(SearchOutput {
        notes,
        folders,
        total_matches,
        truncated,
    })
}

fn collect_line_matches(path: &Path, query_lower: &str, len: u64) -> Vec<NoteSearchMatch> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::with_capacity(len.clamp(4 * 1024, 64 * 1024) as usize, file);
    let mut hits = Vec::new();
    let mut number = 0;
    let mut long_line = String::new();
    loop {
        let Ok(bytes) = reader.fill_buf() else {
            return Vec::new();
        };
        if bytes.is_empty() {
            return hits;
        }
        let (chunk, used) = if let Some(end) = bytes.iter().rposition(|&b| b == b'\n') {
            let Ok(chunk) = str::from_utf8(&bytes[..=end]) else {
                return Vec::new();
            };
            (chunk, end + 1)
        } else {
            long_line.clear();
            if reader.read_line(&mut long_line).is_err() {
                return Vec::new();
            }
            (long_line.as_str(), 0)
        };
        for line in chunk.lines() {
            if hits.len() == MAX_MATCHES_PER_NOTE {
                break;
            }
            number += 1;
            if line.to_lowercase().contains(query_lower) {
                hits.push(NoteSearchMatch {
                    line: number,
                    snippet: trim_snippet(line),
                });
            }
        }
        reader.consume(used);
    }
}

fn trim_snippet(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.chars().count() <= MAX_SNIPPET_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(MAX_SNIPPET_CHARS).collect();
    out.push('…');
    out
}

pub(crate) struct ApplyPatchPlanOutcome {
    pub(crate) output: ApplyPatchOutput,
    pub(crate) events: Vec<WatchEvent>,
    pub(crate) invalidated_ids: Vec<String>,
}

pub(crate) fn apply_patch_sync(
    notes_dir: &Path,
    input: &ApplyPatchInput,
) -> Result<ApplyPatchPlanOutcome, String> {
    let has_patch = input
        .patch
        .as_deref()
        .map(str::trim)
        .is_some_and(|p| !p.is_empty());
    if !has_patch && input.moves.is_empty() {
        return Err("notes_apply_patch_empty: provide `patch` and/or `moves`".into());
    }

    let mut expected_revisions: BTreeMap<String, String> = BTreeMap::new();
    for (raw_id, rev) in &input.expected_revisions {
        let id = normalize_note_id(raw_id)?;
        expected_revisions.insert(id, rev.trim().to_owned());
    }

    let operations = match input
        .patch
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        Some(raw) => parse_patch(raw).map_err(|e| format!("notes_patch_invalid: {e}"))?,
        None => Vec::new(),
    };

    ensure_dirs(notes_dir)?;
    let case_insensitive_fs =
        crate::is_case_only_leaf_rename(&notes_dir.join("assets"), &notes_dir.join("ASSETS"));
    let overlay_key = |id: &str| -> String {
        if case_insensitive_fs {
            id.to_lowercase()
        } else {
            id.to_owned()
        }
    };

    let mut overlay: BTreeMap<String, Option<(String, String)>> = BTreeMap::new();
    let mut disk_checked: BTreeSet<String> = BTreeSet::new();

    let load_state = |id: &str,
                      overlay: &mut BTreeMap<String, Option<(String, String)>>,
                      disk_checked: &mut BTreeSet<String>|
     -> Result<Result<Option<(String, String)>, ApplyPatchOutput>, String> {
        let key = overlay_key(id);
        if let Some(cached) = overlay.get(&key) {
            return Ok(Ok(cached.clone()));
        }
        let disk = read_sync(notes_dir, id)?.note;
        if disk_checked.insert(id.to_owned())
            && let Some(expected) = expected_revisions.get(id)
        {
            match &disk {
                Some(current) if current.revision != *expected => {
                    return Ok(Err(ApplyPatchOutput::Conflict {
                        id: id.to_owned(),
                        expected_revision: expected.clone(),
                        current: current.clone(),
                    }));
                }
                None => {
                    return Ok(Err(ApplyPatchOutput::NotFound { id: id.to_owned() }));
                }
                _ => {}
            }
        }
        let state = disk.map(|d| (id.to_owned(), d.content));
        overlay.insert(key, state.clone());
        Ok(Ok(state))
    };

    enum PlannedStep {
        Move { from: String, to: String },
        Add { id: String, content: String },
        Update { id: String, content: String },
        Delete { id: String },
    }

    let mut steps: Vec<PlannedStep> = Vec::new();

    for mv in &input.moves {
        let from = normalize_note_id(&mv.from)?;
        let to = normalize_note_id(&mv.to)?;
        if from == to {
            continue;
        }
        let (live_from, src_content) = match load_state(&from, &mut overlay, &mut disk_checked)? {
            Ok(Some(state)) => state,
            Ok(None) => {
                return Ok(ApplyPatchPlanOutcome {
                    output: ApplyPatchOutput::NotFound { id: from },
                    events: Vec::new(),
                    invalidated_ids: Vec::new(),
                });
            }
            Err(early) => {
                return Ok(ApplyPatchPlanOutcome {
                    output: early,
                    events: Vec::new(),
                    invalidated_ids: Vec::new(),
                });
            }
        };
        let from_key = overlay_key(&from);
        let to_key = overlay_key(&to);
        if from_key == to_key {
            let src_path = note_path(notes_dir, &live_from);
            let dst_path = note_path(notes_dir, &to);
            let allowed_case_rename = src_path.parent() == dst_path.parent()
                && crate::leaf_names_case_fold_equal(&src_path, &dst_path)
                && (!src_path.exists() || crate::is_case_only_leaf_rename(&src_path, &dst_path));
            if !allowed_case_rename {
                return Err(format!(
                    "notes_already_exists: target note `{to}` already exists"
                ));
            }
            overlay.insert(to_key, Some((to.clone(), src_content)));
            steps.push(PlannedStep::Move {
                from: live_from,
                to,
            });
            continue;
        }
        let dst_existing = match load_state(&to, &mut overlay, &mut disk_checked)? {
            Ok(existing) => existing,
            Err(early) => {
                return Ok(ApplyPatchPlanOutcome {
                    output: early,
                    events: Vec::new(),
                    invalidated_ids: Vec::new(),
                });
            }
        };
        if dst_existing.is_some() {
            return Err(format!(
                "notes_already_exists: target note `{to}` already exists"
            ));
        }
        overlay.insert(from_key, None);
        overlay.insert(to_key, Some((to.clone(), src_content)));
        steps.push(PlannedStep::Move {
            from: live_from,
            to,
        });
    }

    for op in operations {
        match op {
            PatchOperation::Add { path, content } => {
                let id = normalize_note_id(&path.to_string_lossy())?;
                if content.len() > MAX_NOTE_BYTES {
                    return Err("notes_content_too_large".into());
                }
                let existing = match load_state(&id, &mut overlay, &mut disk_checked)? {
                    Ok(existing) => existing,
                    Err(early) => {
                        return Ok(ApplyPatchPlanOutcome {
                            output: early,
                            events: Vec::new(),
                            invalidated_ids: Vec::new(),
                        });
                    }
                };
                if existing.is_some() {
                    return Err(format!(
                        "notes_already_exists: note `{id}` already exists; use *** Update File"
                    ));
                }
                overlay.insert(overlay_key(&id), Some((id.clone(), content.clone())));
                steps.push(PlannedStep::Add { id, content });
            }
            PatchOperation::Update { path, chunks } => {
                let id = normalize_note_id(&path.to_string_lossy())?;
                let (live_id, current) = match load_state(&id, &mut overlay, &mut disk_checked)? {
                    Ok(Some(state)) => state,
                    Ok(None) => {
                        return Ok(ApplyPatchPlanOutcome {
                            output: ApplyPatchOutput::NotFound { id },
                            events: Vec::new(),
                            invalidated_ids: Vec::new(),
                        });
                    }
                    Err(early) => {
                        return Ok(ApplyPatchPlanOutcome {
                            output: early,
                            events: Vec::new(),
                            invalidated_ids: Vec::new(),
                        });
                    }
                };
                let next = apply_update(&current, &chunks)
                    .map_err(|e| format!("notes_patch_apply_failed ({id}): {e}"))?;
                if next.len() > MAX_NOTE_BYTES {
                    return Err("notes_content_too_large".into());
                }
                overlay.insert(overlay_key(&live_id), Some((live_id.clone(), next.clone())));
                steps.push(PlannedStep::Update {
                    id: live_id,
                    content: next,
                });
            }
            PatchOperation::Delete { path } => {
                let id = normalize_note_id(&path.to_string_lossy())?;
                let live_id = match load_state(&id, &mut overlay, &mut disk_checked)? {
                    Ok(Some((live_id, _))) => live_id,
                    Ok(None) => {
                        return Ok(ApplyPatchPlanOutcome {
                            output: ApplyPatchOutput::NotFound { id },
                            events: Vec::new(),
                            invalidated_ids: Vec::new(),
                        });
                    }
                    Err(early) => {
                        return Ok(ApplyPatchPlanOutcome {
                            output: early,
                            events: Vec::new(),
                            invalidated_ids: Vec::new(),
                        });
                    }
                };
                overlay.insert(overlay_key(&live_id), None);
                steps.push(PlannedStep::Delete { id: live_id });
            }
        }
    }

    // Verify any caller-supplied expected_revisions that were not already loaded.
    for (id, expected) in &expected_revisions {
        if !disk_checked.contains(id) {
            match read_sync(notes_dir, id)?.note {
                Some(current) if current.revision != *expected => {
                    return Ok(ApplyPatchPlanOutcome {
                        output: ApplyPatchOutput::Conflict {
                            id: id.clone(),
                            expected_revision: expected.clone(),
                            current,
                        },
                        events: Vec::new(),
                        invalidated_ids: Vec::new(),
                    });
                }
                None => {
                    return Ok(ApplyPatchPlanOutcome {
                        output: ApplyPatchOutput::NotFound { id: id.clone() },
                        events: Vec::new(),
                        invalidated_ids: Vec::new(),
                    });
                }
                _ => {}
            }
        }
    }

    enum UndoStep {
        RenameBack { from: PathBuf, to: PathBuf },
        Restore { path: PathBuf, bytes: Vec<u8> },
        Remove { path: PathBuf },
    }

    let mut undo: Vec<UndoStep> = Vec::with_capacity(steps.len());
    let mut staged_deletes: Vec<PathBuf> = Vec::new();

    let commit_result = (|| -> Result<ApplyPatchPlanOutcome, String> {
        let mut changes: Vec<ApplyPatchChange> = Vec::with_capacity(steps.len());
        let mut events: Vec<WatchEvent> = Vec::with_capacity(steps.len());
        let mut invalidated: BTreeSet<String> = BTreeSet::new();

        for step in steps {
            match step {
                PlannedStep::Move { from, to } => {
                    let src_path = note_path(notes_dir, &from);
                    let dst_path = note_path(notes_dir, &to);
                    if let Some(parent) = dst_path.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("notes_mkdir_failed: {e}"))?;
                    }
                    fs::rename(&src_path, &dst_path)
                        .map_err(|e| format!("notes_move_failed: {e}"))?;
                    undo.push(UndoStep::RenameBack {
                        from: dst_path.clone(),
                        to: src_path,
                    });
                    let content = fs::read_to_string(&dst_path)
                        .map_err(|e| format!("notes_read_failed: {e}"))?;
                    let meta =
                        fs::metadata(&dst_path).map_err(|e| format!("notes_stat_failed: {e}"))?;
                    let doc = NoteDocument {
                        id: to.clone(),
                        title: extract_title(&content, "Untitled"),
                        uri: note_uri(&to),
                        revision: revision_of(&content),
                        content,
                        updated_at: mtime_ms(&meta),
                    };
                    invalidated.insert(from.clone());
                    invalidated.insert(to.clone());
                    events.push(WatchEvent::Moved {
                        from_id: from.clone(),
                        to_id: doc.id.clone(),
                        revision: doc.revision.clone(),
                    });
                    changes.push(ApplyPatchChange::Moved {
                        from_id: from,
                        note: doc,
                    });
                }
                PlannedStep::Add { id, content } => {
                    let path = note_path(notes_dir, &id);
                    let doc = write_note_sync(notes_dir, &id, &content)?;
                    undo.push(UndoStep::Remove { path });
                    invalidated.insert(id.clone());
                    events.push(WatchEvent::Changed {
                        id: doc.id.clone(),
                        revision: doc.revision.clone(),
                    });
                    changes.push(ApplyPatchChange::Added { note: doc });
                }
                PlannedStep::Update { id, content } => {
                    let path = note_path(notes_dir, &id);
                    let prev_bytes =
                        fs::read(&path).map_err(|e| format!("notes_read_failed: {e}"))?;
                    let doc = write_note_sync(notes_dir, &id, &content)?;
                    undo.push(UndoStep::Restore {
                        path,
                        bytes: prev_bytes,
                    });
                    invalidated.insert(id.clone());
                    events.push(WatchEvent::Changed {
                        id: doc.id.clone(),
                        revision: doc.revision.clone(),
                    });
                    changes.push(ApplyPatchChange::Updated { note: doc });
                }
                PlannedStep::Delete { id } => {
                    let path = note_path(notes_dir, &id);
                    if path.is_file() {
                        let staged =
                            path.with_extension(format!("del-{}", uuid::Uuid::new_v4().simple()));
                        fs::rename(&path, &staged)
                            .map_err(|e| format!("notes_delete_failed: {e}"))?;
                        undo.push(UndoStep::RenameBack {
                            from: staged.clone(),
                            to: path,
                        });
                        staged_deletes.push(staged);
                    }
                    invalidated.insert(id.clone());
                    events.push(WatchEvent::Deleted { id: id.clone() });
                    changes.push(ApplyPatchChange::Deleted { id });
                }
            }
        }

        Ok(ApplyPatchPlanOutcome {
            output: ApplyPatchOutput::Applied { changes },
            events,
            invalidated_ids: invalidated.into_iter().collect(),
        })
    })();

    if commit_result.is_ok() {
        for staged in staged_deletes {
            let _ = fs::remove_file(staged);
        }
        return commit_result;
    }

    let mut rollback_failures: Vec<String> = Vec::new();
    while let Some(action) = undo.pop() {
        match action {
            UndoStep::RenameBack { from, to } => {
                if let Some(parent) = to.parent()
                    && let Err(e) = fs::create_dir_all(parent)
                {
                    rollback_failures.push(format!("mkdir {}: {e}", parent.display()));
                }
                if let Err(e) = fs::rename(&from, &to) {
                    rollback_failures.push(format!("rename {}: {e}", to.display()));
                }
            }
            UndoStep::Restore { path, bytes } => {
                if let Err(e) = crate::write_atomic(&path, &bytes) {
                    rollback_failures.push(format!("restore {}: {e}", path.display()));
                }
            }
            UndoStep::Remove { path } => {
                if path.is_file()
                    && let Err(e) = fs::remove_file(&path)
                {
                    rollback_failures.push(format!("remove {}: {e}", path.display()));
                }
            }
        }
    }

    match commit_result {
        Ok(ok) => Ok(ok),
        Err(err) if rollback_failures.is_empty() => Err(err),
        Err(err) => Err(format!(
            "{err} (rollback_incomplete: {})",
            rollback_failures.join("; ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tempfile::tempdir;

    #[test]
    fn normalize_note_id_preserves_bare_ids_and_decodes_note_uris() {
        assert_eq!(normalize_note_id("specs/design").unwrap(), "specs/design");
        assert_eq!(
            normalize_note_id("specs/design.md").unwrap(),
            "specs/design.md"
        );
        assert_eq!(normalize_note_id("q3-50%25").unwrap(), "q3-50%25");
        assert_eq!(
            normalize_note_id("note://specs/my%20doc#section?v=1").unwrap(),
            "specs/my doc"
        );
        assert!(normalize_note_id("../escape").is_err());
    }

    #[test]
    fn plain_read_preserves_legacy_wire_shape_and_handles_commonmark_and_unicode_headings() {
        let dir = tempdir().unwrap();
        let md = [
            "# Architecture",
            "## C#",
            "C sharp section.",
            "    ## Not A Heading",
            "## Über",
            "Exact unicode heading.",
            "## Über uns",
            "Longer heading.",
        ]
        .join("\n");
        write_note_sync(dir.path(), "specs/lang", &md).unwrap();

        let plain = read_note_sync(
            dir.path(),
            &ReadInput {
                id: "specs/lang".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let plain_json = serde_json::to_value(&plain).unwrap();
        assert_eq!(
            plain_json.as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["note"]
        );

        let csharp = read_note_sync(
            dir.path(),
            &ReadInput {
                id: "specs/lang".into(),
                heading: Some("C#".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let csharp_content = csharp.note.unwrap().content;
        assert!(csharp_content.contains("C sharp section."));
        assert!(csharp_content.contains("    ## Not A Heading"));

        let uber = read_note_sync(
            dir.path(),
            &ReadInput {
                id: "specs/lang".into(),
                heading: Some("Über".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            uber.note
                .unwrap()
                .content
                .contains("Exact unicode heading.")
        );
    }

    #[test]
    fn outline_and_section_read_skip_fenced_code_and_slice_lines() {
        let dir = tempdir().unwrap();
        let md = [
            "---",
            "title: Architecture",
            "tags: [core, notes]",
            "---",
            "# Architecture",
            "Overview line.",
            "## Storage",
            "Details about storage.",
            "```md",
            "## Not A Heading",
            "```",
            "### Locking",
            "Mutex details.",
            "## Rendering",
            "Editor pipeline.",
        ]
        .join("\n");
        write_note_sync(dir.path(), "arch", &md).unwrap();

        let outline_out = read_note_sync(
            dir.path(),
            &ReadInput {
                id: "note://arch".into(),
                mode: ReadMode::Outline,
                heading: None,
                start_line: None,
                end_line: None,
            },
        )
        .unwrap();
        let headings = outline_out.outline.unwrap();
        assert_eq!(headings.len(), 4);
        assert_eq!(headings[0].text, "Architecture");
        assert_eq!(headings[1].text, "Storage");
        assert_eq!(headings[1].start_line, 7);
        assert_eq!(headings[1].end_line, 13);
        assert_eq!(headings[2].text, "Locking");
        assert_eq!(headings[3].text, "Rendering");
        assert!(
            outline_out
                .note
                .unwrap()
                .content
                .contains("title: Architecture")
        );

        let section = read_note_sync(
            dir.path(),
            &ReadInput {
                id: "arch".into(),
                mode: ReadMode::Full,
                heading: Some("storage".into()),
                start_line: None,
                end_line: None,
            },
        )
        .unwrap();
        let body = section.note.unwrap().content;
        assert!(body.contains("## Storage"));
        assert!(body.contains("### Locking"));
        assert!(!body.contains("## Rendering"));

        let ranged = read_note_sync(
            dir.path(),
            &ReadInput {
                id: "arch".into(),
                mode: ReadMode::Full,
                heading: None,
                start_line: Some(5),
                end_line: Some(6),
            },
        )
        .unwrap();
        assert_eq!(
            ranged.note.unwrap().content,
            "# Architecture\nOverview line."
        );
    }

    #[test]
    fn search_snippets_keep_line_boundaries_and_reject_invalid_tails() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("search.md");
        let text = format!(
            "header\r\n{}界 Needle\r\nNeedle 2\r\nNeedle 3\nNeedle 4\nNeedle 5\nNeedle 6\nFinal",
            "x".repeat(64 * 1024 - 9),
        );
        fs::write(&path, &text).unwrap();
        let hits = collect_line_matches(&path, "needle", text.len() as u64);
        assert_eq!(
            hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
            [2, 3, 4, 5, 6]
        );
        assert_eq!(hits[0].snippet, format!("{}…", "x".repeat(180)));
        assert_eq!(hits[1].snippet, "Needle 2");
        let last = collect_line_matches(&path, "final", 0);
        assert_eq!(last[0].line, 8);
        assert_eq!(last[0].snippet, "Final");
        assert!(collect_line_matches(&path, "missing", 0).is_empty());

        let mut invalid = b"needle\n".repeat(5);
        invalid.resize(128 * 1024, b'x');
        invalid.push(0xff);
        fs::write(&path, invalid).unwrap();
        assert!(collect_line_matches(&path, "needle", 0).is_empty());
    }

    #[test]
    fn search_filters_by_folder_tag_status_and_returns_body_line_matches() {
        let dir = tempdir().unwrap();
        let cache = Mutex::new(BTreeMap::new());
        write_note_sync(
            dir.path(),
            "specs/alpha",
            "---\nstatus: in-progress\ntags: [ux, editor]\n---\n# Alpha\nFirst paragraph\nTypora typography target\n",
        )
        .unwrap();
        write_note_sync(
            dir.path(),
            "journal/daily",
            "---\nstatus: done\ntags: [daily]\n---\n# Daily\nTypora mentioned here too\n",
        )
        .unwrap();

        let out = search_notes_sync(
            dir.path(),
            &cache,
            &SearchInput {
                query: Some("typora".into()),
                folder: Some("specs".into()),
                tag: Some("UX".into()),
                status: Some("in-progress".into()),
                limit: None,
                offset: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(out.total_matches, 1);
        assert_eq!(out.notes.len(), 1);
        assert_eq!(out.notes[0].summary.id, "specs/alpha");
        assert_eq!(out.notes[0].matches.len(), 1);
        assert_eq!(out.notes[0].matches[0].line, 7);
        assert!(
            out.notes[0].matches[0]
                .snippet
                .contains("Typora typography")
        );

        let page1 = search_notes_sync(
            dir.path(),
            &cache,
            &SearchInput {
                limit: Some(1),
                offset: Some(0),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page1.total_matches, 2);
        assert_eq!(page1.notes.len(), 1);
        assert!(page1.truncated);

        let page2 = search_notes_sync(
            dir.path(),
            &cache,
            &SearchInput {
                limit: Some(1),
                offset: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page2.total_matches, 2);
        assert_eq!(page2.notes.len(), 1);
        assert!(!page2.truncated);
        assert_ne!(page1.notes[0].summary.id, page2.notes[0].summary.id);

        // IdeaPool workflow statuses (idea / active) and ... delimiter are searchable directly.
        write_note_sync(
            dir.path(),
            "ideas/spark",
            "---\nstatus: idea\ntags: [pool]\n...\n# Spark\n",
        )
        .unwrap();
        write_note_sync(
            dir.path(),
            "ideas/plain",
            "# Plain note with no frontmatter\n",
        )
        .unwrap();
        let idea_hits = search_notes_sync(
            dir.path(),
            &cache,
            &SearchInput {
                status: Some("IDEA".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(idea_hits.total_matches, 1);
        assert_eq!(idea_hits.notes[0].summary.id, "ideas/spark");
        assert_eq!(idea_hits.notes[0].summary.status, "idea");

        let plain_hits = search_notes_sync(
            dir.path(),
            &cache,
            &SearchInput {
                query: Some("Plain note".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(plain_hits.notes[0].summary.status, "");

        // Typed JSON status: "null" must NOT degrade to unfiltered search.
        let null_hits_empty = search_notes_sync(
            dir.path(),
            &cache,
            &SearchInput {
                status: Some("null".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(null_hits_empty.total_matches, 0);

        write_note_sync(
            dir.path(),
            "ideas/literal-null",
            "---\nstatus: \"null\"\n---\n# Literal null status\n",
        )
        .unwrap();
        let null_hits = search_notes_sync(
            dir.path(),
            &cache,
            &SearchInput {
                status: Some("null".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(null_hits.total_matches, 1);
        assert_eq!(null_hits.notes[0].summary.id, "ideas/literal-null");

        // Outline skips BOM + `...` frontmatter without skipping headings before a body `---` HR.
        let outline_doc = "﻿---\ntitle: Doc\n...\n# Intro\nText\n---\n## Details\n";
        let outline = parse_markdown_outline(outline_doc);
        assert_eq!(outline.len(), 2);
        assert_eq!(outline[0].text, "Intro");
        assert_eq!(outline[0].start_line, 4);
        assert_eq!(outline[1].text, "Details");
        assert_eq!(outline[1].start_line, 7);
    }

    #[test]
    fn apply_patch_supports_multi_hunk_add_update_move_delete_and_atomic_conflict() {
        let dir = tempdir().unwrap();
        let existing = write_note_sync(
            dir.path(),
            "inbox/draft",
            "# Draft\n\nLine A\n\n## Next\nLine B\n",
        )
        .unwrap();
        let obsolete = write_note_sync(dir.path(), "old", "# Old\n").unwrap();

        // Stale revision must conflict atomically without mutating disk.
        let conflict = apply_patch_sync(
            dir.path(),
            &ApplyPatchInput {
                patch: Some(
                    "*** Begin Patch\n*** Add File: brand-new\n+# Fresh\n*** Delete File: old\n*** End Patch"
                        .into(),
                ),
                moves: Vec::new(),
                expected_revisions: BTreeMap::from([(
                    "inbox/draft".into(),
                    "wrong-rev".into(),
                )]),
            },
        )
        .unwrap();
        assert!(matches!(conflict.output, ApplyPatchOutput::Conflict { .. }));
        assert!(read_sync(dir.path(), "brand-new").unwrap().note.is_none());
        assert!(read_sync(dir.path(), "old").unwrap().note.is_some());

        // Atomic move + multi-hunk update + add + delete.
        let patch = [
            "*** Begin Patch",
            "*** Add File: specs/new-note",
            "+# New Note",
            "+Created via NotePatch.",
            "*** Update File: specs/final",
            "@@ # Draft",
            "-Line A",
            "+Line A updated",
            "@@ ## Next",
            "-Line B",
            "+Line B updated",
            "*** Delete File: old",
            "*** End Patch",
        ]
        .join("\n");
        let applied = apply_patch_sync(
            dir.path(),
            &ApplyPatchInput {
                patch: Some(patch),
                moves: vec![maka_notes_api::NoteMoveOp {
                    from: "inbox/draft".into(),
                    to: "specs/final".into(),
                }],
                expected_revisions: BTreeMap::from([
                    (existing.id.clone(), existing.revision.clone()),
                    (obsolete.id.clone(), obsolete.revision.clone()),
                ]),
            },
        )
        .unwrap();
        match applied.output {
            ApplyPatchOutput::Applied { changes } => assert_eq!(changes.len(), 4),
            other => panic!("expected Applied, got {other:?}"),
        }
        assert!(read_sync(dir.path(), "inbox/draft").unwrap().note.is_none());
        assert!(read_sync(dir.path(), "old").unwrap().note.is_none());
        let final_doc = read_sync(dir.path(), "specs/final").unwrap().note.unwrap();
        assert!(final_doc.content.contains("Line A updated"));
        assert!(final_doc.content.contains("Line B updated"));
        let created = read_sync(dir.path(), "specs/new-note")
            .unwrap()
            .note
            .unwrap();
        assert!(created.content.contains("Created via NotePatch."));
    }

    #[test]
    fn apply_patch_supports_case_only_move_and_update() {
        let dir = tempfile::tempdir().unwrap();
        let doc = write_note_sync(dir.path(), "daily-plan", "# Daily\n\nOld line\n").unwrap();
        let patch = [
            "*** Begin Patch",
            "*** Update File: Daily-Plan",
            "@@ # Daily",
            "-Old line",
            "+New line",
            "*** End Patch",
        ]
        .join("\n");
        let applied = apply_patch_sync(
            dir.path(),
            &ApplyPatchInput {
                patch: Some(patch),
                moves: vec![maka_notes_api::NoteMoveOp {
                    from: "daily-plan".into(),
                    to: "Daily-Plan".into(),
                }],
                expected_revisions: BTreeMap::from([(doc.id.clone(), doc.revision.clone())]),
            },
        )
        .unwrap();
        match applied.output {
            ApplyPatchOutput::Applied { changes } => assert_eq!(changes.len(), 2),
            other => panic!("expected Applied, got {other:?}"),
        }
        let entries: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            entries.iter().any(|name| name == "Daily-Plan.md"),
            "expected Daily-Plan.md on disk, found {entries:?}"
        );
        let updated = read_sync(dir.path(), "Daily-Plan").unwrap().note.unwrap();
        assert!(updated.content.contains("New line"));

        // On case-insensitive filesystems, adding or moving another note into the old casing
        // within the same patch must be rejected instead of clobbering the renamed note.
        if crate::is_case_only_leaf_rename(
            &dir.path().join("Daily-Plan.md"),
            &dir.path().join("daily-plan.md"),
        ) {
            write_note_sync(dir.path(), "other", "# Other\n").unwrap();
            let Err(add_collision) = apply_patch_sync(
                dir.path(),
                &ApplyPatchInput {
                    patch: Some(
                        [
                            "*** Begin Patch",
                            "*** Add File: Daily-Plan",
                            "+# Clobber",
                            "*** End Patch",
                        ]
                        .join("\n"),
                    ),
                    moves: vec![maka_notes_api::NoteMoveOp {
                        from: "Daily-Plan".into(),
                        to: "daily-plan".into(),
                    }],
                    expected_revisions: BTreeMap::new(),
                },
            ) else {
                panic!("expected add collision error");
            };
            assert!(
                add_collision.contains("notes_already_exists"),
                "got {add_collision}"
            );

            let Err(move_collision) = apply_patch_sync(
                dir.path(),
                &ApplyPatchInput {
                    patch: None,
                    moves: vec![
                        maka_notes_api::NoteMoveOp {
                            from: "Daily-Plan".into(),
                            to: "daily-plan".into(),
                        },
                        maka_notes_api::NoteMoveOp {
                            from: "other".into(),
                            to: "Daily-Plan".into(),
                        },
                    ],
                    expected_revisions: BTreeMap::new(),
                },
            ) else {
                panic!("expected move collision error");
            };
            assert!(
                move_collision.contains("notes_already_exists"),
                "got {move_collision}"
            );
            assert!(
                read_sync(dir.path(), "Daily-Plan")
                    .unwrap()
                    .note
                    .unwrap()
                    .content
                    .contains("New line")
            );

            // Unborn overlay collisions: Move a -> b + Add B, Add alpha + Add Alpha,
            // Move projects/a -> projects/b + Add Projects/b, and chained Move -> result / Result.
            write_note_sync(dir.path(), "a", "# A\n").unwrap();
            write_note_sync(dir.path(), "f", "# F\n").unwrap();
            write_note_sync(dir.path(), "g", "# G\n").unwrap();
            write_note_sync(dir.path(), "projects/a", "# PA\n").unwrap();

            for (label, input) in [
                (
                    "move-then-add-different-case",
                    ApplyPatchInput {
                        patch: Some(
                            [
                                "*** Begin Patch",
                                "*** Add File: B",
                                "+# B",
                                "*** End Patch",
                            ]
                            .join("\n"),
                        ),
                        moves: vec![maka_notes_api::NoteMoveOp {
                            from: "a".into(),
                            to: "b".into(),
                        }],
                        expected_revisions: BTreeMap::new(),
                    },
                ),
                (
                    "add-add-different-case",
                    ApplyPatchInput {
                        patch: Some(
                            [
                                "*** Begin Patch",
                                "*** Add File: alpha",
                                "+# alpha",
                                "*** Add File: Alpha",
                                "+# Alpha",
                                "*** End Patch",
                            ]
                            .join("\n"),
                        ),
                        moves: Vec::new(),
                        expected_revisions: BTreeMap::new(),
                    },
                ),
                (
                    "folder-case-unborn-collision",
                    ApplyPatchInput {
                        patch: Some(
                            [
                                "*** Begin Patch",
                                "*** Add File: Projects/b",
                                "+# PB",
                                "*** End Patch",
                            ]
                            .join("\n"),
                        ),
                        moves: vec![maka_notes_api::NoteMoveOp {
                            from: "projects/a".into(),
                            to: "projects/b".into(),
                        }],
                        expected_revisions: BTreeMap::new(),
                    },
                ),
                (
                    "chained-move-case-collision",
                    ApplyPatchInput {
                        patch: None,
                        moves: vec![
                            maka_notes_api::NoteMoveOp {
                                from: "f".into(),
                                to: "F".into(),
                            },
                            maka_notes_api::NoteMoveOp {
                                from: "F".into(),
                                to: "result".into(),
                            },
                            maka_notes_api::NoteMoveOp {
                                from: "g".into(),
                                to: "Result".into(),
                            },
                        ],
                        expected_revisions: BTreeMap::new(),
                    },
                ),
            ] {
                let Err(err) = apply_patch_sync(dir.path(), &input) else {
                    panic!("{label}: expected notes_already_exists");
                };
                assert!(
                    err.contains("notes_already_exists"),
                    "{label}: expected notes_already_exists, got {err}"
                );
            }

            // Two updates with differing casing in one patch share overlay state without losing edits.
            write_note_sync(dir.path(), "foo", "# Foo\n\nred\ngreen\n").unwrap();
            let multi_update = apply_patch_sync(
                dir.path(),
                &ApplyPatchInput {
                    patch: Some(
                        [
                            "*** Begin Patch",
                            "*** Update File: Foo",
                            "@@ # Foo",
                            "-red",
                            "+blue",
                            "*** Update File: FOO",
                            "@@ # Foo",
                            "-green",
                            "+yellow",
                            "*** End Patch",
                        ]
                        .join("\n"),
                    ),
                    moves: vec![maka_notes_api::NoteMoveOp {
                        from: "foo".into(),
                        to: "Foo".into(),
                    }],
                    expected_revisions: BTreeMap::new(),
                },
            )
            .unwrap();
            match multi_update.output {
                ApplyPatchOutput::Applied { changes } => assert_eq!(changes.len(), 3),
                other => panic!("expected Applied, got {other:?}"),
            }
            let foo_doc = read_sync(dir.path(), "Foo").unwrap().note.unwrap();
            assert!(
                foo_doc.content.contains("blue") && foo_doc.content.contains("yellow"),
                "expected both updates to be preserved, got {:?}",
                foo_doc.content
            );
            let foo_entries: Vec<String> = fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            assert!(
                foo_entries.iter().any(|name| name == "Foo.md"),
                "expected Foo.md casing preserved on disk, found {foo_entries:?}"
            );
        }
    }

    #[test]
    fn search_exclude_inactive_and_pinned_first_keeps_old_pinned_notes_under_small_limit() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Mutex::new(SummaryMap::new());
        // Write an older pinned note first.
        fs::write(
            dir.path().join("pinned-spec.md"),
            "---\ntitle: Core Architecture Spec\nstatus: active\ntags: [pinned]\n---\nBody",
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(15));
        // Write 20 newer active notes and 25 even newer archived/done notes.
        for i in 0..20 {
            fs::write(
                dir.path().join(format!("active-{i:02}.md")),
                format!("---\ntitle: Active {i:02}\nstatus: active\n---\nBody"),
            )
            .unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
        for i in 0..25 {
            let status = if i % 2 == 0 { "archived" } else { "done" };
            fs::write(
                dir.path().join(format!("inactive-{i:02}.md")),
                format!("---\ntitle: Inactive {i:02}\nstatus: {status}\n---\nBody"),
            )
            .unwrap();
        }

        let out = search_notes_sync(
            dir.path(),
            &cache,
            &SearchInput {
                limit: Some(12),
                exclude_inactive: true,
                pinned_first: true,
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(out.notes.len(), 12);
        assert_eq!(out.notes[0].summary.id, "pinned-spec");
        assert!(
            out.notes
                .iter()
                .all(|n| !matches!(n.summary.status.as_str(), "archived" | "done")),
            "inactive notes must be excluded before truncation"
        );
    }
}
