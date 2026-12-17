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
