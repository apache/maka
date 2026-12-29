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
import { lookRadius, PILL, presetLooks } from '../app/look.ts';
import {
  PINNED_PROMPT_DESKTOP_RADIUS,
  PINNED_PROMPT_TERMINAL_RADIUS,
  collectReservedSlashTriggers,
  createPendingTemplateInsert,
  deletePromptTemplate,
  dispatchPinnedPromptTemplate,
  insertPromptTemplateDraft,
  insertPromptTemplateEdit,
  isValidPromptTemplateName,
  matchPendingTemplateInsert,
  matchPromptTemplates,
  promptHistorySearch,
  matchSlashCommands,
  normalizePromptTemplateName,
  pinnedPromptCornerRadius,
  pinnedPromptPillState,
  pinnedPromptTemplates,
  promptTemplateDetail,
  promptTemplateEdit,
  promptTemplatePillLabel,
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

  for (const [start, end, expected] of [
    [0, 0, 'x\n'],
    [1, 1, '\nx\n'],
    [2, 2, '\nx'],
    [0, 1, 'x'],
  ]) {
    assert.deepEqual(promptTemplateEdit('ab', { start, end }, null, 'x'), {
      start,
      end,
      text: expected,
    });
  }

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

test('upsertPromptTemplate persists pinAction canonically and preserves legacy unpinned templates', () => {
  const legacy = makeTemplate({ id: 'legacy-1', name: 'legacy' });
  assert.equal(legacy.pinAction, undefined);
  assert.deepEqual(pinnedPromptTemplates([legacy]), []);

  const unpinned = upsertPromptTemplate(
    [],
    {
      name: 'notes',
      title: 'Notes',
      content: 'Summarize notes.',
    },
    { createId: () => 'id-1', now: 10 },
  );
  assert.equal('pinAction' in unpinned.saved, false);

  const pinnedSend = upsertPromptTemplate(
    unpinned.templates,
    {
      name: 'morning',
      title: 'Morning brief',
      content: 'Give me today’s summary.',
      pinAction: 'send',
    },
    { createId: () => 'id-2', now: 20 },
  );
  assert.equal(pinnedSend.saved.pinAction, 'send');

  const pinnedInsert = upsertPromptTemplate(
    pinnedSend.templates,
    {
      name: 'review',
      title: 'Code review',
      content: 'Review the diff carefully.',
      pinAction: 'insert',
    },
    { createId: () => 'id-3', now: 30 },
  );
  assert.equal(pinnedInsert.saved.pinAction, 'insert');

  const unpinnedAgain = upsertPromptTemplate(
    pinnedInsert.templates,
    {
      name: 'review',
      title: 'Code review',
      content: 'Review the diff carefully.',
      pinAction: null,
    },
    { id: 'id-3', now: 40 },
  );
  assert.equal('pinAction' in unpinnedAgain.saved, false);
});

test('pinnedPromptTemplates sorts pinned items and formats pill labels', () => {
  const templates = [
    makeTemplate({ id: 't-z', name: 'zeta', title: 'Zeta', pinAction: 'send' }),
    makeTemplate({ id: 't-u', name: 'unpinned', title: 'Hidden', pinAction: null }),
    makeTemplate({ id: 't-a', name: 'alpha', title: '', pinAction: 'insert' }),
    makeTemplate({ id: 't-l', name: 'legacy', title: 'Legacy' }),
  ];

  const sorted = pinnedPromptTemplates(templates);
  assert.deepEqual(
    sorted.map((item) => item.name),
    ['alpha', 'zeta'],
  );
  assert.equal(promptTemplatePillLabel(sorted[0]), '/alpha');
  assert.equal(promptTemplatePillLabel(sorted[1]), 'Zeta');

  assert.equal(sorted.length, 2);
});

test('dispatchPinnedPromptTemplate handles send/insert, Alt/Shift modifier inversion, sendBlock protection, and reported failures', () => {
  const sendTpl = makeTemplate({
    id: 't-send',
    name: 'daily',
    content: 'Daily summary',
    pinAction: 'send',
  });
  const insertTpl = makeTemplate({
    id: 't-insert',
    name: 'pr',
    content: 'Review this PR:',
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

  // Sender-reported failure suppresses a second toast, while unreported blocked triggers onSendBlocked.
  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: sendTpl,
      canSend: true,
      canInsert: true,
      onSend: () => 'reported',
      onInsert: () => {},
      onSendBlocked: () => {
        blockedCount += 1;
      },
    }),
    { kind: 'blocked', action: 'send' },
  );
  assert.equal(blockedCount, 2);

  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: sendTpl,
      canSend: true,
      canInsert: true,
      onSend: () => 'blocked',
      onInsert: () => {},
      onSendBlocked: () => {
        blockedCount += 1;
      },
    }),
    { kind: 'blocked', action: 'send' },
  );
  assert.equal(blockedCount, 3);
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

  // Trailing separator prevents gluing when caret is at draft start or before non-whitespace text.
  const atStart = insertPromptTemplateEdit('Existing draft', { start: 0, end: 0 }, 'Review PR:');
  assert.deepEqual(atStart, {
    start: 0,
    end: 0,
    text: 'Review PR:\n',
  });
  assert.equal(
    'Existing draft'.slice(0, atStart.start) + atStart.text + 'Existing draft'.slice(atStart.end),
    'Review PR:\nExisting draft',
  );
  assert.equal(atStart.start + atStart.text.length, 'Review PR:\n'.length);

  const inMiddle = insertPromptTemplateEdit('BeforeAfter', { start: 6, end: 6 }, 'Review PR:');
  assert.deepEqual(inMiddle, {
    start: 6,
    end: 6,
    text: '\nReview PR:\n',
  });
  assert.equal(
    'BeforeAfter'.slice(0, inMiddle.start) + inMiddle.text + 'BeforeAfter'.slice(inMiddle.end),
    'Before\nReview PR:\nAfter',
  );

  // Whitespace after caret or at end of template does not double-insert a newline.
  assert.deepEqual(insertPromptTemplateEdit(' Existing', { start: 0, end: 0 }, 'Review PR:'), {
    start: 0,
    end: 0,
    text: 'Review PR:',
  });
  assert.deepEqual(insertPromptTemplateEdit('\nExisting', { start: 0, end: 0 }, 'Review PR:'), {
    start: 0,
    end: 0,
    text: 'Review PR:',
  });
  assert.deepEqual(insertPromptTemplateEdit('Existing', { start: 0, end: 0 }, 'Review PR: '), {
    start: 0,
    end: 0,
    text: 'Review PR: ',
  });
  assert.deepEqual(insertPromptTemplateEdit('Existing', { start: 0, end: 0 }, 'Review PR:\n'), {
    start: 0,
    end: 0,
    text: 'Review PR:\n',
  });

  // Empty template content is a no-op without stray separators.
  assert.equal(insertPromptTemplateDraft('Existing', ''), 'Existing');
  assert.deepEqual(insertPromptTemplateEdit('Existing', { start: 0, end: 0 }, ''), {
    start: 0,
    end: 0,
    text: '',
  });
});

test('pinnedPromptPillState reflects sendBlock for send and insert pills and hides hints when disabled', () => {
  const sendTpl = makeTemplate({
    id: 't-send',
    name: 'daily',
    content: 'Daily summary',
    pinAction: 'send',
  });
  const insertTpl = makeTemplate({
    id: 't-insert',
    name: 'pr',
    content: 'Review this PR:',
    pinAction: 'insert',
  });

  // Under sendBlock (canSend: false, canInsert: true), send pill is NOT disabled; it enters muted sendBlocked state.
  const blockedSendState = pinnedPromptPillState({
    template: sendTpl,
    canSend: false,
    canInsert: true,
    sendBlockMessage: 'Saving message… New typing is kept.',
  });
  assert.deepEqual(blockedSendState, {
    defaultAction: 'send',
    disabled: false,
    sendBlocked: true,
    blockMessage: 'Saving message… New typing is kept.',
    actionHint: 'alt_insert',
  });

  // Because the pill stays enabled, normal click fires onSendBlocked and Alt/Shift click still inserts.
  const inserted = [];
  let blockedCalls = 0;
  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: sendTpl,
      canSend: false,
      canInsert: !blockedSendState.disabled,
      onSend: () => 'sent',
      onInsert: (text) => inserted.push(text),
      onSendBlocked: () => {
        blockedCalls += 1;
      },
    }),
    { kind: 'blocked', action: 'send' },
  );
  assert.equal(blockedCalls, 1);

  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: sendTpl,
      modifiers: { alt: true },
      canSend: false,
      canInsert: !blockedSendState.disabled,
      onSend: () => 'sent',
      onInsert: (text) => inserted.push(text),
      onSendBlocked: () => {
        blockedCalls += 1;
      },
    }),
    { kind: 'inserted' },
  );
  assert.deepEqual(
    dispatchPinnedPromptTemplate({
      template: sendTpl,
      modifiers: { shift: true },
      canSend: false,
      canInsert: !blockedSendState.disabled,
      onSend: () => 'sent',
      onInsert: (text) => inserted.push(text),
    }),
    { kind: 'inserted' },
  );
  assert.deepEqual(inserted, ['Daily summary', 'Daily summary']);

  // Insert-default pill stays clickable when !canSend, omits the Alt/Shift-send hint, and surfaces blockMessage.
  assert.deepEqual(
    pinnedPromptPillState({
      template: insertTpl,
      canSend: false,
      canInsert: true,
      sendBlockMessage: 'Saving message… New typing is kept.',
    }),
    {
      defaultAction: 'insert',
      disabled: false,
      sendBlocked: false,
      blockMessage: 'Saving message… New typing is kept.',
      actionHint: 'insert_only',
    },
  );
  assert.deepEqual(
    pinnedPromptPillState({
      template: insertTpl,
      canSend: false,
      canInsert: true,
      sendBlockMessage: null,
    }),
    {
      defaultAction: 'insert',
      disabled: false,
      sendBlocked: false,
      blockMessage: null,
      actionHint: 'insert_only',
    },
  );

  // When !canInsert (reloading or read-only archived Baka), pill is truly disabled and omits executable hints.
  assert.deepEqual(
    pinnedPromptPillState({
      template: sendTpl,
      canSend: false,
      canInsert: false,
      sendBlockMessage: null,
    }),
    {
      defaultAction: 'send',
      disabled: true,
      sendBlocked: false,
      blockMessage: null,
      actionHint: null,
    },
  );
  assert.deepEqual(
    pinnedPromptPillState({
      template: insertTpl,
      canSend: false,
      canInsert: false,
      sendBlockMessage: 'This conversation is archived.',
    }),
    {
      defaultAction: 'insert',
      disabled: true,
      sendBlocked: false,
      blockMessage: 'This conversation is archived.',
      actionHint: null,
    },
  );

  // Fully ready state shows standard hints with no block message.
  assert.deepEqual(
    pinnedPromptPillState({
      template: sendTpl,
      canSend: true,
      canInsert: true,
      sendBlockMessage: null,
    }),
    {
      defaultAction: 'send',
      disabled: false,
      sendBlocked: false,
      blockMessage: null,
      actionHint: 'send_or_insert',
    },
  );
  assert.deepEqual(
    pinnedPromptPillState({
      template: insertTpl,
      canSend: true,
      canInsert: true,
      sendBlockMessage: null,
    }),
    {
      defaultAction: 'insert',
      disabled: false,
      sendBlocked: false,
      blockMessage: null,
      actionHint: 'insert_or_send',
    },
  );
});

test('history search returns newest exact texts once and preserves their spelling and identity', () => {
  const prompts = ['Café', 'tea', 'line 1\nCAFE\u0301', 'tea', 'Café'];
  const search = promptHistorySearch(prompts);
  const all = search('');
  assert.deepEqual(
    all.map((row) => row.content),
    ['Café', 'tea', 'line 1\nCAFE\u0301'],
  );
  assert.deepEqual(search('  '), all);
  for (const query of ['café', ' CAFE\u0301 ']) {
    assert.deepEqual(search(query), [all[0], all[2]]);
  }
  assert.deepEqual(search('coffee'), []);
  assert.deepEqual(promptHistorySearch([])(''), []);
});

test('pinnedPromptCornerRadius softens desktop chips to 12 while preserving touch pill and terminal radii', () => {
  assert.equal(
    pinnedPromptCornerRadius({ terminal: false, touch: false, pillRadius: PILL }),
    PINNED_PROMPT_DESKTOP_RADIUS,
  );
  assert.equal(pinnedPromptCornerRadius({ terminal: false, touch: true, pillRadius: PILL }), PILL);
  assert.equal(
    pinnedPromptCornerRadius({ terminal: true, touch: false, pillRadius: PILL }),
    PINNED_PROMPT_TERMINAL_RADIUS,
  );
  assert.equal(
    pinnedPromptCornerRadius({ terminal: true, touch: true, pillRadius: PILL }),
    PINNED_PROMPT_TERMINAL_RADIUS,
  );

  const desktopBase = pinnedPromptCornerRadius({
    terminal: false,
    touch: false,
    pillRadius: PILL,
  });
  const touchBase = pinnedPromptCornerRadius({
    terminal: false,
    touch: true,
    pillRadius: PILL,
  });
  assert.equal(lookRadius(presetLooks.default, desktopBase), 12);
  for (const id of ['mono', 'morandi', 'contrast']) {
    const resolved = lookRadius(presetLooks[id], desktopBase);
    assert.ok(
      resolved > 0 && resolved < PILL,
      `${id} softens desktop chip below PILL (${resolved})`,
    );
    assert.equal(
      resolved,
      lookRadius(presetLooks[id], PINNED_PROMPT_DESKTOP_RADIUS),
      `${id} scales desktop chip from radius(12)`,
    );
    assert.equal(lookRadius(presetLooks[id], touchBase), PILL, `${id} keeps touch pill`);
  }
  for (const id of ['bauhaus', 'terminal']) {
    assert.equal(lookRadius(presetLooks[id], desktopBase), 0, `${id} keeps sharp corners`);
  }
});
