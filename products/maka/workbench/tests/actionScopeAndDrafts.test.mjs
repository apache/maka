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

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  canBulkClearFinishedAutomations,
  createEditorDraft,
  hasActiveAutomationSearch,
  automationDraftKey,
  parseAutomationDraftKey,
  parseStoredAutomationDraft,
  restorableAutomationDraft,
  shouldDiscardAutomationDraft,
  shouldResetClearFinishedConfirmation,
  validateAndBuildRoomInput,
} from '../app/automationsCore.ts';

test('Automations bulk clear-finished is disabled during active search and resets open confirmation', () => {
  assert.equal(hasActiveAutomationSearch(''), false);
  assert.equal(hasActiveAutomationSearch('   '), false);
  assert.equal(hasActiveAutomationSearch('backup'), true);

  assert.equal(
    canBulkClearFinishedAutomations({
      loading: false,
      pending: false,
      tab: 'finished',
      clearableFinished: 6,
      search: '',
    }),
    true,
  );
  assert.equal(
    canBulkClearFinishedAutomations({
      loading: false,
      pending: false,
      tab: 'finished',
      clearableFinished: 6,
      search: '   ',
    }),
    true,
  );
  // Active search keyword must prevent wiping hidden finished tasks outside the filtered list.
  assert.equal(
    canBulkClearFinishedAutomations({
      loading: false,
      pending: false,
      tab: 'finished',
      clearableFinished: 6,
      search: 'backup',
    }),
    false,
  );
  assert.equal(
    canBulkClearFinishedAutomations({
      loading: false,
      pending: false,
      tab: 'active',
      clearableFinished: 6,
      search: '',
    }),
    false,
  );

  // Typing a search query or changing session scope must invalidate an existing confirmation.
  assert.equal(
    shouldResetClearFinishedConfirmation({
      current: { sessionId: null },
      sessionId: null,
      loading: false,
      tab: 'finished',
      clearableFinished: 6,
      search: 'backup',
    }),
    true,
  );
  assert.equal(
    shouldResetClearFinishedConfirmation({
      current: { sessionId: 'sess-1' },
      sessionId: 'sess-2',
      loading: false,
      tab: 'finished',
      clearableFinished: 6,
      search: '',
    }),
    true,
  );
  assert.equal(
    shouldResetClearFinishedConfirmation({
      current: { sessionId: null },
      sessionId: null,
      loading: false,
      tab: 'finished',
      clearableFinished: 6,
      search: '',
    }),
    false,
  );
});

test('Automation editor drafts round-trip and only restore for the same target and revision', () => {
  const draft = createEditorDraft(null, 'sess-1', 'UTC', 1_800_000_000_000, 'create');
  const record = {
    rootId: 'root-1',
    mode: 'create',
    taskId: null,
    taskRevision: null,
    draft: { ...draft, title: 'Daily review', intentBody: 'Summarize changes' },
  };

  const parsed = parseStoredAutomationDraft(JSON.stringify(record));
  assert.equal(parsed?.draft.title, 'Daily review');
  assert.equal(
    restorableAutomationDraft(parsed, 'root-1', 'create', null, null)?.intentBody,
    'Summarize changes',
  );
  assert.equal(restorableAutomationDraft(parsed, 'root-2', 'create', null, null), null);
  assert.equal(restorableAutomationDraft(parsed, 'root-1', 'edit', null, null), null);

  const editRecord = { ...record, mode: 'edit', taskId: 'task-1', taskRevision: 4 };
  const editParsed = parseStoredAutomationDraft(JSON.stringify(editRecord));
  assert.equal(
    restorableAutomationDraft(editParsed, 'root-1', 'edit', 'task-1', 4)?.title,
    'Daily review',
  );
  assert.equal(restorableAutomationDraft(editParsed, 'root-1', 'edit', 'task-1', 5), null);
  assert.equal(parseStoredAutomationDraft('{broken'), null);
  assert.equal(parseStoredAutomationDraft(null), null);

  const keys = new Set([
    automationDraftKey('root-1', 'create', null),
    automationDraftKey('root-1', 'edit', 'task-1'),
    automationDraftKey('root-1', 'edit', 'task-2'),
    automationDraftKey('root-2', 'edit', 'task-1'),
  ]);
  assert.equal(keys.size, 4);
  assert.deepEqual(parseAutomationDraftKey(automationDraftKey('root-1', 'edit', 'task-1')), {
    rootId: 'root-1',
    mode: 'edit',
    taskId: 'task-1',
  });
  assert.equal(parseAutomationDraftKey('maka.automations.editorDraft.v2:not-json'), null);
  assert.equal(parseAutomationDraftKey('other'), null);

  assert.equal(shouldDiscardAutomationDraft(editParsed, 'root-1', 'edit', 'task-1', 4), true);
  assert.equal(shouldDiscardAutomationDraft(editParsed, 'root-1', 'edit', 'task-1', 5), true);
  assert.equal(shouldDiscardAutomationDraft(editParsed, 'root-1', 'edit', 'task-1', 3), false);
  assert.equal(shouldDiscardAutomationDraft(parsed, 'root-1', 'create', null, null), true);
  assert.equal(shouldDiscardAutomationDraft(null, 'root-1', 'edit', 'task-1', 4), false);
});

test('Room schedule input posts to the Room and derives inline mentions', () => {
  const now = Date.UTC(2026, 0, 1, 0, 0, 0);
  const draft = createEditorDraft(null, 'room-1', 'Asia/Shanghai', now, 'create');
  const checked = validateAndBuildRoomInput(
    {
      ...draft,
      intentBody: 'Standup [@Agent](maka://session/agent-1) ',
    },
    'room-1',
    null,
    now,
  );
  assert.equal(checked.errors.intentBody, undefined);
  assert.equal(checked.errors.sessionId, undefined);
  assert.ok(checked.input);
  assert.equal(checked.input.task.title, 'Standup @Agent');
  assert.deepEqual(checked.input.task.effect, {
    kind: 'room_message',
    roomId: 'room-1',
  });
  assert.equal(checked.input.timezone, 'Asia/Shanghai');
  assert.equal(checked.input.misfire, 'skip');
});

test('Room schedule input requires a non-empty message', () => {
  const now = Date.UTC(2026, 0, 1, 0, 0, 0);
  const draft = createEditorDraft(null, 'room-1', 'Asia/Shanghai', now, 'create');
  const checked = validateAndBuildRoomInput({ ...draft, intentBody: '   ' }, 'room-1', null, now);
  assert.equal(checked.input, null);
  assert.equal(checked.errors.intentBody, 'Scheduled message required');
});

test('Room schedule persists explicit mentions only and leaves inline mentions to Host dispatch', () => {
  const now = Date.UTC(2026, 0, 1, 0, 0, 0);
  const draft = createEditorDraft(null, 'room-1', 'Asia/Shanghai', now, 'create');
  const separate = validateAndBuildRoomInput(
    { ...draft, intentBody: 'Standup', mentions: ['agent-2'] },
    'room-1',
    null,
    now,
  );
  assert.deepEqual(separate.input?.task.effect, {
    kind: 'room_message',
    roomId: 'room-1',
    mentions: ['agent-2'],
  });
  assert.equal(separate.input?.task.intentBody, 'Standup');

  const quoted = validateAndBuildRoomInput(
    {
      ...draft,
      intentBody: 'Body\n> [@Agent](maka://session/agent-1)',
      mentions: ['agent-2'],
    },
    'room-1',
    null,
    now,
  );
  assert.deepEqual(quoted.input?.task.effect, {
    kind: 'room_message',
    roomId: 'room-1',
    mentions: ['agent-2'],
  });
  assert.equal(quoted.input?.task.intentBody, 'Body\n> [@Agent](maka://session/agent-1)');
});
