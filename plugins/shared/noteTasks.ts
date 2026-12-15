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

import { dailyNoteIdForDate, type DailyNoteClient, type DailyNoteDocument } from './dailyNote.ts';
import { updateFrontmatterStatus } from './noteFrontmatter.ts';
import {
  normalizeNotePriority,
  normalizeNoteStatus,
  normalizeNoteTag,
  prioritySortRank,
} from './noteMeta.ts';

export const DEFAULT_TASK_SCAN_CONCURRENCY = 6;

export interface LineChunk {
  readonly text: string;
  readonly eol: string;
}

export interface ParsedMarkdownTask {
  readonly lineIndex: number;
  readonly checked: boolean;
  readonly text: string;
  readonly indent: string;
  readonly depth: number;
  readonly marker: '-' | '*' | '+';
  readonly rawLine: string;
  readonly occurrenceIndex: number;
}

export interface TaskToggleTarget {
  readonly lineIndex: number;
  readonly rawLine: string;
}

export type ToggleTaskResult =
  | {
      readonly ok: true;
      readonly changed: boolean;
      readonly content: string;
      readonly lineIndex: number;
    }
  | {
      readonly ok: false;
      readonly reason: 'not_found' | 'ambiguous';
    };

export type TaskMutationResult =
  | { readonly ok: true; readonly note: DailyNoteDocument }
  | { readonly ok: false; readonly reason: 'not_found' | 'ambiguous' | 'conflict' };

export type TaskCompletionFilter = 'open' | 'all' | 'done';

export interface TaskSourceNote {
  readonly id: string;
  readonly title: string;
  readonly uri: string;
  readonly status?: string | null;
  readonly priority?: string | null;
  readonly tags: readonly string[];
  readonly revision: string;
  readonly updatedAt: number;
}

export interface AggregatedCheckboxTask {
  readonly kind: 'checkbox';
  readonly key: string;
  readonly noteId: string;
  readonly noteTitle: string;
  readonly noteUri: string;
  readonly noteRevision: string;
  readonly noteUpdatedAt: number;
  readonly noteStatus?: string | null;
  readonly notePriority?: string | null;
  readonly noteTags: readonly string[];
  readonly isToday: boolean;
  readonly lineIndex: number;
  readonly occurrenceIndex: number;
  readonly rawLine: string;
  readonly indent: string;
  readonly depth: number;
  readonly marker: '-' | '*' | '+';
  readonly checked: boolean;
  readonly text: string;
}

export interface AggregatedNoteTask {
  readonly kind: 'note';
  readonly key: string;
  readonly noteId: string;
  readonly title: string;
  readonly uri: string;
  readonly revision: string;
  readonly updatedAt: number;
  readonly status: 'todo' | 'in-progress';
  readonly priority?: string | null;
  readonly tags: readonly string[];
  readonly isToday: boolean;
}

export interface DualTaskFilter {
  readonly completion?: TaskCompletionFilter;
  readonly query?: string;
  readonly priority?: string | null;
  readonly tag?: string | null;
}

export interface DualTaskGroups {
  readonly todayNoteId: string;
  readonly todayTasks: readonly AggregatedCheckboxTask[];
  readonly otherTasks: readonly AggregatedCheckboxTask[];
  readonly taskNotes: readonly AggregatedNoteTask[];
  readonly openCheckboxCount: number;
  readonly completedCheckboxCount: number;
  readonly taskNotesCount: number;
  readonly totalOpenCount: number;
}

const CHECKBOX_LINE_RE = /^([ \t]*)([-*+])([ \t]+)\[([ xX])\]([ \t]+)(.*)$/;
const TOGGLE_LINE_RE = /^([ \t]*[-*+][ \t]+\[)([ xX])(\][ \t]+.*)$/;
const BACKTICK_FENCE_OPEN_RE = /^[ \t]*(`{3,})([^`]*)$/;
const TILDE_FENCE_OPEN_RE = /^[ \t]*(~{3,})(.*)$/;
const FENCE_CLOSE_RE = /^[ \t]*(`+|~+)[ \t]*$/;

/** Split text into lines while preserving exact line endings (`\r\n`, `\n`, or empty). */
export function splitLinesWithEol(text: string): LineChunk[] {
  if (!text) return [];
  const matches = text.match(/[^\r\n]*(?:\r?\n|$)/g) ?? [];
  const out: LineChunk[] = [];
  for (let i = 0; i < matches.length; i += 1) {
    const chunk = matches[i]!;
    if (i === matches.length - 1 && chunk === '') break;
    if (chunk.endsWith('\r\n')) {
      out.push({ text: chunk.slice(0, -2), eol: '\r\n' });
    } else if (chunk.endsWith('\n')) {
      out.push({ text: chunk.slice(0, -1), eol: '\n' });
    } else {
      out.push({ text: chunk, eol: '' });
    }
  }
  return out;
}

function indentDepth(indent: string): number {
  let width = 0;
  for (let i = 0; i < indent.length; i += 1) {
    width += indent[i] === '\t' ? 2 : 1;
  }
  return Math.floor(width / 2);
}

function findFrontmatterCloseLineIndex(lines: readonly LineChunk[]): number {
  if (lines.length < 2) return -1;
  const firstText = lines[0]!.text.replace(/^\uFEFF/, '');
  if (firstText !== '---') return -1;
  for (let i = 1; i < lines.length; i += 1) {
    const clean = lines[i]!.text;
    if (clean === '---' || clean === '...') {
      return i;
    }
  }
  return -1;
}

/**
 * Parse Markdown checkbox tasks (`- [ ]`, `- [x]`, `* [ ]`, `+ [ ]`, including indented
 * items) while strictly skipping YAML frontmatter and fenced code blocks (``` / ~~~).
 */
export function parseMarkdownTasks(markdown: string): ParsedMarkdownTask[] {
  if (!markdown) return [];
  const lines = splitLinesWithEol(markdown);
  if (lines.length === 0) return [];

  const fmClose = findFrontmatterCloseLineIndex(lines);
  const startLine = fmClose >= 0 ? fmClose + 1 : 0;

  let activeFence: { char: '`' | '~'; length: number } | null = null;
  const rawLineCounts = new Map<string, number>();
  const tasks: ParsedMarkdownTask[] = [];

  for (let i = startLine; i < lines.length; i += 1) {
    const rawLine = i === 0 ? lines[i]!.text.replace(/^\uFEFF/, '') : lines[i]!.text;

    if (activeFence !== null) {
      const closeMatch = FENCE_CLOSE_RE.exec(rawLine);
      if (closeMatch) {
        const seq = closeMatch[1]!;
        if (seq[0] === activeFence.char && seq.length >= activeFence.length) {
          activeFence = null;
        }
      }
      continue;
    }

    const btOpen = BACKTICK_FENCE_OPEN_RE.exec(rawLine);
    if (btOpen) {
      activeFence = { char: '`', length: btOpen[1]!.length };
      continue;
    }
    const tildeOpen = TILDE_FENCE_OPEN_RE.exec(rawLine);
    if (tildeOpen) {
      activeFence = { char: '~', length: tildeOpen[1]!.length };
      continue;
    }

    const match = CHECKBOX_LINE_RE.exec(rawLine);
    if (!match) continue;
    const text = match[6]!.trim();
    if (!text) continue;

    const indent = match[1]!;
    const marker = match[2]! as '-' | '*' | '+';
    const checkChar = match[4]!;
    const occurrenceIndex = rawLineCounts.get(rawLine) ?? 0;
    rawLineCounts.set(rawLine, occurrenceIndex + 1);

    tasks.push({
      lineIndex: i,
      checked: checkChar === 'x' || checkChar === 'X',
      text,
      indent,
      depth: indentDepth(indent),
      marker,
      rawLine,
      occurrenceIndex,
    });
  }

  return tasks;
}

function replaceCheckboxChar(rawLine: string, checked: boolean): string | null {
  const match = TOGGLE_LINE_RE.exec(rawLine);
  if (!match) return null;
  return `${match[1]}${checked ? 'x' : ' '}${match[3]}`;
}

function isAlreadyInDesiredState(
  task: ParsedMarkdownTask,
  desiredCanonicalLine: string,
  nextChecked: boolean,
): boolean {
  return (
    task.checked === nextChecked &&
    replaceCheckboxChar(task.rawLine, nextChecked) === desiredCanonicalLine
  );
}

/**
 * Safely toggle a specific checkbox task in Markdown while preserving exact indentation,
 * bullet marker, surrounding whitespace, and CRLF/LF line endings.
 * Guards against line-offset drift, duplicate-line ambiguity, and `[x]`/`[X]` idempotency.
 */
export function toggleTaskInMarkdown(
  markdown: string,
  target: TaskToggleTarget,
  nextChecked: boolean,
): ToggleTaskResult {
  const lines = splitLinesWithEol(markdown);
  const tasks = parseMarkdownTasks(markdown);
  const desiredLine = replaceCheckboxChar(target.rawLine, nextChecked);
  if (desiredLine === null) {
    return { ok: false, reason: 'not_found' };
  }

  // 1. Exact line index + exact rawLine match.
  let chosen = tasks.find(
    (task) => task.lineIndex === target.lineIndex && task.rawLine === target.rawLine,
  );

  // 2. Idempotent check at the same line index (accepts both [x] and [X] for checked: true).
  if (!chosen) {
    const alreadyAtLine = tasks.find(
      (task) =>
        task.lineIndex === target.lineIndex &&
        isAlreadyInDesiredState(task, desiredLine, nextChecked),
    );
    if (alreadyAtLine) {
      return { ok: true, changed: false, content: markdown, lineIndex: alreadyAtLine.lineIndex };
    }
  }

  // 3. Relocate by exact rawLine when lines shifted above/below (e.g. conflict retry).
  if (!chosen) {
    const exactMatches = tasks.filter((task) => task.rawLine === target.rawLine);
    if (exactMatches.length === 1) {
      chosen = exactMatches[0]!;
    } else if (exactMatches.length > 1) {
      return { ok: false, reason: 'ambiguous' };
    }
  }

  // 4. Idempotent check across shifted lines when unambiguous (accepts [x] and [X]).
  if (!chosen) {
    const alreadyMatches = tasks.filter((task) =>
      isAlreadyInDesiredState(task, desiredLine, nextChecked),
    );
    if (alreadyMatches.length === 1) {
      return {
        ok: true,
        changed: false,
        content: markdown,
        lineIndex: alreadyMatches[0]!.lineIndex,
      };
    }
    return { ok: false, reason: 'not_found' };
  }

  if (chosen.checked === nextChecked) {
    return { ok: true, changed: false, content: markdown, lineIndex: chosen.lineIndex };
  }

  const nextLine = replaceCheckboxChar(chosen.rawLine, nextChecked);
  if (nextLine === null) {
    return { ok: false, reason: 'not_found' };
  }

  const lineEntry = lines[chosen.lineIndex]!;
  const hasBom = chosen.lineIndex === 0 && lineEntry.text.startsWith('\uFEFF');
  const updatedText = hasBom ? `\uFEFF${nextLine}` : nextLine;
  const nextLines = lines.map((entry, idx) =>
    idx === chosen.lineIndex ? { text: updatedText, eol: entry.eol } : entry,
  );
  return {
    ok: true,
    changed: true,
    content: nextLines.map((entry) => entry.text + entry.eol).join(''),
    lineIndex: chosen.lineIndex,
  };
}

// ---------------------------------------------------------------------------
// Optimistic-lock mutations with single conflict retry
// ---------------------------------------------------------------------------

/**
 * Toggle a checkbox task in a note using optimistic concurrency (`expectedRevision`).
 * On `conflict`, re-locates the task in the latest revision and retries once.
 */
export async function toggleTaskWithRetry(
  client: Pick<DailyNoteClient, 'read' | 'edit'>,
  noteId: string,
  target: TaskToggleTarget,
  nextChecked: boolean,
): Promise<TaskMutationResult> {
  const doc = await client.read(noteId);
  if (!doc) return { ok: false, reason: 'not_found' };

  const attemptOne = toggleTaskInMarkdown(doc.content, target, nextChecked);
  if (!attemptOne.ok) return { ok: false, reason: attemptOne.reason };
  if (!attemptOne.changed) return { ok: true, note: doc };

  const editOne = await client.edit({
    id: noteId,
    content: attemptOne.content,
    expectedRevision: doc.revision,
  });

  if (editOne.kind === 'updated') return { ok: true, note: editOne.note };
  if (editOne.kind === 'not_found') return { ok: false, reason: 'not_found' };

  const latest = editOne.current ?? (await client.read(noteId));
  if (!latest) return { ok: false, reason: 'not_found' };

  const attemptTwo = toggleTaskInMarkdown(latest.content, target, nextChecked);
  if (!attemptTwo.ok) return { ok: false, reason: attemptTwo.reason };
  if (!attemptTwo.changed) return { ok: true, note: latest };

  const editTwo = await client.edit({
    id: noteId,
    content: attemptTwo.content,
    expectedRevision: latest.revision,
  });

  if (editTwo.kind === 'updated') return { ok: true, note: editTwo.note };
  if (editTwo.kind === 'not_found') return { ok: false, reason: 'not_found' };
  return { ok: false, reason: 'conflict' };
}

/**
 * Update a task note's frontmatter `status` (default `done`) using the shared
 * lossless frontmatter updater with optimistic concurrency and one conflict retry.
 */
export async function markNoteStatusWithRetry(
  client: Pick<DailyNoteClient, 'read' | 'edit'>,
  noteId: string,
  nextStatus = 'done',
): Promise<TaskMutationResult> {
  const doc = await client.read(noteId);
  if (!doc) return { ok: false, reason: 'not_found' };

  const nextContent = updateFrontmatterStatus(doc.content, nextStatus);
  if (nextContent === doc.content) return { ok: true, note: doc };

  const editOne = await client.edit({
    id: noteId,
    content: nextContent,
    expectedRevision: doc.revision,
  });

  if (editOne.kind === 'updated') return { ok: true, note: editOne.note };
  if (editOne.kind === 'not_found') return { ok: false, reason: 'not_found' };

  const latest = editOne.current ?? (await client.read(noteId));
  if (!latest) return { ok: false, reason: 'not_found' };

  const retryContent = updateFrontmatterStatus(latest.content, nextStatus);
  if (retryContent === latest.content) return { ok: true, note: latest };

  const editTwo = await client.edit({
    id: noteId,
    content: retryContent,
    expectedRevision: latest.revision,
  });

  if (editTwo.kind === 'updated') return { ok: true, note: editTwo.note };
  if (editTwo.kind === 'not_found') return { ok: false, reason: 'not_found' };
  return { ok: false, reason: 'conflict' };
}

// ---------------------------------------------------------------------------
// Dual-source aggregation, filtering, counting, and sorting
// ---------------------------------------------------------------------------

/** O(N) zero-allocation counter of open checkbox tasks + todo/in-progress task notes. */
export function countOpenTasks(
  notes: readonly Pick<TaskSourceNote, 'id' | 'status'>[],
  tasksByNoteId: ReadonlyMap<string, readonly ParsedMarkdownTask[]>,
): number {
  let count = 0;
  for (let i = 0; i < notes.length; i += 1) {
    const note = notes[i]!;
    const tasks = tasksByNoteId.get(note.id);
    if (tasks) {
      for (let j = 0; j < tasks.length; j += 1) {
        if (!tasks[j]!.checked) count += 1;
      }
    }
    const status = normalizeNoteStatus(note.status);
    if (status === 'todo' || status === 'in-progress') {
      count += 1;
    }
  }
  return count;
}

function matchesPriorityAndTag(
  note: { readonly priority?: string | null; readonly tags: readonly string[] },
  filter: DualTaskFilter,
): boolean {
  if (filter.priority) {
    const wanted = normalizeNotePriority(filter.priority);
    if (wanted && normalizeNotePriority(note.priority) !== wanted) return false;
  }
  if (filter.tag) {
    const wanted = normalizeNoteTag(filter.tag)?.toLowerCase();
    if (wanted) {
      const matched = note.tags.some((tag) => normalizeNoteTag(tag)?.toLowerCase() === wanted);
      if (!matched) return false;
    }
  }
  return true;
}

function matchesQueryTokens(haystacks: readonly string[], query: string): boolean {
  const tokens = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return true;
  const joined = haystacks.join(' ').toLowerCase();
  return tokens.every((token) => joined.includes(token));
}

/**
 * Aggregate checkbox tasks (grouped into Today vs Other Notes) and task-status notes
 * (`status === 'todo' || status === 'in-progress'`) with filtering and deterministic ordering.
 */
export function buildDualTaskGroups(
  notes: readonly TaskSourceNote[],
  tasksByNoteId: ReadonlyMap<string, readonly ParsedMarkdownTask[]>,
  filter: DualTaskFilter = {},
  now: Date | string = new Date(),
): DualTaskGroups {
  const todayNoteId = dailyNoteIdForDate(now);
  const completion: TaskCompletionFilter = filter.completion ?? 'open';
  const query = filter.query?.trim() ?? '';

  let openCheckboxCount = 0;
  let completedCheckboxCount = 0;
  let taskNotesCount = 0;

  const todayTasks: AggregatedCheckboxTask[] = [];
  const otherTasks: AggregatedCheckboxTask[] = [];
  const taskNotes: AggregatedNoteTask[] = [];

  for (const note of notes) {
    const isToday = note.id === todayNoteId;
    const normalizedStatus = normalizeNoteStatus(note.status);
    const metaMatches = matchesPriorityAndTag(note, filter);

    const parsed = tasksByNoteId.get(note.id) ?? [];
    for (const task of parsed) {
      if (task.checked) completedCheckboxCount += 1;
      else openCheckboxCount += 1;

      if (!metaMatches) continue;
      if (completion === 'open' && task.checked) continue;
      if (completion === 'done' && !task.checked) continue;
      if (query && !matchesQueryTokens([task.text, note.title, note.id, ...note.tags], query)) {
        continue;
      }

      const item: AggregatedCheckboxTask = {
        kind: 'checkbox',
        key: `${note.id}:${task.lineIndex}:${task.occurrenceIndex}`,
        noteId: note.id,
        noteTitle: note.title,
        noteUri: note.uri,
        noteRevision: note.revision,
        noteUpdatedAt: note.updatedAt,
        noteStatus: normalizedStatus,
        notePriority: note.priority ?? null,
        noteTags: note.tags,
        isToday,
        lineIndex: task.lineIndex,
        occurrenceIndex: task.occurrenceIndex,
        rawLine: task.rawLine,
        indent: task.indent,
        depth: task.depth,
        marker: task.marker,
        checked: task.checked,
        text: task.text,
      };
      if (isToday) todayTasks.push(item);
      else otherTasks.push(item);
    }

    if (normalizedStatus === 'todo' || normalizedStatus === 'in-progress') {
      taskNotesCount += 1;
      if (completion !== 'done' && metaMatches) {
        if (
          !query ||
          matchesQueryTokens([note.title, note.id, normalizedStatus, ...note.tags], query)
        ) {
          taskNotes.push({
            kind: 'note',
            key: `note:${note.id}`,
            noteId: note.id,
            title: note.title,
            uri: note.uri,
            revision: note.revision,
            updatedAt: note.updatedAt,
            status: normalizedStatus,
            priority: note.priority ?? null,
            tags: note.tags,
            isToday,
          });
        }
      }
    }
  }

  todayTasks.sort((a, b) => a.lineIndex - b.lineIndex);

  otherTasks.sort((a, b) => {
    const priDiff = prioritySortRank(a.notePriority) - prioritySortRank(b.notePriority);
    if (priDiff !== 0) return priDiff;
    if (b.noteUpdatedAt !== a.noteUpdatedAt) return b.noteUpdatedAt - a.noteUpdatedAt;
    const idDiff = a.noteId.localeCompare(b.noteId);
    if (idDiff !== 0) return idDiff;
    return a.lineIndex - b.lineIndex;
  });

  taskNotes.sort((a, b) => {
    if (a.isToday !== b.isToday) return a.isToday ? -1 : 1;
    if (a.status !== b.status) return a.status === 'in-progress' ? -1 : 1;
    const priDiff = prioritySortRank(a.priority) - prioritySortRank(b.priority);
    if (priDiff !== 0) return priDiff;
    if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
    return a.title.localeCompare(b.title);
  });

  return {
    todayNoteId,
    todayTasks,
    otherTasks,
    taskNotes,
    openCheckboxCount,
    completedCheckboxCount,
    taskNotesCount,
    totalOpenCount: openCheckboxCount + taskNotesCount,
  };
}

// ---------------------------------------------------------------------------
// Incremental revision-keyed cache + per-note epoch guard + bounded sync
// ---------------------------------------------------------------------------

export interface CachedNoteTasks {
  readonly revision: string;
  readonly tasks: readonly ParsedMarkdownTask[];
}

export interface NoteTaskSyncOptions {
  readonly concurrency?: number;
  readonly knownContent?: (id: string, revision: string) => string | undefined;
}

export interface NoteTaskIndex {
  get(id: string): CachedNoteTasks | undefined;
  snapshot(): ReadonlyMap<string, readonly ParsedMarkdownTask[]>;
  updateFromContent(id: string, revision: string, content: string): readonly ParsedMarkdownTask[];
  invalidate(ids: readonly string[]): boolean;
  remove(id: string): boolean;
  move(fromId: string, toId: string, revision?: string): boolean;
  clear(): void;
  syncNotes(
    notes: readonly Pick<TaskSourceNote, 'id' | 'revision'>[],
    readNote: (
      id: string,
    ) => Promise<{ readonly revision: string; readonly content: string } | null>,
    options?: NoteTaskSyncOptions,
  ): Promise<{ readonly changed: boolean; readonly fetchedCount: number }>;
}

/**
 * Incremental `Map<noteId, { revision, tasks }>` index with per-note monotonic epochs.
 * Skips unchanged revisions, isolates stale async reads per note without aborting
 * unrelated notes in the batch, prunes deleted notes, and bounds concurrent reads.
 */
export function createNoteTaskIndex(): NoteTaskIndex {
  const cache = new Map<string, CachedNoteTasks>();
  const noteEpochs = new Map<string, number>();
  let clearEpoch = 0;

  const epochOf = (id: string): number => noteEpochs.get(id) ?? 0;
  const bumpEpoch = (id: string): void => {
    noteEpochs.set(id, epochOf(id) + 1);
  };

  const snapshot = (): ReadonlyMap<string, readonly ParsedMarkdownTask[]> => {
    const out = new Map<string, readonly ParsedMarkdownTask[]>();
    for (const [id, entry] of cache) {
      out.set(id, entry.tasks);
    }
    return out;
  };

  const updateFromContent = (
    id: string,
    revision: string,
    content: string,
  ): readonly ParsedMarkdownTask[] => {
    bumpEpoch(id);
    const tasks = parseMarkdownTasks(content);
    cache.set(id, { revision, tasks });
    return tasks;
  };

  const invalidate = (ids: readonly string[]): boolean => {
    let changed = false;
    for (const id of ids) {
      bumpEpoch(id);
      if (cache.delete(id)) changed = true;
    }
    return changed;
  };

  const remove = (id: string): boolean => {
    bumpEpoch(id);
    return cache.delete(id);
  };

  const move = (fromId: string, toId: string, revision?: string): boolean => {
    bumpEpoch(fromId);
    bumpEpoch(toId);
    const prev = cache.get(fromId);
    const removedFrom = cache.delete(fromId);
    if (prev && (revision === undefined || prev.revision === revision)) {
      cache.set(toId, prev);
      return true;
    }
    const removedTo = cache.delete(toId);
    return removedFrom || removedTo;
  };

  const clear = () => {
    clearEpoch += 1;
    cache.clear();
    noteEpochs.clear();
  };

  const syncNotes = async (
    notes: readonly Pick<TaskSourceNote, 'id' | 'revision'>[],
    readNote: (
      id: string,
    ) => Promise<{ readonly revision: string; readonly content: string } | null>,
    options: NoteTaskSyncOptions = {},
  ): Promise<{ readonly changed: boolean; readonly fetchedCount: number }> => {
    const startClearEpoch = clearEpoch;
    const activeIds = new Set(notes.map((n) => n.id));
    let changed = false;

    for (const cachedId of [...cache.keys()]) {
      if (!activeIds.has(cachedId)) {
        bumpEpoch(cachedId);
        cache.delete(cachedId);
        changed = true;
      }
    }

    const dirty: Pick<TaskSourceNote, 'id' | 'revision'>[] = [];
    for (const note of notes) {
      const existing = cache.get(note.id);
      if (existing && existing.revision === note.revision) continue;

      const inMemory = options.knownContent?.(note.id, note.revision);
      if (inMemory !== undefined) {
        bumpEpoch(note.id);
        cache.set(note.id, { revision: note.revision, tasks: parseMarkdownTasks(inMemory) });
        changed = true;
        continue;
      }
      dirty.push(note);
    }

    if (dirty.length === 0) {
      return { changed, fetchedCount: 0 };
    }

    const maxWorkers = Math.max(
      1,
      Math.min(8, Math.floor(options.concurrency ?? DEFAULT_TASK_SCAN_CONCURRENCY), dirty.length),
    );
    let cursor = 0;
    let fetchedCount = 0;

    const worker = async () => {
      while (cursor < dirty.length) {
        if (clearEpoch !== startClearEpoch) return;
        const idx = cursor;
        cursor += 1;
        const target = dirty[idx]!;
        const startNoteEpoch = epochOf(target.id);
        try {
          const doc = await readNote(target.id);
          if (clearEpoch !== startClearEpoch) return;
          // Discard stale read only for this note; continue scanning remaining dirty notes.
          if (epochOf(target.id) !== startNoteEpoch) continue;
          fetchedCount += 1;
          if (!doc) {
            bumpEpoch(target.id);
            if (cache.delete(target.id)) changed = true;
            continue;
          }
          const current = cache.get(target.id);
          if (!current || current.revision !== doc.revision) {
            bumpEpoch(target.id);
            cache.set(target.id, {
              revision: doc.revision,
              tasks: parseMarkdownTasks(doc.content),
            });
            changed = true;
          }
        } catch {
          // Isolate per-note read errors so one unreadable note never blocks the index.
        }
      }
    };

    await Promise.all(Array.from({ length: maxWorkers }, () => worker()));
    return { changed, fetchedCount };
  };

  return {
    get: (id) => cache.get(id),
    snapshot,
    updateFromContent,
    invalidate,
    remove,
    move,
    clear,
    syncNotes,
  };
}
