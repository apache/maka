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
import { hostQuery, type ServiceMethods } from '../bridge';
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
