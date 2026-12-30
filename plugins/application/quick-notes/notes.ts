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

import { splitFrontmatter, updateFrontmatterTags } from '../../shared/noteFrontmatter.ts';

export const MAX_PREVIEW_CACHE_ENTRIES = 24;
export const MAX_NOTE_TITLE_LENGTH = 160;
export const DEFAULT_CAPTURE_FOLDER = 'inbox';

export function stripFrontmatterForCopy(markdown: string): string {
  const normalized = markdown.replace(/\r\n/g, '\n');
  const { frontmatter, body } = splitFrontmatter(normalized);
  return frontmatter ? body.replace(/^\n+/, '') : normalized;
}

export function stripFrontmatter(markdown: string): string {
  return stripFrontmatterForCopy(markdown).trim();
}

export function noteFolder(id: string): string | null {
  const slash = id.lastIndexOf('/');
  return slash > 0 ? id.slice(0, slash) : null;
}

export function noteSearchTerms(note: {
  readonly id: string;
  readonly title: string;
  readonly tags: readonly string[];
}): readonly string[] {
  const folder = noteFolder(note.id);
  return [note.title, ...(folder ? [folder] : []), ...note.tags];
}

export function noteSummaryDetail(
  note: {
    readonly id: string;
    readonly tags: readonly string[];
  },
  snippet?: string,
): string | undefined {
  if (snippet) return snippet.replace(/\s+/g, ' ').trim().slice(0, 140);
  const parts: string[] = [];
  const folder = noteFolder(note.id);
  if (folder) parts.push(folder);
  if (note.tags.length > 0) parts.push(note.tags.map((tag) => `#${tag}`).join(' '));
  return parts.length > 0 ? parts.join(' · ') : undefined;
}

export function initialNoteMarkdown(title: string): string {
  return `# ${title.trim()}\n\n`;
}

export function upsertPreviewCache<T>(
  current: ReadonlyMap<string, T>,
  id: string,
  value: T,
  maxEntries = MAX_PREVIEW_CACHE_ENTRIES,
): Map<string, T> {
  const next = new Map(current);
  next.delete(id);
  next.set(id, value);
  while (next.size > maxEntries) {
    const oldest = next.keys().next().value;
    if (oldest === undefined) break;
    next.delete(oldest);
  }
  return next;
}

export function invalidatePreviewCache<T>(
  current: ReadonlyMap<string, T>,
  ids: readonly string[],
): Map<string, T> | null {
  let changed = false;
  for (const id of ids) {
    if (current.has(id)) {
      changed = true;
      break;
    }
  }
  if (!changed) return null;
  const next = new Map(current);
  for (const id of ids) next.delete(id);
  return next;
}

const VALID_FOLDER_SEGMENT_RE = /^[^\\/:*?"<>|\x00-\x1f\x7f-\x9f]+$/;
const MAX_NOTE_ID_UTF8_BYTES = 512;
const MAX_FOLDER_SEGMENT_UTF8_BYTES = 128;

export type CaptureSaveAction = 'save' | 'open' | null;

export interface CaptureDraftState {
  readonly title: string;
  readonly body: string;
  readonly folder: string;
  readonly tags: string;
}

export function createEmptyCaptureDraft(): CaptureDraftState {
  return {
    title: '',
    body: '',
    folder: DEFAULT_CAPTURE_FOLDER,
    tags: '',
  };
}

export function captureDraftsEqual(a: CaptureDraftState, b: CaptureDraftState): boolean {
  return a.title === b.title && a.body === b.body && a.folder === b.folder && a.tags === b.tags;
}

/** Clear the plugin-level draft only when it still matches the submitted snapshot. */
export function clearCaptureDraftIfUnchanged(
  current: CaptureDraftState,
  submitted: CaptureDraftState,
): CaptureDraftState {
  return captureDraftsEqual(current, submitted) ? createEmptyCaptureDraft() : current;
}

export function hasCaptureDraftContent(draft: CaptureDraftState): boolean {
  const normalizedFolder = draft.folder.trim().replace(/^\/+|\/+$/g, '');
  return (
    draft.title.trim().length > 0 ||
    draft.body.trim().length > 0 ||
    draft.tags.trim().length > 0 ||
    (normalizedFolder.length > 0 && normalizedFolder !== DEFAULT_CAPTURE_FOLDER)
  );
}

/**
 * Seed a fresh plugin-level capture draft with an optional `initialTitle` while
 * preserving any existing uncommitted draft across launcher blur/reopen cycles.
 */
export function resolveInitialCaptureDraft(
  current: CaptureDraftState,
  initialTitle?: string,
): CaptureDraftState {
  const seededTitle = initialTitle?.trim().slice(0, MAX_NOTE_TITLE_LENGTH) ?? '';
  if (!seededTitle || hasCaptureDraftContent(current)) return current;
  return {
    ...current,
    title: seededTitle,
  };
}

export interface CaptureNoteDraft {
  readonly title: string;
  readonly body: string;
  readonly folder?: string;
  readonly tags?: string;
  readonly now?: number;
  readonly randomSuffix?: string;
}

export type CaptureNotePayloadResult =
  | {
      readonly ok: true;
      readonly id: string;
      readonly title: string;
      readonly content: string;
      readonly folder: string;
      readonly tags: readonly string[];
    }
  | {
      readonly ok: false;
      readonly error: 'empty-title' | 'title-too-long' | 'invalid-folder';
    };

/** Parse comma, semicolon, newline, or whitespace separated tags into unique clean labels. */
export function parseCaptureTags(raw: string): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const token of raw.split(/[,;\r\n]+|\s+/)) {
    const cleaned = token.trim().replace(/^#+/, '').trim();
    if (!cleaned) continue;
    const key = cleaned.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(cleaned);
  }
  return out;
}

function utf8ByteLength(input: string): number {
  let bytes = 0;
  let i = 0;
  while (i < input.length) {
    const cp = input.codePointAt(i)!;
    if (cp <= 0x7f) bytes += 1;
    else if (cp <= 0x7ff) bytes += 2;
    else if (cp <= 0xffff) bytes += 3;
    else bytes += 4;
    i += cp > 0xffff ? 2 : 1;
  }
  return bytes;
}

/** Validate and normalize an optional Host Notes folder path (e.g. `projects/wiki`). */
export function normalizeCaptureFolder(raw: string): { folder: string | null; valid: boolean } {
  const trimmed = raw.trim().replace(/^\/+|\/+$/g, '');
  if (!trimmed) return { folder: null, valid: true };
  if (utf8ByteLength(trimmed) > MAX_NOTE_ID_UTF8_BYTES) {
    return { folder: null, valid: false };
  }
  const segments = trimmed.split('/');
  if (segments.length > 7) return { folder: null, valid: false };
  if (segments[0]!.toLowerCase() === 'assets') return { folder: null, valid: false };
  for (const seg of segments) {
    const s = seg.trim();
    if (
      !s ||
      s !== seg ||
      utf8ByteLength(s) > MAX_FOLDER_SEGMENT_UTF8_BYTES ||
      s === '.' ||
      s === '..' ||
      s.startsWith('.') ||
      s.endsWith('.') ||
      !VALID_FOLDER_SEGMENT_RE.test(s)
    ) {
      return { folder: null, valid: false };
    }
  }
  return { folder: segments.join('/'), valid: true };
}

function trimBlankEdges(text: string): string {
  const lines = text.split('\n');
  let start = 0;
  while (start < lines.length && lines[start]!.trim().length === 0) start += 1;
  let end = lines.length;
  while (end > start && lines[end - 1]!.trim().length === 0) end -= 1;
  return lines.slice(start, end).join('\n');
}

function buildCaptureUniqueToken(now?: number, randomSuffix?: string): string {
  if (randomSuffix !== undefined) {
    return `${(now ?? Date.now()).toString(36)}${randomSuffix}`;
  }
  if (now === undefined && typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID().replace(/-/g, '');
  }
  const stamp = (now ?? Date.now()).toString(36);
  const rand = Math.random().toString(36).slice(2, 10);
  return `${stamp}${rand}`;
}

/**
 * Build a validated Host `notes.create` payload from a Quick Capture draft.
 * Blank or omitted folders default to `inbox/` with a unique standalone note ID.
 */
export function buildCapturedNotePayload(draft: CaptureNoteDraft): CaptureNotePayloadResult {
  const title = draft.title.trim();
  if (!title) return { ok: false, error: 'empty-title' };
  if (title.length > MAX_NOTE_TITLE_LENGTH) return { ok: false, error: 'title-too-long' };

  const folderCheck = normalizeCaptureFolder(draft.folder ?? '');
  if (!folderCheck.valid) return { ok: false, error: 'invalid-folder' };

  const folder = folderCheck.folder ?? DEFAULT_CAPTURE_FOLDER;
  const tags = parseCaptureTags(draft.tags ?? '');
  const normalizedBody = draft.body.replace(/\r\n/g, '\n');
  const hasBody = normalizedBody.trim().length > 0;
  const preservedBody = hasBody ? trimBlankEdges(normalizedBody) : '';
  const leadingH1Match = /^#\s+([^\n]+)/.exec(preservedBody);
  const hasMatchingLeadingH1 =
    leadingH1Match !== null && leadingH1Match[1]!.trim().toLowerCase() === title.toLowerCase();
  const bodyDoc = hasBody
    ? hasMatchingLeadingH1
      ? `${preservedBody}\n`
      : `# ${title}\n\n${preservedBody}\n`
    : initialNoteMarkdown(title);

  const content = tags.length > 0 ? updateFrontmatterTags(bodyDoc, tags) : bodyDoc;
  const token = buildCaptureUniqueToken(draft.now, draft.randomSuffix);
  const id = `${folder}/n-${token}`;
  if (utf8ByteLength(id) > MAX_NOTE_ID_UTF8_BYTES) {
    return { ok: false, error: 'invalid-folder' };
  }

  return {
    ok: true,
    id,
    title,
    content,
    folder,
    tags,
  };
}

/** Extract sorted unique folder names from note summaries and Host-listed folders. */
export function collectUniqueNoteFolders(
  notes: readonly { readonly id: string }[],
  listedFolders: readonly string[] = [],
): string[] {
  const set = new Set<string>();
  for (const raw of listedFolders) {
    const cleaned = raw.trim().replace(/^\/+|\/+$/g, '');
    if (cleaned) set.add(cleaned);
  }
  for (const note of notes) {
    const folder = noteFolder(note.id);
    if (folder) set.add(folder);
  }
  return [...set].sort((a, b) => a.localeCompare(b));
}

/**
 * Build the ordered folder suggestion list with `inbox` pinned first, active folders
 * ranked by most recent `updatedAt` descending, and empty folders appended alphabetically.
 */
export function suggestedCaptureFolders(
  notes: readonly { readonly id: string; readonly updatedAt?: number }[],
  listedFolders: readonly string[] = [],
  limit = 4,
): string[] {
  const latestByFolder = new Map<string, number>();
  const allFolders = new Set<string>();
  for (const raw of listedFolders) {
    const cleaned = raw.trim().replace(/^\/+|\/+$/g, '');
    if (cleaned) allFolders.add(cleaned);
  }
  for (const note of notes) {
    const folder = noteFolder(note.id);
    if (!folder) continue;
    allFolders.add(folder);
    const ts = note.updatedAt ?? 0;
    const prev = latestByFolder.get(folder);
    if (prev === undefined || ts > prev) latestByFolder.set(folder, ts);
  }

  const remaining = [...allFolders].filter((folder) => folder !== DEFAULT_CAPTURE_FOLDER);
  remaining.sort((a, b) => {
    const aHas = latestByFolder.has(a);
    const bHas = latestByFolder.has(b);
    if (aHas !== bHas) return aHas ? -1 : 1;
    if (aHas && bHas) {
      const diff = latestByFolder.get(b)! - latestByFolder.get(a)!;
      if (diff !== 0) return diff;
    }
    return a.localeCompare(b);
  });

  return [DEFAULT_CAPTURE_FOLDER, ...remaining].slice(0, Math.max(0, limit));
}
