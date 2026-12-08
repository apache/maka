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
  collectReservedSlashTriggers,
  createPendingTemplateInsert,
  deletePromptTemplate,
  isValidPromptTemplateName,
  matchPendingTemplateInsert,
  matchPromptTemplates,
  matchSlashCommands,
  normalizePromptTemplateName,
  promptTemplateDetail,
  promptTemplateEdit,
  promptTemplatePreview,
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
