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
  buildLaunchpadSearchEntries,
  filterLaunchpadPulls,
  isInvalidExplicitPrQuery,
  parseLaunchpadPrNumber,
} from '../app/stage/launchpadCore.ts';
import { beginRoomSearch, resolveRoomSearchSuccess } from '../app/roomMessage.ts';
import { createDiffLayoutSync, mergeCollapsedDiffPaths } from '../app/workingChanges.ts';

test('Launchpad instant search drops stale async results on query change and matches visible Enter order', () => {
  const oldFile = { path: 'old.txt' };
  const noteStage = { id: 'note-8', title: 'Release note 8' };
  const pr8 = { number: 8, title: 'Fix note 8', headRef: 'fix-8' };
  const pr10 = { number: 10, title: 'Ten', headRef: 'ten' };
  const pr18 = { number: 18, title: 'Follow-up 18', headRef: 'follow-18' };
  const wt = { path: '/repo/wt-note', name: 'wt-note' };

  // Changing query from "old" to "new" before async results arrive must not expose old.txt.
  const whileInFlight = buildLaunchpadSearchEntries({
    query: 'new',
    workspaceAllowed: true,
    stageResults: { query: 'old', items: [noteStage] },
    pulls: [],
    worktrees: [],
    fileResults: { query: 'old', items: [oldFile] },
  });
  assert.deepEqual(whileInFlight, []);

  // When both Notes stage result and PR #8 match a text query, stage renders first and Enter opens it.
  const mixed = buildLaunchpadSearchEntries({
    query: 'note 8',
    workspaceAllowed: true,
    stageResults: { query: 'note 8', items: [noteStage] },
    pulls: [pr8],
    worktrees: [wt],
    fileResults: { query: 'note 8', items: [oldFile] },
  });
  assert.deepEqual(
    mixed.map((e) => e.kind),
    ['stage', 'pull', 'worktree', 'file'],
  );
  assert.equal(mixed[0]?.kind, 'stage');

  // Explicit "#8" shortcut prioritizes exact PR #8 ahead of partial match #18.
  assert.equal(parseLaunchpadPrNumber('#8', true), 8);
  assert.equal(parseLaunchpadPrNumber('8', true), 8);
  assert.equal(parseLaunchpadPrNumber('#0', true), null);
  assert.equal(parseLaunchpadPrNumber('#8', false), null);
  assert.equal(isInvalidExplicitPrQuery('#0'), true);
  assert.equal(isInvalidExplicitPrQuery('#00'), true);
  assert.equal(isInvalidExplicitPrQuery('#8'), false);
  assert.equal(isInvalidExplicitPrQuery('0'), false);

  // Explicit invalid PR queries like "#0", out-of-range integers, or a bare "#" must not substring-match PR #10.
  assert.equal(isInvalidExplicitPrQuery('#99999999999999999999'), true);
  assert.deepEqual(filterLaunchpadPulls([pr8, pr10, pr18], '#0'), []);
  assert.deepEqual(filterLaunchpadPulls([pr8, pr10, pr18], '#00'), []);
  assert.deepEqual(filterLaunchpadPulls([pr8, pr10, pr18], '#99999999999999999999'), []);
  assert.deepEqual(filterLaunchpadPulls([pr8, pr10, pr18], '#'), []);
  assert.deepEqual(
    buildLaunchpadSearchEntries({
      query: '#0',
      workspaceAllowed: true,
      stageResults: { query: '#0', items: [noteStage] },
      pulls: [pr10],
      worktrees: [wt],
      fileResults: { query: '#0', items: [oldFile] },
    }),
    [],
  );
  // When workspace tools are hidden, "#0" is treated as ordinary stage search text (e.g. a note titled "Issue #0").
  assert.deepEqual(
    buildLaunchpadSearchEntries({
      query: '#0',
      workspaceAllowed: false,
      stageResults: { query: '#0', items: [noteStage] },
      pulls: [pr10],
      worktrees: [wt],
      fileResults: { query: '#0', items: [oldFile] },
    }),
    [{ kind: 'stage', item: noteStage }],
  );

  // Leading-zero positive explicit PR references still match cached PR #8 cleanly.
  assert.deepEqual(filterLaunchpadPulls([pr8, pr10, pr18], '#08'), [pr8, pr18]);

  const exactPr = buildLaunchpadSearchEntries({
    query: '#8',
    workspaceAllowed: true,
    stageResults: { query: '', items: [] },
    pulls: [pr18, pr8],
    worktrees: [],
    fileResults: { query: '', items: [] },
  });
  assert.deepEqual(exactPr, [
    { kind: 'pull', item: pr8 },
    { kind: 'pull', item: pr18 },
  ]);

  // When PR #42 is not in cached recent pulls, "#42" produces a direct-pr shortcut first.
  const directPr = buildLaunchpadSearchEntries({
    query: '#42',
    workspaceAllowed: true,
    stageResults: { query: '', items: [] },
    pulls: [pr18],
    worktrees: [],
    fileResults: { query: '', items: [] },
  });
  assert.deepEqual(directPr, [
    { kind: 'direct-pr', number: 42 },
    { kind: 'pull', item: pr18 },
  ]);

  // When workspace tools are hidden, only stage results are returned even if cached workspace hits exist.
  const workspaceHidden = buildLaunchpadSearchEntries({
    query: 'note 8',
    workspaceAllowed: false,
    stageResults: { query: 'note 8', items: [noteStage] },
    pulls: [pr8],
    worktrees: [wt],
    fileResults: { query: 'note 8', items: [oldFile] },
  });
  assert.deepEqual(workspaceHidden, [{ kind: 'stage', item: noteStage }]);
});

test('Room search state helpers keep blank, loading, empty, and results transitions distinct', () => {
  assert.deepEqual(beginRoomSearch('   '), { kind: 'idle' });
  assert.deepEqual(beginRoomSearch(' alpha '), { kind: 'loading', query: 'alpha' });
  assert.deepEqual(resolveRoomSearchSuccess('alpha', [{ id: 'm1' }]), {
    kind: 'results',
    query: 'alpha',
    items: [{ id: 'm1' }],
  });
  assert.deepEqual(resolveRoomSearchSuccess('gamma', []), {
    kind: 'empty',
    query: 'gamma',
  });
});

test('ChangesStudio collapse sync reapplies collapsed files after zero-match unmount and filter narrowing', () => {
  const createFakeDiffView = () => {
    const collapsed = new Set();
    let scrollY = 0;
    let scrollCalls = 0;
    return {
      collapsed,
      get scrollY() {
        return scrollY;
      },
      get scrollCalls() {
        return scrollCalls;
      },
      // Mirrors nsh DiffView Files::set retaining collapse state only for present paths.
      setPatchPaths(paths) {
        const present = new Set(paths);
        for (const p of [...collapsed]) {
          if (!present.has(p)) collapsed.delete(p);
        }
      },
      collapseFile(path) {
        collapsed.add(path);
      },
      expandFile(path) {
        collapsed.delete(path);
      },
      setScrollOffset(offset) {
        scrollY = offset.y;
        scrollCalls += 1;
      },
    };
  };

  const sync = createDiffLayoutSync();
  const collapsedStore = { 'src/a.ts': true, 'src/b.ts': true };
  const rowsFor = (paths, singleFileMode = false) =>
    paths.map((diffPath) => ({
      diffPath,
      shouldCollapse: !singleFileMode && Boolean(collapsedStore[diffPath]),
    }));

  // Initial mount applies collapsed state to both files.
  const firstView = createFakeDiffView();
  sync.bind(firstView);
  sync.apply({
    scopeKey: 'working:default',
    singleFileMode: false,
    rows: rowsFor(['src/a.ts', 'src/b.ts']),
    patchLength: 420,
    scrollOffset: 120,
  });
  assert.deepEqual([...firstView.collapsed].sort(), ['src/a.ts', 'src/b.ts']);
  assert.equal(firstView.scrollY, 120);

  // Zero-match filter unmounts DiffView; Clear filter mounts a brand-new DiffView with identical patchLength.
  sync.reset();
  const remountedView = createFakeDiffView();
  assert.equal(sync.bind(remountedView), true);
  assert.equal(
    sync.apply({
      scopeKey: 'working:default',
      singleFileMode: false,
      rows: rowsFor(['src/a.ts', 'src/b.ts']),
      patchLength: 420,
      scrollOffset: 120,
    }),
    true,
  );
  assert.deepEqual([...remountedView.collapsed].sort(), ['src/a.ts', 'src/b.ts']);
  assert.equal(remountedView.scrollY, 120);
  assert.equal(remountedView.scrollCalls, 1);

  // Rapid filter narrowing [a, b] -> [a] -> [a, b] before microtask still reapplies collapse without jumping scroll.
  remountedView.setPatchPaths(['src/a.ts']);
  assert.equal(
    sync.observe({
      scopeKey: 'working:default',
      singleFileMode: false,
      visiblePaths: ['src/a.ts'],
      patchLength: 200,
    }),
    true,
  );
  remountedView.setPatchPaths(['src/a.ts', 'src/b.ts']);
  assert.equal(
    sync.observe({
      scopeKey: 'working:default',
      singleFileMode: false,
      visiblePaths: ['src/a.ts', 'src/b.ts'],
      patchLength: 420,
    }),
    true,
  );
  assert.equal(
    sync.apply({
      scopeKey: 'working:default',
      singleFileMode: false,
      rows: rowsFor(['src/a.ts', 'src/b.ts']),
      patchLength: 420,
      scrollOffset: 120,
    }),
    true,
  );
  assert.deepEqual([...remountedView.collapsed].sort(), ['src/a.ts', 'src/b.ts']);
  assert.equal(remountedView.scrollCalls, 1);

  // Entering and exiting single-file mode expands the active file temporarily, then restores both collapsed files.
  remountedView.setPatchPaths(['src/a.ts']);
  assert.equal(
    sync.observe({
      scopeKey: 'working:default',
      singleFileMode: true,
      visiblePaths: ['src/a.ts'],
      patchLength: 200,
    }),
    true,
  );
  sync.apply({
    scopeKey: 'working:default',
    singleFileMode: true,
    rows: rowsFor(['src/a.ts'], true),
    patchLength: 200,
    scrollOffset: 120,
  });
  assert.deepEqual([...remountedView.collapsed], []);

  remountedView.setPatchPaths(['src/a.ts', 'src/b.ts']);
  assert.equal(
    sync.observe({
      scopeKey: 'working:default',
      singleFileMode: false,
      visiblePaths: ['src/a.ts', 'src/b.ts'],
      patchLength: 420,
    }),
    true,
  );
  sync.apply({
    scopeKey: 'working:default',
    singleFileMode: false,
    rows: rowsFor(['src/a.ts', 'src/b.ts'], false),
    patchLength: 420,
    scrollOffset: 120,
  });
  assert.deepEqual([...remountedView.collapsed].sort(), ['src/a.ts', 'src/b.ts']);
  assert.equal(remountedView.scrollCalls, 2);

  // Unbinding via bind(undefined) and rebinding a new view resets instance state cleanly.
  assert.equal(sync.bind(undefined), true);
  const thirdView = createFakeDiffView();
  assert.equal(sync.bind(thirdView), true);
  assert.equal(
    sync.apply({
      scopeKey: 'working:default',
      singleFileMode: false,
      rows: rowsFor(['src/a.ts', 'src/b.ts']),
      patchLength: 420,
      scrollOffset: 120,
    }),
    true,
  );
  assert.deepEqual([...thirdView.collapsed].sort(), ['src/a.ts', 'src/b.ts']);

  // Bulk collapse/expand preserves hidden paths and treats empty visible rows as a no-op.
  const existing = { 'src/a.ts': true, 'src/b.ts': false };
  assert.equal(mergeCollapsedDiffPaths(existing, [], true), null);
  assert.equal(mergeCollapsedDiffPaths(existing, [], false), null);
  assert.deepEqual(mergeCollapsedDiffPaths(existing, ['src/b.ts'], true), {
    'src/a.ts': true,
    'src/b.ts': true,
  });
  assert.deepEqual(mergeCollapsedDiffPaths(existing, ['src/b.ts'], false), {
    'src/a.ts': true,
    'src/b.ts': false,
  });
});
