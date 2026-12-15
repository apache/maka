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

import test from 'node:test';
import assert from 'node:assert/strict';

import {
  formatCheckboxTaskBotDraft,
  formatTaskNoteBotDraft,
  MAX_TODO_CAPTURE_LENGTH,
  resolveQuickTodoQuery,
  todoCheckboxDetail,
  todoTaskNoteBadge,
  todoTaskNoteDetail,
  toTaskSourceNote,
} from './todos.ts';

const KEYWORDS = ['todo', 'todos', 'task', 'tasks'];

test('resolveQuickTodoQuery handles entered scope, keyword prefix, home search, and capture bounds', () => {
  // Entered scope with empty query
  assert.deepEqual(resolveQuickTodoQuery('', KEYWORDS, 'todos'), {
    scoped: '',
    isScoped: true,
    searchTerm: '',
    captureText: '',
  });

  // Entered scope with text -> captures and searches
  assert.deepEqual(resolveQuickTodoQuery('Buy oat milk\nsoon', KEYWORDS, 'todos'), {
    scoped: 'Buy oat milk\nsoon',
    isScoped: true,
    searchTerm: 'Buy oat milk soon',
    captureText: 'Buy oat milk soon',
  });

  // Home screen keyword prefix
  assert.deepEqual(resolveQuickTodoQuery('todo Ship PR 1', KEYWORDS, null), {
    scoped: 'Ship PR 1',
    isScoped: true,
    searchTerm: 'Ship PR 1',
    captureText: 'Ship PR 1',
  });

  // Home screen free-text search (not scoped -> no capture)
  assert.deepEqual(resolveQuickTodoQuery('release', KEYWORDS, null), {
    scoped: null,
    isScoped: false,
    searchTerm: 'release',
    captureText: '',
  });

  // Home screen 1-char query ignored
  assert.deepEqual(resolveQuickTodoQuery('a', KEYWORDS, null), {
    scoped: null,
    isScoped: false,
    searchTerm: '',
    captureText: '',
  });

  // Over-long capture text suppresses Quick Add row while keeping search
  const longText = 'x'.repeat(MAX_TODO_CAPTURE_LENGTH + 1);
  const longPlan = resolveQuickTodoQuery(longText, KEYWORDS, 'todos');
  assert.equal(longPlan.isScoped, true);
  assert.equal(longPlan.captureText, '');
  assert.equal(longPlan.searchTerm, longText);
});

test('toTaskSourceNote, badges, details, and Maka Bot draft formatters produce clean output', () => {
  const source = toTaskSourceNote({
    id: 'projects/release',
    title: 'Release Checklist',
    uri: 'note://projects/release',
    status: 'In Progress',
    priority: 'p1',
    tags: ['ship', 'q4'],
    revision: 'r1',
    updatedAt: 100,
  });
  assert.equal(source.status, 'in-progress');
  assert.equal(source.priority, 'p1');
  assert.equal(
    toTaskSourceNote({
      id: 'ops/todo',
      title: 'Ops',
      uri: 'note://ops/todo',
      status: 'to_do',
      tags: [],
      revision: 'r1',
      updatedAt: 1,
    }).status,
    'todo',
  );

  const checkboxTask = {
    kind: 'checkbox',
    key: 'projects/release:3:0',
    noteId: 'projects/release',
    noteTitle: 'Release Checklist',
    noteUri: 'note://projects/release',
    noteRevision: 'r1',
    noteUpdatedAt: 100,
    noteStatus: 'in-progress',
    notePriority: 'p1',
    noteTags: ['ship', 'q4'],
    isToday: false,
    lineIndex: 3,
    occurrenceIndex: 0,
    rawLine: '- [ ] Tag release',
    indent: '',
    depth: 0,
    marker: '-',
    checked: false,
    text: 'Tag release',
  };
  assert.equal(todoCheckboxDetail(checkboxTask), 'Release Checklist · #ship #q4');
  assert.match(formatCheckboxTaskBotDraft(checkboxTask), /Release Checklist/);
  assert.ok(formatCheckboxTaskBotDraft(checkboxTask).includes('note://projects/release'));
  assert.ok(formatCheckboxTaskBotDraft(checkboxTask).includes('- [ ] Tag release'));

  const noteTask = {
    kind: 'note',
    key: 'note:projects/release',
    noteId: 'projects/release',
    title: 'Release Checklist',
    uri: 'note://projects/release',
    revision: 'r1',
    updatedAt: 100,
    status: 'in-progress',
    priority: 'p1',
    tags: ['ship', 'q4'],
    isToday: false,
  };
  assert.equal(todoTaskNoteDetail(noteTask), 'projects · #ship #q4');
  assert.equal(todoTaskNoteBadge(noteTask, 'In Progress'), 'In Progress · P1');
  assert.match(formatTaskNoteBotDraft(noteTask), /Release Checklist/);
  assert.ok(formatTaskNoteBotDraft(noteTask).includes('note://projects/release'));
});
