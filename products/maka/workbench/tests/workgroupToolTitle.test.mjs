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
import { advanceWorkMetadataThrough, applyWorkTailThought } from '../app/history.ts';
import {
  activeGroupToolActivity,
  canonicalCallForTool,
  projectProcessGroups,
  groupHasAgentMessages,
  groupLatestToolPresentation,
  resolvedWorkKinds,
  resolveActiveGroupTitle,
  shouldSuppressRedundantWorkingGroup,
} from '../app/processGroups.ts';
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

test('settled Code Mode child B does not impersonate running child A in folded or expanded views', () => {
  const execActivity = nativeActivity({
    toolUseId: 'tu-exec',
    name: 'exec',
    phase: 'running',
    title: { kind: 'plain', text: 'Run script' },
  });
  const settledChildB = {
    name: 'Read',
    origin: 'code_mode',
    ancestorToolUseIds: ['tu-exec'],
    presentation: 'maka.workspace.Files@1/Read',
    title: { kind: 'plain', text: 'Read README.md' },
    pending: false,
    dispatched: true,
    position: { kind: 'live', sequence: 6, fact: 'f-6', itemIndex: 0 },
  };
  const runningChildA = {
    name: 'Shell',
    origin: 'code_mode',
    ancestorToolUseIds: ['tu-exec'],
    presentation: 'maka.workspace.Shell@1/Shell',
    title: { kind: 'plain', text: 'Long cargo build' },
    pending: true,
    dispatched: true,
    position: { kind: 'live', sequence: 4, fact: 'f-4', itemIndex: 0 },
  };

  // Folded: work.lastCall is settled B, so B must not be returned as the running tool.
  const folded = projectProcessGroups({
    rows: [
      workRow({
        firstToolUseId: 'tu-exec',
        lastToolUseId: 'tu-child-b',
        lastCall: settledChildB,
      }),
    ],
    toolActivity: [execActivity],
    activeTurnId: 'turn-1',
  });
  const foldedGroup = folded.entries.find((entry) => entry.kind === 'process');
  assert.ok(foldedGroup);
  const foldedCall = canonicalCallForTool(execActivity, [foldedGroup], (id) =>
    folded.rowsById.get(id),
  );
  assert.equal(foldedCall, undefined);
  assert.equal(
    runningToolActivityTitle(execActivity, foldedCall, labels),
    'Running tool · Run script',
  );

  // Direct call to runningToolActivityTitle with a settled child also refuses to impersonate B.
  assert.equal(
    runningToolActivityTitle(execActivity, settledChildB, labels),
    'Running tool · Run script',
  );

  // Expanded: step rows hold both running A and settled B -> must pick active A, not settled B.
  const expanded = projectProcessGroups({
    rows: [
      workRow(
        {
          firstToolUseId: 'tu-exec',
          lastToolUseId: 'tu-child-b',
          lastCall: settledChildB,
        },
        { metadataThrough: 20 },
      ),
      {
        key: 'row-a',
        field: 'tool',
        role: 'tool_call',
        text: '',
        turnId: 'turn-1',
        sequence: 4,
        metadataThrough: 20,
        position: runningChildA.position,
        order: { path: [4], itemIndex: 0 },
        tool: { toolUseId: 'tu-child-a', call: runningChildA },
      },
      {
        key: 'row-b',
        field: 'tool',
        role: 'tool_call',
        text: '',
        turnId: 'turn-1',
        sequence: 6,
        metadataThrough: 20,
        position: settledChildB.position,
        order: { path: [6], itemIndex: 0 },
        tool: {
          toolUseId: 'tu-child-b',
          call: settledChildB,
          result: { isError: false, settlement: 'returned', position: settledChildB.position },
        },
      },
    ],
    toolActivity: [execActivity],
    activeTurnId: 'turn-1',
  });
  const expandedGroup = expanded.entries.find((entry) => entry.kind === 'process');
  assert.ok(expandedGroup);
  const expandedCall = canonicalCallForTool(execActivity, [expandedGroup], (id) =>
    expanded.rowsById.get(id),
  );
  assert.equal(expandedCall?.title?.text, 'Long cargo build');
  assert.equal(
    runningToolActivityTitle(execActivity, expandedCall, labels),
    'Running tool · Long cargo build',
  );
});

test('re-folded group prefers newer WorkGroup summary C over stale cached step row B', () => {
  const execActivity = nativeActivity({
    toolUseId: 'tu-exec',
    name: 'exec',
    phase: 'running',
  });
  const staleChildB = {
    name: 'Shell',
    origin: 'code_mode',
    ancestorToolUseIds: ['tu-exec'],
    presentation: 'maka.workspace.Shell@1/Shell',
    title: { kind: 'plain', text: 'Old step B' },
    pending: true,
    dispatched: true,
    position: { kind: 'live', sequence: 4, fact: 'f-4', itemIndex: 0 },
  };
  const freshChildC = {
    name: 'Shell',
    origin: 'code_mode',
    ancestorToolUseIds: ['tu-exec'],
    presentation: 'maka.workspace.Shell@1/Shell',
    title: { kind: 'plain', text: 'New step C' },
    pending: true,
    dispatched: true,
    position: { kind: 'live', sequence: 8, fact: 'f-8', itemIndex: 0 },
  };

  // Expanded at cut 10 (cached row B still marked pending), then folded while follow() advanced work to cut 20 (C).
  const projected = projectProcessGroups({
    rows: [
      workRow(
        {
          firstToolUseId: 'tu-exec',
          lastToolUseId: 'tu-child-c',
          lastCall: freshChildC,
        },
        { metadataThrough: 20 },
      ),
      {
        key: 'row-b',
        field: 'tool',
        role: 'tool_call',
        text: '',
        turnId: 'turn-1',
        sequence: 4,
        metadataThrough: 10,
        position: staleChildB.position,
        order: { path: [4], itemIndex: 0 },
        tool: { toolUseId: 'tu-child-b', call: staleChildB },
      },
    ],
    toolActivity: [execActivity],
    activeTurnId: 'turn-1',
  });
  const group = projected.entries.find((entry) => entry.kind === 'process');
  assert.ok(group);
  const call = canonicalCallForTool(execActivity, [group], (id) => projected.rowsById.get(id));
  assert.equal(call?.title?.text, 'New step C');
  assert.equal(runningToolActivityTitle(execActivity, call, labels), 'Running tool · New step C');

  // If B settled after re-folding and no new child started, stale cached B must not be returned either.
  const settledOnly = projectProcessGroups({
    rows: [
      workRow(
        {
          firstToolUseId: 'tu-exec',
          lastToolUseId: 'tu-child-b',
          lastCall: { ...staleChildB, pending: false },
        },
        { metadataThrough: 20 },
      ),
      {
        key: 'row-b',
        field: 'tool',
        role: 'tool_call',
        text: '',
        turnId: 'turn-1',
        sequence: 4,
        metadataThrough: 10,
        position: staleChildB.position,
        order: { path: [4], itemIndex: 0 },
        tool: { toolUseId: 'tu-child-b', call: staleChildB },
      },
    ],
    toolActivity: [execActivity],
    activeTurnId: 'turn-1',
  });
  const settledGroup = settledOnly.entries.find((entry) => entry.kind === 'process');
  assert.ok(settledGroup);
  const settledCall = canonicalCallForTool(execActivity, [settledGroup], (id) =>
    settledOnly.rowsById.get(id),
  );
  assert.equal(settledCall, undefined);
});

test('GroupHeader matches hidden outer exec caller and selects active child A over settled B', () => {
  const execActivity = nativeActivity({
    toolUseId: 'tu-exec',
    name: 'exec',
    phase: 'running',
    title: { kind: 'plain', text: 'Run script' },
  });
  const execCall = {
    name: 'exec',
    origin: 'model',
    ancestorToolUseIds: [],
    presentation: null,
    title: { kind: 'plain', text: 'Run script' },
    pending: true,
    dispatched: true,
    position: { kind: 'live', sequence: 2, fact: 'f-2', itemIndex: 0 },
  };
  const runningChildA = {
    name: 'Shell',
    origin: 'code_mode',
    ancestorToolUseIds: ['tu-exec'],
    presentation: 'maka.workspace.Shell@1/Shell',
    title: { kind: 'plain', text: 'long-A' },
    pending: true,
    dispatched: true,
    position: { kind: 'live', sequence: 4, fact: 'f-4', itemIndex: 0 },
  };
  const settledChildB = {
    name: 'Shell',
    origin: 'code_mode',
    ancestorToolUseIds: ['tu-exec'],
    presentation: 'maka.workspace.Shell@1/Shell',
    title: { kind: 'plain', text: 'short-B' },
    pending: false,
    dispatched: true,
    position: { kind: 'live', sequence: 6, fact: 'f-6', itemIndex: 0 },
  };
  const headerLabels = {
    waitingForUser: 'Waiting for your response',
    waitingToRetry: 'Waiting to retry',
    analyzing: 'Analyzing the request',
    working: 'Working…',
    ...labels,
  };

  // Expanded: outer exec row + running child A + settled child B.
  // projectProcessGroups hides outer exec from group.rowIds and group.toolIds.
  const expanded = projectProcessGroups({
    rows: [
      workRow(
        {
          firstToolUseId: 'tu-exec',
          lastToolUseId: 'tu-child-b',
          lastCall: settledChildB,
        },
        { metadataThrough: 20 },
      ),
      {
        key: 'row-exec',
        field: 'tool',
        role: 'tool_call',
        text: '',
        turnId: 'turn-1',
        sequence: 2,
        metadataThrough: 20,
        position: execCall.position,
        order: { path: [2], itemIndex: 0 },
        tool: { toolUseId: 'tu-exec', call: execCall },
      },
      {
        key: 'row-a',
        field: 'tool',
        role: 'tool_call',
        text: '',
        turnId: 'turn-1',
        sequence: 4,
        metadataThrough: 20,
        position: runningChildA.position,
        order: { path: [4], itemIndex: 0 },
        tool: { toolUseId: 'tu-child-a', call: runningChildA },
      },
      {
        key: 'row-b',
        field: 'tool',
        role: 'tool_call',
        text: '',
        turnId: 'turn-1',
        sequence: 6,
        metadataThrough: 20,
        position: settledChildB.position,
        order: { path: [6], itemIndex: 0 },
        tool: {
          toolUseId: 'tu-child-b',
          call: settledChildB,
          result: { isError: false, settlement: 'returned', position: settledChildB.position },
        },
      },
    ],
    toolActivity: [execActivity],
    activeTurnId: 'turn-1',
  });
  const expandedGroup = expanded.entries.find((entry) => entry.kind === 'process');
  assert.ok(expandedGroup);
  // Outer exec is hidden from shown toolIds/rowIds, yet activeGroupToolActivity still matches it.
  assert.ok(!expandedGroup.toolIds.includes('tu-exec'));
  const rowLookup = (id) => expanded.rowsById.get(id);
  const matchedTool = activeGroupToolActivity(
    expandedGroup,
    [execActivity],
    'run-1',
    'turn-1',
    rowLookup,
  );
  assert.equal(matchedTool?.toolUseId, 'tu-exec');
  assert.equal(
    resolveActiveGroupTitle({
      group: expandedGroup,
      activity: { kind: 'working', detail: '' },
      tool: matchedTool,
      row: rowLookup,
      desktop: true,
      labels: headerLabels,
    }),
    'Running tool · long-A',
  );
  // Even without live toolActivity (e.g. mid-run reconnect), fallback picks active A over settled B.
  assert.equal(
    resolveActiveGroupTitle({
      group: expandedGroup,
      activity: { kind: 'working', detail: '' },
      tool: undefined,
      row: rowLookup,
      desktop: true,
      labels: headerLabels,
    }),
    'long-A',
  );

  // Cached B still marked pending at cut 10, while fresher summary at cut 20 confirmed B settled.
  const staleCache = projectProcessGroups({
    rows: [
      workRow(
        {
          firstToolUseId: 'tu-exec',
          lastToolUseId: 'tu-child-b',
          lastCall: settledChildB,
        },
        { metadataThrough: 20 },
      ),
      {
        key: 'row-b',
        field: 'tool',
        role: 'tool_call',
        text: '',
        turnId: 'turn-1',
        sequence: 6,
        metadataThrough: 10,
        position: settledChildB.position,
        order: { path: [6], itemIndex: 0 },
        tool: { toolUseId: 'tu-child-b', call: { ...settledChildB, pending: true } },
      },
    ],
    toolActivity: [execActivity],
    activeTurnId: 'turn-1',
  });
  const staleGroup = staleCache.entries.find((entry) => entry.kind === 'process');
  assert.ok(staleGroup);
  assert.ok(!staleGroup.toolIds.includes('tu-exec'));
  const staleRowLookup = (id) => staleCache.rowsById.get(id);
  const staleMatchedTool = activeGroupToolActivity(
    staleGroup,
    [execActivity],
    'run-1',
    'turn-1',
    staleRowLookup,
  );
  assert.equal(staleMatchedTool?.toolUseId, 'tu-exec');
  assert.equal(
    resolveActiveGroupTitle({
      group: staleGroup,
      activity: { kind: 'working', detail: '' },
      tool: staleMatchedTool,
      row: staleRowLookup,
      desktop: true,
      labels: headerLabels,
    }),
    'Running tool · Run script',
  );
});

test('tailThought and empty follow advance tail WorkGroup metadataThrough monotonically', () => {
  const thoughtPos = { kind: 'live', sequence: 2, fact: 'f-2', itemIndex: 0 };
  const initial = workRow(
    {
      end: { position: thoughtPos, field: 'thinking', offset: 5 },
      kinds: [{ kind: 'thought' }],
      last: { kind: 'thought' },
      thoughts: 1,
      tools: 0,
      lastThought: { position: thoughtPos, offset: 5, text: 'step1' },
    },
    { metadataThrough: 10 },
  );

  // Continuous tailThought updates advance both thought state and metadataThrough.
  const afterThought = advanceWorkMetadataThrough(
    applyWorkTailThought(initial, { position: thoughtPos, offset: 12, text: 'step1 step2' }),
    15,
  );
  assert.equal(afterThought.work.lastThought.text, 'step1 step2');
  assert.equal(afterThought.work.end.offset, 12);
  assert.equal(afterThought.metadataThrough, 15);

  // Empty follow with no tailThought still advances metadataThrough monotonically.
  const afterEmpty = advanceWorkMetadataThrough(afterThought, 22);
  assert.equal(afterEmpty.metadataThrough, 22);

  // Older/equal response.through does not regress metadataThrough or allocate a new row.
  assert.equal(advanceWorkMetadataThrough(afterEmpty, 22), afterEmpty);
  assert.equal(advanceWorkMetadataThrough(afterEmpty, 18), afterEmpty);

  // Non-work rows are left untouched.
  const plainRow = {
    key: 'msg-1',
    field: 'body',
    role: 'assistant',
    text: 'hi',
    metadataThrough: 10,
  };
  assert.equal(advanceWorkMetadataThrough(plainRow, 30), plainRow);
});

test('groupHasAgentMessages detects agent message groups and avoids duplicate generic Working… header', () => {
  const agentMsgRow = {
    key: 'row-agent-msg',
    field: 'body',
    role: 'user',
    text: 'status update',
    turnId: 'turn-1',
    sequence: 2,
    origin: { kind: 'session', execution: { sessionId: 'sess-worker-1' } },
  };
  const groupWithMsg = {
    key: 'group-1',
    turnKey: 'turn-1',
    closed: false,
    rowIds: ['row-agent-msg'],
    toolIds: [],
    members: [],
  };
  const rowLookup = (id) => (id === 'row-agent-msg' ? agentMsgRow : undefined);

  assert.equal(groupHasAgentMessages(groupWithMsg, rowLookup), true);
  assert.equal(
    resolveActiveGroupTitle({
      group: groupWithMsg,
      activity: { kind: 'working', detail: '' },
      tool: undefined,
      row: rowLookup,
      desktop: true,
      fallbackTitle: 'Agent messages',
      labels: {
        waitingForUser: 'Waiting for your response',
        waitingToRetry: 'Waiting to retry',
        analyzing: 'Analyzing the request',
        working: 'Working…',
        preparing: 'Preparing tool',
        running: 'Running tool',
        displayText: (text) => text,
        activityTitle: (call) => call.title ?? 'Tool',
      },
    }),
    'Agent messages',
  );

  // Empty active group on desktop with only generic "Working…" is suppressed under TurnSummary.
  assert.equal(
    shouldSuppressRedundantWorkingGroup({
      desktop: true,
      active: true,
      open: false,
      hasThoughtPeek: false,
      hasLiveTools: false,
      hasRecommendations: false,
      foldable: false,
      title: 'Working…',
      genericWorkingLabel: 'Working…',
    }),
    true,
  );
  // Foldable or non-generic groups remain visible so users can inspect them.
  assert.equal(
    shouldSuppressRedundantWorkingGroup({
      desktop: true,
      active: true,
      open: false,
      hasThoughtPeek: false,
      hasLiveTools: false,
      hasRecommendations: false,
      foldable: true,
      title: 'Agent messages',
      genericWorkingLabel: 'Working…',
    }),
    false,
  );
  // Terminal idiom is unaffected.
  assert.equal(
    shouldSuppressRedundantWorkingGroup({
      desktop: false,
      active: true,
      open: false,
      hasThoughtPeek: false,
      hasLiveTools: false,
      hasRecommendations: false,
      foldable: false,
      title: 'Working…',
      genericWorkingLabel: 'Working…',
    }),
    false,
  );

  // Suppressed -> visible transition: an empty active group starts hidden, then appears as soon as
  // a live tool arrives, a thought peek appears, a foldable step is recorded, or the group completes.
  const emptySuppressedState = {
    desktop: true,
    active: true,
    open: false,
    hasThoughtPeek: false,
    hasLiveTools: false,
    hasRecommendations: false,
    foldable: false,
    title: 'Working…',
    genericWorkingLabel: 'Working…',
  };
  assert.equal(shouldSuppressRedundantWorkingGroup(emptySuppressedState), true);
  assert.equal(
    shouldSuppressRedundantWorkingGroup({
      ...emptySuppressedState,
      hasLiveTools: true,
      foldable: true,
      title: 'Running tool · Read file',
    }),
    false,
  );
  assert.equal(
    shouldSuppressRedundantWorkingGroup({
      ...emptySuppressedState,
      hasThoughtPeek: true,
      title: 'Analyzing the request',
    }),
    false,
  );

  // Active -> completed transition: once active flips false, the group is never suppressed even if
  // no live tool ran, and shows its settled title.
  assert.equal(
    shouldSuppressRedundantWorkingGroup({
      ...emptySuppressedState,
      active: false,
    }),
    false,
  );
});

test('groupLatestToolPresentation resolves legacy GetRuntimeSnapshot rows without presentation', () => {
  const row = {
    key: 'row-snap',
    field: 'tool',
    role: 'tool_call',
    text: '',
    turnId: 'turn-1',
    sequence: 1,
    position: { kind: 'live', sequence: 1, fact: 'f-1', itemIndex: 0 },
    order: { path: [1], itemIndex: 0 },
    tool: {
      toolUseId: 'tu-snap',
      call: {
        name: 'GetRuntimeSnapshot',
        origin: 'provider',
        ancestorToolUseIds: [],
        presentation: null,
        title: null,
        pending: false,
        dispatched: true,
        position: { kind: 'live', sequence: 1, fact: 'f-1', itemIndex: 0 },
      },
    },
  };
  const projected = projectProcessGroups({
    rows: [row],
    toolActivity: [],
    activeTurnId: null,
  });
  const group = projected.entries.find((entry) => entry.kind === 'process');
  assert.ok(group);
  assert.equal(
    groupLatestToolPresentation(group, (id) => projected.rowsById.get(id)),
    'maka.agent.Builtin@1/GetRuntimeSnapshot',
  );

  // Folded workRowId-only group with single legacy null-presentation tool resolves via lastCall.
  const foldedWorkRow = workRow({
    kinds: [{ kind: 'tool', presentation: null }],
    last: { kind: 'tool', presentation: null },
    lastToolPresentation: null,
    tools: 1,
    lastCall: row.tool.call,
  });
  const foldedProjected = projectProcessGroups({
    rows: [foldedWorkRow],
    toolActivity: [],
    activeTurnId: null,
  });
  const foldedGroup = foldedProjected.entries.find((entry) => entry.kind === 'process');
  assert.ok(foldedGroup);
  assert.equal(
    groupLatestToolPresentation(foldedGroup, (id) => foldedProjected.rowsById.get(id)),
    'maka.agent.Builtin@1/GetRuntimeSnapshot',
  );
  const resolvedKinds = resolvedWorkKinds(foldedWorkRow.work);
  assert.deepEqual(resolvedKinds, [
    { kind: 'tool', presentation: 'maka.agent.Builtin@1/GetRuntimeSnapshot' },
  ]);
  const verbTitle =
    resolvedKinds[0].presentation === 'maka.agent.Builtin@1/GetRuntimeSnapshot'
      ? 'Check runtime snapshot'
      : 'Used tools';
  assert.equal(verbTitle, 'Check runtime snapshot');

  // Multi-tool folded group does not guess other tools from lastCall.
  const multiToolWork = workRow({
    kinds: [{ kind: 'tool', presentation: null }],
    last: { kind: 'tool', presentation: null },
    lastToolPresentation: null,
    tools: 2,
    lastCall: row.tool.call,
  });
  assert.deepEqual(resolvedWorkKinds(multiToolWork.work), [{ kind: 'tool', presentation: null }]);

  // Folded summary without lastCall preserves null.
  const foldedNoLastCall = projectProcessGroups({
    rows: [
      workRow({
        last: { kind: 'tool', presentation: null },
        lastToolPresentation: null,
        lastCall: null,
      }),
    ],
    toolActivity: [],
    activeTurnId: null,
  });
  const foldedNoLastCallGroup = foldedNoLastCall.entries.find((entry) => entry.kind === 'process');
  assert.ok(foldedNoLastCallGroup);
  assert.equal(
    groupLatestToolPresentation(foldedNoLastCallGroup, (id) => foldedNoLastCall.rowsById.get(id)),
    null,
  );
});
