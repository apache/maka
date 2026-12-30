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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use maka_notes_api::{
    BacklinksInput, BacklinksOutput, NoteBacklink, NoteLinkMatchKind, NoteLinkRef, NoteLinkSyntax,
    NoteSummary, ResolveLinkInput, ResolveLinkOutput,
};

use crate::{CachedSummary, SummaryMap, ax, scan_summaries_snapshot, split_frontmatter};

#[derive(Clone, Debug)]
struct InboundEntry {
    matched_targets: Vec<String>,
    match_kind: NoteLinkMatchKind,
}

#[derive(Default)]
pub(crate) struct LinkIndex {
    by_id_lower: HashMap<String, BTreeSet<String>>,
    by_title_lower: HashMap<String, BTreeSet<String>>,
    by_leaf_lower: HashMap<String, BTreeSet<String>>,
    /// Maps lowercased raw link target -> set of source note IDs referencing that target.
    sources_by_target_lower: HashMap<String, HashSet<String>>,
    /// Maps source note ID -> set of currently resolved target note IDs.
    outbound_resolved: HashMap<String, HashSet<String>>,
    /// Maps target note ID -> (source note ID -> InboundEntry).
    inbound_by_id: HashMap<String, BTreeMap<String, InboundEntry>>,
}

#[derive(Default)]
struct LinkIndexState {
    initialized: bool,
    needs_rescan: bool,
    version: u64,
    summaries: SummaryMap,
    index: LinkIndex,
}

#[derive(Clone, Default)]
pub(crate) struct LinkIndexCache {
    scan_lock: Arc<Mutex<()>>,
    state: Arc<Mutex<LinkIndexState>>,
}

pub(crate) fn new_link_index_cache() -> LinkIndexCache {
    LinkIndexCache::default()
}

fn match_kind_rank(kind: NoteLinkMatchKind) -> u8 {
    match kind {
        NoteLinkMatchKind::ExactId => 0,
        NoteLinkMatchKind::Title => 1,
        NoteLinkMatchKind::UniqueLeafId => 2,
    }
}

fn sort_summaries(summaries: &mut [NoteSummary]) {
    summaries.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn collect_summaries(summaries: &SummaryMap, ids: &BTreeSet<String>) -> Vec<NoteSummary> {
    let mut out: Vec<_> = ids
        .iter()
        .filter_map(|id| summaries.get(id).map(|entry| entry.summary.clone()))
        .collect();
    sort_summaries(&mut out);
    out
}

fn insert_bucket(map: &mut HashMap<String, BTreeSet<String>>, key: String, id: &str) {
    if key.is_empty() {
        return;
    }
    map.entry(key).or_default().insert(id.to_owned());
}

fn remove_bucket(map: &mut HashMap<String, BTreeSet<String>>, key: &str, id: &str) {
    if key.is_empty() {
        return;
    }
    if let Some(set) = map.get_mut(key) {
        set.remove(id);
        if set.is_empty() {
            map.remove(key);
        }
    }
}

fn note_lookup_keys(id: &str, title: &str) -> Vec<String> {
    let mut keys = Vec::with_capacity(3);
    keys.push(id.to_lowercase());
    let trimmed_title = title.trim();
    if !trimmed_title.is_empty() {
        keys.push(trimmed_title.to_lowercase());
    }
    if let Some(leaf) = id.rsplit('/').next().filter(|s| !s.is_empty()) {
        keys.push(leaf.to_lowercase());
    }
    keys
}

impl LinkIndex {
    pub(crate) fn build(summaries: &SummaryMap) -> Self {
        let mut index = Self::default();
        for (id, cached) in summaries {
            index.register_note_keys(id, cached);
            index.register_source_targets(id, &cached.summary.link_refs);
        }
        let all_ids: Vec<String> = summaries.keys().cloned().collect();
        for source_id in all_ids {
            index.recompute_source_edges(summaries, &source_id);
        }
        index
    }

    fn register_note_keys(&mut self, id: &str, cached: &CachedSummary) {
        insert_bucket(&mut self.by_id_lower, id.to_lowercase(), id);
        let title = cached.summary.title.trim();
        if !title.is_empty() {
            insert_bucket(&mut self.by_title_lower, title.to_lowercase(), id);
        }
        if let Some(leaf) = id.rsplit('/').next().filter(|s| !s.is_empty()) {
            insert_bucket(&mut self.by_leaf_lower, leaf.to_lowercase(), id);
        }
    }

    fn unregister_note_keys(&mut self, id: &str, cached: &CachedSummary) {
        remove_bucket(&mut self.by_id_lower, &id.to_lowercase(), id);
        let title = cached.summary.title.trim();
        if !title.is_empty() {
            remove_bucket(&mut self.by_title_lower, &title.to_lowercase(), id);
        }
        if let Some(leaf) = id.rsplit('/').next().filter(|s| !s.is_empty()) {
            remove_bucket(&mut self.by_leaf_lower, &leaf.to_lowercase(), id);
        }
    }

    fn register_source_targets(&mut self, source_id: &str, link_refs: &[NoteLinkRef]) {
        for link in link_refs {
            let key = link.target.to_lowercase();
            if !key.is_empty() {
                self.sources_by_target_lower
                    .entry(key)
                    .or_default()
                    .insert(source_id.to_owned());
            }
        }
    }

    fn unregister_source_targets(&mut self, source_id: &str, link_refs: &[NoteLinkRef]) {
        for link in link_refs {
            let key = link.target.to_lowercase();
            if let Some(sources) = self.sources_by_target_lower.get_mut(&key) {
                sources.remove(source_id);
                if sources.is_empty() {
                    self.sources_by_target_lower.remove(&key);
                }
            }
        }
    }

    fn clear_source_edges(&mut self, source_id: &str) {
        if let Some(targets) = self.outbound_resolved.remove(source_id) {
            for target_id in targets {
                if let Some(sources) = self.inbound_by_id.get_mut(&target_id) {
                    sources.remove(source_id);
                    if sources.is_empty() {
                        self.inbound_by_id.remove(&target_id);
                    }
                }
            }
        }
    }

    fn recompute_source_edges(&mut self, summaries: &SummaryMap, source_id: &str) {
        self.clear_source_edges(source_id);
        let Some(cached) = summaries.get(source_id) else {
            return;
        };
        let mut next_targets = HashSet::new();
        for link in &cached.summary.link_refs {
            if let ResolveIdOutcome::Resolved {
                id: target_id,
                matched_by,
            } = self.resolve_id(summaries, &link.target, link.syntax)
            {
                if target_id == source_id {
                    continue;
                }
                next_targets.insert(target_id.clone());
                let entry = self
                    .inbound_by_id
                    .entry(target_id)
                    .or_default()
                    .entry(source_id.to_owned())
                    .or_insert_with(|| InboundEntry {
                        matched_targets: Vec::new(),
                        match_kind: matched_by,
                    });
                if !entry
                    .matched_targets
                    .iter()
                    .any(|existing| existing.to_lowercase() == link.target.to_lowercase())
                {
                    entry.matched_targets.push(link.target.clone());
                }
                if match_kind_rank(matched_by) < match_kind_rank(entry.match_kind) {
                    entry.match_kind = matched_by;
                }
            }
        }
        if !next_targets.is_empty() {
            self.outbound_resolved
                .insert(source_id.to_owned(), next_targets);
        }
    }

    pub(crate) fn upsert_note(
        &mut self,
        summaries: &SummaryMap,
        id: &str,
        prev: Option<&Arc<CachedSummary>>,
        next: &Arc<CachedSummary>,
    ) {
        let mut affected_keys = HashSet::new();
        let identity_changed = match prev {
            Some(old) => {
                let old_title = old.summary.title.trim();
                let new_title = next.summary.title.trim();
                !old_title.eq_ignore_ascii_case(new_title)
                    || old_title.to_lowercase() != new_title.to_lowercase()
            }
            None => true,
        };

        if let Some(old) = prev {
            if identity_changed {
                for k in note_lookup_keys(id, &old.summary.title) {
                    affected_keys.insert(k);
                }
                self.unregister_note_keys(id, old);
            }
            self.unregister_source_targets(id, &old.summary.link_refs);
        }

        if identity_changed {
            for k in note_lookup_keys(id, &next.summary.title) {
                affected_keys.insert(k);
            }
            self.register_note_keys(id, next);
        }
        self.register_source_targets(id, &next.summary.link_refs);

        let mut dirty_sources: BTreeSet<String> = BTreeSet::new();
        dirty_sources.insert(id.to_owned());
        for key in affected_keys {
            if let Some(sources) = self.sources_by_target_lower.get(&key) {
                for src in sources {
                    dirty_sources.insert(src.clone());
                }
            }
        }
        for src in dirty_sources {
            self.recompute_source_edges(summaries, &src);
        }
    }

    pub(crate) fn remove_note(
        &mut self,
        summaries: &SummaryMap,
        id: &str,
        prev: &Arc<CachedSummary>,
    ) {
        let affected_keys = note_lookup_keys(id, &prev.summary.title);
        self.unregister_note_keys(id, prev);
        self.unregister_source_targets(id, &prev.summary.link_refs);
        self.clear_source_edges(id);

        let mut dirty_sources: BTreeSet<String> = BTreeSet::new();
        if let Some(inbound) = self.inbound_by_id.remove(id) {
            for src in inbound.into_keys() {
                dirty_sources.insert(src);
            }
        }
        for key in affected_keys {
            if let Some(sources) = self.sources_by_target_lower.get(&key) {
                for src in sources {
                    dirty_sources.insert(src.clone());
                }
            }
        }
        dirty_sources.remove(id);
        for src in dirty_sources {
            self.recompute_source_edges(summaries, &src);
        }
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

        let normalized = match effective_syntax {
            NoteLinkSyntax::NoteUri => {
                if has_note_scheme {
                    normalize_note_uri_target(raw_target)
                } else {
                    let trimmed = raw_target.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_owned())
                    }
                }
            }
            NoteLinkSyntax::Wikilink | NoteLinkSyntax::Auto => {
                normalize_wikilink_target(raw_target)
            }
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
                    id: ids.iter().next().unwrap().clone(),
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
                    id: ids.iter().next().unwrap().clone(),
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
                    id: ids.iter().next().unwrap().clone(),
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
            ids.iter().next().unwrap().clone()
        } else {
            normalized
        };

        let mut backlinks: Vec<NoteBacklink> = self
            .inbound_by_id
            .get(&target_id)
            .map(|records| {
                records
                    .iter()
                    .filter_map(|(source_id, record)| {
                        let summary = summaries.get(source_id)?.summary.clone();
                        Some(NoteBacklink {
                            note: summary,
                            matched_targets: record.matched_targets.clone(),
                            match_kind: record.match_kind,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        backlinks.sort_by(|a, b| {
            b.note
                .updated_at
                .cmp(&a.note.updated_at)
                .then_with(|| a.note.id.cmp(&b.note.id))
        });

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
        ids: BTreeSet<String>,
        matched_by: NoteLinkMatchKind,
    },
    Missing {
        normalized_target: String,
    },
}

impl LinkIndexCache {
    pub(crate) fn snapshot_version(&self) -> u64 {
        self.state.lock().map_or(0, |s| s.version)
    }

    pub(crate) fn upsert_note(&self, cached: Arc<CachedSummary>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.version = state.version.wrapping_add(1);
        if !state.initialized {
            state.needs_rescan = true;
            return;
        }
        let LinkIndexState {
            summaries, index, ..
        } = &mut *state;
        let id = cached.summary.id.clone();
        let prev = summaries.insert(id.clone(), Arc::clone(&cached));
        index.upsert_note(summaries, &id, prev.as_ref(), &cached);
    }

    pub(crate) fn remove_note(&self, id: &str) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.version = state.version.wrapping_add(1);
        if !state.initialized {
            state.needs_rescan = true;
            return;
        }
        let LinkIndexState {
            summaries, index, ..
        } = &mut *state;
        let Some(prev) = summaries.remove(id) else {
            return;
        };
        index.remove_note(summaries, id, &prev);
    }

    pub(crate) fn mark_dirty(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.needs_rescan = true;
            state.version = state.version.wrapping_add(1);
        }
    }

    pub(crate) fn sync_from_scan(&self, next: &SummaryMap, expected_version: u64) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.version != expected_version {
            state.needs_rescan = true;
            return false;
        }
        if !state.initialized {
            state.summaries = next.clone();
            state.index = LinkIndex::build(&state.summaries);
            state.initialized = true;
            state.needs_rescan = false;
            state.version = state.version.wrapping_add(1);
            return true;
        }

        let removed: Vec<String> = state
            .summaries
            .keys()
            .filter(|id| !next.contains_key(*id))
            .cloned()
            .collect();
        let upserted: Vec<(String, Arc<CachedSummary>)> = next
            .iter()
            .filter(|(id, cached)| {
                state
                    .summaries
                    .get(*id)
                    .is_none_or(|existing| !Arc::ptr_eq(existing, cached))
            })
            .map(|(id, cached)| (id.clone(), Arc::clone(cached)))
            .collect();

        if !removed.is_empty() || !upserted.is_empty() {
            let LinkIndexState {
                summaries,
                index,
                version,
                ..
            } = &mut *state;
            let prev_removed: Vec<(String, Arc<CachedSummary>)> = removed
                .into_iter()
                .filter_map(|id| summaries.remove(&id).map(|old| (id, old)))
                .collect();
            let mut prev_upserted = Vec::with_capacity(upserted.len());
            for (id, next_cached) in upserted {
                let prev = summaries.insert(id.clone(), Arc::clone(&next_cached));
                prev_upserted.push((id, prev, next_cached));
            }
            for (id, old) in &prev_removed {
                index.remove_note(summaries, id, old);
            }
            for (id, prev, next_cached) in &prev_upserted {
                index.upsert_note(summaries, id, prev.as_ref(), next_cached);
            }
            *version = version.wrapping_add(1);
        }
        state.needs_rescan = false;
        true
    }

    fn ensure_ready(
        &self,
        notes_dir: &Path,
        summary_cache: &Mutex<SummaryMap>,
    ) -> Result<Option<SummaryMap>, String> {
        if let Ok(state) = self.state.lock()
            && state.initialized
            && !state.needs_rescan
        {
            return Ok(None);
        }
        // Singleflight: coalesce concurrent cold-start or post-bulk-patch scans.
        let _scan_guard = self
            .scan_lock
            .lock()
            .map_err(|_| "notes_link_index_scan_poisoned".to_owned())?;
        let mut latest_scan: Option<SummaryMap> = None;
        for _ in 0..4 {
            if let Ok(state) = self.state.lock()
                && state.initialized
                && !state.needs_rescan
            {
                return Ok(None);
            }
            let start_version = self.snapshot_version();
            let (summaries, _folders) = scan_summaries_snapshot(notes_dir, summary_cache)?;
            if self.sync_from_scan(&summaries, start_version) {
                if let Ok(mut guard) = summary_cache.lock() {
                    *guard = summaries;
                }
                return Ok(None);
            }
            latest_scan = Some(summaries);
        }
        Ok(latest_scan)
    }

    #[cfg(test)]
    pub(crate) fn version(&self) -> u64 {
        self.snapshot_version()
    }

    #[cfg(test)]
    pub(crate) fn needs_rescan(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.needs_rescan)
    }
}

pub(crate) fn resolve_link_sync(
    notes_dir: &Path,
    summary_cache: &Mutex<SummaryMap>,
    link_index_cache: &LinkIndexCache,
    input: &ResolveLinkInput,
) -> Result<ResolveLinkOutput, String> {
    if let Some(fallback) = link_index_cache.ensure_ready(notes_dir, summary_cache)? {
        let index = LinkIndex::build(&fallback);
        return Ok(index.resolve(&fallback, &input.target, input.syntax));
    }
    let state = link_index_cache
        .state
        .lock()
        .map_err(|_| "notes_link_index_poisoned".to_owned())?;
    Ok(state
        .index
        .resolve(&state.summaries, &input.target, input.syntax))
}

pub(crate) fn backlinks_sync(
    notes_dir: &Path,
    summary_cache: &Mutex<SummaryMap>,
    link_index_cache: &LinkIndexCache,
    input: &BacklinksInput,
) -> Result<BacklinksOutput, String> {
    if let Some(fallback) = link_index_cache.ensure_ready(notes_dir, summary_cache)? {
        let index = LinkIndex::build(&fallback);
        return Ok(index.backlinks(&fallback, &input.id));
    }
    let state = link_index_cache
        .state
        .lock()
        .map_err(|_| "notes_link_index_poisoned".to_owned())?;
    Ok(state.index.backlinks(&state.summaries, &input.id))
}

fn strip_blockquote_prefix(line: &str) -> (usize, &str) {
    let mut rest = line;
    let mut depth = 0usize;
    loop {
        let bytes = rest.as_bytes();
        let mut i = 0;
        while i < bytes.len() && i < 3 && bytes[i] == b' ' {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'>' {
            depth += 1;
            i += 1;
            if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            rest = &rest[i..];
        } else {
            break;
        }
    }
    (depth, rest)
}

fn is_blank_line(line: &str) -> bool {
    line.bytes().all(|b| b == b' ' || b == b'\t')
}

fn is_indented_code_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    if bytes.first() == Some(&b'\t') {
        return true;
    }
    let mut spaces = 0usize;
    for &b in bytes {
        if b == b' ' {
            spaces += 1;
            if spaces >= 4 {
                return true;
            }
        } else if b == b'\t' {
            return true;
        } else {
            break;
        }
    }
    false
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

fn advance_escaped(text: &str, backslash_idx: usize) -> usize {
    if backslash_idx + 1 < text.len() {
        let next_len = text[backslash_idx + 1..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        backslash_idx + 1 + next_len
    } else {
        text.len()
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

fn contains_note_scheme(text: &str) -> bool {
    text.as_bytes()
        .windows(7)
        .any(|w| w.eq_ignore_ascii_case(b"note://"))
}

fn match_brackets(text: &str) -> HashMap<usize, usize> {
    let bytes = text.as_bytes();
    let mut stack = Vec::new();
    let mut matches = HashMap::new();
    let mut unclosed_backticks = HashSet::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i = advance_escaped(text, i);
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
                let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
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

pub(crate) fn normalize_wikilink_target(raw: &str) -> Option<String> {
    let before_pipe = raw.split('|').next().unwrap_or(raw);
    let before_anchor = before_pipe.split('#').next().unwrap_or(before_pipe);
    let cleaned = before_anchor.trim().trim_matches('/');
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
        while i < bytes.len() && bytes[i] != b')' && bytes[i] != b'\n' && bytes[i] != b'\r' {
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
            b'\n' | b'\r' => return None,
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
                while end < bytes.len()
                    && bytes[end] != b')'
                    && bytes[end] != b'\n'
                    && bytes[end] != b'\r'
                {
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

fn scan_paragraph_links(
    text: &str,
    seen: &mut HashSet<(NoteLinkSyntax, String)>,
    out: &mut Vec<NoteLinkRef>,
) {
    if text.is_empty() {
        return;
    }
    let bytes = text.as_bytes();
    let has_note = contains_note_scheme(text);
    let bracket_matches = if has_note {
        match_brackets(text)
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
                i = advance_escaped(text, i);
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
                        _ => match text[content_start..].find("]]") {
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
                        let inner = &text[content_start..close_pos];
                        if !inner.contains('[') && !inner.contains('\n') && !inner.contains('\r') {
                            if let Some(target) = normalize_wikilink_target(inner)
                                && seen.insert((NoteLinkSyntax::Wikilink, target.to_lowercase()))
                            {
                                out.push(NoteLinkRef {
                                    syntax: NoteLinkSyntax::Wikilink,
                                    target,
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
                        out.push(NoteLinkRef {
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
                let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
        }
    }
}

pub(crate) fn extract_note_links(raw: &str) -> Vec<NoteLinkRef> {
    let (_, body) = split_frontmatter(raw);
    let mut out: Vec<NoteLinkRef> = Vec::new();
    let mut seen: HashSet<(NoteLinkSyntax, String)> = HashSet::new();
    let mut active_fence: Option<(usize, u8, usize)> = None;
    let mut in_indented_code = false;
    let mut prev_blank = true;
    let mut paragraph_buf = String::new();
    let mut paragraph_quote_depth: Option<usize> = None;

    let flush_paragraph = |buf: &mut String,
                           depth: &mut Option<usize>,
                           seen: &mut HashSet<(NoteLinkSyntax, String)>,
                           out: &mut Vec<NoteLinkRef>| {
        if !buf.is_empty() {
            scan_paragraph_links(buf, seen, out);
            buf.clear();
        }
        *depth = None;
    };

    for raw_line in body.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let (quote_depth, inner) = strip_blockquote_prefix(line);

        if let Some((fence_depth, fence_ch, fence_len)) = active_fence {
            if quote_depth < fence_depth {
                active_fence = None;
            } else {
                if quote_depth == fence_depth && closes_fence(inner, (fence_ch, fence_len)) {
                    active_fence = None;
                }
                prev_blank = false;
                continue;
            }
        }

        if is_blank_line(inner) {
            flush_paragraph(
                &mut paragraph_buf,
                &mut paragraph_quote_depth,
                &mut seen,
                &mut out,
            );
            prev_blank = true;
            continue;
        }

        if let Some((ch, len)) = opening_fence(inner) {
            flush_paragraph(
                &mut paragraph_buf,
                &mut paragraph_quote_depth,
                &mut seen,
                &mut out,
            );
            active_fence = Some((quote_depth, ch, len));
            in_indented_code = false;
            prev_blank = false;
            continue;
        }

        if in_indented_code {
            if is_indented_code_line(inner) {
                prev_blank = false;
                continue;
            }
            in_indented_code = false;
        } else if prev_blank && is_indented_code_line(inner) {
            flush_paragraph(
                &mut paragraph_buf,
                &mut paragraph_quote_depth,
                &mut seen,
                &mut out,
            );
            in_indented_code = true;
            prev_blank = false;
            continue;
        }

        if paragraph_quote_depth.is_some() && paragraph_quote_depth != Some(quote_depth) {
            flush_paragraph(
                &mut paragraph_buf,
                &mut paragraph_quote_depth,
                &mut seen,
                &mut out,
            );
        }
        if !paragraph_buf.is_empty() {
            paragraph_buf.push('\n');
        }
        paragraph_buf.push_str(inner);
        paragraph_quote_depth = Some(quote_depth);
        prev_blank = false;
    }

    flush_paragraph(
        &mut paragraph_buf,
        &mut paragraph_quote_depth,
        &mut seen,
        &mut out,
    );
    out
}

pub(crate) fn dedup_link_targets(links: &[NoteLinkRef]) -> Vec<String> {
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
        expected_typed: Vec<NoteLinkRef>,
    }

    fn make_cached(id: &str, title: &str, content: &str, updated_at: u64) -> Arc<CachedSummary> {
        let link_refs = extract_note_links(content);
        let links = dedup_link_targets(&link_refs);
        Arc::new(CachedSummary {
            modified: None,
            len: content.len() as u64,
            summary: NoteSummary {
                id: id.to_owned(),
                title: title.to_owned(),
                uri: format!("note://{id}"),
                status: String::new(),
                tags: Vec::new(),
                priority: None,
                links,
                link_refs,
                revision: format!("rev-{updated_at}"),
                updated_at,
            },
            search_haystack: String::new(),
            asset_refs: Vec::new(),
        })
    }

    fn assert_index_matches_full_rebuild(index: &LinkIndex, summaries: &SummaryMap) {
        let oracle = LinkIndex::build(summaries);
        for id in summaries.keys() {
            assert_eq!(
                index.backlinks(summaries, id),
                oracle.backlinks(summaries, id),
                "backlinks diverged for {id}"
            );
        }
        for probe in [
            "Shared Title",
            "Roadmap",
            "spec",
            "projects/roadmap",
            "note://projects/roadmap",
            "note://Shared Title",
        ] {
            for syntax in [
                NoteLinkSyntax::Auto,
                NoteLinkSyntax::Wikilink,
                NoteLinkSyntax::NoteUri,
            ] {
                assert_eq!(
                    index.resolve(summaries, probe, syntax),
                    oracle.resolve(summaries, probe, syntax),
                    "resolve diverged for {probe} ({syntax:?})"
                );
            }
        }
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

            let actual_typed = extract_note_links(&case.markdown);
            assert_eq!(
                actual_typed, case.expected_typed,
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
                NoteLinkRef {
                    syntax: NoteLinkSyntax::Wikilink,
                    target: "valid".into(),
                },
                NoteLinkRef {
                    syntax: NoteLinkSyntax::NoteUri,
                    target: "projects/ok".into(),
                },
            ]
        );
    }

    #[test]
    fn incremental_link_index_matches_full_rebuild_oracle_across_ambiguity_transitions() {
        let mut summaries = SummaryMap::new();
        let mut index = LinkIndex::build(&summaries);

        // 1. Add initial roadmap + source referencing [[Shared Title]] and [[projects/roadmap]]
        let n1 = make_cached("projects/roadmap", "Roadmap", "# Roadmap", 10);
        let n2 = make_cached("team/spec", "Shared Title", "See [[projects/roadmap]]", 20);
        let n3 = make_cached(
            "inbox/triage",
            "Triage",
            "Check [[Shared Title]] and [[spec]]",
            30,
        );
        for note in [&n1, &n2, &n3] {
            let prev = summaries.insert(note.summary.id.clone(), Arc::clone(note));
            index.upsert_note(&summaries, &note.summary.id, prev.as_ref(), note);
            assert_index_matches_full_rebuild(&index, &summaries);
        }
        assert_eq!(index.backlinks(&summaries, "team/spec").backlinks.len(), 1);

        // 2. Adding a second note titled Shared Title turns [[Shared Title]] & [[spec]] ambiguous
        // and must automatically drop the old backlink on team/spec.
        let n4 = make_cached(
            "archive/spec",
            "Shared Title",
            "[R](note://projects/roadmap)",
            40,
        );
        let prev = summaries.insert(n4.summary.id.clone(), Arc::clone(&n4));
        index.upsert_note(&summaries, &n4.summary.id, prev.as_ref(), &n4);
        assert_index_matches_full_rebuild(&index, &summaries);
        assert!(
            index
                .backlinks(&summaries, "team/spec")
                .backlinks
                .is_empty()
        );

        // 3. Removing archive/spec resolves the ambiguity again and restores team/spec backlink.
        let removed = summaries.remove("archive/spec").unwrap();
        index.remove_note(&summaries, "archive/spec", &removed);
        assert_index_matches_full_rebuild(&index, &summaries);
        assert_eq!(index.backlinks(&summaries, "team/spec").backlinks.len(), 1);

        // 4. Retitling team/spec changes title resolution without full rebuild.
        let n2_retitled = make_cached("team/spec", "Unique Spec", "See [[projects/roadmap]]", 50);
        let prev = summaries.insert("team/spec".into(), Arc::clone(&n2_retitled));
        index.upsert_note(&summaries, "team/spec", prev.as_ref(), &n2_retitled);
        assert_index_matches_full_rebuild(&index, &summaries);
    }

    #[test]
    fn decoded_note_uri_with_hash_never_strips_to_prefix_note() {
        let mut summaries = SummaryMap::new();
        let c_note = make_cached("C", "C", "# C", 10);
        let cs_note = make_cached("C#", "C#", "# C#", 20);
        let guide = make_cached(
            "guide",
            "Guide",
            "Read [C Sharp](note://C%23) and [Generics](note://C%23#generics).",
            30,
        );
        summaries.insert("C".into(), c_note);
        summaries.insert("C#".into(), cs_note);
        summaries.insert("guide".into(), guide);

        let index = LinkIndex::build(&summaries);
        // Decoded NoteUri target "C#" must resolve to "C#", not "C".
        match index.resolve(&summaries, "C#", NoteLinkSyntax::NoteUri) {
            ResolveLinkOutput::Resolved { note, matched_by } => {
                assert_eq!(note.id, "C#");
                assert_eq!(matched_by, NoteLinkMatchKind::ExactId);
            }
            other => panic!("expected C# resolved, got {other:?}"),
        }
        // Raw encoded URI also resolves to "C#".
        match index.resolve(&summaries, "note://C%23", NoteLinkSyntax::Auto) {
            ResolveLinkOutput::Resolved { note, .. } => assert_eq!(note.id, "C#"),
            other => panic!("expected note://C%23 resolved to C#, got {other:?}"),
        }

        // Backlinks must land on "C#" and never misattribute onto "C".
        assert!(index.backlinks(&summaries, "C").backlinks.is_empty());
        let cs_bl = index.backlinks(&summaries, "C#");
        assert_eq!(cs_bl.backlinks.len(), 1);
        assert_eq!(cs_bl.backlinks[0].note.id, "guide");
    }

    #[test]
    fn stale_concurrent_scan_snapshot_is_dropped_and_keeps_needs_rescan() {
        let cache = LinkIndexCache::default();
        let mut initial = SummaryMap::new();
        initial.insert(
            "target".into(),
            make_cached("target", "Target", "# Target", 10),
        );
        initial.insert(
            "src".into(),
            make_cached("src", "Source", "See [[target]]", 20),
        );

        let v0 = cache.snapshot_version();
        assert!(cache.sync_from_scan(&initial, v0));
        assert!(!cache.needs_rescan());

        // Simulate a concurrent list scan starting at v1, capturing stale `initial` snapshot.
        let scan_start = cache.snapshot_version();

        // Mid-scan, a mutation updates "src" to drop its link to "target".
        let updated_src = make_cached("src", "Source", "No links anymore", 30);
        cache.upsert_note(updated_src);

        // When the stale scan finishes, it must be rejected and keep needs_rescan active.
        assert!(!cache.sync_from_scan(&initial, scan_start));
        assert!(cache.needs_rescan());

        // The live index must still reflect the newer mutation (0 backlinks on target).
        let state = cache.state.lock().unwrap();
        assert!(
            state
                .index
                .backlinks(&state.summaries, "target")
                .backlinks
                .is_empty()
        );
        drop(state);

        // Invalidation also bumps version so any concurrent scan started before mark_dirty is dropped.
        let pre_dirty = cache.snapshot_version();
        cache.mark_dirty();
        assert_ne!(cache.snapshot_version(), pre_dirty);
        assert!(!cache.sync_from_scan(&initial, pre_dirty));
        assert!(cache.needs_rescan());
    }
}
