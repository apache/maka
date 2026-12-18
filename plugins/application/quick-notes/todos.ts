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

import { normalizeTaskText } from '../../shared/dailyNote.ts';
import { formatPriorityBadge, normalizeNoteStatus } from '../../shared/noteMeta.ts';
import type {
  AggregatedCheckboxTask,
  AggregatedNoteTask,
  TaskSourceNote,
} from '../../shared/noteTasks.ts';
import { afterKeyword } from '../../shared/quick-search.ts';
import { noteFolder } from './notes.ts';

export const MAX_TODO_CAPTURE_LENGTH = 240;
export const TODO_CHECKBOX_ID_PREFIX = 'task:';
export const TODO_NOTE_ID_PREFIX = 'note:';
export const TODO_ADD_ID_PREFIX = 'add:';
export const TODO_OPEN_TODAY_ID = 'open-today';
export const TODO_STATUS_WARNING_ID = 'status-warning';
export const TODO_TOO_LONG_ID = 'capture-too-long';

export interface QuickTodoQueryPlan {
  readonly scoped: string | null;
  readonly isScoped: boolean;
  readonly searchTerm: string;
  readonly captureText: string;
  readonly captureTooLong: boolean;
}

export function resolveQuickTodoQuery(
  rawQuery: string,
  keywords: readonly string[],
  activeEntryId: string | null,
): QuickTodoQueryPlan {
  const inEntry = activeEntryId === 'todos';
  const afterKw = afterKeyword(rawQuery, keywords);
  // QuickLauncher prepends "<keywords[0]> " to query() when inside a tool scope.
  const scoped = inEntry ? (afterKw ?? rawQuery) : afterKw;
  const isScoped = scoped !== null;
  const clean = normalizeTaskText(scoped ?? rawQuery);
  const searchTerm = isScoped ? clean : clean.length >= 2 ? clean : '';
  const captureTooLong = isScoped && clean.length > MAX_TODO_CAPTURE_LENGTH;
  const captureText = isScoped && clean.length > 0 && !captureTooLong ? clean : '';
  return { scoped, isScoped, searchTerm, captureText, captureTooLong };
}

export function shouldIncludeTaskNotesInQuickTodos(plan: QuickTodoQueryPlan): boolean {
  return plan.isScoped;
}

export function toTaskSourceNote(summary: {
  readonly id: string;
  readonly title: string;
  readonly uri: string;
  readonly status?: string | null;
  readonly priority?: string | null;
  readonly tags: readonly string[];
  readonly revision: string;
  readonly updatedAt: number;
}): TaskSourceNote {
  const status = normalizeNoteStatus(summary.status);
  return {
    id: summary.id,
    title: summary.title,
    uri: summary.uri,
    status,
    priority: summary.priority ?? null,
    tags: summary.tags,
    revision: summary.revision,
    updatedAt: summary.updatedAt,
  };
}

export function todoCheckboxDetail(task: AggregatedCheckboxTask): string {
  const parts: string[] = [task.noteTitle];
  if (task.noteTags.length > 0) {
    parts.push(
      task.noteTags
        .slice(0, 3)
        .map((tag) => `#${tag}`)
        .join(' '),
    );
  }
  return parts.join(' · ');
}

export function todoTaskNoteDetail(note: AggregatedNoteTask): string | undefined {
  const parts: string[] = [];
  const folder = noteFolder(note.noteId);
  if (folder) parts.push(folder);
  if (note.tags.length > 0) {
    parts.push(
      note.tags
        .slice(0, 3)
        .map((tag) => `#${tag}`)
        .join(' '),
    );
  }
  return parts.length > 0 ? parts.join(' · ') : undefined;
}

export function todoTaskNoteBadge(note: AggregatedNoteTask, statusLabel: string): string {
  const pri = formatPriorityBadge(note.priority);
  return pri ? `${statusLabel} · ${pri}` : statusLabel;
}
