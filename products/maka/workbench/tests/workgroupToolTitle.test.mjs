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
import { canonicalCallForTool, projectProcessGroups } from '../app/processGroups.ts';
import { runningToolActivityTitle, updateToolActivity } from '../app/toolActivity.ts';

const labels = {
  preparing: 'Preparing tool',
  running: 'Running tool',
  displayText: (value) => (value.kind === 'plain' ? value.text : value.key),
  activityTitle: (call) => (call.title?.kind === 'plain' ? call.title.text : (call.name ?? 'Tool')),
};

function workRow(work, overrides = {}) {
  return {
    key: overrides.key ?? 'work-1',
    field: 'body',
    role: 'tool_call',
    text: '',
    turnId: 'turn-1',
    sequence: 2,
    position: { kind: 'live', sequence: 2, fact: 'f-2', itemIndex: 0 },
    order: { path: [2], itemIndex: 0 },
    work: {
      end: {
        position: { kind: 'live', sequence: 2, fact: 'f-2', itemIndex: 0 },
        field: 'body',
        offset: 0,
      },
      kinds: [{ kind: 'tool', presentation: 'maka.workspace.Shell@1/Shell' }],
      last: { kind: 'tool', presentation: 'maka.workspace.Shell@1/Shell' },
      thoughts: 0,
      tools: 1,
      messages: 0,
      imageCount: 0,
      images: [],
      ...work,
    },
    ...overrides,
  };
}

function nativeActivity(overrides) {
  return {
    runId: 'run-1',
    turnId: 'turn-1',
    toolUseId: 'tu-shell',
    startSequence: 2,
    name: 'Shell',
    source: 'native',
    phase: 'preparing',
    inputReady: true,
    detail: '',
    ...overrides,
  };
}

test('folded WorkGroup resolves direct Shell title before expanding step rows', () => {
  const activity = nativeActivity({ toolUseId: 'tu-shell', phase: 'preparing' });
  const projected = projectProcessGroups({
    rows: [
      workRow({
        firstToolUseId: 'tu-shell',
        lastToolUseId: 'tu-shell',
        lastCall: {
          name: 'Shell',
          origin: 'model',
          ancestorToolUseIds: [],
          presentation: 'maka.workspace.Shell@1/Shell',
          title: { kind: 'plain', text: 'Run unit tests' },
          pending: true,
          dispatched: true,
          position: { kind: 'live', sequence: 2, fact: 'f-2', itemIndex: 0 },
        },
      }),
    ],
    toolActivity: [activity],
    activeTurnId: 'turn-1',
  });

  const group = projected.entries.find((entry) => entry.kind === 'process');
  assert.ok(group);
  assert.deepEqual(group.rowIds, []);
  const call = canonicalCallForTool(activity, [group], (id) => projected.rowsById.get(id));
  assert.equal(call?.title?.text, 'Run unit tests');
  assert.equal(runningToolActivityTitle(activity, call, labels), 'Running tool · Run unit tests');
});

test('folded WorkGroup resolves Code Mode nested Shell title over outer exec wrapper', () => {
  const execActivity = nativeActivity({
    toolUseId: 'tu-exec',
    name: 'exec',
    phase: 'running',
    title: { kind: 'plain', text: 'Run script' },
  });
  const projected = projectProcessGroups({
    rows: [
      workRow({
        firstToolUseId: 'tu-exec',
        lastToolUseId: 'tu-child-shell',
        lastCall: {
          name: 'Shell',
          origin: 'code_mode',
          ancestorToolUseIds: ['tu-exec'],
          presentation: 'maka.workspace.Shell@1/Shell',
          title: { kind: 'plain', text: 'Check git status' },
          pending: true,
          dispatched: true,
          position: { kind: 'live', sequence: 5, fact: 'f-5', itemIndex: 0 },
        },
      }),
    ],
    toolActivity: [execActivity],
    activeTurnId: 'turn-1',
  });

  const group = projected.entries.find((entry) => entry.kind === 'process');
  assert.ok(group);
  assert.deepEqual(group.rowIds, []);
  const call = canonicalCallForTool(execActivity, [group], (id) => projected.rowsById.get(id));
  assert.equal(call?.title?.text, 'Check git status');
  assert.equal(
    runningToolActivityTitle(execActivity, call, labels),
    'Running tool · Check git status',
  );
});

test('multi-tool folded WorkGroup does not leak previous tool lastCall onto a new preparing tool', () => {
  const newShell = nativeActivity({
    toolUseId: 'tu-shell-2',
    name: 'Shell',
    startSequence: 6,
    phase: 'preparing',
  });
  const projected = projectProcessGroups({
    rows: [
      workRow({
        firstToolUseId: 'tu-read-1',
        lastToolUseId: 'tu-read-1',
        lastCall: {
          name: 'Read',
          origin: 'model',
          ancestorToolUseIds: [],
          presentation: 'maka.workspace.Files@1/Read',
          title: { kind: 'plain', text: 'Read Cargo.toml' },
          pending: false,
          dispatched: true,
          position: { kind: 'live', sequence: 2, fact: 'f-2', itemIndex: 0 },
        },
      }),
    ],
    toolActivity: [newShell],
    activeTurnId: 'turn-1',
  });

  const group = projected.entries.find((entry) => entry.kind === 'process');
  assert.ok(group);
  const call = canonicalCallForTool(newShell, [group], (id) => projected.rowsById.get(id));
  assert.equal(call, undefined);
  assert.equal(runningToolActivityTitle(newShell, call, labels), 'Preparing tool');
});

test('runningToolActivityTitle renders call title even when presentation is null', () => {
  const activity = nativeActivity({
    toolUseId: 'tu-custom',
    name: 'CustomTool',
    phase: 'preparing',
  });
  const title = runningToolActivityTitle(
    activity,
    {
      name: 'CustomTool',
      dispatched: true,
      presentation: null,
      title: { kind: 'plain', text: 'Inspect deployment' },
    },
    labels,
  );
  assert.equal(title, 'Running tool · Inspect deployment');
});

test('updateToolActivity switches preparing native tool to running with title on tool_dispatched', () => {
  let active = updateToolActivity([], {
    sequence: 10,
    runId: 'run-1',
    turnId: 'turn-1',
    fact: {
      kind: 'tool_input_ready',
      toolUseId: 'tu-shell',
      stepId: 'step-1',
      attemptId: 'att-1',
      name: 'Shell',
      providerExecuted: false,
    },
  });
  assert.equal(active[0]?.phase, 'preparing');
  assert.equal(active[0]?.title, undefined);

  active = updateToolActivity(active, {
    sequence: 11,
    runId: 'run-1',
    turnId: 'turn-1',
    fact: {
      kind: 'tool_dispatched',
      toolUseId: 'tu-shell',
      name: 'Shell',
      title: { kind: 'plain', text: 'Run cargo test' },
    },
  });
  assert.equal(active.length, 1);
  assert.equal(active[0]?.phase, 'running');
  assert.equal(active[0]?.startSequence, 10);
  assert.equal(active[0]?.stepId, 'step-1');
  assert.equal(active[0]?.attemptId, 'att-1');
  assert.deepEqual(active[0]?.title, { kind: 'plain', text: 'Run cargo test' });
  assert.equal(
    runningToolActivityTitle(active[0], undefined, labels),
    'Running tool · Run cargo test',
  );
});
