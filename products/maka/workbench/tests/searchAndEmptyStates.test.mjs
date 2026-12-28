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
import { buildLaunchpadSearchEntries, parseLaunchpadPrNumber } from '../app/stage/launchpadCore.ts';
import {
  beginRoomSearch,
  canJumpRoomSearch,
  resolveRoomSearchError,
  resolveRoomSearchSuccess,
} from '../app/roomMessage.ts';
import { canShowSingleFilePager, mergeCollapsedDiffPaths } from '../app/workingChanges.ts';

test('Launchpad instant search drops stale async results on query change and matches visible Enter order', () => {
  const oldFile = { path: 'old.txt' };
  const noteStage = { id: 'note-8', title: 'Release note 8' };
  const pr8 = { number: 8, title: 'Fix note 8' };
  const pr18 = { number: 18, title: 'Follow-up 18' };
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

test('Room search state machine keeps loading, error, empty, and results mutually exclusive and blocks stale jumps', () => {
  // Blank query stays idle.
  assert.deepEqual(beginRoomSearch('   '), { kind: 'idle' });

  // Starting search for "alpha" enters loading and blocks jumps.
  let state = beginRoomSearch('alpha');
  assert.deepEqual(state, { kind: 'loading', query: 'alpha' });
  assert.equal(canJumpRoomSearch(state, 'alpha'), false);

  // Success with items enters results and allows jumping only while query matches.
  state = resolveRoomSearchSuccess('alpha', [{ id: 'm1' }]);
  assert.equal(state.kind, 'results');
  assert.equal(canJumpRoomSearch(state, 'alpha'), true);
  assert.equal(canJumpRoomSearch(state, 'beta'), false);

  // Switching query to "beta" clears old results immediately into loading.
  state = beginRoomSearch('beta');
  assert.deepEqual(state, { kind: 'loading', query: 'beta' });
  assert.equal(canJumpRoomSearch(state, 'beta'), false);

  // Failure transitions exclusively to error (never empty or stale results).
  state = resolveRoomSearchError('beta', 'network down');
  assert.deepEqual(state, { kind: 'error', query: 'beta', message: 'network down' });
  assert.equal(canJumpRoomSearch(state, 'beta'), false);

  // Success with 0 items transitions exclusively to empty.
  state = resolveRoomSearchSuccess('gamma', []);
  assert.deepEqual(state, { kind: 'empty', query: 'gamma' });
  assert.equal(canJumpRoomSearch(state, 'gamma'), false);
});

test('ChangesStudio hides single-file pager on zero filtered rows and preserves collapsedPaths', () => {
  assert.equal(canShowSingleFilePager(true, 0), false);
  assert.equal(canShowSingleFilePager(true, 3), true);
  assert.equal(canShowSingleFilePager(false, 3), false);

  const existing = { 'src/a.ts': true, 'src/b.ts': false };

  // Bulk collapse/expand with 0 matching files is a no-op and never wipes existing collapse state.
  assert.equal(mergeCollapsedDiffPaths(existing, [], true), null);
  assert.equal(mergeCollapsedDiffPaths(existing, [], false), null);

  // Bulk collapse on a filtered subset updates only matching paths and keeps hidden paths intact.
  assert.deepEqual(mergeCollapsedDiffPaths(existing, ['src/b.ts'], true), {
    'src/a.ts': true,
    'src/b.ts': true,
  });
  assert.deepEqual(mergeCollapsedDiffPaths(existing, ['src/b.ts'], false), {
    'src/a.ts': true,
    'src/b.ts': false,
  });
});
