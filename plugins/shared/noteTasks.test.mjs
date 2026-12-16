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

import { updateFrontmatterStatus } from './noteFrontmatter.ts';
import {
  buildDualTaskGroups,
  countOpenTasks,
  createNoteTaskIndex,
  markNoteDoneWithCas,
  parseMarkdownTasks,
  toggleTaskInMarkdown,
  toggleTaskWithCas,
} from './noteTasks.ts';

test('parseMarkdownTasks skips frontmatter, fenced blocks, list-nested fences, and 4-space indented code blocks', () => {
  const md = [
    '---',
    'title: Example',
    'notes: |',
    '  - [ ] Fake frontmatter task',
    'status: todo',
    '---',
    '',
    '# Plan',
    '- [ ] Real open task',
    '  * [x] Indented star done',
    '  + [X] Nested plus uppercase done',
    '- [ ]   ',
    '```markdown',
    '- [ ] Inside triple backtick fence',
    '```',
    '~~~',
    '- [ ] Inside tilde fence',
    '~~~',
    '````md',
    '```',
    '- [ ] Still inside 4-backtick fence',
    '````',
    '',
    'Paragraph before indented code block:',
    '',
    '    - [ ] 4-space indented code block',
    '',
    '- Parent list item',
    '',
    '  ```md',
    '  - [ ] Fenced code inside list item',
    '  ```',
    '',
    '  - [ ] Real child task in list',
    '',
    '> - [ ] Blockquote task',
    '- [ ] Final task',
  ].join('\n');

  const tasks = parseMarkdownTasks(md);
  assert.deepEqual(
    tasks.map((t) => ({ checked: t.checked, depth: t.depth, text: t.text })),
    [
      { checked: false, depth: 0, text: 'Real open task' },
      { checked: true, depth: 1, text: 'Indented star done' },
      { checked: true, depth: 1, text: 'Nested plus uppercase done' },
      { checked: false, depth: 1, text: 'Real child task in list' },
      { checked: false, depth: 0, text: 'Blockquote task' },
      { checked: false, depth: 0, text: 'Final task' },
    ],
  );
});

test('parseMarkdownTasks handles YAML ... closing delimiter and unclosed leading --- safely', () => {
  const withDots = '---\nstatus: todo\n- [ ] Not a task\n...\n- [ ] Real task\n';
  const tasksDots = parseMarkdownTasks(withDots);
  assert.equal(tasksDots.length, 1);
  assert.equal(tasksDots[0].text, 'Real task');

  const unclosedHr = '---\n- [ ] Task below horizontal rule\n';
  const tasksHr = parseMarkdownTasks(unclosedHr);
  assert.equal(tasksHr.length, 1);
  assert.equal(tasksHr[0].text, 'Task below horizontal rule');
});

test('toggleTaskInMarkdown preserves isolated CR, CRLF, BOM, blockquote prefix, indentation, and marker verbatim', () => {
  const isolatedCr = 'keep me\rMore\n- [ ] Real\n';
  const crTasks = parseMarkdownTasks(isolatedCr);
  assert.equal(crTasks.length, 1);
  const crRes = toggleTaskInMarkdown(isolatedCr, crTasks[0], true);
  assert.equal(crRes.ok, true);
  assert.equal(crRes.changed, true);
  assert.equal(crRes.content, 'keep me\rMore\n- [x] Real\n');

  const quoted = '> - [ ] Quoted item\n';
  const qTasks = parseMarkdownTasks(quoted);
  const qRes = toggleTaskInMarkdown(quoted, qTasks[0], true);
  assert.equal(qRes.ok, true);
  assert.equal(qRes.content, '> - [x] Quoted item\n');

  const crlfBom = [
    '\uFEFF---',
    'status: todo',
    '---',
    '  * [ ]  Keep   spacing',
    '  + [X] Uncheck me',
    '- [ ] Untouched',
  ].join('\r\n');
  const parsed = parseMarkdownTasks(crlfBom);
  const res1 = toggleTaskInMarkdown(crlfBom, parsed[0], true);
  assert.equal(res1.ok, true);
  assert.equal(
    res1.content,
    [
      '\uFEFF---',
      'status: todo',
      '---',
      '  * [x]  Keep   spacing',
      '  + [X] Uncheck me',
      '- [ ] Untouched',
    ].join('\r\n'),
  );

  const parsed2 = parseMarkdownTasks(res1.content);
  const res2 = toggleTaskInMarkdown(res1.content, parsed2[1], false);
  assert.equal(res2.ok, true);
  assert.ok(res2.content.includes('  + [ ] Uncheck me\r\n'));
});

test('toggleTaskInMarkdown enforces strict offset identity and [x]/[X] idempotency without blind relocation', () => {
  const original = '- [ ] Repeat\n- [ ] Repeat\n';
  const [first, second] = parseMarkdownTasks(original);

  // Exact offset on duplicate toggles only that exact entry.
  const exactSecond = toggleTaskInMarkdown(original, second, true);
  assert.equal(exactSecond.ok, true);
  assert.equal(exactSecond.content, '- [ ] Repeat\n- [x] Repeat\n');

  // If lines shifted above, stale offset must fail instead of blindly toggling another matching line.
  const shifted = '# Added header\n- [ ] Repeat\n- [ ] Repeat\n';
  assert.deepEqual(toggleTaskInMarkdown(shifted, first, true), { ok: false, reason: 'not_found' });

  // Uppercase [X] at exact offset is idempotent for nextChecked: true.
  const upper = '- [X] Already done\n';
  const [upperTask] = parseMarkdownTasks(upper);
  const upperRes = toggleTaskInMarkdown(
    upper,
    { checkboxOffset: upperTask.checkboxOffset, rawLine: '- [ ] Already done' },
    true,
  );
  assert.equal(upperRes.ok, true);
  assert.equal(upperRes.changed, false);
  assert.equal(upperRes.content, upper);
});

test('toggleTaskWithCas rejects stale expectedRevision and server conflicts without blind cross-line retry', async () => {
  const docV1 = {
    id: 'daily/2026-12-15',
    title: '2026-12-15',
    uri: 'note://daily/2026-12-15',
    content: '# 2026-12-15\n\n- [ ] Write tests\n',
    revision: 'rev-1',
    updatedAt: 100,
  };
  const [task] = parseMarkdownTasks(docV1.content);

  // 1. Happy path passes expectedRevision directly.
  let editedRevision = null;
  const okRes = await toggleTaskWithCas(
    {
      async read() {
        return docV1;
      },
      async edit(input) {
        editedRevision = input.expectedRevision;
        return { kind: 'updated', note: { ...docV1, content: input.content, revision: 'rev-2' } };
      },
    },
    docV1.id,
    'rev-1',
    { checkboxOffset: task.checkboxOffset, rawLine: task.rawLine },
    true,
  );
  assert.equal(okRes.ok, true);
  assert.equal(editedRevision, 'rev-1');
  assert.equal(okRes.note.content, '# 2026-12-15\n\n- [x] Write tests\n');

  // 2. Stale revision observed on read rejects immediately without issuing edit.
  let staleEditCalls = 0;
  const staleRes = await toggleTaskWithCas(
    {
      async read() {
        return { ...docV1, revision: 'rev-2' };
      },
      async edit() {
        staleEditCalls += 1;
        throw new Error('must not edit stale revision');
      },
    },
    docV1.id,
    'rev-1',
    { checkboxOffset: task.checkboxOffset, rawLine: task.rawLine },
    true,
  );
  assert.equal(staleEditCalls, 0);
  assert.equal(staleRes.ok, false);
  assert.equal(staleRes.reason, 'conflict');

  // 3. Server conflict returns conflict immediately (no blind cross-line retry).
  let conflictEditCalls = 0;
  const conflictRes = await toggleTaskWithCas(
    {
      async read() {
        return docV1;
      },
      async edit() {
        conflictEditCalls += 1;
        return {
          kind: 'conflict',
          current: {
            ...docV1,
            content: '# 2026-12-15\n\nIntro\n\n- [ ] Write tests\n',
            revision: 'rev-2',
          },
        };
      },
    },
    docV1.id,
    'rev-1',
    { checkboxOffset: task.checkboxOffset, rawLine: task.rawLine },
    true,
  );
  assert.equal(conflictEditCalls, 1);
  assert.equal(conflictRes.ok, false);
  assert.equal(conflictRes.reason, 'conflict');
});

test('markNoteDoneWithCas preserves YAML comments, enforces CAS, and refuses to overwrite archived notes', async () => {
  const crlfDoc =
    '\uFEFF---\r\ntitle: Launch\r\nstatus: in-progress # active\r\ntags: [release]\r\n---\r\n# Launch\r\n';
  assert.equal(
    updateFrontmatterStatus(crlfDoc, 'done'),
    '\uFEFF---\r\ntitle: Launch\r\nstatus: done # active\r\ntags: [release]\r\n---\r\n# Launch\r\n',
  );

  const emptyWithComment = '---\nstatus:\n  # keep this note\ntitle: Keep\n---\n# Body\n';
  assert.equal(
    updateFrontmatterStatus(emptyWithComment, 'done'),
    '---\nstatus: done\n  # keep this note\ntitle: Keep\n---\n# Body\n',
  );

  const multilineQuoted =
    '---\nstatus: "in\n  progress" # keep trailing\ntitle: Multi\n---\n# Body\n';
  assert.equal(
    updateFrontmatterStatus(multilineQuoted, 'done'),
    '---\nstatus: done # keep trailing\ntitle: Multi\n---\n# Body\n',
  );

  const unclosedQuote =
    '---\nstatus: "in-progress\n  # untouched comment\ntitle: Safe\n---\n# Body\n';
  assert.equal(
    updateFrontmatterStatus(unclosedQuote, 'done'),
    '---\nstatus: done\n  # untouched comment\ntitle: Safe\n---\n# Body\n',
  );

  // Archived note must NOT be overwritten to done.
  let archivedEdits = 0;
  const archivedRes = await markNoteDoneWithCas(
    {
      async read() {
        return {
          id: 'launch',
          title: 'Launch',
          uri: 'note://launch',
          content: '---\nstatus: archived\n---\n# Launch\n',
          revision: 'r2',
          updatedAt: 20,
        };
      },
      async edit() {
        archivedEdits += 1;
        throw new Error('must not overwrite archived note');
      },
    },
    'launch',
    'r1',
  );
  assert.equal(archivedEdits, 0);
  assert.equal(archivedRes.ok, false);
  assert.equal(archivedRes.reason, 'status_changed');

  // Matching revision & open status succeeds cleanly.
  const okRes = await markNoteDoneWithCas(
    {
      async read() {
        return {
          id: 'launch',
          title: 'Launch',
          uri: 'note://launch',
          content: '---\nstatus: todo\n---\n# Launch\n',
          revision: 'r1',
          updatedAt: 10,
        };
      },
      async edit(input) {
        assert.equal(input.expectedRevision, 'r1');
        return {
          kind: 'updated',
          note: {
            id: 'launch',
            title: 'Launch',
            uri: 'note://launch',
            content: input.content,
            revision: 'r2',
            updatedAt: 20,
          },
        };
      },
    },
    'launch',
    'r1',
  );
  assert.equal(okRes.ok, true);
  assert.equal(okRes.note.content, '---\nstatus: done\n---\n# Launch\n');
});

test('buildDualTaskGroups and countOpenTasks group dual sources and recognize to_do alias', () => {
  const notes = [
    {
      id: 'daily/2026-12-15',
      title: '2026-12-15',
      uri: 'note://daily/2026-12-15',
      tags: ['daily'],
      revision: 'r1',
      updatedAt: 500,
    },
    {
      id: 'projects/alpha',
      title: 'Alpha Launch',
      uri: 'note://projects/alpha',
      status: 'in-progress',
      priority: 'p0',
      tags: ['work', 'release'],
      revision: 'r2',
      updatedAt: 300,
    },
    {
      id: 'projects/snake',
      title: 'Snake Status',
      uri: 'note://projects/snake',
      status: 'to_do',
      priority: 'p2',
      tags: ['work'],
      revision: 'r3',
      updatedAt: 400,
    },
    {
      id: 'archive/old',
      title: 'Old Note',
      uri: 'note://archive/old',
      status: 'done',
      tags: ['work'],
      revision: 'r4',
      updatedAt: 200,
    },
  ];

  const taskMap = new Map([
    [
      'daily/2026-12-15',
      parseMarkdownTasks('# 2026-12-15\n- [ ] Morning standup\n- [x] Drink coffee\n'),
    ],
    ['projects/alpha', parseMarkdownTasks('- [ ] Cut release branch\n')],
  ]);

  const openGroups = buildDualTaskGroups(notes, taskMap, { completion: 'open' }, '2026-12-15');
  assert.deepEqual(
    openGroups.todayTasks.map((t) => t.text),
    ['Morning standup'],
  );
  assert.deepEqual(
    openGroups.otherTasks.map((t) => t.text),
    ['Cut release branch'],
  );
  assert.deepEqual(
    openGroups.taskNotes.map((n) => [n.noteId, n.status]),
    [
      ['projects/alpha', 'in-progress'],
      ['projects/snake', 'todo'],
    ],
  );
  assert.equal(openGroups.totalOpenCount, 4);
  assert.equal(countOpenTasks(notes, taskMap), 4);
});

test('createNoteTaskIndex respects bounded concurrency, AbortSignal, error reporting, and per-note epochs', async () => {
  const index = createNoteTaskIndex();
  const docs = new Map();
  for (let i = 0; i < 8; i += 1) {
    docs.set(`n-${i}`, { id: `n-${i}`, revision: 'rev-1', content: `- [ ] Task ${i}\n` });
  }

  let active = 0;
  let peak = 0;
  const readNote = async (id) => {
    active += 1;
    peak = Math.max(peak, active);
    await new Promise((resolve) => setTimeout(resolve, 4));
    active -= 1;
    if (id === 'n-2') throw new Error('disk_io_error');
    return docs.get(id) ?? null;
  };

  const summaries = [...docs.values()].map(({ id, revision }) => ({ id, revision }));
  const first = await index.syncNotes(summaries, readNote, { concurrency: 3 });
  assert.ok(peak <= 3);
  assert.equal(first.failedCount, 1);
  assert.match(String(first.error), /disk_io_error/);
  assert.equal(first.fetchedCount, 7);

  // AbortSignal stops pending reads cleanly without flagging failures.
  const controller = new AbortController();
  controller.abort();
  const aborted = await index.syncNotes(
    [{ id: 'n-new', revision: 'rev-1' }],
    async () => {
      throw new Error('must not be called when already aborted');
    },
    { signal: controller.signal },
  );
  assert.equal(aborted.aborted, true);
  assert.equal(aborted.failedCount, 0);

  // Stale slow read discarded per note without aborting unrelated dirty scans.
  const iso = createNoteTaskIndex();
  let releaseSlow;
  const slowStarted = new Promise((r) => {
    releaseSlow = r;
  });
  let finishSlow;
  const slowGate = new Promise((r) => {
    finishSlow = r;
  });
  const syncP = iso.syncNotes(
    [
      { id: 'slow', revision: 'r1' },
      { id: 'fast', revision: 'r1' },
    ],
    async (id) => {
      if (id === 'slow') {
        releaseSlow();
        await slowGate;
        return { revision: 'r1', content: '- [ ] Old\n' };
      }
      return { revision: 'r1', content: '- [ ] Fast\n' };
    },
    { concurrency: 1 },
  );
  await slowStarted;
  iso.updateFromContent('slow', 'r2', '- [x] Old\n');
  iso.invalidate(['unrelated']);
  finishSlow();
  await syncP;
  assert.equal(iso.get('slow')?.revision, 'r2');
  assert.equal(iso.get('slow')?.tasks[0]?.checked, true);
  assert.equal(iso.get('fast')?.tasks[0]?.text, 'Fast');
});
