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

import { splitFrontmatter } from '../../shared/noteFrontmatter.ts';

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
// Leave room for `/n-<32-char-uuid>` within the Host 512-byte note ID ceiling.
const MAX_CAPTURE_FOLDER_UTF8_BYTES = 470;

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
  if (utf8ByteLength(trimmed) > MAX_CAPTURE_FOLDER_UTF8_BYTES) {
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

function formatYamlTagScalar(tag: string): string {
  if (
    /^[A-Za-z0-9_./-]+$/.test(tag) &&
    !/^(true|false|null|~|yes|no|on|off|y|n|[+-]?\.inf|\.nan)$/i.test(tag)
  ) {
    return tag;
  }
  return JSON.stringify(tag);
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
  const body = draft.body.replace(/\r\n/g, '\n').trim();
  const leadingH1Match = /^#\s+([^\n]+)/.exec(body);
  const hasMatchingLeadingH1 =
    leadingH1Match !== null && leadingH1Match[1]!.trim().toLowerCase() === title.toLowerCase();
  const bodyDoc = body
    ? hasMatchingLeadingH1
      ? `${body}\n`
      : `# ${title}\n\n${body}\n`
    : initialNoteMarkdown(title);

  const frontmatter =
    tags.length > 0
      ? `---\ntags:\n${tags.map((tag) => `  - ${formatYamlTagScalar(tag)}`).join('\n')}\n---\n\n`
      : '';

  const content = `${frontmatter}${bodyDoc}`;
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

/** Extract sorted unique folder names from note summaries. */
export function collectUniqueNoteFolders(notes: readonly { readonly id: string }[]): string[] {
  const set = new Set<string>();
  for (const note of notes) {
    const folder = noteFolder(note.id);
    if (folder) set.add(folder);
  }
  return [...set].sort((a, b) => a.localeCompare(b));
}

/** Build the ordered folder suggestion list with `inbox` pinned first. */
export function suggestedCaptureFolders(existingFolders: readonly string[], limit = 4): string[] {
  const ordered = [
    DEFAULT_CAPTURE_FOLDER,
    ...existingFolders.filter((folder) => folder !== DEFAULT_CAPTURE_FOLDER),
  ];
  return ordered.slice(0, Math.max(0, limit));
}
