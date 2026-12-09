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

export const MAX_PREVIEW_CACHE_ENTRIES = 24;
export const MAX_NOTE_TITLE_LENGTH = 160;

export function stripFrontmatterForCopy(markdown: string): string {
  const normalized = markdown.replace(/\r\n/g, '\n');
  if (!normalized.startsWith('---\n')) return normalized;
  const end = normalized.indexOf('\n---\n', 4);
  if (end >= 0) return normalized.slice(end + 5).replace(/^\n+/, '');
  if (normalized.endsWith('\n---')) return '';
  return normalized;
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
