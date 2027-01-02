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

import {
  extractNoteFilterFacets,
  formatPriorityBadge,
  normalizeNotePriority,
  normalizeNoteStatus,
  normalizeNoteTag,
  prioritySortRank,
  WORKFLOW_STATUSES,
  type FilterableNote,
  type NoteFilterFacetOption,
  type NoteFilterFacets,
  type WorkflowStatus,
} from '../../../shared/noteMeta.ts';

export {
  extractNoteFilterFacets,
  formatPriorityBadge,
  normalizeNotePriority,
  normalizeNoteStatus,
  normalizeNoteTag,
  prioritySortRank,
  WORKFLOW_STATUSES,
  type FilterableNote,
  type NoteFilterFacetOption,
  type NoteFilterFacets,
  type WorkflowStatus,
};

export type NoteSortBy = 'updated' | 'priority' | 'title';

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

/** Stable key representing the active filter criteria (excluding sort order). */
export function noteFilterSignature(state: NoteFilterState): string {
  return JSON.stringify([
    state.query.trim().toLowerCase(),
    state.status ?? null,
    state.priority ?? null,
    state.tag?.toLowerCase() ?? null,
  ]);
}

export function toggleFolderPath(current: ReadonlySet<string>, path: string): ReadonlySet<string> {
  const next = new Set(current);
  if (next.has(path)) next.delete(path);
  else next.add(path);
  return next;
}

export function isNotesFolderCollapsed(
  path: string,
  state: {
    readonly filtered: boolean;
    readonly defaultCollapsed: boolean;
    readonly regular: ReadonlySet<string>;
    readonly filteredCollapsed: ReadonlySet<string>;
  },
): boolean {
  if (state.filtered) return state.filteredCollapsed.has(path);
  return state.defaultCollapsed ? !state.regular.has(path) : state.regular.has(path);
}

/**
 * Expands `path` and its ancestor folders in the folder collapse sets.
 * When `activeViewOnly` is true while filtering, only the filter-scoped
 * collapse set is updated so canceled pre-commit actions (such as pressing
 * Escape on New subfolder) do not mutate the user's regular collapse state.
 */
export function revealNotesFolderPath(
  state: {
    readonly filtered: boolean;
    readonly regular: ReadonlySet<string>;
    readonly filteredCollapsed: ReadonlySet<string>;
  },
  path: string,
  options?: { readonly activeViewOnly?: boolean },
): {
  readonly regular: ReadonlySet<string>;
  readonly filteredCollapsed: ReadonlySet<string>;
} {
  const expandAncestors = (current: ReadonlySet<string>): ReadonlySet<string> => {
    if (!path || current.size === 0) return current;
    let changed = false;
    const next = new Set(current);
    for (let cur = path; cur; cur = cur.includes('/') ? cur.slice(0, cur.lastIndexOf('/')) : '') {
      if (next.delete(cur)) changed = true;
    }
    return changed ? next : current;
  };
  if (options?.activeViewOnly && state.filtered) {
    return {
      regular: state.regular,
      filteredCollapsed: expandAncestors(state.filteredCollapsed),
    };
  }
  return {
    regular: expandAncestors(state.regular),
    filteredCollapsed: expandAncestors(state.filteredCollapsed),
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

export function createNoteTitleComparator() {
  let compare: Intl.Collator['compare'] | undefined;
  return (a: string, b: string) => {
    compare ??= new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' }).compare;
    return compare(a, b);
  };
}

export function sortNotes<T extends FilterableNote>(notes: readonly T[], sortBy: NoteSortBy): T[] {
  const copy = [...notes];
  const compareTitles = createNoteTitleComparator();
  if (sortBy === 'title') {
    copy.sort((a, b) => {
      const cmp = compareTitles(a.title, b.title);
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
      const cmp = compareTitles(a.title, b.title);
      return cmp !== 0 ? cmp : a.id.localeCompare(b.id);
    });
    return copy;
  }
  copy.sort((a, b) => {
    if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
    const cmp = compareTitles(a.title, b.title);
    return cmp !== 0 ? cmp : a.id.localeCompare(b.id);
  });
  return copy;
}

export function searchPersonalNotes<T extends FilterableNote>(
  notes: readonly T[],
  query: string,
  limit = Infinity,
): T[] {
  if (limit <= 0) return [];
  const q = query.trim().toLowerCase();
  if (!q) return notes.slice(0, limit);
  const matches: T[] = [];
  for (const note of notes) {
    if (
      note.title.toLowerCase().includes(q) ||
      note.tags.some((t) => t.toLowerCase().includes(q)) ||
      note.content?.toLowerCase().includes(q)
    ) {
      matches.push(note);
      if (matches.length === limit) break;
    }
  }
  return matches;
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
  expiry?: ReturnType<typeof setTimeout>;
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

  const remove = (id: string) => {
    const slot = entries.get(id);
    if (slot?.expiry !== undefined) clearTimeout(slot.expiry);
    entries.delete(id);
  };

  const invalidate = (sessionId?: string | null) => {
    if (sessionId) remove(sessionId);
    else for (const id of entries.keys()) remove(id);
  };

  // Start the TTL only after a scan settles. A save must not extend it.
  const cacheFiles = (id: string, files: T[]) => {
    const expiry = setTimeout(() => entries.delete(id), ttlMs);
    entries.set(id, { fetchedAt: nowFn(), files, expiry });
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
    if (existing) remove(sessionId);
    const slot: WorkspaceCacheSlot<T> = {
      fetchedAt: now,
      files: [],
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
          cacheFiles(sessionId, merged);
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
    }
    return existing.files;
  };

  return { invalidate, getOrScan, applyIncrementalUpdate };
}

export function canAccessWorkspaceNotes(
  sessionId: string | null,
  workspaceAvailable?: boolean,
): sessionId is string {
  return sessionId !== null && (workspaceAvailable ?? true);
}

export type NotesRouteDecision =
  | { readonly kind: 'workspace-file' }
  | { readonly kind: 'blocked-file' }
  | { readonly kind: 'personal-uri'; readonly uri: string }
  | { readonly kind: 'personal-id'; readonly noteId?: string }
  | { readonly kind: 'default-personal' }
  | { readonly kind: 'noop' };

export function resolveNotesStageRoute(
  params: unknown,
  options: { readonly workspaceAllowed: boolean; readonly hasCurrentDoc: boolean },
): NotesRouteDecision {
  if (params && typeof params === 'object' && 'kind' in params && params.kind === 'file') {
    return options.workspaceAllowed ? { kind: 'workspace-file' } : { kind: 'blocked-file' };
  }
  if (
    params &&
    typeof params === 'object' &&
    'uri' in params &&
    typeof params.uri === 'string' &&
    params.uri.trim().toLowerCase().startsWith('note://')
  ) {
    return { kind: 'personal-uri', uri: params.uri.trim() };
  }
  if (params && typeof params === 'object' && 'kind' in params && params.kind === 'personal') {
    const noteId =
      'noteId' in params && typeof params.noteId === 'string' ? params.noteId : undefined;
    return { kind: 'personal-id', ...(noteId !== undefined ? { noteId } : {}) };
  }
  return options.hasCurrentDoc ? { kind: 'noop' } : { kind: 'default-personal' };
}
