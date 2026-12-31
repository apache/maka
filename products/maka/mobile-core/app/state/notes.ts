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

import { TextView, type TextViewBlock } from 'nsh/base';
import { hostMutate, hostQuery, type ServiceMethods } from '../bridge';
import { signal } from 'nsh';
import { currentLocale, tr } from '../locale';
import { isPreviewableImage } from './attachments';

export { normalizeNoteUriTarget } from '../../../../../plugins/application/notes/ui/noteLinks';

export type NotesTarget = { rootId: string; noteId?: string };
export type NotesConnection = { rootId: string; generation: number };

export type Notes = ServiceMethods['notes'];
export type NoteSearchHit = Notes['search']['output']['notes'][number];
export type NoteOutlineHeading = NonNullable<Notes['read']['output']['outline']>[number];
export type NoteBacklink = Notes['backlinks']['output']['backlinks'][number];

export type LocalNoteHeading = {
  blockIndex: number;
  level: number;
  text: string;
};

export function queryNotes<M extends 'search' | 'read' | 'readAssetChunk' | 'backlinks'>(
  target: NotesConnection,
  method: M,
  input: Notes[M]['input'],
) {
  return hostQuery<Notes[M]['output']>('notes', method, input, target.rootId, target.generation);
}

export function mutateNotes<M extends 'create' | 'edit' | 'delete'>(
  target: NotesConnection,
  method: M,
  input: Notes[M]['input'],
) {
  return hostMutate<Notes[M]['output']>(
    'notes',
    method,
    input as Record<string, unknown>,
    { rootId: target.rootId, generation: target.generation },
  );
}

export type NoteDraft = {
  mode: 'create' | 'edit';
  noteId?: string;
  frontmatter: string;
  initialBody: string;
  body: string;
  expectedRevision: string | null;
};

const noteDrafts = signal<Record<string, NoteDraft>>({});
const notesMutationVersion = signal(0);

export const notesVersion = () => notesMutationVersion();
export function bumpNotesVersion() {
  notesMutationVersion.update((v) => v + 1);
}

export function noteDraftKey(rootId: string, noteId?: string) {
  return `${rootId}:${noteId ?? '__new__'}`;
}

export function getNoteDraft(key: string): NoteDraft | null {
  return noteDrafts()[key] ?? null;
}

export function setNoteDraft(key: string, draft: NoteDraft) {
  noteDrafts.update((prev) => ({ ...prev, [key]: draft }));
}

export function clearNoteDraft(key: string) {
  noteDrafts.update((prev) => {
    if (!(key in prev)) return prev;
    const next = { ...prev };
    delete next[key];
    return next;
  });
}

export function isNoteDraftDirty(draft: NoteDraft | null) {
  if (!draft) return false;
  if (draft.mode === 'create') return draft.body.trim().length > 0;
  return draft.body !== draft.initialBody;
}

/**
 * Matches plugins/application/notes/native/src/lib.rs split_frontmatter byte-for-byte
 * so editing the body preserves YAML frontmatter (and optional UTF-8 BOM) losslessly.
 */
export function splitNoteFrontmatter(raw: string): { frontmatter: string; body: string } {
  const bom = raw.startsWith('\uFEFF') ? '\uFEFF' : '';
  const normalized = bom ? raw.slice(1) : raw;
  const prefix = normalized.startsWith('---\r\n')
    ? '---\r\n'
    : normalized.startsWith('---\n')
      ? '---\n'
      : '';
  if (!prefix) return { frontmatter: bom, body: normalized };
  let offset = prefix.length;
  while (offset < normalized.length) {
    const nl = normalized.indexOf('\n', offset);
    const lineEnd = nl === -1 ? normalized.length : nl + 1;
    const trimmed = normalized.slice(offset, lineEnd).replace(/[\r\n]+$/, '');
    if (trimmed === '---' || trimmed === '...') {
      return {
        frontmatter: bom + normalized.slice(0, lineEnd),
        body: normalized.slice(lineEnd),
      };
    }
    offset = lineEnd;
  }
  return { frontmatter: bom, body: normalized };
}

export function joinNoteFrontmatter(frontmatter: string, body: string): string {
  if (!frontmatter) return body;
  if (frontmatter === '\uFEFF') return frontmatter + body;
  const fm = !body || frontmatter.endsWith('\n') ? frontmatter : `${frontmatter}\n`;
  return `${fm}${body}`;
}

export type MarkdownShortcutKind = 'heading' | 'task' | 'bullet' | 'bold' | 'code' | 'quote';

export function applyMarkdownShortcut(
  text: string,
  selection: { start: number; end: number },
  kind: MarkdownShortcutKind,
): { body: string; start: number; end: number } {
  const start = Math.max(0, Math.min(selection.start, text.length));
  const end = Math.max(start, Math.min(selection.end, text.length));

  if (kind === 'bold') {
    const selected = text.slice(start, end);
    if (selected) {
      const wrapped = `**${selected}**`;
      return {
        body: text.slice(0, start) + wrapped + text.slice(end),
        start: start + 2,
        end: end + 2,
      };
    }
    return {
      body: text.slice(0, start) + '****' + text.slice(end),
      start: start + 2,
      end: start + 2,
    };
  }

  if (kind === 'code') {
    const selected = text.slice(start, end);
    if (selected.includes('\n')) {
      const wrapped = `\`\`\`\n${selected}\n\`\`\``;
      return {
        body: text.slice(0, start) + wrapped + text.slice(end),
        start: start + 4,
        end: start + 4 + selected.length,
      };
    }
    if (selected) {
      const wrapped = `\`${selected}\``;
      return {
        body: text.slice(0, start) + wrapped + text.slice(end),
        start: start + 1,
        end: end + 1,
      };
    }
    return {
      body: text.slice(0, start) + '\`\`' + text.slice(end),
      start: start + 1,
      end: start + 1,
    };
  }

  const lineStart = start === 0 ? 0 : text.lastIndexOf('\n', start - 1) + 1;
  const lineEndRaw = text.indexOf('\n', lineStart);
  const lineEnd = lineEndRaw === -1 ? text.length : lineEndRaw;
  const line = text.slice(lineStart, lineEnd);

  let nextLine = line;
  if (kind === 'heading') {
    if (line.startsWith('### ')) nextLine = line.slice(4);
    else if (line.startsWith('## ')) nextLine = '### ' + line.slice(3);
    else if (line.startsWith('# ')) nextLine = '## ' + line.slice(2);
    else nextLine = '# ' + line;
  } else if (kind === 'task') {
    nextLine = line.startsWith('- [ ] ') ? line.slice(6) : '- [ ] ' + line;
  } else if (kind === 'bullet') {
    nextLine = line.startsWith('- ') ? line.slice(2) : '- ' + line;
  } else if (kind === 'quote') {
    nextLine = line.startsWith('> ') ? line.slice(2) : '> ' + line;
  }

  const delta = nextLine.length - line.length;
  return {
    body: text.slice(0, lineStart) + nextLine + text.slice(lineEnd),
    start: Math.max(lineStart, start + delta),
    end: Math.max(lineStart, end + delta),
  };
}

export function noteTitle(title: string) {
  // The Host may use the first Markdown line (including an image destination) as the title.
  return /^(?:Untitled|---|!\[[^\]]*\]\(.*\)|(?:note-asset|file|data|https?):\/\/\S+)$/i.test(
    title.trim(),
  )
    ? tr('Untitled note')
    : title;
}

export function noteUri(id: string, hostUri?: string | null) {
  if (hostUri && hostUri.startsWith('note://')) return hostUri;
  const encoded = id
    .split('/')
    .map((segment) => encodeURIComponent(segment))
    .join('/');
  return `note://${encoded}`;
}

export function noteFolder(id: string): string | null {
  const slash = id.lastIndexOf('/');
  if (slash <= 0) return null;
  const folder = id.slice(0, slash).trim();
  return folder || null;
}

export function noteAssetId(src: string): string | null {
  return (
    /^note-asset:\/\/([a-f0-9]{64}\.(?:png|jpe?g|gif|webp|avif))$/i.exec(src)?.[1]?.toLowerCase() ??
    null
  );
}

export function noteTitleHighlightParts(
  title: string,
  query: string,
): { text: string; match: boolean }[] {
  const needle = query.trim();
  if (!needle) return [{ text: title, match: false }];
  const lowerTitle = title.toLowerCase();
  const lowerNeedle = needle.toLowerCase();
  const parts: { text: string; match: boolean }[] = [];
  let cursor = 0;
  while (cursor < title.length) {
    const idx = lowerTitle.indexOf(lowerNeedle, cursor);
    if (idx === -1) {
      parts.push({ text: title.slice(cursor), match: false });
      break;
    }
    if (idx > cursor) parts.push({ text: title.slice(cursor, idx), match: false });
    parts.push({ text: title.slice(idx, idx + needle.length), match: true });
    cursor = idx + needle.length;
  }
  return parts.length ? parts : [{ text: title, match: false }];
}

function localDayStart(ms: number) {
  const date = new Date(ms);
  // Use UTC midnight of local Y/M/D so 23-hour DST spring-forward days still differ by exactly 1.
  return Date.UTC(date.getFullYear(), date.getMonth(), date.getDate());
}

function formatMonthBucket(ms: number) {
  const date = new Date(ms);
  const year = date.getFullYear();
  const month = date.getMonth() + 1;
  const tag = currentLocale();
  if (tag.startsWith('zh') || tag.startsWith('ja')) {
    return `${year}年${month}月`;
  }
  if (tag.startsWith('ko')) {
    return `${year}년 ${month}월`;
  }
  try {
    return new Intl.DateTimeFormat(tag, { year: 'numeric', month: 'long' }).format(date);
  } catch {
    return `${year}-${String(month).padStart(2, '0')}`;
  }
}

export function noteTimeBucket(
  updatedAt: number,
  now = Date.now(),
): { key: string; label: string } {
  if (!Number.isFinite(updatedAt) || updatedAt <= 0) {
    return { key: 'older', label: tr('Earlier') };
  }
  const todayStart = localDayStart(now);
  const noteDayStart = localDayStart(updatedAt);
  const dayDiff = Math.floor((todayStart - noteDayStart) / 86_400_000);
  if (dayDiff <= 0) return { key: 'today', label: tr('Today') };
  if (dayDiff < 7) return { key: 'last7', label: tr('Last 7 days') };
  if (dayDiff < 30) return { key: 'last30', label: tr('Last 30 days') };
  const date = new Date(updatedAt);
  const key = `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}`;
  return { key, label: formatMonthBucket(updatedAt) };
}

export function groupNotesByTime<T extends { id: string; title: string; updatedAt: number }>(
  notes: readonly T[],
  now = Date.now(),
): { key: string; label: string; notes: T[] }[] {
  const groups: { key: string; label: string; notes: T[] }[] = [];
  const byKey = new Map<string, { key: string; label: string; notes: T[] }>();
  for (const note of notes) {
    const bucket = noteTimeBucket(note.updatedAt, now);
    let group = byKey.get(bucket.key);
    if (!group) {
      group = { key: bucket.key, label: bucket.label, notes: [] };
      byKey.set(bucket.key, group);
      groups.push(group);
    }
    group.notes.push(note);
  }
  return groups;
}

export function extractNoteOutline(blocks: readonly TextViewBlock[]): LocalNoteHeading[] {
  const headings: LocalNoteHeading[] = [];
  for (const [blockIndex, block] of blocks.entries()) {
    if (block.type !== 'heading') continue;
    const text = TextView.plainText({ blocks: [block] }).trim();
    if (!text) continue;
    headings.push({ blockIndex, level: block.level, text });
  }
  return headings;
}

function staticBlocks(blocks: TextViewBlock[]) {
  for (const [i, block] of blocks.entries()) {
    if (block.type === 'list') {
      for (const item of block.items) staticBlocks(item.children);
    } else if (block.type === 'blockquote' || block.type === 'details') {
      staticBlocks(block.children);
    } else if (block.type === 'codeBlock' && /^maka-/i.test(block.language ?? '')) {
      blocks[i] = {
        type: 'blockquote',
        children: [
          {
            type: 'paragraph',
            content: [{ type: 'text', text: tr('View this block on your computer.') }],
          },
        ],
      };
    }
  }
}

export function noteDocument(markdown: string) {
  // TextView.parse is synchronous and the Host can return a whole RPC frame of Markdown.
  if (markdown.length > 256 * 1024) return null;
  const document = TextView.parse(markdown, { links: true, frontmatter: true });
  const first = document.blocks[0];
  if (first?.type === 'custom' && first.name === 'frontmatter') document.blocks.shift();
  staticBlocks(document.blocks);
  for (const footnote of document.footnotes ?? []) staticBlocks(footnote.children);
  return document;
}

export async function noteImage(target: NotesConnection, id: string, signal: AbortSignal) {
  const limit = 10 * 1024 * 1024;
  const chunkSize = 256 * 1024;
  const parts: Uint8Array[] = [];
  const hash = crypto.createHash('sha256');
  let offset = 0;
  let total = 0;
  let mime = '';
  while (true) {
    if (signal.aborted) throw new Error('Cancelled note image');
    const chunk = await queryNotes(target, 'readAssetChunk', { id, offset, length: chunkSize });
    if (signal.aborted) throw new Error('Cancelled note image');
    if (chunk.id !== id || chunk.offset !== offset || chunk.totalBytes <= 0)
      throw new Error('Invalid note image');
    if (chunk.totalBytes > limit) return { kind: 'tooLarge' } as const;
    if (!offset) {
      total = chunk.totalBytes;
      mime = chunk.mimeType === 'image/jpg' ? 'image/jpeg' : chunk.mimeType;
      if (!isPreviewableImage(mime)) throw new Error('Unavailable note image');
    } else if (
      chunk.totalBytes !== total ||
      (chunk.mimeType === 'image/jpg' ? 'image/jpeg' : chunk.mimeType) !== mime
    ) {
      throw new Error('Invalid note image');
    }
    const bytes = Buffer.from(chunk.dataBase64, 'base64');
    if (!bytes.length || bytes.length > chunkSize || offset + bytes.length > total)
      throw new Error('Invalid note image');
    hash.update(bytes);
    parts.push(bytes);
    offset += bytes.length;
    if (chunk.eof !== (offset === total)) throw new Error('Invalid note image');
    if (chunk.eof) break;
  }
  if (hash.digest('hex') !== id.slice(0, 64).toLowerCase()) throw new Error('Invalid note image');
  return { kind: 'image', blob: new Blob(parts, { type: mime }) } as const;
}
