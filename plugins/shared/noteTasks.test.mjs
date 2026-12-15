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
  markNoteStatusWithRetry,
  parseMarkdownTasks,
  toggleTaskInMarkdown,
  toggleTaskWithRetry,
} from './noteTasks.ts';

test('parseMarkdownTasks strictly skips YAML frontmatter and fenced code blocks', () => {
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
    '\t+ [X] Tabbed plus uppercase done',
    '- [ ]   ',
    '```markdown',
    '- [ ] Inside triple backtick fence',
    '```',
    '~~~',
    '- [ ] Inside tilde fence',
    '~~~',
    '````md',
    '```',
    '- [ ] Still inside 4-backtick fence because inner fence is shorter',
    '````',
    'Inline ```code``` does not open a fence',
    '- [ ] Task after inline code',
    '  ```sh',
    '  - [ ] Indented fenced code inside list',
    '  ```',
    '- [ ] Final task',
  ].join('\n');

  const tasks = parseMarkdownTasks(md);
  assert.deepEqual(
    tasks.map((t) => ({
      lineIndex: t.lineIndex,
      checked: t.checked,
      marker: t.marker,
      depth: t.depth,
      text: t.text,
    })),
    [
      { lineIndex: 8, checked: false, marker: '-', depth: 0, text: 'Real open task' },
      { lineIndex: 9, checked: true, marker: '*', depth: 1, text: 'Indented star done' },
      { lineIndex: 10, checked: true, marker: '+', depth: 1, text: 'Tabbed plus uppercase done' },
      { lineIndex: 23, checked: false, marker: '-', depth: 0, text: 'Task after inline code' },
      { lineIndex: 27, checked: false, marker: '-', depth: 0, text: 'Final task' },
    ],
  );
});

test('parseMarkdownTasks handles YAML ... closing delimiter and unclosed leading --- safely', () => {
  const withDots = '---\nstatus: todo\n- [ ] Not a task\n...\n- [ ] Real task\n';
  const tasksDots = parseMarkdownTasks(withDots);
  assert.equal(tasksDots.length, 1);
  assert.equal(tasksDots[0].text, 'Real task');
  assert.equal(tasksDots[0].lineIndex, 4);

  const unclosedHr = '---\n- [ ] Task below horizontal rule\n';
  const tasksHr = parseMarkdownTasks(unclosedHr);
  assert.equal(tasksHr.length, 1);
  assert.equal(tasksHr[0].text, 'Task below horizontal rule');
});

test('toggleTaskInMarkdown preserves exact indentation, bullet marker, CRLF, and BOM', () => {
  const md = [
    '\uFEFF---',
    'status: todo',
    '---',
    '  * [ ]  Keep   spacing',
    '\t+ [X] Uncheck me',
    '- [ ] Untouched',
  ].join('\r\n');

  const parsed = parseMarkdownTasks(md);
  const res1 = toggleTaskInMarkdown(md, parsed[0], true);
  assert.equal(res1.ok, true);
  assert.equal(res1.changed, true);
  assert.equal(
    res1.content,
    [
      '\uFEFF---',
      'status: todo',
      '---',
      '  * [x]  Keep   spacing',
      '\t+ [X] Uncheck me',
      '- [ ] Untouched',
    ].join('\r\n'),
  );

  const parsed2 = parseMarkdownTasks(res1.content);
  const res2 = toggleTaskInMarkdown(res1.content, parsed2[1], false);
  assert.equal(res2.ok, true);
  assert.equal(res2.changed, true);
  assert.ok(res2.content.includes('\t+ [ ] Uncheck me\r\n'));
});

test('toggleTaskInMarkdown guards against line drift, duplicate ambiguity, and code blocks', () => {
  const shifted = [
    '# Added header',
    'Extra paragraph',
    '```md',
    '- [ ] Unique item',
    '```',
    '- [ ] Unique item',
  ].join('\n');

  // Original lineIndex was 0, shifted to 5; code block copy at line 3 is ignored.
  const shiftedRes = toggleTaskInMarkdown(
    shifted,
    { lineIndex: 0, rawLine: '- [ ] Unique item' },
    true,
  );
  assert.equal(shiftedRes.ok, true);
  assert.equal(shiftedRes.lineIndex, 5);
  assert.equal(
    shiftedRes.content,
    [
      '# Added header',
      'Extra paragraph',
      '```md',
      '- [ ] Unique item',
      '```',
      '- [x] Unique item',
    ].join('\n'),
  );

  // Ambiguous duplicate when line offset shifted must refuse instead of editing wrong line.
  const dup = ['# Header', '- [ ] Repeat', '- [ ] Repeat'].join('\n');
  const dupRes = toggleTaskInMarkdown(dup, { lineIndex: 0, rawLine: '- [ ] Repeat' }, true);
  assert.deepEqual(dupRes, { ok: false, reason: 'ambiguous' });

  // Exact line index on duplicate succeeds safely.
  const exactDupRes = toggleTaskInMarkdown(dup, { lineIndex: 2, rawLine: '- [ ] Repeat' }, true);
  assert.equal(exactDupRes.ok, true);
  assert.equal(exactDupRes.content, ['# Header', '- [ ] Repeat', '- [x] Repeat'].join('\n'));

  // Deleted/edited line returns not_found.
  const missingRes = toggleTaskInMarkdown(
    '- [ ] Something else\n',
    { lineIndex: 0, rawLine: '- [ ] Gone' },
    true,
  );
  assert.deepEqual(missingRes, { ok: false, reason: 'not_found' });

  // Already toggled ([x] or uppercase [X]) is idempotent at exact or shifted lines.
  const alreadyRes = toggleTaskInMarkdown(
    '- [x] Already done\n',
    { lineIndex: 0, rawLine: '- [ ] Already done' },
    true,
  );
  assert.equal(alreadyRes.ok, true);
  assert.equal(alreadyRes.changed, false);

  const upperRes = toggleTaskInMarkdown(
    '- [X] Already done\n',
    { lineIndex: 0, rawLine: '- [ ] Already done' },
    true,
  );
  assert.equal(upperRes.ok, true);
  assert.equal(upperRes.changed, false);
  assert.equal(upperRes.content, '- [X] Already done\n');

  const shiftedUpperRes = toggleTaskInMarkdown(
    '# New heading\n\n- [X] Already done\n',
    { lineIndex: 0, rawLine: '- [ ] Already done' },
    true,
  );
  assert.equal(shiftedUpperRes.ok, true);
  assert.equal(shiftedUpperRes.changed, false);
  assert.equal(shiftedUpperRes.lineIndex, 2);
});

test('toggleTaskWithRetry recovers from single optimistic-lock conflict even when lines shift', async () => {
  let doc = {
    id: 'daily/2026-12-15',
    title: '2026-12-15',
    uri: 'note://daily/2026-12-15',
    content: '# 2026-12-15\n\n- [ ] Write tests\n',
    revision: 'rev-1',
    updatedAt: 100,
  };
  let edits = 0;

  const client = {
    async read() {
      return doc;
    },
    async edit(input) {
      edits += 1;
      if (edits === 1) {
        assert.equal(input.expectedRevision, 'rev-1');
        doc = {
          ...doc,
          content: '# 2026-12-15\n\nIntro added concurrently\n\n- [ ] Write tests\n',
          revision: 'rev-2',
        };
        return { kind: 'conflict', current: doc };
      }
      assert.equal(input.expectedRevision, 'rev-2');
      doc = { ...doc, content: input.content, revision: 'rev-3' };
      return { kind: 'updated', note: doc };
    },
  };

  const res = await toggleTaskWithRetry(
    client,
    doc.id,
    { lineIndex: 2, rawLine: '- [ ] Write tests' },
    true,
  );
  assert.equal(edits, 2);
  assert.equal(res.ok, true);
  assert.equal(res.note.revision, 'rev-3');
  assert.equal(res.note.content, '# 2026-12-15\n\nIntro added concurrently\n\n- [x] Write tests\n');
});

test('markNoteStatusWithRetry uses shared noteFrontmatter and preserves tricky YAML comments', async () => {
  // Plain scalar with inline comment + CRLF + BOM
  const crlfDoc =
    '\uFEFF---\r\ntitle: Launch\r\nstatus: in-progress # active\r\ntags: [release]\r\n---\r\n# Launch\r\n';
  assert.equal(
    updateFrontmatterStatus(crlfDoc, 'done'),
    '\uFEFF---\r\ntitle: Launch\r\nstatus: done # active\r\ntags: [release]\r\n---\r\n# Launch\r\n',
  );

  // Empty status followed by indented comment preserves comment
  const emptyWithComment = '---\nstatus:\n  # keep this note\ntitle: Keep\n---\n# Body\n';
  assert.equal(
    updateFrontmatterStatus(emptyWithComment, 'done'),
    '---\nstatus: done\n  # keep this note\ntitle: Keep\n---\n# Body\n',
  );

  // Multiline quoted scalar preserves trailing inline comment on closing line
  const multilineQuoted =
    '---\nstatus: "in\n  progress" # keep trailing\ntitle: Multi\n---\n# Body\n';
  assert.equal(
    updateFrontmatterStatus(multilineQuoted, 'done'),
    '---\nstatus: done # keep trailing\ntitle: Multi\n---\n# Body\n',
  );

  // Unclosed quote never swallows following comment or fields
  const unclosedQuote =
    '---\nstatus: "in-progress\n  # untouched comment\ntitle: Safe\n---\n# Body\n';
  assert.equal(
    updateFrontmatterStatus(unclosedQuote, 'done'),
    '---\nstatus: done\n  # untouched comment\ntitle: Safe\n---\n# Body\n',
  );

  const noFm = '# Quick Note\nBody\n';
  assert.equal(
    updateFrontmatterStatus(noFm, 'done'),
    '---\nstatus: done\n---\n\n# Quick Note\nBody\n',
  );

  let doc = {
    id: 'launch',
    title: 'Launch',
    uri: 'note://launch',
    content: '---\nstatus: todo\n---\n# Launch\n',
    revision: 'r1',
    updatedAt: 10,
  };
  let edits = 0;
  const client = {
    async read() {
      return doc;
    },
    async edit(input) {
      edits += 1;
      if (edits === 1) {
        doc = {
          ...doc,
          content: '---\nstatus: in-progress\n---\n# Launch\nUpdated\n',
          revision: 'r2',
        };
        return { kind: 'conflict', current: doc };
      }
      assert.equal(input.expectedRevision, 'r2');
      doc = { ...doc, content: input.content, revision: 'r3' };
      return { kind: 'updated', note: doc };
    },
  };

  const res = await markNoteStatusWithRetry(client, 'launch', 'done');
  assert.equal(res.ok, true);
  assert.equal(edits, 2);
  assert.equal(res.note.content, '---\nstatus: done\n---\n# Launch\nUpdated\n');
});

test('buildDualTaskGroups separates Today/Other checkboxes and Task Notes with filtering and sorting', () => {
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
      id: 'projects/beta',
      title: 'Beta Spec',
      uri: 'note://projects/beta',
      status: 'todo',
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
    ['projects/beta', parseMarkdownTasks('- [ ] Draft RFC\n')],
  ]);

  const openGroups = buildDualTaskGroups(notes, taskMap, { completion: 'open' }, '2026-12-15');
  assert.deepEqual(
    openGroups.todayTasks.map((t) => t.text),
    ['Morning standup'],
  );
  assert.deepEqual(
    openGroups.otherTasks.map((t) => t.text),
    ['Cut release branch', 'Draft RFC'],
  );
  assert.deepEqual(
    openGroups.taskNotes.map((n) => [n.noteId, n.status]),
    [
      ['projects/alpha', 'in-progress'],
      ['projects/beta', 'todo'],
    ],
  );
  assert.equal(openGroups.openCheckboxCount, 3);
  assert.equal(openGroups.completedCheckboxCount, 1);
  assert.equal(openGroups.taskNotesCount, 2);
  assert.equal(openGroups.totalOpenCount, 5);

  const doneGroups = buildDualTaskGroups(notes, taskMap, { completion: 'done' }, '2026-12-15');
  assert.deepEqual(
    doneGroups.todayTasks.map((t) => t.text),
    ['Drink coffee'],
  );
  assert.equal(doneGroups.taskNotes.length, 0);

  const filtered = buildDualTaskGroups(
    notes,
    taskMap,
    { completion: 'all', priority: 'P0', tag: '#release' },
    '2026-12-15',
  );
  assert.equal(filtered.todayTasks.length, 0);
  assert.deepEqual(
    filtered.otherTasks.map((t) => t.noteId),
    ['projects/alpha'],
  );
  assert.deepEqual(
    filtered.taskNotes.map((n) => n.noteId),
    ['projects/alpha'],
  );
});

test('createNoteTaskIndex caches by revision, respects bounded concurrency, and handles watch invalidation', async () => {
  const index = createNoteTaskIndex();
  const docs = new Map();
  for (let i = 0; i < 12; i += 1) {
    docs.set(`n-${i}`, {
      id: `n-${i}`,
      revision: 'rev-1',
      content: `- [ ] Task ${i}\n`,
    });
  }

  let active = 0;
  let peak = 0;
  let reads = 0;
  const readNote = async (id) => {
    reads += 1;
    active += 1;
    peak = Math.max(peak, active);
    await new Promise((resolve) => setTimeout(resolve, 5));
    active -= 1;
    return docs.get(id) ?? null;
  };

  const summaries = [...docs.values()].map(({ id, revision }) => ({ id, revision }));
  const first = await index.syncNotes(summaries, readNote, { concurrency: 4 });
  assert.equal(first.changed, true);
  assert.equal(first.fetchedCount, 12);
  assert.ok(peak <= 4, `expected peak concurrency <= 4, got ${peak}`);

  // Second sync with unchanged revisions should fetch 0 notes.
  reads = 0;
  const second = await index.syncNotes(summaries, readNote, { concurrency: 4 });
  assert.equal(second.changed, false);
  assert.equal(second.fetchedCount, 0);
  assert.equal(reads, 0);

  // Updating one note revision only re-reads that single note.
  docs.set('n-3', { id: 'n-3', revision: 'rev-2', content: '- [x] Task 3\n' });
  const updatedSummaries = summaries.map((s) =>
    s.id === 'n-3' ? { id: 'n-3', revision: 'rev-2' } : s,
  );
  const third = await index.syncNotes(updatedSummaries, readNote, { concurrency: 4 });
  assert.equal(third.changed, true);
  assert.equal(third.fetchedCount, 1);
  assert.equal(index.get('n-3')?.tasks[0]?.checked, true);

  // Moving and deleting notes updates cache without re-reading unchanged moved note.
  assert.equal(index.move('n-3', 'moved/n-3', 'rev-2'), true);
  assert.equal(index.get('n-3'), undefined);
  assert.equal(index.get('moved/n-3')?.tasks[0]?.checked, true);
  assert.equal(index.remove('n-0'), true);
  assert.equal(index.get('n-0'), undefined);
});

test('buildDualTaskGroups and countOpenTasks recognize to_do alias consistently with noteFilters', () => {
  const notes = [
    {
      id: 'projects/snake',
      title: 'Snake Case Status',
      uri: 'note://projects/snake',
      status: 'to_do',
      tags: ['ops'],
      revision: 'r1',
      updatedAt: 200,
    },
    {
      id: 'daily/2026-12-15',
      title: '2026-12-15',
      uri: 'note://daily/2026-12-15',
      tags: [],
      revision: 'r2',
      updatedAt: 300,
    },
  ];
  const taskMap = new Map([['daily/2026-12-15', parseMarkdownTasks('- [ ] Open\n- [x] Closed\n')]]);
  const groups = buildDualTaskGroups(notes, taskMap, { completion: 'open' }, '2026-12-15');
  assert.deepEqual(
    groups.taskNotes.map((n) => [n.noteId, n.status]),
    [['projects/snake', 'todo']],
  );
  assert.equal(groups.totalOpenCount, 2);
  assert.equal(countOpenTasks(notes, taskMap), 2);
});

test('createNoteTaskIndex discards stale slow reads per note without aborting unrelated dirty scans', async () => {
  const index = createNoteTaskIndex();
  let releaseSlowRead;
  const slowReadStarted = new Promise((resolve) => {
    releaseSlowRead = resolve;
  });
  let finishSlowRead;
  const slowReadGate = new Promise((resolve) => {
    finishSlowRead = resolve;
  });

  const docs = new Map([
    ['n-slow', { id: 'n-slow', revision: 'rev-1', content: '- [ ] Stale open\n' }],
    ['n-fast-1', { id: 'n-fast-1', revision: 'rev-1', content: '- [ ] Fast one\n' }],
    ['n-fast-2', { id: 'n-fast-2', revision: 'rev-1', content: '- [ ] Fast two\n' }],
  ]);

  const readNote = async (id) => {
    if (id === 'n-slow') {
      releaseSlowRead();
      await slowReadGate;
    }
    return docs.get(id) ?? null;
  };

  const summaries = [
    { id: 'n-slow', revision: 'rev-1' },
    { id: 'n-fast-1', revision: 'rev-1' },
    { id: 'n-fast-2', revision: 'rev-1' },
  ];

  // Concurrency 1 ensures n-slow is in flight while n-fast-1 & n-fast-2 are still queued.
  const syncPromise = index.syncNotes(summaries, readNote, { concurrency: 1 });
  await slowReadStarted;

  // Newer local completion lands for n-slow while its older read is still in flight.
  index.updateFromContent('n-slow', 'rev-2', '- [x] Stale open\n');
  // Unrelated invalidation on another note must NOT abort scanning n-fast-1 / n-fast-2.
  index.invalidate(['n-unrelated']);

  finishSlowRead();
  await syncPromise;

  // n-slow kept the newer completed revision (never rolled back to rev-1 open).
  assert.equal(index.get('n-slow')?.revision, 'rev-2');
  assert.equal(index.get('n-slow')?.tasks[0]?.checked, true);

  // Remaining dirty notes in the same batch still completed cleanly!
  assert.equal(index.get('n-fast-1')?.tasks[0]?.text, 'Fast one');
  assert.equal(index.get('n-fast-2')?.tasks[0]?.text, 'Fast two');
});
