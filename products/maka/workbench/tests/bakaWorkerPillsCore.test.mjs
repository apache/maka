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
  deriveBakaWorkerPills,
  parseWorkerPillTitle,
  shouldShowBakaWorkerPillsForMode,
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

test('shouldShowBakaWorkerPillsForMode honors off, when_sidebar_closed, and always', () => {
  assert.equal(shouldShowBakaWorkerPillsForMode('off', false), false);
  assert.equal(shouldShowBakaWorkerPillsForMode('off', true), false);

  assert.equal(shouldShowBakaWorkerPillsForMode('when_sidebar_closed', true), false);
  assert.equal(shouldShowBakaWorkerPillsForMode('when_sidebar_closed', false), true);

  assert.equal(shouldShowBakaWorkerPillsForMode('always', true), true);
  assert.equal(shouldShowBakaWorkerPillsForMode('always', false), true);
});

test('deriveBakaWorkerPills keeps authoritative creation order and excludes done items', () => {
  const items = [
    makeWorkItem('done-recent', 'Lint check: all clear', 'done', { updatedAt: 9_999_999 }),
    makeWorkItem('working-first', 'First task: created earlier', 'in_progress', { updatedAt: 100 }),
    makeWorkItem('waiting-first', 'Deploy staging: approve rollout', 'needs_you', {
      updatedAt: 50,
    }),
    makeWorkItem('working-second', 'Second task: streaming now', 'in_progress', {
      updatedAt: 9_000_000,
    }),
  ];
  const pills = deriveBakaWorkerPills({
    workItems: items,
    localWorkers: [
      {
        id: 'session-working-first',
        title: 'First task',
        activity: 'working',
        progress: { kind: 'tool', detail: 'Running tests' },
      },
      {
        id: 'session-done-recent',
        title: 'Lint check',
        activity: 'completed',
      },
    ],
    localRootId: 'local',
  });

  assert.deepEqual(
    pills.map((p) => [p.id, p.shortLabel, p.state, p.canOpen]),
    [
      ['waiting-first', 'Deploy staging', 'waiting', true],
      ['working-first', 'First task', 'working', true],
      ['working-second', 'Second task', 'working', true],
    ],
  );
  assert.equal(pills[1].statusDetail, 'Running tests');
});

test('deriveBakaWorkerPills disables offline cross-Host items and only reads online member progress', () => {
  const offlineRemote = makeWorkItem('remote-offline', 'Remote build: compile', 'in_progress', {
    rootId: 'peer-offline',
  });
  const mixedOnline = makeWorkItem('mixed', 'Deploy cluster: verify', 'in_progress', {
    members: [
      {
        rootId: 'peer-offline',
        sessionId: 'session-offline',
        title: 'Offline node',
        adopted: false,
        archived: false,
        working: true,
        waiting: false,
        failed: false,
        updatedAt: 500,
      },
      {
        rootId: 'local',
        sessionId: 'session-online',
        title: 'Local node',
        adopted: false,
        archived: false,
        working: true,
        waiting: false,
        failed: false,
        updatedAt: 100,
      },
    ],
  });

  const pills = deriveBakaWorkerPills({
    workItems: [offlineRemote, mixedOnline],
    isOnline: (rootId) => rootId === 'local',
    localWorkers: [
      {
        id: 'session-online',
        title: 'Local node',
        activity: 'working',
        progress: { kind: 'tool', detail: 'Checking health' },
      },
    ],
    localRootId: 'local',
  });

  assert.equal(pills[0].id, 'remote-offline');
  assert.equal(pills[0].canOpen, false);
  assert.equal(pills[0].target, null);

  assert.equal(pills[1].id, 'mixed');
  assert.equal(pills[1].canOpen, true);
  assert.equal(pills[1].target?.sessionId, 'session-online');
  assert.equal(pills[1].statusDetail, 'Checking health');
});

test('deriveBakaWorkerPills local fallback includes only active workers without ended receipts', () => {
  const pills = deriveBakaWorkerPills({
    localWorkers: [
      { id: 'w-run', title: 'CI: build package', activity: 'working' },
      { id: 'w-wait', title: 'Deploy: needs approval', activity: 'waiting' },
      { id: 'w-done', title: 'Format check', activity: 'completed' },
      { id: 'w-cancel', title: 'Old run', activity: 'cancelled' },
    ],
    localRootId: 'local',
  });

  assert.deepEqual(
    pills.map((p) => [p.id, p.state, p.canOpen, p.target?.sessionId]),
    [
      ['w-wait', 'waiting', true, 'w-wait'],
      ['w-run', 'working', true, 'w-run'],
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
