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

import { buildStructuredQuoteLabel } from './noteDiff.ts';

/**
 * Canonical workflow status order for IdeaPool filtering and quick-status actions.
 * Custom statuses present in user notes are also preserved and sorted after these.
 */
export const WORKFLOW_STATUSES = [
  'idea',
  'draft',
  'todo',
  'active',
  'in-progress',
  'done',
  'archived',
] as const;

export type WorkflowStatus = (typeof WORKFLOW_STATUSES)[number];

export type NoteSortBy = 'updated' | 'priority' | 'title';

export interface FilterableNote {
  readonly id: string;
  readonly title: string;
  readonly uri?: string;
  /** Normalized explicit status from NoteSummary / frontmatter; empty or absent means no status. */
  readonly status?: string | null;
  readonly tags: readonly string[];
  readonly priority?: string | null;
  readonly updatedAt: number;
  readonly content?: string;
}

export interface NoteFilterFacetOption {
  readonly value: string;
  readonly count: number;
}

export interface NoteFilterFacets {
  readonly statuses: readonly NoteFilterFacetOption[];
  readonly priorities: readonly NoteFilterFacetOption[];
  readonly tags: readonly NoteFilterFacetOption[];
  readonly hasAnyMetadata: boolean;
}

export interface NoteFilterState {
  readonly query: string;
  readonly status: string | null;
  readonly priority: string | null;
  readonly tag: string | null;
  readonly sortBy: NoteSortBy;
}

export const DEFAULT_NOTE_FILTER_STATE: NoteFilterState = {
  query: '',
  status: null,
  priority: null,
  tag: null,
  sortBy: 'updated',
};

const WORKFLOW_STATUS_INDEX = new Map<string, number>(
  WORKFLOW_STATUSES.map((status, idx) => [status, idx]),
);

const STATUS_ALIASES: Record<string, WorkflowStatus> = {
  idea: 'idea',
  ideas: 'idea',
  draft: 'draft',
  todo: 'todo',
  'to-do': 'todo',
  'to do': 'todo',
  to_do: 'todo',
  active: 'active',
  'in-progress': 'in-progress',
  'in progress': 'in-progress',
  in_progress: 'in-progress',
  doing: 'in-progress',
  done: 'done',
  complete: 'done',
  completed: 'done',
  archive: 'archived',
  archived: 'archived',
};

/** Normalize a note status string into a canonical lowercase token (or `null` when empty). */
export function normalizeNoteStatus(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const cleaned = raw
    .trim()
    .replace(/^["']|["']$/g, '')
    .trim()
    .replace(/\s+/g, ' ');
  if (!cleaned) return null;
  const lower = cleaned.toLowerCase();
  return STATUS_ALIASES[lower] ?? lower;
}

const PRIORITY_ALIASES: Record<string, string> = {
  p0: 'p0',
  urgent: 'urgent',
  critical: 'critical',
  p1: 'p1',
  high: 'high',
  p2: 'p2',
  medium: 'medium',
  med: 'medium',
  normal: 'medium',
  p3: 'p3',
  low: 'low',
};

const PRIORITY_RANK: Record<string, number> = {
  p0: 0,
  urgent: 1,
  critical: 1,
  p1: 2,
  high: 2,
  p2: 3,
  medium: 3,
  p3: 4,
  low: 4,
};

/** Normalize a priority string into a canonical lowercase token (or `null` when empty). */
export function normalizeNotePriority(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const cleaned = raw
    .trim()
    .replace(/^["']|["']$/g, '')
    .trim();
  if (!cleaned) return null;
  const lower = cleaned.toLowerCase();
  return PRIORITY_ALIASES[lower] ?? lower;
}

/** Lower number = higher priority; unset priorities sort last. */
export function prioritySortRank(raw: string | null | undefined): number {
  const norm = normalizeNotePriority(raw);
  if (!norm) return 99;
  return PRIORITY_RANK[norm] ?? 50;
}

/** Format a priority value concisely for UI badges (e.g. `p0` -> `P0`). */
export function formatPriorityBadge(raw: string | null | undefined): string | null {
  const norm = normalizeNotePriority(raw);
  if (!norm) return null;
  if (/^p\d+$/i.test(norm)) return norm.toUpperCase();
  return norm;
}

/** Normalize a tag string by trimming whitespace, quotes, and optional leading `#`. */
export function normalizeNoteTag(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null;
  const cleaned = raw
    .trim()
    .replace(/^["']|["']$/g, '')
    .replace(/^#+/, '')
    .trim();
  return cleaned || null;
}

/**
 * Dynamically extract normalized status / priority / tag filter options from the active notes.
 * When no note carries explicit metadata, returns empty arrays and `hasAnyMetadata: false`
 * so the sidebar stays visually quiet.
 */
export function extractNoteFilterFacets(notes: readonly FilterableNote[]): NoteFilterFacets {
  const statusCounts = new Map<string, number>();
  const priorityCounts = new Map<string, number>();
  const tagCounts = new Map<string, { label: string; count: number }>();

  for (const note of notes) {
    const status = normalizeNoteStatus(note.status);
    if (status) {
      statusCounts.set(status, (statusCounts.get(status) ?? 0) + 1);
    }

    const pri = normalizeNotePriority(note.priority);
    if (pri) {
      priorityCounts.set(pri, (priorityCounts.get(pri) ?? 0) + 1);
    }

    const seenTagsForNote = new Set<string>();
    for (const rawTag of note.tags) {
      const clean = normalizeNoteTag(rawTag);
      if (!clean) continue;
      const key = clean.toLowerCase();
      if (seenTagsForNote.has(key)) continue;
      seenTagsForNote.add(key);
      const existing = tagCounts.get(key);
      if (existing) existing.count += 1;
      else tagCounts.set(key, { label: clean, count: 1 });
    }
  }

  const statuses: NoteFilterFacetOption[] = [...statusCounts.entries()]
    .map(([value, count]) => ({ value, count }))
    .sort((a, b) => {
      const ia = WORKFLOW_STATUS_INDEX.get(a.value);
      const ib = WORKFLOW_STATUS_INDEX.get(b.value);
      if (ia !== undefined && ib !== undefined) return ia - ib;
      if (ia !== undefined) return -1;
      if (ib !== undefined) return 1;
      return a.value.localeCompare(b.value);
    });

  const priorities: NoteFilterFacetOption[] = [...priorityCounts.entries()]
    .map(([value, count]) => ({ value, count }))
    .sort((a, b) => {
      const diff = prioritySortRank(a.value) - prioritySortRank(b.value);
      return diff !== 0 ? diff : a.value.localeCompare(b.value);
    });

  const tags: NoteFilterFacetOption[] = [...tagCounts.values()]
    .map(({ label, count }) => ({ value: label, count }))
    .sort((a, b) => {
      if (b.count !== a.count) return b.count - a.count;
      return a.value.localeCompare(b.value, undefined, { sensitivity: 'base' });
    });

  return {
    statuses,
    priorities,
    tags,
    hasAnyMetadata: statuses.length > 0 || priorities.length > 0 || tags.length > 0,
  };
}

export function hasActiveMetadataFilter(state: NoteFilterState): boolean {
  return Boolean(state.status || state.priority || state.tag);
}

export function countActiveNoteFilters(state: NoteFilterState): number {
  let count = 0;
  if (state.status) count += 1;
  if (state.priority) count += 1;
  if (state.tag) count += 1;
  return count;
}

export function clearNoteFilters(
  state: NoteFilterState,
  options?: { readonly keepQuery?: boolean },
): NoteFilterState {
  return {
    query: options?.keepQuery ? state.query : '',
    status: null,
    priority: null,
    tag: null,
    sortBy: 'updated',
  };
}

export function matchesNoteMetadataFilters(
  note: Pick<FilterableNote, 'status' | 'priority' | 'tags'>,
  state: Pick<NoteFilterState, 'status' | 'priority' | 'tag'>,
): boolean {
  if (state.status) {
    const target = normalizeNoteStatus(state.status);
    const current = normalizeNoteStatus(note.status);
    if (!target || current !== target) return false;
  }
  if (state.priority) {
    const target = normalizeNotePriority(state.priority);
    const current = normalizeNotePriority(note.priority);
    if (!target || current !== target) return false;
  }
  if (state.tag) {
    const target = normalizeNoteTag(state.tag)?.toLowerCase();
    if (!target) return false;
    const hasTag = note.tags.some((t) => normalizeNoteTag(t)?.toLowerCase() === target);
    if (!hasTag) return false;
  }
  return true;
}

export function sortNotes<T extends FilterableNote>(notes: readonly T[], sortBy: NoteSortBy): T[] {
  const copy = [...notes];
  if (sortBy === 'title') {
    copy.sort((a, b) => {
      const cmp = a.title.localeCompare(b.title, undefined, { numeric: true, sensitivity: 'base' });
      if (cmp !== 0) return cmp;
      if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
      return a.id.localeCompare(b.id);
    });
    return copy;
  }
  if (sortBy === 'priority') {
    copy.sort((a, b) => {
      const rankDiff = prioritySortRank(a.priority) - prioritySortRank(b.priority);
      if (rankDiff !== 0) return rankDiff;
      if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
      const cmp = a.title.localeCompare(b.title, undefined, { numeric: true, sensitivity: 'base' });
      return cmp !== 0 ? cmp : a.id.localeCompare(b.id);
    });
    return copy;
  }
  copy.sort((a, b) => {
    if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
    const cmp = a.title.localeCompare(b.title, undefined, { numeric: true, sensitivity: 'base' });
    return cmp !== 0 ? cmp : a.id.localeCompare(b.id);
  });
  return copy;
}

/** Combine search query, status/priority/tag filters, and sorting without mutating input. */
export function filterAndSortNotes<T extends FilterableNote>(
  notes: readonly T[],
  state: NoteFilterState,
): T[] {
  const q = state.query.trim().toLowerCase();
  const filtered = notes.filter((note) => {
    if (!matchesNoteMetadataFilters(note, state)) return false;
    if (!q) return true;
    const effStatus = normalizeNoteStatus(note.status) ?? '';
    const pri = normalizeNotePriority(note.priority) ?? '';
    return (
      note.title.toLowerCase().includes(q) ||
      note.id.toLowerCase().includes(q) ||
      note.tags.some((t) => t.toLowerCase().includes(q)) ||
      (effStatus !== '' && effStatus.includes(q)) ||
      (pri !== '' && pri.includes(q))
    );
  });
  return sortNotes(filtered, state.sortBy);
}

export interface NoteSessionPromptInput {
  readonly title: string;
  readonly uri?: string;
  readonly revision?: string;
  readonly excerpt?: string;
  readonly mode: 'insert' | 'send';
  readonly quoteTitle?: string;
  readonly promptText: string;
}

export interface NoteSessionPromptPayload {
  readonly text: string;
  readonly quotes: { readonly label: string; readonly text: string }[];
  readonly mode: 'insert' | 'send';
}

/**
 * Build a clean, structured `stage.prompt` payload bringing the note title, URI, and
 * concise excerpt into the active conversation without dumping the entire document.
 */
/** Truncate text safely by Unicode code points so surrogate pairs (emoji / CJK ext) are never split. */
export function truncateCodePoints(text: string, maxCodePoints: number): string {
  if (maxCodePoints <= 0 || !text) return '';
  if (text.length <= maxCodePoints) return text;
  const chars = Array.from(text);
  if (chars.length <= maxCodePoints) return text;
  return chars.slice(0, maxCodePoints).join('');
}

export function buildNoteSessionPrompt(input: NoteSessionPromptInput): NoteSessionPromptPayload {
  const cleanTitle = input.title.trim() || 'Untitled';
  const cleanUri = input.uri?.trim() || undefined;
  const excerpt = truncateCodePoints((input.excerpt ?? '').trim(), 400).trim();
  const label = buildStructuredQuoteLabel({
    title: input.quoteTitle?.trim() || cleanTitle,
    uri: cleanUri,
    revision: input.revision,
  });
  const quoteBody = excerpt || (cleanUri ? `${cleanTitle} (${cleanUri})` : cleanTitle);
  return {
    text: input.promptText.trim(),
    quotes: [{ label, text: quoteBody }],
    mode: input.mode,
  };
}

/**
 * Replace an existing workspace Markdown entry matching `updated.label` in place,
 * or insert it in sorted `label` order without mutating the input array.
 */
export function upsertWorkspaceMarkdownEntry<T extends { readonly label: string }>(
  files: readonly T[],
  updated: T,
): T[] {
  const idx = files.findIndex((f) => f.label === updated.label);
  if (idx >= 0) {
    const next = [...files];
    next[idx] = updated;
    return next;
  }
  return [...files, updated].sort((a, b) => a.label.localeCompare(b.label));
}

interface WorkspaceCacheSlot<T extends { readonly label: string }> {
  fetchedAt: number;
  files: T[];
  inflight?: Promise<T[]>;
  pendingUpdates?: Map<string, T>;
}

/**
 * Session-scoped workspace Markdown index cache with TTL, in-flight deduplication,
 * and race-free incremental updates (saves observed while a full scan is in flight
 * are merged on top of the scan result so stale scans never overwrite newer edits).
 */
export function createWorkspaceMarkdownCache<T extends { readonly label: string }>(
  ttlMs = 15_000,
  nowFn: () => number = () => Date.now(),
) {
  const entries = new Map<string, WorkspaceCacheSlot<T>>();

  const invalidate = (sessionId?: string | null) => {
    if (sessionId) entries.delete(sessionId);
    else entries.clear();
  };

  const getOrScan = async (sessionId: string, scan: () => Promise<T[]>): Promise<T[]> => {
    const now = nowFn();
    const existing = entries.get(sessionId);
    if (existing && now - existing.fetchedAt < ttlMs && !existing.inflight) {
      return existing.files;
    }
    if (existing?.inflight) {
      return existing.inflight;
    }
    const slot: WorkspaceCacheSlot<T> = {
      fetchedAt: now,
      files: existing?.files ?? [],
      pendingUpdates: new Map(),
    };
    const inflight = scan().then(
      (scanned) => {
        let merged = scanned;
        if (slot.pendingUpdates && slot.pendingUpdates.size > 0) {
          for (const updated of slot.pendingUpdates.values()) {
            merged = upsertWorkspaceMarkdownEntry(merged, updated);
          }
        }
        if (entries.get(sessionId) === slot) {
          entries.set(sessionId, { fetchedAt: nowFn(), files: merged });
        }
        return merged;
      },
      (err) => {
        if (entries.get(sessionId) === slot) {
          entries.delete(sessionId);
        }
        throw err;
      },
    );
    slot.inflight = inflight;
    entries.set(sessionId, slot);
    return inflight;
  };

  const applyIncrementalUpdate = (sessionId: string, updated: T): T[] | null => {
    const existing = entries.get(sessionId);
    if (!existing) return null;
    existing.files = upsertWorkspaceMarkdownEntry(existing.files, updated);
    if (existing.inflight) {
      if (!existing.pendingUpdates) existing.pendingUpdates = new Map();
      existing.pendingUpdates.set(updated.label, updated);
    } else {
      existing.fetchedAt = nowFn();
    }
    return existing.files;
  };

  return { invalidate, getOrScan, applyIncrementalUpdate };
}
