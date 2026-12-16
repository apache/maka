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
  createTasksSyncController,
  hasCheckboxCandidate,
  invalidateNoteTaskIfStale,
  parseMarkdownTasks,
  resolveFullTaskText,
  toggleNoteTaskStatusWithCas,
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

test('parseMarkdownTasks and toggleTaskInMarkdown support inline formatting, multiline, quoted multiline, tab, and oversized lines', async () => {
  const inlineCases = [
    ['- [ ] **bold**\n', '- [x] **bold**\n', '**bold**', false, 0],
    [
      '- [ ] [link](https://example.com)\n',
      '- [x] [link](https://example.com)\n',
      '[link](https://example.com)',
      false,
      0,
    ],
    ['- [ ] `code`\n', '- [x] `code`\n', '`code`', false, 0],
    ['- [ ] *italic*\n', '- [x] *italic*\n', '*italic*', false, 0],
    ['- [ ] ~~strike~~\n', '- [x] ~~strike~~\n', '~~strike~~', false, 0],
    [
      '- [ ] <https://example.com>\n',
      '- [x] <https://example.com>\n',
      '<https://example.com>',
      false,
      0,
    ],
    ['- [ ] ![alt](img.png)\n', '- [x] ![alt](img.png)\n', '![alt](img.png)', false, 0],
    ['- [ ]\n  ![alt](i.png)\n', '- [x]\n  ![alt](i.png)\n', 'alt', false, 0],
    ['- [ ]\n  ![](i.png)\n', '- [x]\n  ![](i.png)\n', 'i.png', false, 0],
    ['-\n  [ ] **bold**\n', '-\n  [x] **bold**\n', '**bold**', false, 1],
    ['> -\r\n>   [x] **quoted**\r\n', '> -\r\n>   [ ] **quoted**\r\n', '**quoted**', true, 1],
    ['- [x] **a** [ ] not a box\n', '- [ ] **a** [ ] not a box\n', '**a** [ ] not a box', true, 0],
  ];
  for (const [src, toggledExpected, textExpected, checkedExpected, lineExpected] of inlineCases) {
    const parsed = parseMarkdownTasks(src);
    assert.equal(parsed.length, 1, `expected 1 task for ${JSON.stringify(src)}`);
    assert.equal(parsed[0].checked, checkedExpected);
    assert.equal(parsed[0].text, textExpected);
    assert.equal(parsed[0].lineIndex, lineExpected);
    assert.equal(parsed[0].textTruncated, false);
    const toggled = toggleTaskInMarkdown(src, parsed[0], !checkedExpected);
    assert.equal(toggled.ok, true);
    assert.equal(toggled.content, toggledExpected);
  }

  const multiline = '-\n  [ ] task\n';
  const [mTask] = parseMarkdownTasks(multiline);
  assert.ok(mTask);
  assert.equal(mTask.checked, false);
  assert.equal(mTask.text, 'task');
  assert.equal(mTask.lineIndex, 1);
  const mToggled = toggleTaskInMarkdown(multiline, mTask, true);
  assert.equal(mToggled.ok, true);
  assert.equal(mToggled.content, '-\n  [x] task\n');

  const quotedMulti = '> -\r\n>   [x] quoted\r\n';
  const [qTask] = parseMarkdownTasks(quotedMulti);
  assert.ok(qTask);
  assert.equal(qTask.checked, true);
  assert.equal(qTask.text, 'quoted');
  assert.equal(qTask.lineIndex, 1);
  const qToggled = toggleTaskInMarkdown(quotedMulti, qTask, false);
  assert.equal(qToggled.ok, true);
  assert.equal(qToggled.content, '> -\r\n>   [ ] quoted\r\n');

  const tabTask = '- [\t] Tab\n';
  const [tTask] = parseMarkdownTasks(tabTask);
  assert.ok(tTask);
  assert.equal(tTask.checked, false);
  assert.equal(tTask.text, 'Tab');
  assert.equal(tTask.lineIndex, 0);
  const tToggled = toggleTaskInMarkdown(tabTask, tTask, true);
  assert.equal(tToggled.ok, true);
  assert.equal(tToggled.content, '- [x] Tab\n');

  // Oversized task line stays bounded in cache while on-demand resolveFullTaskText recovers exact untruncated text.
  const hugeBody = `${'A'.repeat(2390)}END_MARKER`;
  const hugeMd = `- [ ] ${hugeBody}\n`;
  const [hugeTask] = parseMarkdownTasks(hugeMd);
  assert.ok(hugeTask);
  assert.equal(hugeTask.textTruncated, true);
  assert.ok(hugeTask.text.length <= 512);
  assert.ok(hugeTask.rawLine.length <= 512);
  assert.equal(hugeTask.lineLength, `- [ ] ${hugeBody}`.length);
  const hugeToggled = toggleTaskInMarkdown(hugeMd, hugeTask, true);
  assert.equal(hugeToggled.ok, true);
  assert.equal(hugeToggled.content, `- [x] ${hugeBody}\n`);
  // Mutating the tail beyond 512 chars must still fail CAS verification.
  const mutatedTail = `- [ ] ${'A'.repeat(2390)}END_MARKEZ\n`;
  assert.deepEqual(toggleTaskInMarkdown(mutatedTail, hugeTask, true), {
    ok: false,
    reason: 'not_found',
  });

  // Short task resolves without issuing notes.read.
  let shortReads = 0;
  const shortResolved = await resolveFullTaskText(
    {
      async read() {
        shortReads += 1;
        return null;
      },
    },
    { ...tTask, noteId: 'daily/2026-12-15', noteRevision: 'r1' },
  );
  assert.equal(shortReads, 0);
  assert.deepEqual(shortResolved, { ok: true, text: 'Tab', rawLine: '- [\t] Tab' });

  // Truncated task fetches full text on demand and enforces CAS revision + full-line hash.
  const hugeResolved = await resolveFullTaskText(
    {
      async read() {
        return {
          id: 'daily/2026-12-15',
          title: '2026-12-15',
          uri: 'note://daily/2026-12-15',
          content: hugeMd,
          revision: 'r1',
          updatedAt: 1,
        };
      },
    },
    { ...hugeTask, noteId: 'daily/2026-12-15', noteRevision: 'r1' },
  );
  assert.equal(hugeResolved.ok, true);
  assert.equal(hugeResolved.text, hugeBody);
  assert.equal(hugeResolved.rawLine, `- [ ] ${hugeBody}`);

  const staleResolved = await resolveFullTaskText(
    {
      async read() {
        return {
          id: 'daily/2026-12-15',
          title: '2026-12-15',
          uri: 'note://daily/2026-12-15',
          content: hugeMd,
          revision: 'r2',
          updatedAt: 2,
        };
      },
    },
    { ...hugeTask, noteId: 'daily/2026-12-15', noteRevision: 'r1' },
  );
  assert.deepEqual(staleResolved, { ok: false, reason: 'conflict' });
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
  const [openTarget] = parseMarkdownTasks('- [ ] Already done\n');
  const upper = '- [X] Already done\n';
  const upperRes = toggleTaskInMarkdown(
    upper,
    {
      checkboxOffset: openTarget.checkboxOffset,
      lineLength: openTarget.lineLength,
      canonicalHash: openTarget.canonicalHash,
    },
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
  const target = {
    checkboxOffset: task.checkboxOffset,
    lineLength: task.lineLength,
    canonicalHash: task.canonicalHash,
  };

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
    target,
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
    target,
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
    target,
    true,
  );
  assert.equal(conflictEditCalls, 1);
  assert.equal(conflictRes.ok, false);
  assert.equal(conflictRes.reason, 'conflict');
});

test('toggleNoteTaskStatusWithCas preserves isolated CR & YAML comments, enforces CAS, supports done->todo, and protects archived', async () => {
  const isolatedCrFrontmatter = '---\nstatus: todo\ntags: [safe]\rtitle: Also\n---\nBody';
  assert.equal(
    updateFrontmatterStatus(isolatedCrFrontmatter, 'done'),
    '---\nstatus: done\ntags: [safe]\rtitle: Also\n---\nBody',
  );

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

  // Archived note must NOT be overwritten to done or reopened to todo.
  let archivedEdits = 0;
  const archivedClient = {
    async read() {
      return {
        id: 'launch',
        title: 'Launch',
        uri: 'note://launch',
        content: '---\nstatus: archived\n---\n# Launch\n',
        revision: 'r1',
        updatedAt: 20,
      };
    },
    async edit() {
      archivedEdits += 1;
      throw new Error('must not overwrite archived note');
    },
  };
  const archivedDoneRes = await toggleNoteTaskStatusWithCas(archivedClient, 'launch', 'r1', 'done');
  const archivedTodoRes = await toggleNoteTaskStatusWithCas(archivedClient, 'launch', 'r1', 'todo');
  assert.equal(archivedEdits, 0);
  assert.equal(archivedDoneRes.ok, false);
  assert.equal(archivedDoneRes.reason, 'status_changed');
  assert.equal(archivedTodoRes.ok, false);
  assert.equal(archivedTodoRes.reason, 'status_changed');

  // Matching revision & open status succeeds cleanly (preserving isolated CR), then done -> todo reopens cleanly.
  let stored = {
    id: 'launch',
    title: 'Launch',
    uri: 'note://launch',
    content: isolatedCrFrontmatter,
    revision: 'r1',
    updatedAt: 10,
  };
  const liveClient = {
    async read() {
      return stored;
    },
    async edit(input) {
      assert.equal(input.expectedRevision, stored.revision);
      stored = {
        ...stored,
        content: input.content,
        revision: stored.revision === 'r1' ? 'r2' : 'r3',
      };
      return { kind: 'updated', note: stored };
    },
  };

  const doneRes = await toggleNoteTaskStatusWithCas(liveClient, 'launch', 'r1', 'done');
  assert.equal(doneRes.ok, true);
  assert.equal(doneRes.note.content, '---\nstatus: done\ntags: [safe]\rtitle: Also\n---\nBody');

  const reopenRes = await toggleNoteTaskStatusWithCas(liveClient, 'launch', 'r2', 'todo');
  assert.equal(reopenRes.ok, true);
  assert.equal(reopenRes.note.content, isolatedCrFrontmatter);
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
      id: 'projects/shipped',
      title: 'Shipped Feature',
      uri: 'note://projects/shipped',
      status: 'done',
      tags: ['work'],
      revision: 'r4',
      updatedAt: 200,
    },
    {
      id: 'archive/old',
      title: 'Archived Note',
      uri: 'note://archive/old',
      status: 'archived',
      tags: ['work'],
      revision: 'r5',
      updatedAt: 100,
    },
    {
      id: 'notes/plain',
      title: 'Plain Note',
      uri: 'note://notes/plain',
      tags: ['work'],
      revision: 'r6',
      updatedAt: 50,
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

  // Done filter symmetrically surfaces completed checkboxes AND status: done notes (excluding archived/plain).
  const doneGroups = buildDualTaskGroups(notes, taskMap, { completion: 'done' }, '2026-12-15');
  assert.deepEqual(
    doneGroups.todayTasks.map((t) => t.text),
    ['Drink coffee'],
  );
  assert.deepEqual(
    doneGroups.taskNotes.map((n) => [n.noteId, n.status]),
    [['projects/shipped', 'done']],
  );
  assert.equal(doneGroups.completedTaskNotesCount, 1);

  // All filter includes todo, in-progress, and done task notes while excluding archived and plain notes.
  const allGroups = buildDualTaskGroups(notes, taskMap, { completion: 'all' }, '2026-12-15');
  assert.deepEqual(
    allGroups.taskNotes.map((n) => [n.noteId, n.status]),
    [
      ['projects/alpha', 'in-progress'],
      ['projects/snake', 'todo'],
      ['projects/shipped', 'done'],
    ],
  );

  // Single-pass Quick Todos modes: open checkboxes + all task notes (scoped) vs no task notes (home search).
  const quickScoped = buildDualTaskGroups(
    notes,
    taskMap,
    { completion: 'open', taskNoteCompletion: 'all' },
    '2026-12-15',
  );
  assert.deepEqual(
    quickScoped.todayTasks.map((t) => t.text),
    ['Morning standup'],
  );
  assert.deepEqual(
    quickScoped.taskNotes.map((n) => [n.noteId, n.status]),
    [
      ['projects/alpha', 'in-progress'],
      ['projects/snake', 'todo'],
      ['projects/shipped', 'done'],
    ],
  );

  const quickHome = buildDualTaskGroups(
    notes,
    taskMap,
    { completion: 'open', taskNoteCompletion: 'none' },
    '2026-12-15',
  );
  assert.deepEqual(
    quickHome.todayTasks.map((t) => t.text),
    ['Morning standup'],
  );
  assert.deepEqual(quickHome.taskNotes, []);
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

  // Mid-scan abort stops remaining queued notes from being read.
  const midAbortIndex = createNoteTaskIndex();
  const midController = new AbortController();
  const readIds = [];
  let releaseFirst;
  const firstStarted = new Promise((r) => {
    releaseFirst = r;
  });
  let finishFirst;
  const firstGate = new Promise((r) => {
    finishFirst = r;
  });
  const midScanP = midAbortIndex.syncNotes(
    [
      { id: 'first', revision: 'r1' },
      { id: 'second', revision: 'r1' },
      { id: 'third', revision: 'r1' },
    ],
    async (id) => {
      readIds.push(id);
      if (id === 'first') {
        releaseFirst();
        await firstGate;
      }
      return { revision: 'r1', content: `- [ ] ${id}\n` };
    },
    { concurrency: 1, signal: midController.signal },
  );
  await firstStarted;
  midController.abort();
  finishFirst();
  const midResult = await midScanP;
  assert.equal(midResult.aborted, true);
  assert.deepEqual(readIds, ['first']);
  assert.equal(midAbortIndex.get('second'), undefined);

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

test('createTasksSyncController handles Retry -> Exit -> Re-enter without dropping scans or double-scanning', async () => {
  let active = true;
  let notes = ['v1'];
  let syncCalls = 0;
  const syncSignals = [];
  let resolveRefresh1;
  let refreshCount = 0;

  const coord = createTasksSyncController({
    isActive: () => active,
    getNotes: () => notes,
    refreshList: () => {
      refreshCount += 1;
      if (refreshCount === 1) {
        return new Promise((resolve) => {
          resolveRefresh1 = () => {
            notes = ['v2'];
            coord.onNotesChanged(notes);
            resolve();
          };
        });
      }
      notes = ['v3'];
      coord.onNotesChanged(notes);
      return Promise.resolve();
    },
    syncTasks: async (signal) => {
      syncCalls += 1;
      syncSignals.push(signal);
    },
  });

  // 1. Retry starts refresh #1, then user exits Tasks and re-enters BEFORE refresh #1 resolves.
  coord.start(true);
  active = false;
  coord.abort();
  active = true;
  coord.onNotesChanged(notes);
  await Promise.resolve();
  assert.equal(syncCalls, 1);
  assert.equal(syncSignals[0].aborted, false);

  // 2. Refresh #1 resolves late: must NOT poison lastSyncedNotes; new list ['v2'] triggers fresh sync.
  resolveRefresh1();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(syncCalls, 2);

  // 3. Normal Retry while active triggers exactly ONE sync even though refreshList emits onNotesChanged.
  coord.start(true);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(syncCalls, 3);
});

test('hasCheckboxCandidate and parseMarkdownTasks skip 68KB non-checkbox prose without missing valid checkbox tokens', () => {
  const paragraph =
    '## Architecture Notes\n\nThis document explains state sync, caching, [links](https://example.com), [ref][id], and `code` without any checklist items.\n\n';
  const prose68kb = `---\ntitle: Large Spec\nnotes: "- [ ] frontmatter only"\nstatus: todo\n---\n${paragraph.repeat(500)}`;
  assert.ok(prose68kb.length > 68_000);

  assert.equal(hasCheckboxCandidate(prose68kb), false);
  assert.deepEqual(parseMarkdownTasks(prose68kb), []);
  assert.equal(hasCheckboxCandidate('- [ ] open'), true);
  assert.equal(hasCheckboxCandidate('- [x] done'), true);
  assert.equal(hasCheckboxCandidate('- [X] done'), true);
  assert.equal(hasCheckboxCandidate('- [\t] tab'), true);

  // Every valid checkbox token variant embedded in a 68KB note must still be parsed cleanly.
  const withTasks =
    prose68kb +
    [
      '- [ ] **bold open**',
      '- [x] lower x done',
      '- [X] upper X done',
      '- [\t] tab unchecked',
      '> -\r\n>   [x] **quoted**',
      '- [ ]\n  ![diagram](a.png)',
    ].join('\n') +
    '\n';
  const found = parseMarkdownTasks(withTasks);
  assert.deepEqual(
    found.map((t) => [t.checked, t.text]),
    [
      [false, '**bold open**'],
      [true, 'lower x done'],
      [true, 'upper X done'],
      [false, 'tab unchecked'],
      [true, '**quoted**'],
      [false, 'diagram'],
    ],
  );
});

test('invalidateNoteTaskIfStale invalidates lazily with 0 parse calls until syncNotes runs', async () => {
  let parseCalls = 0;
  const index = createNoteTaskIndex((md) => {
    parseCalls += 1;
    return parseMarkdownTasks(md);
  });

  // Initial lazy sync parses once.
  const cache = new Map([['doc-1', { revision: 'r1', content: '- [ ] Initial\n' }]]);
  await index.syncNotes(
    [{ id: 'doc-1', revision: 'r1' }],
    async () => {
      throw new Error('knownContent should satisfy read');
    },
    {
      knownContent: (id, rev) => {
        const entry = cache.get(id);
        return entry && entry.revision === rev ? entry.content : undefined;
      },
    },
  );
  assert.equal(parseCalls, 1);
  assert.equal(index.get('doc-1')?.tasks[0]?.text, 'Initial');

  // Same revision read does NOT invalidate or re-parse.
  assert.deepEqual(invalidateNoteTaskIfStale(index, 'doc-1', 'r1'), {
    stale: false,
    removed: false,
  });
  assert.equal(parseCalls, 1);
  assert.equal(index.get('doc-1')?.tasks[0]?.text, 'Initial');

  // Autosave / edit to r2 only invalidates (0 parse calls on save path).
  cache.set('doc-1', { revision: 'r2', content: '- [x] Updated\n' });
  assert.deepEqual(invalidateNoteTaskIfStale(index, 'doc-1', 'r2'), {
    stale: true,
    removed: true,
  });
  assert.equal(parseCalls, 1);
  assert.equal(index.get('doc-1'), undefined);

  // Opening Tasks later lazily parses the invalidated note from knownContent with 0 RPCs.
  let rpcReads = 0;
  const res = await index.syncNotes(
    [{ id: 'doc-1', revision: 'r2' }],
    async () => {
      rpcReads += 1;
      return null;
    },
    {
      knownContent: (id, rev) => {
        const entry = cache.get(id);
        return entry && entry.revision === rev ? entry.content : undefined;
      },
    },
  );
  assert.equal(rpcReads, 0);
  assert.equal(parseCalls, 2);
  assert.equal(res.changed, true);
  assert.equal(index.get('doc-1')?.revision, 'r2');
  assert.equal(index.get('doc-1')?.tasks[0]?.checked, true);
  assert.equal(index.get('doc-1')?.tasks[0]?.text, 'Updated');

  // Synchronous knownContent updates publish via onUpdate while unrelated slow reads are still pending.
  let releaseSlow;
  const slowGate = new Promise((r) => {
    releaseSlow = r;
  });
  let slowStartedResolve;
  const slowStarted = new Promise((r) => {
    slowStartedResolve = r;
  });
  let updatesDuringPending = 0;
  let observedLocalWhileSlowPending = null;
  cache.set('doc-1', { revision: 'r3', content: '- [ ] Live local edit\n' });
  invalidateNoteTaskIfStale(index, 'doc-1', 'r3');

  const syncP = index.syncNotes(
    [
      { id: 'doc-1', revision: 'r3' },
      { id: 'slow-doc', revision: 's1' },
    ],
    async (id) => {
      if (id === 'slow-doc') {
        slowStartedResolve();
        await slowGate;
        return { revision: 's1', content: '- [ ] Slow note task\n' };
      }
      throw new Error('knownContent should satisfy doc-1');
    },
    {
      knownContent: (id, rev) => {
        const entry = cache.get(id);
        return entry && entry.revision === rev ? entry.content : undefined;
      },
      onUpdate: () => {
        updatesDuringPending += 1;
        observedLocalWhileSlowPending = index.snapshot().get('doc-1')?.[0]?.text ?? null;
      },
    },
  );
  await slowStarted;
  assert.equal(updatesDuringPending, 1);
  assert.equal(observedLocalWhileSlowPending, 'Live local edit');
  assert.equal(index.snapshot().get('doc-1')?.[0]?.text, 'Live local edit');

  releaseSlow();
  const finalRes = await syncP;
  assert.equal(finalRes.failedCount, 0);
  assert.equal(index.snapshot().get('slow-doc')?.[0]?.text, 'Slow note task');
});
