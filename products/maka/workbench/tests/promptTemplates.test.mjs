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
  matchSlashCommands,
  mergeLeadingSlashMatches,
  normalizePromptTemplateName,
  parsePromptTemplates,
  PROMPT_TEMPLATE_NAME_MAX_LENGTH,
  PROMPT_TEMPLATE_PREVIEW_MAX_LENGTH,
  PROMPT_TEMPLATES_STORAGE_KEY,
  promptTemplateDetail,
  promptTemplateDisplayTitle,
  promptTemplateEdit,
  promptTemplatePreview,
  serializePromptTemplates,
  upsertPromptTemplate,
  validatePromptTemplateDraft,
} from '../app/promptTemplatesCore.ts';
import {
  createPromptTemplatesOwner,
  sharedPromptTemplatesOwner,
} from '../app/promptTemplatesStore.ts';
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

test('promptTemplatePreview bounds long content safely without splitting UTF-16 surrogates', () => {
  const longText = `First line\n\n${'word '.repeat(200)}deep-keyword-at-end`;
  const preview = promptTemplatePreview(longText);
  assert.ok(preview.length <= PROMPT_TEMPLATE_PREVIEW_MAX_LENGTH);
  assert.ok(preview.endsWith('…'));
  assert.equal(/\s{2,}/.test(preview), false);

  // Trailing whitespace past the maxLength window must not trigger a false ellipsis.
  assert.equal(promptTemplatePreview(`short${' '.repeat(300)}`, 10), 'short');
  assert.equal(promptTemplatePreview('   \n\t  '), '');

  // Surrogate pair right on the truncation boundary must never leave a dangling high surrogate.
  const emojiPreview = promptTemplatePreview('hi 🔥🔥 extra', 5);
  assert.equal(emojiPreview, 'hi…');
  for (let i = 0; i < emojiPreview.length; i += 1) {
    const code = emojiPreview.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = emojiPreview.charCodeAt(i + 1);
      assert.ok(next >= 0xdc00 && next <= 0xdfff, 'unpaired high surrogate');
    }
  }

  // Search still matches text beyond the truncated preview.
  const longTemplate = makeTemplate({
    id: 'long',
    name: 'checklist',
    title: '',
    content: longText,
  });
  assert.equal(matchPromptTemplates([longTemplate], 'deep-keyword-at-end').length, 1);
});

test('mergeLeadingSlashMatches prioritizes exact/prefix templates over fuzzy command descriptions', () => {
  const commands = [
    { trigger: 'compact', title: 'Compact', detail: 'Summarize context for the next request' },
    { trigger: 'stop', title: 'Stop', detail: 'Cancel the current run' },
    { trigger: 'find', title: 'Search conversations', detail: 'Find a conversation' },
    { trigger: 'settings', title: 'Settings', detail: 'Configure API keys and preferences' },
    { trigger: 'new', title: 'New conversation', detail: 'Start a fresh thread' },
    { trigger: 'workspace', title: 'Workspace', detail: 'Change working folder' },
  ];
  const templates = [
    makeTemplate({
      id: 't-sum',
      name: 'summarize',
      title: 'Summarize',
      content: 'Summarize this.',
    }),
    makeTemplate({
      id: 't-can',
      name: 'cancel',
      title: 'Cancel note',
      content: 'Draft cancellation.',
    }),
    makeTemplate({ id: 't-sea', name: 'search', title: 'Search query', content: 'Search logs.' }),
    makeTemplate({ id: 't-api', name: 'api', title: 'API review', content: 'Review API surface.' }),
    makeTemplate({ id: 't-ctx', name: 'context', title: 'Context', content: 'Gather context.' }),
    makeTemplate({ id: 't-fre', name: 'fresh', title: 'Fresh start', content: 'Start over.' }),
    makeTemplate({
      id: 't-fol',
      name: 'folder',
      title: 'Folder audit',
      content: 'Inspect folder.',
    }),
    makeTemplate({
      id: 't-cmp',
      name: 'compact',
      title: 'Custom compact',
      content: 'Short bullets.',
    }),
    makeTemplate({
      id: 't-cpr',
      name: 'compare',
      title: 'Compare branch',
      content: 'Compare diff.',
    }),
  ];

  // Exact template slugs beat fuzzy command title/detail matches.
  for (const slug of ['summarize', 'cancel', 'search', 'api', 'context', 'fresh', 'folder']) {
    const merged = mergeLeadingSlashMatches(commands, templates, slug);
    assert.equal(merged[0]?.kind, 'template', `expected template first for /${slug}`);
    assert.equal(merged[0]?.template.name, slug);
  }

  // Template slug prefix (/sum -> /summarize) beats built-in detail match (/compact).
  const sumMerged = mergeLeadingSlashMatches(commands, templates, 'sum');
  assert.equal(sumMerged[0]?.kind, 'template');
  assert.equal(sumMerged[0]?.template.name, 'summarize');
  assert.equal(
    sumMerged.some((item) => item.kind === 'command' && item.command.trigger === 'compact'),
    true,
  );

  // Built-in command still wins exact conflict (/compact) and equal prefix tier (/comp).
  const exactConflict = mergeLeadingSlashMatches(commands, templates, 'compact');
  assert.equal(exactConflict[0]?.kind, 'command');
  assert.equal(exactConflict[0]?.command.trigger, 'compact');
  assert.equal(exactConflict[1]?.kind, 'template');
  assert.equal(exactConflict[1]?.template.name, 'compact');

  const prefixTie = mergeLeadingSlashMatches(commands, templates, 'comp');
  assert.equal(prefixTie[0]?.kind, 'command');
  assert.equal(prefixTie[0]?.command.trigger, 'compact');
  assert.equal(prefixTie[1]?.kind, 'template');
  assert.equal(prefixTie[1]?.template.name, 'compact');
  assert.equal(prefixTie[2]?.kind, 'template');
  assert.equal(prefixTie[2]?.template.name, 'compare');

  // Empty query keeps built-in commands first, followed by templates.
  const emptyMerged = mergeLeadingSlashMatches(commands, templates, '');
  assert.equal(emptyMerged[0]?.kind, 'command');
  assert.equal(emptyMerged[0]?.command.trigger, 'compact');
  assert.equal(emptyMerged[commands.length]?.kind, 'template');

  // matchSlashCommands also orders trigger matches ahead of detail matches.
  const cmdMatches = matchSlashCommands(commands, 'find');
  assert.equal(cmdMatches[0]?.trigger, 'find');
});

test('completionToken ignores URLs, inline slashes, and filesystem paths', () => {
  for (const [text, caret] of [
    ['http://example.com', 18],
    ['http://example.com', 10],
    ['https://example.com/review', 26],
    ['a/b', 3],
    ['Check a/review here', 14],
    ['/usr/local/bin', 14],
    ['/usr/local/bin', 4],
    ['Inspect /usr/local/bin', 22],
  ]) {
    assert.equal(
      completionToken(text, { start: caret, end: caret }),
      null,
      `expected null token for ${JSON.stringify(text)} at ${caret}`,
    );
  }

  const validMid = completionToken('Check /review now', { start: 10, end: 10 });
  assert.deepEqual(validMid, {
    kind: 'slash',
    start: 6,
    end: 13,
    query: 'rev',
    leading: false,
  });
});

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('createPromptTemplatesOwner merges concurrent mutations during hydration and waits in whenIdle', async () => {
  const existing = [
    makeTemplate({ id: 'old-keep', name: 'keep', content: 'Keep me.' }),
    makeTemplate({ id: 'old-drop', name: 'drop', content: 'Drop me.' }),
  ];
  const getGate = deferred();
  const writes = [];
  const storage = {
    getItem: () => getGate.promise,
    setItem: async (_key, value) => {
      writes.push(parsePromptTemplates(value));
    },
  };

  const owner = createPromptTemplatesOwner({ storage });
  assert.equal(owner.status(), 'idle');
  const initPromise = owner.initialize();
  assert.equal(owner.status(), 'loading');

  let idleSettled = false;
  const idlePromise = owner.whenIdle().then(() => {
    idleSettled = true;
  });
  await Promise.resolve();
  assert.equal(idleSettled, false);

  const savePromise = owner.save({ name: 'added', title: 'Added', content: 'New body.' });
  const removePromise = owner.remove('old-drop');

  getGate.resolve(serializePromptTemplates(existing));
  assert.equal(await initPromise, true);
  const saveResult = await savePromise;
  const removeResult = await removePromise;
  await idlePromise;

  assert.equal(idleSettled, true);
  assert.equal(saveResult.ok, true);
  assert.equal(removeResult.ok, true);
  assert.equal(owner.status(), 'ready');
  assert.deepEqual(
    owner.templates().map((item) => item.name),
    ['added', 'keep'],
  );
  assert.equal(writes.length, 1);
  assert.deepEqual(
    writes[0].map((item) => item.name),
    ['added', 'keep'],
  );
});

test('createPromptTemplatesOwner hydrates before persisting when save is called prior to initialize', async () => {
  const existing = [makeTemplate({ id: 'disk-1', name: 'disk', content: 'From disk.' })];
  const writes = [];
  let reads = 0;
  const storage = {
    getItem: async () => {
      reads += 1;
      return serializePromptTemplates(existing);
    },
    setItem: async (_key, value) => {
      writes.push(parsePromptTemplates(value));
    },
  };

  const owner = createPromptTemplatesOwner({ storage });
  const result = await owner.save({ name: 'added', content: 'Added before init.' });
  assert.equal(result.ok, true);
  assert.equal(reads, 1);
  assert.equal(owner.status(), 'ready');
  assert.deepEqual(
    owner.templates().map((item) => item.name),
    ['added', 'disk'],
  );
  assert.deepEqual(
    writes.at(-1).map((item) => item.name),
    ['added', 'disk'],
  );
});

test('createPromptTemplatesOwner recovers from transient load failure without overwriting stored data', async () => {
  const stored = [makeTemplate({ id: 'disk-1', name: 'existing', content: 'Do not wipe me.' })];
  let failReads = 2;
  const writes = [];
  const storage = {
    getItem: async () => {
      if (failReads > 0) {
        failReads -= 1;
        throw new Error('transient read error');
      }
      return serializePromptTemplates(stored);
    },
    setItem: async (_key, value) => {
      writes.push(parsePromptTemplates(value));
    },
  };

  const owner = createPromptTemplatesOwner({ storage });
  assert.equal(await owner.initialize(), false);
  assert.equal(owner.status(), 'failed');
  assert.equal(owner.failure()?.operation, 'load');

  // While storage still fails to read, save must NOT overwrite the storage key.
  const blockedSave = await owner.save({ name: 'new-one', content: 'Should not clobber.' });
  assert.equal(blockedSave.ok, false);
  assert.equal(writes.length, 0);
  assert.deepEqual(owner.templates(), []);
  assert.equal(owner.status(), 'failed');

  // Once storage recovers, retrying initialize restores existing templates, and save merges cleanly.
  assert.equal(await owner.initialize(), true);
  assert.equal(owner.status(), 'ready');
  assert.equal(owner.failure(), null);
  assert.deepEqual(
    owner.templates().map((item) => item.name),
    ['existing'],
  );

  const okSave = await owner.save({ name: 'second', content: 'Preserves existing.' });
  assert.equal(okSave.ok, true);
  assert.equal(writes.length, 1);
  assert.deepEqual(
    writes[0].map((item) => item.name),
    ['existing', 'second'],
  );
});

test('createPromptTemplatesOwner surfaces save failure, rolls back memory, and coalesces serial writes', async () => {
  let failNextWrite = true;
  let activeWrites = 0;
  let maxConcurrentWrites = 0;
  const gates = [];
  const writtenSnapshots = [];
  const storage = {
    getItem: async () =>
      serializePromptTemplates([makeTemplate({ id: 'base', name: 'base', content: 'Base.' })]),
    setItem: async (_key, value) => {
      activeWrites += 1;
      maxConcurrentWrites = Math.max(maxConcurrentWrites, activeWrites);
      try {
        if (failNextWrite) {
          failNextWrite = false;
          throw new Error('QuotaExceededError');
        }
        const gate = deferred();
        gates.push(gate);
        await gate.promise;
        writtenSnapshots.push(parsePromptTemplates(value));
      } finally {
        activeWrites -= 1;
      }
    },
  };

  const owner = createPromptTemplatesOwner({ storage });
  assert.equal(await owner.initialize(), true);

  // Failed save rolls back optimistic update and exposes failure.
  const failed = await owner.save({ name: 'huge', content: 'Too big.' });
  assert.equal(failed.ok, false);
  assert.equal(owner.failure()?.operation, 'save');
  assert.deepEqual(
    owner.templates().map((item) => item.name),
    ['base'],
  );

  // First write enters setItem; two additional writes while in flight coalesce into one follow-up write.
  const p1 = owner.save({ name: 'one', content: '1' });
  await Promise.resolve();
  assert.equal(gates.length, 1);

  const p2 = owner.save({ name: 'two', content: '2' });
  const p3 = owner.save({ name: 'three', content: '3' });

  gates[0].resolve();
  await p1;
  assert.equal(gates.length, 2);
  gates[1].resolve();
  const [r2, r3] = await Promise.all([p2, p3]);

  assert.equal(r2.ok, true);
  assert.equal(r3.ok, true);
  assert.equal(owner.failure(), null);
  assert.equal(maxConcurrentWrites, 1);
  assert.equal(writtenSnapshots.length, 2);
  assert.deepEqual(
    writtenSnapshots[1].map((item) => item.name),
    ['base', 'one', 'three', 'two'],
  );
});

test('sharedPromptTemplatesOwner reuses a single owner per global host via Symbol.for', () => {
  const host = {};
  const storage = {
    getItem: async () => null,
    setItem: async () => {},
  };
  const first = sharedPromptTemplatesOwner(host, { storage });
  const second = sharedPromptTemplatesOwner(host, { storage });
  assert.equal(first, second);
  assert.equal(host[Symbol.for(PROMPT_TEMPLATES_STORAGE_KEY)], first);
});
