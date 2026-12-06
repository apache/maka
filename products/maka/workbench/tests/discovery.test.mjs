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
  approvedDiscoveryNames,
  selectedDiscoveryTools,
  discoveryInput,
  discoveryTasks,
} from '../app/discoveryCore.ts';
import { quoteBotMessage } from '../app/botTranscriptCore.ts';
import { activityMessage } from '../app/history.ts';

test('discovery worker openings are activity, not messages sent by the user', () => {
  assert.equal(
    activityMessage({ kind: 'discovery', taskId: 'task-123', title: 'Check releases' }),
    true,
  );
  assert.equal(activityMessage(undefined), false);
});

const approval = {
  target: {
    sessionId: 'bot',
    workspace: { path: '/sample' },
    permissions: { access: 'read_only', requestPermissions: false },
    boundaryRevision: 3,
    binding: null,
  },
  model: { connectionId: 'selected', modelId: 'deepseek' },
  thinkingLevel: null,
};

test('approval pins the displayed scope and model and rejects invalid intervals', () => {
  const input = discoveryInput(approval, 'Discovery', ' Check new changes ', 30, 1000, 'UTC');
  assert.deepEqual(input.task.effect, { kind: 'discovery', ...approval, workerTools: 'read_only' });
  assert.equal(input.task.intentBody, 'Check new changes');
  const broad = discoveryInput(approval, 'Discovery', '  ', 30, 1000, 'UTC');
  assert.equal(broad.task.intentBody, '');
  assert.deepEqual(broad.task.effect, input.task.effect);
  assert.deepEqual(input.task.schedule, {
    kind: 'interval',
    everySeconds: 1800,
    startAt: 1801000,
    cadence: 'after_completion',
  });
  for (const minutes of [0, -1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER]) {
    assert.throws(() => discoveryInput(approval, 'Discovery', 'check', minutes, 1000, 'UTC'));
  }
});

test('editing a grant keeps exact names and categories as the catalog changes', () => {
  const preview = {
    names: ['DiscoveryComplete', 'NewReader', 'Note', 'Read'],
    groups: { NewReader: 'read_files', Note: 'commands', Read: 'read_files' },
  };
  const selected = selectedDiscoveryTools(preview, { Read: 'read_files', Note: 'read_files' });
  assert.deepEqual(approvedDiscoveryNames(preview, selected), ['DiscoveryComplete', 'Read']);
  assert.deepEqual(selectedDiscoveryTools(preview, null, ['Read', 'DiscoveryComplete']), {
    Read: 'read_files',
  });
  assert.deepEqual(approvedDiscoveryNames(preview, {}), ['DiscoveryComplete']);
  const draftGroups = new Map([['read_files', new Set(['Read'])]]);
  assert.deepEqual(selectedDiscoveryTools(preview, { Note: 'commands' }, undefined, draftGroups), {
    Note: 'commands',
    Read: 'read_files',
  });
});

test('plugin management requires a new choice when an extension changes category', () => {
  const preview = {
    names: ['Configure', 'DiscoveryComplete', 'Lookup'],
    groups: { Configure: 'plugin_management', Lookup: 'other' },
  };
  const oldSelection = { Configure: 'other', Lookup: 'other' };
  assert.deepEqual(selectedDiscoveryTools(preview, oldSelection, preview.names), {
    Lookup: 'other',
  });
  // A preset-only plan can already have an exact approved list.
  assert.deepEqual(selectedDiscoveryTools(preview, undefined, ['Configure']), {
    Configure: 'plugin_management',
  });
});

test('discovery listing carries catalogue revision through all pages and rejects a raced snapshot', async () => {
  const first = { kind: 'page', revision: 5, tasks: [{ id: 'a' }], nextCursor: 'a' };
  const seen = [];
  const tasks = await discoveryTasks(first, async (cursor, revision) => {
    seen.push([cursor, revision]);
    return { kind: 'page', revision: 5, tasks: [{ id: 'b' }], nextCursor: null };
  });
  assert.deepEqual(tasks, [{ id: 'a' }, { id: 'b' }]);
  assert.deepEqual(seen, [['a', 5]]);
  await assert.rejects(
    discoveryTasks(first, async () => ({ kind: 'changed', revision: 6 })),
    /page_changed/,
  );
});

test('quoting an older publication retains its exact outbox and turn identity', () => {
  const publication = {
    sequence: 7,
    turnId: 'older-turn',
    text: 'Original finding',
    discovery: { recordId: 'record', workerSessionId: 'worker', workerTurnId: 'worker-turn' },
  };
  assert.deepEqual(quoteBotMessage(publication, 'bot', 'Discovery', 'finding', 1234), {
    text: 'finding',
    label: 'Discovery',
    sourceMessageId: 'bot/7',
    sourceTurnId: 'older-turn',
    source: { sessionId: 'bot', sessionName: 'Discovery', capturedAt: 1234, truncated: false },
  });
});

test('editing an approved plan preserves cadence, fire limit and expiry unless the interval changes', () => {
  const existing = {
    task: {
      schedule: { kind: 'interval', everySeconds: 1800, startAt: 5000 },
      maxFires: 4,
      expiresAt: 9000000,
    },
    timezone: 'Asia/Shanghai',
    misfire: 'skip',
  };
  const kept = discoveryInput(approval, 'Discovery', '', 30, 10000, 'UTC', existing);
  assert.equal(kept.task.effect.workerTools, 'read_only');
  assert.equal(kept.task.intentBody, '');
  assert.deepEqual(kept.task.schedule, existing.task.schedule);
  assert.equal(kept.task.maxFires, 4);
  assert.equal(kept.task.expiresAt, 9000000);
  assert.equal(kept.timezone, 'Asia/Shanghai');
  assert.equal(kept.misfire, 'skip');
  const explicitlyChanged = discoveryInput(approval, 'Discovery', '', 30, 10000, 'UTC', existing, {
    workerTools: 'session',
  });
  assert.equal(explicitlyChanged.task.effect.workerTools, 'session');
  const changed = discoveryInput(
    approval,
    'Discovery',
    'Revised instructions',
    60,
    10000,
    'UTC',
    existing,
  );
  assert.deepEqual(changed.task.schedule, {
    kind: 'interval',
    everySeconds: 3600,
    startAt: 3610000,
    cadence: 'fixed',
  });
  const once = {
    ...existing,
    task: { ...existing.task, schedule: { kind: 'once', runAt: 90000 } },
  };
  assert.deepEqual(
    discoveryInput(approval, 'Discovery', 'Revised instructions', 30, 10000, 'UTC', once).task
      .schedule,
    once.task.schedule,
  );
});

test('editing second-based plans preserves their original seconds and cadence', () => {
  for (const seconds of [1, 31, 90, 3599]) {
    const schedule = { kind: 'interval', everySeconds: seconds, startAt: 5000 };
    const existing = { task: { schedule }, timezone: 'UTC', misfire: 'latest' };
    const edited = discoveryInput(
      approval,
      'Discovery',
      'Only changed instructions',
      Number(String(seconds / 60)),
      10000,
      'UTC',
      existing,
    );
    assert.deepEqual(edited.task.schedule, schedule);
    assert.equal(edited.task.intentBody, 'Only changed instructions');

    const timing = discoveryInput(approval, 'Discovery', '', seconds / 60, 10000, 'UTC', existing, {
      cadence: 'after_completion',
    });
    assert.equal(timing.task.schedule.everySeconds, seconds);
    assert.equal(timing.task.schedule.cadence, 'after_completion');
  }
});
