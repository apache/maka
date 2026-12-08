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
import { DEFAULT_VISIBLE_WORKER_PILLS, shownWorkers } from '../app/botWorkerStatus.ts';
import {
  botPinnedPromptTemplates,
  collectReservedSlashTriggers,
  createPendingTemplateInsert,
  deletePromptTemplate,
  dispatchPinnedPromptTemplate,
  hasBotStatusPills,
  insertPromptTemplateDraft,
  insertPromptTemplateEdit,
  isPromptTemplatePinned,
  isValidPromptTemplateName,
  matchPendingTemplateInsert,
  matchPromptTemplates,
  matchSlashCommands,
  normalizePromptTemplateName,
  pinnedPromptTemplates,
  promptTemplateDetail,
  promptTemplateEdit,
  promptTemplatePillLabel,
  promptTemplatePinAction,
  promptTemplatePreview,
  resolvePromptTemplatePinAction,
  resolveSlashCompletionItems,
  upsertPromptTemplate,
  validatePromptTemplateDraft,
} from '../app/promptTemplatesCore.ts';

function makeTemplate(overrides = {}) {
  return {
    id: 'tpl-1',
    name: 'review',
    title: 'Code review',
    content: 'Review the diff carefully.\nList concrete risks first.',
    updatedAt: 1000,
    ...overrides,
  };
}

test('normalizePromptTemplateName and isValidPromptTemplateName accept valid slugs without a 48-char cap', () => {
  assert.equal(normalizePromptTemplateName('  /Review-PR  '), 'review-pr');
  assert.equal(normalizePromptTemplateName('///Translate_ZH.v2'), 'translate_zh.v2');

  assert.equal(isValidPromptTemplateName('review'), true);
  assert.equal(isValidPromptTemplateName('translate-zh'), true);
  assert.equal(isValidPromptTemplateName('a.b_c-1'), true);
  assert.equal(isValidPromptTemplateName('a'.repeat(80)), true);

  assert.equal(isValidPromptTemplateName(''), false);
  assert.equal(isValidPromptTemplateName('-leading-dash'), false);
  assert.equal(isValidPromptTemplateName('.leading-dot'), false);
  assert.equal(isValidPromptTemplateName('_leading-underscore'), false);
  assert.equal(isValidPromptTemplateName('has space'), false);
  assert.equal(isValidPromptTemplateName('skill:review'), false);
  assert.equal(isValidPromptTemplateName('中文'), false);
});

test('validatePromptTemplateDraft blocks dynamically collected built-in commands, duplicates, and blank content', () => {
  const reserved = collectReservedSlashTriggers([
    'compact',
    '/New',
    null,
    undefined,
    'reset-scale',
  ]);
  const existing = [
    makeTemplate({ id: 'tpl-1', name: 'review' }),
    makeTemplate({ id: 'tpl-2', name: 'translate-zh' }),
  ];

  const reservedConflict = validatePromptTemplateDraft(
    { name: '/COMPACT', title: 'Summarize', content: 'Summarize into bullets.' },
    existing,
    null,
    reserved,
  );
  assert.equal(reservedConflict.valid, false);
  assert.equal(reservedConflict.nameIssue, 'reserved');

  const dupCreate = validatePromptTemplateDraft(
    { name: '/REVIEW', title: 'Another', content: 'Check code' },
    existing,
    null,
    reserved,
  );
  assert.equal(dupCreate.valid, false);
  assert.equal(dupCreate.nameIssue, 'duplicate');

  const selfEdit = validatePromptTemplateDraft(
    { name: 'review', title: 'Updated', content: 'Updated prompt' },
    existing,
    'tpl-1',
    reserved,
  );
  assert.equal(selfEdit.valid, true);
  assert.equal(selfEdit.nameIssue, null);

  const blankContent = validatePromptTemplateDraft(
    { name: 'summarize', title: '', content: '   \n\t  ' },
    existing,
    null,
    reserved,
  );
  assert.equal(blankContent.valid, false);
  assert.equal(blankContent.contentEmpty, true);
});

test('upsertPromptTemplate and deletePromptTemplate enforce invariants and preserve raw content', () => {
  const reserved = collectReservedSlashTriggers(['compact']);
  assert.throws(
    () =>
      upsertPromptTemplate(
        [],
        { name: 'compact', content: 'Collide with command' },
        { reservedTriggers: reserved },
      ),
    /Reserved command name/,
  );

  const first = upsertPromptTemplate(
    [],
    {
      name: '/Translate-ZH',
      title: '  Translate to Chinese  ',
      content: '  Preserve indentation\nSecond line\n',
    },
    { now: 100, createId: () => 'id-1', reservedTriggers: reserved },
  );
  const second = upsertPromptTemplate(
    first.templates,
    { name: 'alpha', title: '', content: 'Start with tests.' },
    { now: 200, createId: () => 'id-2', reservedTriggers: reserved },
  );

  assert.deepEqual(
    second.templates.map((item) => item.name),
    ['alpha', 'translate-zh'],
  );
  assert.equal(second.templates[1].title, 'Translate to Chinese');
  assert.equal(second.templates[1].content, '  Preserve indentation\nSecond line\n');

  const afterDelete = deletePromptTemplate(second.templates, 'id-1');
  assert.deepEqual(
    afterDelete.map((item) => item.id),
    ['id-2'],
  );
});

test('promptTemplatePreview and promptTemplateDetail normalize whitespace and preserve surrogate pairs', () => {
  assert.equal(
    promptTemplatePreview('  First line\n\n\tSecond   line  '),
    'First line Second line',
  );

  const emoji = '😀';
  const preview = promptTemplatePreview(`a${emoji}bc`, 4);
  assert.equal(preview, `a${emoji}…`);
  assert.equal(preview.isWellFormed(), true);
  const splitSafe = promptTemplatePreview(`a${emoji}bc`, 3);
  assert.equal(splitSafe, 'a…');
  assert.equal(splitSafe.isWellFormed(), true);

  assert.equal(
    promptTemplateDetail(
      makeTemplate({ name: 'review', title: 'Code review', content: 'Check PR.' }),
    ),
    'Code review · Check PR.',
  );
  assert.equal(
    promptTemplateDetail(makeTemplate({ name: 'review', title: 'review', content: 'Check PR.' })),
    'Check PR.',
  );
});

test('ComposerCompletion slash resolution ranks leading vs mid-message matches accurately', () => {
  const commands = [
    { trigger: 'compact', title: 'Compact', detail: 'Summarize context for the next request' },
    { trigger: 'settings', title: 'Settings', detail: 'Configure API keys and preferences' },
    { trigger: 'new', title: 'New conversation', detail: 'Start a fresh thread' },
  ];
  const templates = [
    makeTemplate({
      id: '1',
      name: 'summary',
      title: 'Summary',
      content: 'Summarize diff.',
      updatedAt: 100,
    }),
    makeTemplate({
      id: '2',
      name: 'sum-pr',
      title: 'PR summary',
      content: 'Summarize PR.',
      updatedAt: 200,
    }),
    makeTemplate({
      id: '3',
      name: 'notes',
      title: 'Notes',
      content: 'Keep notes brief.',
      updatedAt: 50,
    }),
  ];

  const leadingEmpty = resolveSlashCompletionItems(commands, templates, '', true);
  assert.deepEqual(
    leadingEmpty.map((item) =>
      item.kind === 'command' ? `cmd:${item.command.trigger}` : `tpl:${item.template.name}`,
    ),
    ['cmd:compact', 'cmd:settings', 'cmd:new', 'tpl:notes', 'tpl:sum-pr', 'tpl:summary'],
  );

  const leadingTemplateWins = resolveSlashCompletionItems(commands, templates, 'sum', true);
  assert.deepEqual(
    leadingTemplateWins.map((item) =>
      item.kind === 'command' ? `cmd:${item.command.trigger}` : `tpl:${item.template.name}`,
    ),
    ['tpl:sum-pr', 'tpl:summary', 'cmd:compact'],
  );

  const leadingTie = resolveSlashCompletionItems(
    [{ trigger: 'new', title: 'New conversation' }],
    [makeTemplate({ id: '3', name: 'notes', title: 'Notes', content: 'Keep notes brief.' })],
    'n',
    true,
  );
  assert.deepEqual(
    leadingTie.map((item) =>
      item.kind === 'command' ? `cmd:${item.command.trigger}` : `tpl:${item.template.name}`,
    ),
    ['cmd:new', 'tpl:notes'],
  );

  const midMessage = resolveSlashCompletionItems(commands, templates, 'n', false);
  assert.deepEqual(
    midMessage.map((item) =>
      item.kind === 'template' ? item.template.name : item.command.trigger,
    ),
    ['notes'],
  );

  assert.deepEqual(
    matchSlashCommands(commands, 'set').map((item) => item.trigger),
    ['settings'],
  );
  assert.deepEqual(
    matchPromptTemplates(templates, 'summary').map((item) => item.name),
    ['summary', 'sum-pr'],
  );
});

test('promptTemplateEdit validates UTF-16 boundaries via composerCompletionSyntax and replaces cleanly', () => {
  const tokenEdit = promptTemplateEdit(
    'Please /rev carefully',
    { start: 11, end: 11 },
    { start: 7, end: 11 },
    'review the diff',
  );
  assert.deepEqual(tokenEdit, { start: 7, end: 11, text: 'review the diff' });

  const emoji = '😀';
  assert.throws(() => promptTemplateEdit(emoji, { start: 1, end: 1 }, null, 'x'), RangeError);
  assert.throws(() => promptTemplateEdit('hi', { start: 0, end: 5 }, null, 'x'), RangeError);
});

test('ComposerCompletion pendingInsert suppresses re-opening when inserted prompt ends with a / or @ token', () => {
  const ownerA = { id: 'session-a' };
  const ownerB = { id: 'session-b' };
  const editorA = { id: 'editor-a' };

  const { edit, pending } = createPendingTemplateInsert({
    owner: ownerA,
    editor: editorA,
    text: 'Check /rev',
    selection: { start: 10, end: 10 },
    token: { start: 6, end: 10 },
    content: 'Use @README.md and /followup',
  });
  assert.deepEqual(edit, {
    start: 6,
    end: 10,
    text: 'Use @README.md and /followup',
  });
  assert.equal(pending.afterText, 'Check Use @README.md and /followup');
  assert.deepEqual(pending.afterSelection, { start: 34, end: 34 });

  assert.equal(
    matchPendingTemplateInsert(pending, {
      owner: ownerA,
      editor: editorA,
      text: pending.afterText,
      selection: pending.beforeSelection,
    }),
    'transit',
  );
  assert.equal(
    matchPendingTemplateInsert(pending, {
      owner: ownerA,
      editor: editorA,
      text: pending.beforeText,
      selection: pending.afterSelection,
    }),
    'transit',
  );

  assert.equal(
    matchPendingTemplateInsert(pending, {
      owner: ownerA,
      editor: editorA,
      text: pending.afterText,
      selection: pending.afterSelection,
    }),
    'settled',
  );

  assert.equal(
    matchPendingTemplateInsert(pending, {
      owner: ownerA,
      editor: editorA,
      text: `${pending.afterText}x`,
      selection: { start: 35, end: 35 },
    }),
    'none',
  );
  assert.equal(
    matchPendingTemplateInsert(pending, {
      owner: ownerB,
      editor: editorA,
      text: pending.afterText,
      selection: pending.afterSelection,
    }),
    'none',
  );
});

test('upsertPromptTemplate normalizes pinned and pinAction canonically and preserves legacy defaults', () => {
  const legacy = makeTemplate({ id: 'legacy-1', name: 'legacy' });
  assert.equal(isPromptTemplatePinned(legacy), false);
  assert.equal(promptTemplatePinAction(legacy), 'send');

  const unpinned = upsertPromptTemplate(
    [],
    {
      name: 'notes',
      title: 'Notes',
      content: 'Summarize notes.',
      pinned: false,
      pinAction: 'insert',
    },
    { createId: () => 'id-1', now: 10 },
  );
  assert.equal('pinned' in unpinned.saved, false);
  assert.equal('pinAction' in unpinned.saved, false);

  const pinnedSend = upsertPromptTemplate(
    unpinned.templates,
    {
      name: 'morning',
      title: 'Morning brief',
      content: 'Give me today’s summary.',
      pinned: true,
      pinAction: 'send',
    },
    { createId: () => 'id-2', now: 20 },
  );
  assert.equal(pinnedSend.saved.pinned, true);
  assert.equal('pinAction' in pinnedSend.saved, false);
  assert.equal(promptTemplatePinAction(pinnedSend.saved), 'send');

  const pinnedInsert = upsertPromptTemplate(
    pinnedSend.templates,
    {
      name: 'review',
      title: 'Code review',
      content: 'Review the diff carefully.',
      pinned: true,
      pinAction: 'insert',
    },
    { createId: () => 'id-3', now: 30 },
  );
  assert.equal(pinnedInsert.saved.pinned, true);
  assert.equal(pinnedInsert.saved.pinAction, 'insert');

  // Unpinning strips both pinned and pinAction.
  const unpinnedAgain = upsertPromptTemplate(
    pinnedInsert.templates,
    {
      name: 'review',
      title: 'Code review',
      content: 'Review the diff carefully.',
      pinned: false,
      pinAction: 'insert',
    },
    { id: 'id-3', now: 40 },
  );
  assert.equal('pinned' in unpinnedAgain.saved, false);
  assert.equal('pinAction' in unpinnedAgain.saved, false);
});

test('pinnedPromptTemplates and botPinnedPromptTemplates enforce sorting, Bot-only visibility, persistence without workers, and worker collapse independence', () => {
  const templates = [
    makeTemplate({ id: 't-z', name: 'zeta', title: 'Zeta', pinned: true }),
    makeTemplate({ id: 't-u', name: 'unpinned', title: 'Hidden', pinned: false }),
    makeTemplate({ id: 't-a', name: 'alpha', title: '', pinned: true, pinAction: 'insert' }),
    makeTemplate({ id: 't-l', name: 'legacy', title: 'Legacy' }),
  ];

  const sorted = pinnedPromptTemplates(templates);
  assert.deepEqual(
    sorted.map((item) => item.name),
    ['alpha', 'zeta'],
  );
  assert.equal(promptTemplatePillLabel(sorted[0]), '/alpha');
  assert.equal(promptTemplatePillLabel(sorted[1]), 'Zeta');

  // Visible only in the Bot session.
  assert.deepEqual(
    botPinnedPromptTemplates({
      selectedSessionId: 'bot-1',
      botSessionId: 'bot-1',
      templates,
    }).map((item) => item.name),
    ['alpha', 'zeta'],
  );
  assert.deepEqual(
    botPinnedPromptTemplates({
      selectedSessionId: 'session-normal',
      botSessionId: 'bot-1',
      templates,
    }),
    [],
  );
  assert.deepEqual(
    botPinnedPromptTemplates({
      selectedSessionId: null,
      botSessionId: 'bot-1',
      templates,
    }),
    [],
  );
  assert.deepEqual(
    botPinnedPromptTemplates({
      selectedSessionId: 'bot-1',
      botSessionId: null,
      templates,
    }),
    [],
  );

  // Pill bar stays visible when pinned templates exist even with zero workers; hidden when both empty.
  assert.equal(hasBotStatusPills(sorted, []), true);
  assert.equal(hasBotStatusPills([], [{ id: 'w-1' }]), true);
  assert.equal(hasBotStatusPills(sorted, [{ id: 'w-1' }]), true);
  assert.equal(hasBotStatusPills([], []), false);

  // Pinned templates do not consume the 6-worker collapse budget.
  const workers = Array.from({ length: DEFAULT_VISIBLE_WORKER_PILLS + 3 }, (_, index) => ({
    id: `worker-${index + 1}`,
    title: `Task ${index + 1}`,
    activity: 'working',
  }));
  assert.equal(sorted.length, 2);
  assert.equal(shownWorkers(workers, false).length, DEFAULT_VISIBLE_WORKER_PILLS);
  assert.equal(shownWorkers(workers, true).length, workers.length);
});

test('dispatchPinnedPromptTemplate handles send/insert, Alt/Shift modifier inversion, and sendBlock protection', () => {
  const sendTpl = makeTemplate({
    id: 't-send',
    name: 'daily',
    content: 'Daily summary',
    pinned: true,
  });
  const insertTpl = makeTemplate({
    id: 't-insert',
    name: 'pr',
    content: 'Review this PR:',
    pinned: true,
    pinAction: 'insert',
  });

  assert.equal(resolvePromptTemplatePinAction(sendTpl), 'send');
  assert.equal(resolvePromptTemplatePinAction(sendTpl, { alt: true }), 'insert');
  assert.equal(resolvePromptTemplatePinAction(sendTpl, { shift: true }), 'insert');
  assert.equal(resolvePromptTemplatePinAction(insertTpl), 'insert');
  assert.equal(resolvePromptTemplatePinAction(insertTpl, { alt: true }), 'send');
  assert.equal(resolvePromptTemplatePinAction(insertTpl, { shift: true }), 'send');

  const sent = [];
  const inserted = [];
  let blockedCount = 0;

  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: sendTpl,
      canSend: true,
      canInsert: true,
      onSend: (text) => sent.push(text),
      onInsert: (text) => inserted.push(text),
      onSendBlocked: () => {
        blockedCount += 1;
      },
    }),
    { kind: 'sent' },
  );
  assert.deepEqual(sent, ['Daily summary']);

  // Alt-clicking a send pill inverts it to insert.
  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: sendTpl,
      modifiers: { alt: true },
      canSend: true,
      canInsert: true,
      onSend: (text) => sent.push(text),
      onInsert: (text) => inserted.push(text),
    }),
    { kind: 'inserted' },
  );
  assert.deepEqual(inserted, ['Daily summary']);

  // Shift-clicking an insert pill inverts it to send.
  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: insertTpl,
      modifiers: { shift: true },
      canSend: true,
      canInsert: true,
      onSend: (text) => sent.push(text),
      onInsert: (text) => inserted.push(text),
    }),
    { kind: 'sent' },
  );
  assert.deepEqual(sent, ['Daily summary', 'Review this PR:']);

  // When sendBlock() is active (canSend: false), send is blocked and notifies instead of silently swallowing.
  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: sendTpl,
      canSend: false,
      canInsert: true,
      onSend: (text) => sent.push(text),
      onInsert: (text) => inserted.push(text),
      onSendBlocked: () => {
        blockedCount += 1;
      },
    }),
    { kind: 'blocked', action: 'send' },
  );
  assert.equal(blockedCount, 1);
  assert.deepEqual(sent, ['Daily summary', 'Review this PR:']);

  // Inverted insert -> send is also blocked when canSend is false, while normal insert still works.
  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: insertTpl,
      modifiers: { alt: true },
      canSend: false,
      canInsert: true,
      onSend: (text) => sent.push(text),
      onInsert: (text) => inserted.push(text),
      onSendBlocked: () => {
        blockedCount += 1;
      },
    }),
    { kind: 'blocked', action: 'send' },
  );
  assert.equal(blockedCount, 2);

  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: insertTpl,
      canSend: false,
      canInsert: true,
      onSend: (text) => sent.push(text),
      onInsert: (text) => inserted.push(text),
    }),
    { kind: 'inserted' },
  );
  assert.deepEqual(inserted, ['Daily summary', 'Review this PR:']);

  // Non-editable session blocks insertion.
  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: insertTpl,
      canSend: false,
      canInsert: false,
      onSend: (text) => sent.push(text),
      onInsert: (text) => inserted.push(text),
    }),
    { kind: 'blocked', action: 'insert' },
  );
});

test('insertPromptTemplateDraft and insertPromptTemplateEdit preserve existing user draft cleanly', () => {
  assert.equal(insertPromptTemplateDraft('', 'Review carefully.'), 'Review carefully.');
  assert.equal(
    insertPromptTemplateDraft('Context: PR #12', 'Review carefully.'),
    'Context: PR #12\nReview carefully.',
  );
  assert.equal(
    insertPromptTemplateDraft('Context: ', 'Review carefully.'),
    'Context: Review carefully.',
  );
  assert.equal(
    insertPromptTemplateDraft('Context:\n', 'Review carefully.'),
    'Context:\nReview carefully.',
  );

  assert.deepEqual(insertPromptTemplateEdit('', { start: 0, end: 0 }, 'Review carefully.'), {
    start: 0,
    end: 0,
    text: 'Review carefully.',
  });
  assert.deepEqual(
    insertPromptTemplateEdit('Draft text', { start: 10, end: 10 }, 'Review carefully.'),
    {
      start: 10,
      end: 10,
      text: '\nReview carefully.',
    },
  );
  assert.deepEqual(insertPromptTemplateEdit('Replace me here', { start: 8, end: 10 }, 'this'), {
    start: 8,
    end: 10,
    text: 'this',
  });
});
