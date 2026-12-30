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
  appendNavStep,
  navStepForSelectedTab,
  pullRequestIdentity,
} from '../app/stage/stageHistoryCore.ts';

const pathKey = (path) => String(path);

test('pullRequestIdentity distinguishes same PR number across repositories and normalizes host case', () => {
  const repoA = {
    sessionId: 'sess-1',
    repo: { host: 'GitHub.com', owner: 'org-a', repo: 'alpha' },
    number: 7,
  };
  const repoALower = {
    sessionId: 'sess-1',
    repo: { host: 'github.com', owner: 'org-a', repo: 'alpha' },
    number: 7,
  };
  const repoB = {
    sessionId: 'sess-1',
    repo: { host: 'github.com', owner: 'org-b', repo: 'beta' },
    number: 7,
  };
  const defaultRepo = { sessionId: 'sess-1', number: 7 };

  assert.equal(pullRequestIdentity(repoA), 'pr:github.com/org-a/alpha#7');
  assert.equal(pullRequestIdentity(repoA), pullRequestIdentity(repoALower));
  assert.notEqual(pullRequestIdentity(repoA), pullRequestIdentity(repoB));
  assert.equal(pullRequestIdentity(defaultRepo), 'pr:default#7');

  // Consecutive opens of #7 in different repositories must both be recorded.
  let state = appendNavStep([], -1, { kind: 'pr', target: repoA }, pathKey);
  assert.ok(state);
  assert.equal(state.stack.length, 1);

  state = appendNavStep(state.stack, state.index, { kind: 'pr', target: repoB }, pathKey);
  assert.ok(state);
  assert.equal(state.stack.length, 2);
  assert.equal(state.index, 1);

  // Re-opening the same repo/PR number consecutively is deduplicated.
  assert.equal(
    appendNavStep(state.stack, state.index, { kind: 'pr', target: repoB }, pathKey),
    null,
  );
  // Same repo with different host casing is also deduplicated.
  const backToA = appendNavStep(state.stack, state.index, { kind: 'pr', target: repoA }, pathKey);
  assert.ok(backToA);
  assert.equal(
    appendNavStep(backToA.stack, backToA.index, { kind: 'pr', target: repoALower }, pathKey),
    null,
  );
});

test('selecting diff tabs records distinct worktrees but not the same tab twice', () => {
  const target = { area: 'worktree', path: { bytesBase64: 'Zi50eHQ=' } };
  const main = navStepForSelectedTab({ kind: 'diff', identity: 'main', model: { target } });
  const linked = navStepForSelectedTab({
    kind: 'diff',
    identity: 'linked',
    model: { target: { ...target, worktreePath: '/linked' } },
  });

  const next = appendNavStep([main], 0, linked, pathKey);
  assert.deepEqual(next?.stack, [main, linked]);
  assert.equal(appendNavStep(next.stack, next.index, linked, pathKey), null);
});

test('navStepForSelectedTab records plugin stage tabs so P -> F -> P -> Back returns to F', () => {
  let params = { view: 'board', filter: 'open' };
  const pluginTab = {
    kind: 'stage',
    contribution: { id: 'board', instance: { path: ['acme.board'] } },
    tabKey: 'board-1',
    params: () => params,
  };
  const fileTab = {
    kind: 'file',
    model: { target: { sessionId: 'sess-1', path: 'src/index.ts' } },
  };

  const stepP1 = navStepForSelectedTab(pluginTab);
  assert.deepEqual(stepP1, {
    kind: 'stage',
    route: {
      target: { path: ['acme.board'], id: 'board' },
      tabKey: 'board-1',
      params: { view: 'board', filter: 'open' },
    },
  });

  // P -> F -> P records three steps; Back from P lands on F.
  let state = appendNavStep([], -1, stepP1, pathKey);
  assert.ok(state);

  const stepF = navStepForSelectedTab(fileTab);
  assert.ok(stepF);
  assert.equal(stepF.kind, 'file');
  assert.equal(stepF.rawSource, true);
  state = appendNavStep(state.stack, state.index, stepF, pathKey);
  assert.ok(state);

  params = { view: 'board', filter: 'closed' };
  const stepP2 = navStepForSelectedTab(pluginTab);
  assert.ok(stepP2);
  state = appendNavStep(state.stack, state.index, stepP2, pathKey);
  assert.ok(state);

  assert.equal(state.stack.length, 3);
  assert.equal(state.index, 2);
  assert.equal(state.stack[state.index - 1]?.kind, 'file');
  assert.equal(state.stack[state.index - 1]?.rawSource, true);
  assert.deepEqual(state.stack[2]?.route.params, { view: 'board', filter: 'closed' });

  // Manually re-selecting a raw Markdown file tab preserves rawSource so Back returns to raw source, not Notes.
  const rawMdTab = {
    kind: 'file',
    model: { target: { sessionId: 'sess-1', path: 'docs/plan.md', title: 'plan.md' } },
  };
  const stepMd = navStepForSelectedTab(rawMdTab);
  assert.deepEqual(stepMd, {
    kind: 'file',
    target: { sessionId: 'sess-1', path: 'docs/plan.md', title: 'plan.md' },
    rawSource: true,
  });
  // History deduplication distinguishes rawSource: true from rawSource: false/undefined.
  const rawStepState = appendNavStep([], -1, stepMd, pathKey);
  assert.ok(rawStepState);
  assert.equal(appendNavStep(rawStepState.stack, rawStepState.index, stepMd, pathKey), null);
  const nonRawStepState = appendNavStep(
    rawStepState.stack,
    rawStepState.index,
    { kind: 'file', target: rawMdTab.model.target },
    pathKey,
  );
  assert.ok(nonRawStepState);
  assert.equal(nonRawStepState.stack.length, 2);

  // Selecting the same plugin tab while sitting mid-history returns null so forward history stays intact.
  assert.equal(appendNavStep(state.stack, 0, stepP1, pathKey), null);

  // Negative indices below -1 clamp safely to empty prefix.
  const clamped = appendNavStep(state.stack, -5, stepP1, pathKey);
  assert.ok(clamped);
  assert.equal(clamped.stack.length, 1);
  assert.equal(clamped.index, 0);

  // Image and media tabs do not push navigation steps.
  assert.equal(navStepForSelectedTab({ kind: 'image' }), null);
  assert.equal(navStepForSelectedTab({ kind: 'media' }), null);
});
