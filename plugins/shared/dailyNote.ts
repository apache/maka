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
import { openingFence } from './markdownFence.ts';
import { splitFrontmatter } from './noteFrontmatter.ts';

const DAILY_NOTE_FOLDER = 'daily';
const ISO_LOCAL_DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

export type DailyNoteErrorCode =
  | 'empty_task_text'
  | 'daily_note_conflict'
  | 'daily_note_append_failed';

export class DailyNoteError extends Error {
  readonly code: DailyNoteErrorCode;

  constructor(code: DailyNoteErrorCode, message = code) {
    super(message);
    this.name = 'DailyNoteError';
    this.code = code;
  }
}

export interface DailyNoteDocument {
  readonly id: string;
  readonly title: string;
  readonly uri: string;
  readonly content: string;
  readonly revision: string;
  readonly updatedAt: number;
}

export type DailyNoteEditResult =
  | { readonly kind: 'updated'; readonly note: DailyNoteDocument }
  | { readonly kind: 'conflict'; readonly current: DailyNoteDocument }
  | { readonly kind: 'not_found' };

export interface DailyNoteClient {
  read(id: string): Promise<DailyNoteDocument | null>;
  create(input: {
    readonly id: string;
    readonly title: string;
    readonly content: string;
  }): Promise<DailyNoteDocument>;
  edit(input: {
    readonly id: string;
    readonly content: string;
    readonly expectedRevision?: string;
  }): Promise<DailyNoteEditResult>;
}

export function formatLocalDate(date: Date = new Date(), timeZone?: string): string {
  if (timeZone) {
    try {
      const parts = new Intl.DateTimeFormat('en-CA', {
        timeZone,
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
      }).formatToParts(date);
      const y = parts.find((p) => p.type === 'year')?.value;
      const m = parts.find((p) => p.type === 'month')?.value;
      const d = parts.find((p) => p.type === 'day')?.value;
      if (y && m && d) {
        return `${y.padStart(4, '0')}-${m.padStart(2, '0')}-${d.padStart(2, '0')}`;
      }
    } catch {
      // Invalid or unsupported timeZone on QuickJS Intl falls back to local clock fields.
    }
  }
  const year = String(date.getFullYear()).padStart(4, '0');
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const day = String(date.getDate()).padStart(2, '0');
  return `${year}-${month}-${day}`;
}

function resolveDateString(dateOrStr: Date | string = new Date()): string {
  if (typeof dateOrStr === 'string') {
    const trimmed = dateOrStr.trim();
    if (!ISO_LOCAL_DATE_RE.test(trimmed)) {
      throw new Error(`Invalid daily note date: ${dateOrStr}`);
    }
    return trimmed;
  }
  return formatLocalDate(dateOrStr);
}

export function dailyNoteIdForDate(dateOrStr: Date | string = new Date()): string {
  return `${DAILY_NOTE_FOLDER}/${resolveDateString(dateOrStr)}`;
}

export function dailyNoteTemplate(dateOrStr: Date | string = new Date()): string {
  return `# ${resolveDateString(dateOrStr)}\n\n`;
}

export function isNoteAlreadyExistsError(reason: unknown): boolean {
  if (reason instanceof Error) {
    return /notes_already_exists/i.test(reason.message);
  }
  if (typeof reason === 'string') {
    return /notes_already_exists/i.test(reason);
  }
  if (reason !== null && typeof reason === 'object') {
    const record = reason as { message?: unknown; diagnostic?: unknown };
    if (typeof record.message === 'string' && /notes_already_exists/i.test(record.message)) {
      return true;
    }
    if (typeof record.diagnostic === 'string' && /notes_already_exists/i.test(record.diagnostic)) {
      return true;
    }
  }
  return false;
}

export async function ensureDailyNote(
  client: Pick<DailyNoteClient, 'read' | 'create'>,
  dateOrStr: Date | string = new Date(),
): Promise<{ readonly note: DailyNoteDocument; readonly created: boolean }> {
  const dateStr = resolveDateString(dateOrStr);
  const id = dailyNoteIdForDate(dateStr);

  const existing = await client.read(id);
  if (existing) {
    return { note: existing, created: false };
  }

  try {
    const created = await client.create({
      id,
      title: dateStr,
      content: dailyNoteTemplate(dateStr),
    });
    return { note: created, created: true };
  } catch (reason) {
    if (isNoteAlreadyExistsError(reason)) {
      const raced = await client.read(id);
      if (raced) {
        return { note: raced, created: false };
      }
    }
    throw reason;
  }
}

const markdownParser = unified().use(remarkParse).use(remarkGfm);

export function parseTaskMarkdown(body: string) {
  return markdownParser.parse(body);
}

export function normalizeTaskText(raw: string): string {
  return raw.replace(/\r\n|\r|\n/g, ' ').trim();
}

export function appendTaskToMarkdown(markdown: string, rawTaskText: string): string {
  const clean = normalizeTaskText(rawTaskText);
  if (!clean) return markdown;

  const eol = markdown.includes('\r\n') ? '\r\n' : '\n';
  const prefix = !markdown || markdown.endsWith('\n') ? markdown : markdown + eol;
  const task = `- [ ] ${clean}${eol}`;
  const appended = prefix + task;
  if (!markdown.includes('```') && !markdown.includes('~~~') && !markdown.includes('<')) {
    return appended;
  }

  const { body } = splitFrontmatter(appended);
  const last = parseTaskMarkdown(body).children.at(-1);
  if (last?.type === 'html') return prefix + eol + task;
  const start = last?.position?.start.offset;
  if (last?.type !== 'code' || start === undefined) return appended;

  const marker = openingFence(body.slice(start).split(/[\r\n]/, 1)[0]!);
  return marker ? prefix + marker + eol + task : appended;
}

export async function appendDailyTask(
  client: DailyNoteClient,
  rawTaskText: string,
  dateOrStr: Date | string = new Date(),
): Promise<DailyNoteDocument> {
  const clean = normalizeTaskText(rawTaskText);
  if (!clean) {
    throw new DailyNoteError('empty_task_text');
  }

  let { note } = await ensureDailyNote(client, dateOrStr);
  let editResult = await client.edit({
    id: note.id,
    content: appendTaskToMarkdown(note.content, clean),
    expectedRevision: note.revision,
  });

  if (editResult.kind === 'updated') {
    return editResult.note;
  }

  if (editResult.kind === 'conflict') {
    const current = editResult.current;
    const retry = await client.edit({
      id: current.id,
      content: appendTaskToMarkdown(current.content, clean),
      expectedRevision: current.revision,
    });
    if (retry.kind === 'updated') {
      return retry.note;
    }
    throw new DailyNoteError('daily_note_conflict');
  }

  // Daily note may have been deleted between read and edit.
  ({ note } = await ensureDailyNote(client, dateOrStr));
  editResult = await client.edit({
    id: note.id,
    content: appendTaskToMarkdown(note.content, clean),
    expectedRevision: note.revision,
  });
  if (editResult.kind === 'updated') {
    return editResult.note;
  }
  throw new DailyNoteError('daily_note_append_failed');
}
