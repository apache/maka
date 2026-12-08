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
  conflictsWithBuiltinSlashCommand,
  deletePromptTemplate,
  isValidPromptTemplateName,
  matchPromptTemplates,
  normalizePromptTemplateName,
  parsePromptTemplates,
  PROMPT_TEMPLATE_NAME_MAX_LENGTH,
  promptTemplateDetail,
  promptTemplateDisplayTitle,
  promptTemplateEdit,
  promptTemplatePreview,
  serializePromptTemplates,
  upsertPromptTemplate,
  validatePromptTemplateDraft,
} from '../app/promptTemplatesCore.ts';
import { completionToken } from '../../../../plugins/agent/composer/ui/composerCompletionSyntax.ts';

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

test('normalizePromptTemplateName and isValidPromptTemplateName enforce concise safe slugs', () => {
  assert.equal(normalizePromptTemplateName('  /Review-PR  '), 'review-pr');
  assert.equal(normalizePromptTemplateName('///Translate_ZH.v2'), 'translate_zh.v2');

  assert.equal(isValidPromptTemplateName('review'), true);
  assert.equal(isValidPromptTemplateName('translate-zh'), true);
  assert.equal(isValidPromptTemplateName('a.b_c-1'), true);
  assert.equal(isValidPromptTemplateName('a'.repeat(PROMPT_TEMPLATE_NAME_MAX_LENGTH)), true);

  assert.equal(isValidPromptTemplateName(''), false);
  assert.equal(isValidPromptTemplateName('-leading-dash'), false);
  assert.equal(isValidPromptTemplateName('.leading-dot'), false);
  assert.equal(isValidPromptTemplateName('_leading-underscore'), false);
  assert.equal(isValidPromptTemplateName('has space'), false);
  assert.equal(isValidPromptTemplateName('skill:review'), false);
  assert.equal(isValidPromptTemplateName('中文'), false);
  assert.equal(isValidPromptTemplateName('a'.repeat(PROMPT_TEMPLATE_NAME_MAX_LENGTH + 1)), false);
});

test('validatePromptTemplateDraft rejects duplicate slugs and warns on built-in slash commands', () => {
  const existing = [
    makeTemplate({ id: 'tpl-1', name: 'review' }),
    makeTemplate({ id: 'tpl-2', name: 'translate-zh' }),
  ];

  const dupCreate = validatePromptTemplateDraft(
    { name: '/REVIEW', title: 'Another', content: 'Check code' },
    existing,
  );
  assert.equal(dupCreate.valid, false);
  assert.equal(dupCreate.nameIssue, 'duplicate');
  assert.equal(dupCreate.conflictsWithCommand, false);

  const selfEdit = validatePromptTemplateDraft(
    { name: 'review', title: 'Updated', content: 'Updated prompt' },
    existing,
    'tpl-1',
  );
  assert.equal(selfEdit.valid, true);
  assert.equal(selfEdit.nameIssue, null);

  const renameCollision = validatePromptTemplateDraft(
    { name: 'translate-zh', title: 'Updated', content: 'Updated prompt' },
    existing,
    'tpl-1',
  );
  assert.equal(renameCollision.valid, false);
  assert.equal(renameCollision.nameIssue, 'duplicate');

  const builtinConflict = validatePromptTemplateDraft(
    { name: '/compact', title: 'Summarize', content: 'Summarize into bullets.' },
    existing,
  );
  assert.equal(builtinConflict.valid, true);
  assert.equal(builtinConflict.nameIssue, null);
  assert.equal(builtinConflict.conflictsWithCommand, true);
  assert.equal(conflictsWithBuiltinSlashCommand('new'), true);
  assert.equal(conflictsWithBuiltinSlashCommand('skill'), true);
  assert.equal(conflictsWithBuiltinSlashCommand('custom-prompt'), false);

  const blankContent = validatePromptTemplateDraft(
    { name: 'summarize', title: '', content: '   \n\t  ' },
    existing,
  );
  assert.equal(blankContent.valid, false);
  assert.equal(blankContent.contentEmpty, true);
});

test('matchPromptTemplates ranks exact slug > slug prefix > title prefix > substrings > recency', () => {
  const templates = [
    makeTemplate({
      id: 'content-hit',
      name: 'notes',
      title: 'Daily notes',
      content: 'Use rev checklist for verification.',
      updatedAt: 5000,
    }),
    makeTemplate({
      id: 'title-sub',
      name: 'audit',
      title: 'PR review guide',
      content: 'Audit security.',
      updatedAt: 4000,
    }),
    makeTemplate({
      id: 'slug-sub',
      name: 'pre-rev-check',
      title: 'Checks',
      content: 'Run tests.',
      updatedAt: 3000,
    }),
    makeTemplate({
      id: 'title-prefix',
      name: 'qa',
      title: 'Review checklist',
      content: 'Verify behavior.',
      updatedAt: 2000,
    }),
    makeTemplate({
      id: 'slug-prefix-old',
      name: 'review-docs',
      title: 'Docs',
      content: 'Check docs.',
      updatedAt: 1000,
    }),
    makeTemplate({
      id: 'slug-prefix-new',
      name: 'review-pr',
      title: 'PR',
      content: 'Check PR.',
      updatedAt: 2500,
    }),
    makeTemplate({
      id: 'exact',
      name: 'rev',
      title: 'Short',
      content: 'Quick review.',
      updatedAt: 500,
    }),
  ];

  assert.deepEqual(
    matchPromptTemplates(templates, '/REV').map((item) => item.id),
    [
      'exact',
      'slug-prefix-new',
      'slug-prefix-old',
      'title-prefix',
      'slug-sub',
      'title-sub',
      'content-hit',
    ],
  );

  assert.deepEqual(
    matchPromptTemplates(templates, '').map((item) => item.name),
    ['audit', 'notes', 'pre-rev-check', 'qa', 'rev', 'review-docs', 'review-pr'],
  );

  const zh = [
    makeTemplate({
      id: 'zh',
      name: 'translate-zh',
      title: '中译英润色',
      content: '请将以下内容翻译为地道英文：\n',
    }),
  ];
  assert.deepEqual(
    matchPromptTemplates(zh, '润色').map((item) => item.id),
    ['zh'],
  );
  assert.deepEqual(
    matchPromptTemplates(zh, '地道英文').map((item) => item.id),
    ['zh'],
  );
});

test('promptTemplateEdit computes exact UTF-16 ranges without disturbing surrounding text', () => {
  const apply = (text, edit) => text.slice(0, edit.start) + edit.text + text.slice(edit.end);

  const leadingText = '/rev';
  const leadingSelection = { start: 4, end: 4 };
  const leadingToken = completionToken(leadingText, leadingSelection);
  const leadingEdit = promptTemplateEdit(
    leadingText,
    leadingSelection,
    leadingToken,
    'Line 1\nLine 2',
  );
  assert.equal(apply(leadingText, leadingEdit), 'Line 1\nLine 2');

  const midText = '背景： /rev，请补充边界情况';
  const midSelection = { start: 8, end: 8 };
  const midToken = completionToken(midText, midSelection);
  assert.ok(midToken);
  const midEdit = promptTemplateEdit(midText, midSelection, midToken, '请审查以下改动');
  assert.equal(apply(midText, midEdit), '背景： 请审查以下改动，请补充边界情况');

  const caretMidTokenText = 'Before /review after';
  const caretMidSelection = { start: 10, end: 10 };
  const caretMidToken = completionToken(caretMidTokenText, caretMidSelection);
  const caretMidEdit = promptTemplateEdit(
    caretMidTokenText,
    caretMidSelection,
    caretMidToken,
    'CHECK',
  );
  assert.equal(apply(caretMidTokenText, caretMidEdit), 'Before CHECK after');

  const emojiText = '🔥 /rev end';
  const emojiSelection = { start: 7, end: 7 };
  const emojiToken = completionToken(emojiText, emojiSelection);
  const emojiEdit = promptTemplateEdit(emojiText, emojiSelection, emojiToken, 'DONE');
  assert.equal(apply(emojiText, emojiEdit), '🔥 DONE end');

  const explicitEdit = promptTemplateEdit('Hello world', { start: 6, end: 11 }, null, 'Maka');
  assert.equal(apply('Hello world', explicitEdit), 'Hello Maka');

  assert.throws(() => promptTemplateEdit('🔥 text', { start: 1, end: 1 }, null, 'bad'), RangeError);
  assert.throws(() => promptTemplateEdit('short', { start: 0, end: 99 }, null, 'bad'), RangeError);
});

test('parsePromptTemplates degrades safely on corrupted storage and deduplicates entries', () => {
  assert.deepEqual(parsePromptTemplates(null), []);
  assert.deepEqual(parsePromptTemplates(undefined), []);
  assert.deepEqual(parsePromptTemplates(''), []);
  assert.deepEqual(parsePromptTemplates('{broken json'), []);
  assert.deepEqual(parsePromptTemplates('"plain string"'), []);
  assert.deepEqual(parsePromptTemplates(JSON.stringify({ version: 1, templates: 'oops' })), []);

  const payload = JSON.stringify({
    version: 1,
    templates: [
      null,
      42,
      { id: '', name: 'missing-id', content: 'text' },
      { id: 'bad-slug', name: 'bad slug!', content: 'text' },
      { id: 'empty-body', name: 'valid', content: '   ' },
      { id: 'old', name: '/Review', title: 'Old', content: 'Old body', updatedAt: 100 },
      { id: 'new', name: 'review', title: '  New  ', content: 'New body', updatedAt: 200 },
      { id: 'keep', name: 'summary', content: 'Summarize.', updatedAt: -5 },
    ],
  });

  const parsed = parsePromptTemplates(payload);
  assert.deepEqual(parsed, [
    { id: 'new', name: 'review', title: 'New', content: 'New body', updatedAt: 200 },
    { id: 'keep', name: 'summary', title: '', content: 'Summarize.', updatedAt: 0 },
  ]);

  const roundTripped = parsePromptTemplates(serializePromptTemplates(parsed));
  assert.deepEqual(roundTripped, parsed);
});

test('upsertPromptTemplate, deletePromptTemplate, and display helpers maintain invariants', () => {
  const created = upsertPromptTemplate(
    [],
    { name: '/Review', title: '  Code review  ', content: 'Line 1\n\n  Line 2  ' },
    { now: 1234, createId: () => 'id-1' },
  );
  assert.equal(created.saved.id, 'id-1');
  assert.equal(created.saved.name, 'review');
  assert.equal(created.saved.title, 'Code review');
  assert.equal(created.saved.content, 'Line 1\n\n  Line 2  ');
  assert.equal(promptTemplateDisplayTitle(created.saved), 'Code review');
  assert.equal(promptTemplatePreview(created.saved.content), 'Line 1 Line 2');
  assert.equal(promptTemplateDetail(created.saved), 'Code review · Line 1 Line 2');

  const noTitle = makeTemplate({ name: 'brief', title: '', content: 'Keep it brief.' });
  assert.equal(promptTemplateDisplayTitle(noTitle), 'brief');
  assert.equal(promptTemplateDetail(noTitle), 'Keep it brief.');

  const edited = upsertPromptTemplate(
    created.templates,
    { name: 'review-v2', title: '', content: 'Updated' },
    { id: 'id-1', now: 2000 },
  );
  assert.equal(edited.templates.length, 1);
  assert.equal(edited.saved.id, 'id-1');
  assert.equal(edited.saved.name, 'review-v2');
  assert.equal(edited.saved.updatedAt, 2000);

  assert.throws(() =>
    upsertPromptTemplate(edited.templates, { name: 'review-v2', content: 'Dup' }),
  );

  const afterDelete = deletePromptTemplate(edited.templates, 'id-1');
  assert.deepEqual(afterDelete, []);
  assert.equal(edited.templates.length, 1);
});
