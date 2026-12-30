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
  DEFAULT_VISIBLE_WORKER_PILLS,
  RECENT_DONE_WINDOW_MS,
  deriveBakaWorkerPills,
  parseWorkerPillTitle,
  shouldShowBakaWorkerPills,
  visibleWorkerPills,
} from '../app/bakaWorkerPillsCore.ts';

function makeWorkItem(id, title, bucket, overrides = {}) {
  const updatedAt = overrides.updatedAt ?? 1_000_000;
  return {
    id,
    title,
    bucket,
    mode: 'delegated',
    statusOverride: null,
    updatedAt,
    mutedNeedsYou: false,
    openChoices: [],
    members: overrides.members ?? [
      {
        rootId: overrides.rootId ?? 'local',
        sessionId: `session-${id}`,
        title,
        adopted: false,
        archived: false,
        working: bucket === 'in_progress',
        waiting: bucket === 'needs_you',
        failed: Boolean(overrides.failed),
        updatedAt,
      },
    ],
  };
}

test('shouldShowBakaWorkerPills honors off, when_sidebar_closed, and always modes', () => {
  assert.equal(
    shouldShowBakaWorkerPills({ mode: 'off', sidebarShown: false, pillCount: 2 }),
    false,
  );
  assert.equal(shouldShowBakaWorkerPills({ mode: 'off', sidebarShown: true, pillCount: 2 }), false);

  assert.equal(
    shouldShowBakaWorkerPills({ mode: 'when_sidebar_closed', sidebarShown: true, pillCount: 2 }),
    false,
  );
  assert.equal(
    shouldShowBakaWorkerPills({ mode: 'when_sidebar_closed', sidebarShown: false, pillCount: 2 }),
    true,
  );
  assert.equal(
    shouldShowBakaWorkerPills({ mode: 'when_sidebar_closed', sidebarShown: false, pillCount: 0 }),
    false,
  );

  assert.equal(
    shouldShowBakaWorkerPills({ mode: 'always', sidebarShown: true, pillCount: 2 }),
    true,
  );
  assert.equal(
    shouldShowBakaWorkerPills({ mode: 'always', sidebarShown: false, pillCount: 2 }),
    true,
  );
  assert.equal(
    shouldShowBakaWorkerPills({ mode: 'always', sidebarShown: true, pillCount: 0 }),
    false,
  );
});

test('deriveBakaWorkerPills prioritizes waiting/failed, working, then recent idle items', () => {
  const now = 10_000_000;
  const items = [
    makeWorkItem('done-old', 'Old archived build', 'done', {
      updatedAt: now - RECENT_DONE_WINDOW_MS - 1_000,
    }),
    makeWorkItem('done-recent', 'Lint check: all clear', 'done', {
      updatedAt: now - 5 * 60 * 1000,
    }),
    makeWorkItem('working-1', 'Release notes: draft changelog', 'in_progress', {
      updatedAt: now - 10_000,
    }),
    makeWorkItem('waiting-1', 'Deploy staging: approve rollout', 'needs_you', {
      updatedAt: now - 20_000,
    }),
  ];
  const pills = deriveBakaWorkerPills({
    workItems: items,
    localWorkers: [
      {
        id: 'session-working-1',
        title: 'Release notes',
        activity: 'working',
        progress: { kind: 'tool', detail: 'Running tests' },
      },
    ],
    localRootId: 'local',
    now,
  });

  assert.deepEqual(
    pills.map((p) => [p.id, p.shortLabel, p.state, p.target?.sessionId]),
    [
      ['waiting-1', 'Deploy staging', 'waiting', 'session-waiting-1'],
      ['working-1', 'Release notes', 'working', 'session-working-1'],
      ['done-recent', 'Lint check', 'idle', 'session-done-recent'],
    ],
  );
  assert.equal(pills[1].statusDetail, 'Running tests');
});

test('deriveBakaWorkerPills falls back cleanly to local ActiveWorker list', () => {
  const pills = deriveBakaWorkerPills({
    localWorkers: [
      { id: 'w-run', title: 'CI: build package', activity: 'working' },
      { id: 'w-wait', title: 'Deploy: needs approval', activity: 'waiting' },
      { id: 'w-done', title: 'Format check', activity: 'completed' },
    ],
    localRootId: 'local',
  });

  assert.deepEqual(
    pills.map((p) => [p.id, p.state, p.target?.sessionId]),
    [
      ['w-wait', 'waiting', 'w-wait'],
      ['w-run', 'working', 'w-run'],
      ['w-done', 'completed', 'w-done'],
    ],
  );
});

test('parseWorkerPillTitle strips markdown and handles prefix separators safely', () => {
  assert.equal(parseWorkerPillTitle('**QA**: verify `radius(12)`').shortLabel, 'QA');
  assert.equal(parseWorkerPillTitle('https://example.com/pr/1').hasPrefix, false);
  assert.equal(parseWorkerPillTitle('12:30 standup').hasPrefix, false);
});

test('visibleWorkerPills slices beyond limit and expands cleanly', () => {
  const items = Array.from({ length: DEFAULT_VISIBLE_WORKER_PILLS + 3 }, (_, i) => i);
  const collapsed = visibleWorkerPills(items, false);
  assert.equal(collapsed.shown.length, DEFAULT_VISIBLE_WORKER_PILLS);
  assert.equal(collapsed.hiddenCount, 3);
  assert.equal(collapsed.canToggle, true);

  const expanded = visibleWorkerPills(items, true);
  assert.equal(expanded.shown.length, items.length);
  assert.equal(expanded.hiddenCount, 0);
  assert.equal(expanded.canToggle, true);
});
