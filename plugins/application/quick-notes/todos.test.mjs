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
  MAX_TODO_CAPTURE_LENGTH,
  resolveQuickTodoQuery,
  shouldIncludeTaskNotesInQuickTodos,
  todoCheckboxDetail,
  todoTaskNoteBadge,
  todoTaskNoteDetail,
  toTaskSourceNote,
} from './todos.ts';

const KEYWORDS = ['todo', 'todos', 'task', 'tasks'];

test('resolveQuickTodoQuery strips QuickLauncher prepended keyword inside todos scope and bounds capture length', () => {
  // QuickLauncher prepends "<keywords[0]> " to input.query() while inside todos scope.
  assert.deepEqual(resolveQuickTodoQuery('todo ', KEYWORDS, 'todos'), {
    scoped: '',
    isScoped: true,
    searchTerm: '',
    captureText: '',
    captureTooLong: false,
  });

  assert.deepEqual(resolveQuickTodoQuery('todo Buy milk', KEYWORDS, 'todos'), {
    scoped: 'Buy milk',
    isScoped: true,
    searchTerm: 'Buy milk',
    captureText: 'Buy milk',
    captureTooLong: false,
  });

  // Fallback when rawQuery in scope has no leading keyword prefix.
  assert.deepEqual(resolveQuickTodoQuery('Buy oat milk\nsoon', KEYWORDS, 'todos'), {
    scoped: 'Buy oat milk\nsoon',
    isScoped: true,
    searchTerm: 'Buy oat milk soon',
    captureText: 'Buy oat milk soon',
    captureTooLong: false,
  });

  // Home screen keyword prefix
  assert.deepEqual(resolveQuickTodoQuery('todo Ship PR 1', KEYWORDS, null), {
    scoped: 'Ship PR 1',
    isScoped: true,
    searchTerm: 'Ship PR 1',
    captureText: 'Ship PR 1',
    captureTooLong: false,
  });

  // Raw empty string in both todos scope and home screen.
  assert.deepEqual(resolveQuickTodoQuery('', KEYWORDS, 'todos'), {
    scoped: '',
    isScoped: true,
    searchTerm: '',
    captureText: '',
    captureTooLong: false,
  });
  assert.deepEqual(resolveQuickTodoQuery('', KEYWORDS, null), {
    scoped: null,
    isScoped: false,
    searchTerm: '',
    captureText: '',
    captureTooLong: false,
  });

  // Home screen free-text search (not scoped -> no capture, no duplicate task note rows)
  const homeFree = resolveQuickTodoQuery('release', KEYWORDS, null);
  assert.deepEqual(homeFree, {
    scoped: null,
    isScoped: false,
    searchTerm: 'release',
    captureText: '',
    captureTooLong: false,
  });
  assert.equal(shouldIncludeTaskNotesInQuickTodos(homeFree), false);
  assert.equal(
    shouldIncludeTaskNotesInQuickTodos(resolveQuickTodoQuery('todo release', KEYWORDS, null)),
    true,
  );
  assert.equal(
    shouldIncludeTaskNotesInQuickTodos(resolveQuickTodoQuery('todo ', KEYWORDS, 'todos')),
    true,
  );

  // Over-long capture text flags captureTooLong explicitly instead of silently disappearing.
  const longText = 'x'.repeat(MAX_TODO_CAPTURE_LENGTH + 1);
  const longPlan = resolveQuickTodoQuery(`todo ${longText}`, KEYWORDS, 'todos');
  assert.equal(longPlan.isScoped, true);
  assert.equal(longPlan.captureText, '');
  assert.equal(longPlan.captureTooLong, true);
  assert.equal(longPlan.searchTerm, longText);
});

test('toTaskSourceNote, badges, and details handle to_do alias and priority badges cleanly', () => {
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
    key: 'projects/release:3',
    noteId: 'projects/release',
    noteTitle: 'Release Checklist',
    noteUri: 'note://projects/release',
    noteRevision: 'r1',
    noteUpdatedAt: 100,
    noteStatus: 'in-progress',
    notePriority: 'p1',
    noteTags: ['ship', 'q4'],
    isToday: false,
    checkboxOffset: 3,
    lineIndex: 0,
    rawLine: '- [ ] Tag release',
    depth: 0,
    checked: false,
    text: 'Tag release',
  };
  assert.equal(todoCheckboxDetail(checkboxTask), 'Release Checklist · #ship #q4');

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
});
