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

import remarkGfm from 'remark-gfm';
import remarkParse from 'remark-parse';
import { unified } from 'unified';
import { dailyNoteIdForDate, type DailyNoteClient, type DailyNoteDocument } from './dailyNote.ts';
import {
  extractFrontmatterStatus,
  splitFrontmatter,
  updateFrontmatterStatus,
} from './noteFrontmatter.ts';
import {
  normalizeNotePriority,
  normalizeNoteStatus,
  normalizeNoteTag,
  prioritySortRank,
} from './noteMeta.ts';

export const DEFAULT_TASK_SCAN_CONCURRENCY = 6;

const MAX_CACHED_TEXT_CHARS = 512;
const MAX_CACHED_LINE_CHARS = 512;
const markdownParser = unified().use(remarkParse).use(remarkGfm);
const CHECKBOX_TOKEN_RE = /\[([ \txX])\]/;

interface MdastNodeLike {
  readonly type?: string;
  readonly checked?: boolean | null;
  readonly value?: string;
  readonly alt?: string | null;
  readonly url?: string | null;
  readonly position?: {
    readonly start?: { readonly offset?: number; readonly line?: number };
    readonly end?: { readonly offset?: number };
  };
  readonly children?: readonly MdastNodeLike[];
}

export interface ParsedMarkdownTask {
  readonly checkboxOffset: number;
  readonly lineIndex: number;
  readonly checked: boolean;
  readonly text: string;
  readonly textTruncated: boolean;
  readonly depth: number;
  readonly rawLine: string;
  readonly lineLength: number;
  readonly canonicalHash: number;
}

export interface TaskToggleTarget {
  readonly checkboxOffset: number;
  readonly lineLength: number;
  readonly canonicalHash: number;
}

export type ToggleTaskResult =
  | {
      readonly ok: true;
      readonly changed: boolean;
      readonly content: string;
      readonly checkboxOffset: number;
    }
  | {
      readonly ok: false;
      readonly reason: 'not_found';
    };

export type TaskMutationResult =
  | { readonly ok: true; readonly note: DailyNoteDocument }
  | {
      readonly ok: false;
      readonly reason: 'not_found' | 'conflict' | 'status_changed';
      readonly current?: DailyNoteDocument;
    };

export type TaskCompletionFilter = 'open' | 'all' | 'done';
export type TaskNoteCompletionFilter = TaskCompletionFilter | 'none';
export type TaskNoteStatus = 'todo' | 'in-progress' | 'done';

export type ResolvedTaskTextResult =
  | { readonly ok: true; readonly text: string; readonly rawLine: string }
  | { readonly ok: false; readonly reason: 'not_found' | 'conflict' };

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
  readonly checkboxOffset: number;
  readonly lineIndex: number;
  readonly rawLine: string;
  readonly lineLength: number;
  readonly canonicalHash: number;
  readonly depth: number;
  readonly checked: boolean;
  readonly text: string;
  readonly textTruncated: boolean;
}

export interface AggregatedNoteTask {
  readonly kind: 'note';
  readonly key: string;
  readonly noteId: string;
  readonly title: string;
  readonly uri: string;
  readonly revision: string;
  readonly updatedAt: number;
  readonly status: TaskNoteStatus;
  readonly priority?: string | null;
  readonly tags: readonly string[];
  readonly isToday: boolean;
}

export interface DualTaskFilter {
  readonly completion?: TaskCompletionFilter;
  readonly taskNoteCompletion?: TaskNoteCompletionFilter;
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
  readonly openTaskNotesCount: number;
  readonly completedTaskNotesCount: number;
  readonly totalOpenCount: number;
}

// Re-materialize bounded substrings so QuickJS/V8 sliced strings never pin full note buffers.
function detachBoundedString(source: string, maxChars: number): string {
  if (!source) return '';
  let end = Math.min(source.length, maxChars);
  if (end < source.length && end > 0) {
    const prev = source.charCodeAt(end - 1);
    if (prev >= 0xd800 && prev <= 0xdbff) end -= 1;
  }
  if (end <= 0) return '';
  const codes = new Uint16Array(end);
  for (let i = 0; i < end; i += 1) {
    codes[i] = source.charCodeAt(i);
  }
  return String.fromCharCode(...codes);
}

// FNV-1a over the checkbox line with the single mark slot normalized so [ ]/[x]/[X]/[	] share identity.
function hashCanonicalCheckboxLine(
  markdown: string,
  lineStart: number,
  lineEnd: number,
  checkboxOffset: number,
): number {
  let hash = 0x811c9dc5;
  for (let i = lineStart; i < lineEnd; i += 1) {
    const code = i === checkboxOffset ? 32 : markdown.charCodeAt(i);
    hash ^= code;
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

function collectNodeText(node: MdastNodeLike): string {
  if (typeof node.value === 'string') return node.value;
  if (typeof node.alt === 'string' && node.alt) return node.alt;
  if (node.type === 'image' && typeof node.url === 'string') return node.url;
  if (!Array.isArray(node.children)) return '';
  let out = '';
  for (let i = 0; i < node.children.length; i += 1) {
    out += collectNodeText(node.children[i]!);
  }
  return out;
}

export function hasCheckboxCandidate(markdown: string): boolean {
  if (!markdown) return false;
  const withoutBom = markdown.startsWith('\uFEFF') ? markdown.slice(1) : markdown;
  const { body } = splitFrontmatter(withoutBom);
  return body.length > 0 && CHECKBOX_TOKEN_RE.test(body);
}

function scanMarkdownTasks(markdown: string, boundStrings: boolean): ParsedMarkdownTask[] {
  if (!markdown) return [];

  const bomLen = markdown.startsWith('\uFEFF') ? 1 : 0;
  const withoutBom = bomLen ? markdown.slice(1) : markdown;
  const { frontmatter, body } = splitFrontmatter(withoutBom);
  const bodyOffset = bomLen + frontmatter.length;
  if (!body || !CHECKBOX_TOKEN_RE.test(body)) return [];

  const tree = markdownParser.parse(body) as unknown as MdastNodeLike;
  const tasks: ParsedMarkdownTask[] = [];
  let lineCursorOffset = 0;
  let lineCursorIndex = 0;

  const lineIndexAt = (offset: number): number => {
    if (offset < lineCursorOffset) {
      lineCursorOffset = 0;
      lineCursorIndex = 0;
    }
    while (lineCursorOffset < offset) {
      const code = markdown.charCodeAt(lineCursorOffset);
      if (code === 10 || (code === 13 && markdown.charCodeAt(lineCursorOffset + 1) !== 10)) {
        lineCursorIndex += 1;
      }
      lineCursorOffset += 1;
    }
    return lineCursorIndex;
  };

  const walk = (node: MdastNodeLike, listDepth: number) => {
    if (node.type === 'listItem' && typeof node.checked === 'boolean') {
      const relStart = node.position?.start?.offset;
      const relEnd = node.position?.end?.offset;
      if (typeof relStart === 'number' && typeof relEnd === 'number') {
        const absStart = bodyOffset + relStart;
        const absEnd = bodyOffset + relEnd;
        const firstChild = Array.isArray(node.children) ? node.children[0] : undefined;
        // remark-gfm only advances paragraph.start past [ ] when the first phrasing child is text;
        // strong/link/inlineCode/emphasis/delete start right after [ ] while paragraph.start stays before [.
        const firstContentStart =
          firstChild?.type === 'paragraph'
            ? firstChild.children?.[0]?.position?.start?.offset
            : firstChild?.position?.start?.offset;
        const prefixEnd =
          typeof firstContentStart === 'number' && bodyOffset + firstContentStart > absStart
            ? Math.min(absEnd, bodyOffset + firstContentStart)
            : absEnd;

        const tokenMatch = CHECKBOX_TOKEN_RE.exec(markdown.slice(absStart, prefixEnd));
        if (tokenMatch) {
          const checkboxOffset = absStart + tokenMatch.index + 1;
          let lineStart = checkboxOffset;
          while (lineStart > absStart) {
            const prev = markdown.charCodeAt(lineStart - 1);
            if (prev === 10 || prev === 13) break;
            lineStart -= 1;
          }
          let lineEnd = checkboxOffset;
          while (lineEnd < absEnd) {
            const code = markdown.charCodeAt(lineEnd);
            if (code === 10 || code === 13) break;
            lineEnd += 1;
          }

          let rawText = markdown.slice(checkboxOffset + 2, lineEnd).trim();
          if (!rawText && Array.isArray(node.children)) {
            const firstPara = node.children.find((child) => child.type === 'paragraph');
            if (firstPara) {
              rawText = collectNodeText(firstPara)
                .replace(/\r\n|\r|\n/g, ' ')
                .trim();
            }
          }
          if (rawText) {
            const fullLine = markdown.slice(lineStart, lineEnd);
            const lineLength = lineEnd - lineStart;
            const canonicalHash = hashCanonicalCheckboxLine(
              markdown,
              lineStart,
              lineEnd,
              checkboxOffset,
            );
            const textTruncated =
              rawText.length > MAX_CACHED_TEXT_CHARS || fullLine.length > MAX_CACHED_LINE_CHARS;
            tasks.push({
              checkboxOffset,
              lineIndex: lineIndexAt(checkboxOffset),
              checked: node.checked,
              text: boundStrings ? detachBoundedString(rawText, MAX_CACHED_TEXT_CHARS) : rawText,
              textTruncated,
              depth: Math.max(0, listDepth - 1),
              rawLine: boundStrings
                ? detachBoundedString(fullLine, MAX_CACHED_LINE_CHARS)
                : fullLine,
              lineLength,
              canonicalHash,
            });
          }
        }
      }
    }
    if (Array.isArray(node.children)) {
      const nextDepth = node.type === 'list' ? listDepth + 1 : listDepth;
      for (let i = 0; i < node.children.length; i += 1) {
        walk(node.children[i]!, nextDepth);
      }
    }
  };

  walk(tree, 0);
  return tasks;
}

export function parseMarkdownTasks(markdown: string): ParsedMarkdownTask[] {
  return scanMarkdownTasks(markdown, true);
}

export function extractTaskTextFromMarkdown(
  markdown: string,
  target: TaskToggleTarget,
):
  | { readonly ok: true; readonly text: string; readonly rawLine: string }
  | { readonly ok: false; readonly reason: 'not_found' } {
  const tasks = scanMarkdownTasks(markdown, false);
  const chosen = tasks.find((task) => task.checkboxOffset === target.checkboxOffset);
  if (
    !chosen ||
    chosen.lineLength !== target.lineLength ||
    chosen.canonicalHash !== target.canonicalHash
  ) {
    return { ok: false, reason: 'not_found' };
  }
  return { ok: true, text: chosen.text, rawLine: chosen.rawLine };
}

export async function resolveFullTaskText(
  client: {
    readonly read: (
      id: string,
    ) => Promise<{ readonly revision: string; readonly content: string } | null>;
  },
  task: Pick<
    AggregatedCheckboxTask,
    | 'noteId'
    | 'noteRevision'
    | 'checkboxOffset'
    | 'lineLength'
    | 'canonicalHash'
    | 'text'
    | 'rawLine'
    | 'textTruncated'
  >,
): Promise<ResolvedTaskTextResult> {
  if (!task.textTruncated) {
    return { ok: true, text: task.text, rawLine: task.rawLine };
  }
  const doc = await client.read(task.noteId);
  if (!doc) return { ok: false, reason: 'not_found' };
  if (doc.revision !== task.noteRevision) {
    return { ok: false, reason: 'conflict' };
  }
  return extractTaskTextFromMarkdown(doc.content, task);
}

export function toggleTaskInMarkdown(
  markdown: string,
  target: TaskToggleTarget,
  nextChecked: boolean,
): ToggleTaskResult {
  const tasks = parseMarkdownTasks(markdown);
  const chosen = tasks.find((task) => task.checkboxOffset === target.checkboxOffset);
  if (
    !chosen ||
    chosen.lineLength !== target.lineLength ||
    chosen.canonicalHash !== target.canonicalHash
  ) {
    return { ok: false, reason: 'not_found' };
  }

  if (chosen.checked === nextChecked) {
    return {
      ok: true,
      changed: false,
      content: markdown,
      checkboxOffset: chosen.checkboxOffset,
    };
  }

  const nextMark = nextChecked ? 'x' : ' ';
  const content =
    markdown.slice(0, chosen.checkboxOffset) + nextMark + markdown.slice(chosen.checkboxOffset + 1);
  return {
    ok: true,
    changed: true,
    content,
    checkboxOffset: chosen.checkboxOffset,
  };
}

export async function toggleTaskWithCas(
  client: Pick<DailyNoteClient, 'read' | 'edit'>,
  noteId: string,
  expectedRevision: string,
  target: TaskToggleTarget,
  nextChecked: boolean,
): Promise<TaskMutationResult> {
  const doc = await client.read(noteId);
  if (!doc) return { ok: false, reason: 'not_found' };
  if (doc.revision !== expectedRevision) {
    return { ok: false, reason: 'conflict', current: doc };
  }

  const toggled = toggleTaskInMarkdown(doc.content, target, nextChecked);
  if (!toggled.ok) return { ok: false, reason: toggled.reason };
  if (!toggled.changed) return { ok: true, note: doc };

  const editOut = await client.edit({
    id: noteId,
    content: toggled.content,
    expectedRevision,
  });

  if (editOut.kind === 'updated') return { ok: true, note: editOut.note };
  if (editOut.kind === 'conflict') {
    return { ok: false, reason: 'conflict', current: editOut.current };
  }
  return { ok: false, reason: 'not_found' };
}

export async function toggleNoteTaskStatusWithCas(
  client: Pick<DailyNoteClient, 'read' | 'edit'>,
  noteId: string,
  expectedRevision: string,
  nextStatus: 'done' | 'todo',
): Promise<TaskMutationResult> {
  const doc = await client.read(noteId);
  if (!doc) return { ok: false, reason: 'not_found' };

  const currentStatus = normalizeNoteStatus(extractFrontmatterStatus(doc.content));
  if (currentStatus === nextStatus) return { ok: true, note: doc };
  // Never overwrite archived or non-task notes whose status changed concurrently.
  const allowed =
    nextStatus === 'done'
      ? currentStatus === 'todo' || currentStatus === 'in-progress'
      : currentStatus === 'done';
  if (!allowed) {
    return { ok: false, reason: 'status_changed', current: doc };
  }
  if (doc.revision !== expectedRevision) {
    return { ok: false, reason: 'conflict', current: doc };
  }

  const nextContent = updateFrontmatterStatus(doc.content, nextStatus);
  if (nextContent === doc.content) return { ok: true, note: doc };

  const editOut = await client.edit({
    id: noteId,
    content: nextContent,
    expectedRevision,
  });

  if (editOut.kind === 'updated') return { ok: true, note: editOut.note };
  if (editOut.kind === 'conflict') {
    return { ok: false, reason: 'conflict', current: editOut.current };
  }
  return { ok: false, reason: 'not_found' };
}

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

function taskNoteStatusOrder(status: TaskNoteStatus): number {
  if (status === 'in-progress') return 0;
  if (status === 'todo') return 1;
  return 2;
}

export function buildDualTaskGroups(
  notes: readonly TaskSourceNote[],
  tasksByNoteId: ReadonlyMap<string, readonly ParsedMarkdownTask[]>,
  filter: DualTaskFilter = {},
  now: Date | string = new Date(),
): DualTaskGroups {
  const todayNoteId = dailyNoteIdForDate(now);
  const completion: TaskCompletionFilter = filter.completion ?? 'open';
  const taskNoteCompletion: TaskNoteCompletionFilter = filter.taskNoteCompletion ?? completion;
  const query = filter.query?.trim() ?? '';

  let openCheckboxCount = 0;
  let completedCheckboxCount = 0;
  let openTaskNotesCount = 0;
  let completedTaskNotesCount = 0;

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
        key: `${note.id}:${task.checkboxOffset}`,
        noteId: note.id,
        noteTitle: note.title,
        noteUri: note.uri,
        noteRevision: note.revision,
        noteUpdatedAt: note.updatedAt,
        noteStatus: normalizedStatus,
        notePriority: note.priority ?? null,
        noteTags: note.tags,
        isToday,
        checkboxOffset: task.checkboxOffset,
        lineIndex: task.lineIndex,
        rawLine: task.rawLine,
        lineLength: task.lineLength,
        canonicalHash: task.canonicalHash,
        depth: task.depth,
        checked: task.checked,
        text: task.text,
        textTruncated: task.textTruncated,
      };
      if (isToday) todayTasks.push(item);
      else otherTasks.push(item);
    }

    const isOpenTaskNote = normalizedStatus === 'todo' || normalizedStatus === 'in-progress';
    const isDoneTaskNote = normalizedStatus === 'done';
    if (isOpenTaskNote) openTaskNotesCount += 1;
    else if (isDoneTaskNote) completedTaskNotesCount += 1;

    if (isOpenTaskNote || isDoneTaskNote) {
      const includeNote =
        taskNoteCompletion === 'all' ||
        (taskNoteCompletion === 'open' && isOpenTaskNote) ||
        (taskNoteCompletion === 'done' && isDoneTaskNote);
      if (
        includeNote &&
        metaMatches &&
        (!query || matchesQueryTokens([note.title, note.id, normalizedStatus, ...note.tags], query))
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

  todayTasks.sort((a, b) => a.checkboxOffset - b.checkboxOffset);

  otherTasks.sort((a, b) => {
    const priDiff = prioritySortRank(a.notePriority) - prioritySortRank(b.notePriority);
    if (priDiff !== 0) return priDiff;
    if (b.noteUpdatedAt !== a.noteUpdatedAt) return b.noteUpdatedAt - a.noteUpdatedAt;
    const idDiff = a.noteId.localeCompare(b.noteId);
    if (idDiff !== 0) return idDiff;
    return a.checkboxOffset - b.checkboxOffset;
  });

  taskNotes.sort((a, b) => {
    const statusDiff = taskNoteStatusOrder(a.status) - taskNoteStatusOrder(b.status);
    if (statusDiff !== 0) return statusDiff;
    if (a.isToday !== b.isToday) return a.isToday ? -1 : 1;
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
    openTaskNotesCount,
    completedTaskNotesCount,
    totalOpenCount: openCheckboxCount + openTaskNotesCount,
  };
}

export interface CachedNoteTasks {
  readonly revision: string;
  readonly tasks: readonly ParsedMarkdownTask[];
}

export interface NoteTaskSyncOptions {
  readonly concurrency?: number;
  readonly knownContent?: (id: string, revision: string) => string | undefined;
  readonly onUpdate?: () => void;
  readonly signal?: AbortSignal;
}

export interface NoteTaskSyncResult {
  readonly changed: boolean;
  readonly fetchedCount: number;
  readonly failedCount: number;
  readonly aborted: boolean;
  readonly error: unknown;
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
  ): Promise<NoteTaskSyncResult>;
}

export function invalidateNoteTaskIfStale(
  index: Pick<NoteTaskIndex, 'get' | 'invalidate'>,
  id: string,
  revision: string,
): { readonly stale: boolean; readonly removed: boolean } {
  const indexed = index.get(id);
  if (indexed && indexed.revision === revision) {
    return { stale: false, removed: false };
  }
  return { stale: true, removed: index.invalidate([id]) };
}

export function createNoteTaskIndex(
  parse: (markdown: string) => readonly ParsedMarkdownTask[] = parseMarkdownTasks,
): NoteTaskIndex {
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
    const tasks = parse(content);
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
  ): Promise<NoteTaskSyncResult> => {
    const startClearEpoch = clearEpoch;
    const signal = options.signal;
    if (signal?.aborted) {
      return { changed: false, fetchedCount: 0, failedCount: 0, aborted: true, error: null };
    }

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
        cache.set(note.id, { revision: note.revision, tasks: parse(inMemory) });
        changed = true;
        continue;
      }
      dirty.push(note);
    }

    if (dirty.length === 0) {
      return { changed, fetchedCount: 0, failedCount: 0, aborted: false, error: null };
    }

    // Publish synchronous knownContent updates immediately so slow reads of unrelated notes never block UI.
    if (changed && !signal?.aborted) {
      options.onUpdate?.();
    }

    const maxWorkers = Math.max(
      1,
      Math.min(8, Math.floor(options.concurrency ?? DEFAULT_TASK_SCAN_CONCURRENCY), dirty.length),
    );
    let cursor = 0;
    let fetchedCount = 0;
    let failedCount = 0;
    let lastError: unknown = null;

    const worker = async () => {
      while (cursor < dirty.length) {
        if (clearEpoch !== startClearEpoch || signal?.aborted) return;
        const idx = cursor;
        cursor += 1;
        const target = dirty[idx]!;
        const startNoteEpoch = epochOf(target.id);
        try {
          const doc = await readNote(target.id);
          if (clearEpoch !== startClearEpoch || signal?.aborted) return;
          // Discard stale read for this note only so unrelated dirty notes keep scanning.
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
              tasks: parse(doc.content),
            });
            changed = true;
          }
        } catch (reason) {
          if (signal?.aborted) return;
          failedCount += 1;
          if (lastError === null) lastError = reason;
        }
      }
    };

    await Promise.all(Array.from({ length: maxWorkers }, () => worker()));
    return {
      changed,
      fetchedCount,
      failedCount,
      aborted: Boolean(signal?.aborted),
      error: lastError,
    };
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

export interface TasksSyncCoordinator<TNotes> {
  start(refreshList: boolean): void;
  onNotesChanged(currentNotes: TNotes): void;
  abort(): void;
}

export function createTasksSyncController<TNotes>(deps: {
  readonly isActive: () => boolean;
  readonly getNotes: () => TNotes;
  readonly refreshList: () => Promise<unknown>;
  readonly syncTasks: (signal: AbortSignal) => Promise<unknown>;
}): TasksSyncCoordinator<TNotes> {
  let activeController: AbortController | null = null;
  let refreshingController: AbortController | null = null;
  let lastSyncedNotes: TNotes | null = null;
  let hasSyncedNotes = false;

  const abort = () => {
    activeController?.abort();
    activeController = null;
    refreshingController = null;
    lastSyncedNotes = null;
    hasSyncedNotes = false;
  };

  const start = (refreshList: boolean) => {
    if (!deps.isActive()) return;
    activeController?.abort();
    const controller = new AbortController();
    activeController = controller;
    refreshingController = null;
    void (async () => {
      try {
        if (refreshList) {
          refreshingController = controller;
          try {
            await deps.refreshList();
          } finally {
            if (refreshingController === controller) {
              refreshingController = null;
            }
          }
          if (!deps.isActive() || controller.signal.aborted || activeController !== controller) {
            return;
          }
          lastSyncedNotes = deps.getNotes();
          hasSyncedNotes = true;
        } else {
          lastSyncedNotes = deps.getNotes();
          hasSyncedNotes = true;
        }
        await deps.syncTasks(controller.signal);
      } catch {
        // Callers surface list/sync errors through store state.
      }
    })();
  };

  const onNotesChanged = (currentNotes: TNotes) => {
    if (!deps.isActive()) return;
    if (refreshingController !== null && refreshingController === activeController) return;
    if (hasSyncedNotes && Object.is(currentNotes, lastSyncedNotes)) return;
    start(false);
  };

  return { start, onNotesChanged, abort };
}
