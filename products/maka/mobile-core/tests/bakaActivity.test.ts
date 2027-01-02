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
import type { LivePreviewSnapshot } from '../app/streaming';
import type { HistoryRow } from '../app/state/chat';
import type { DisplayTurn } from '../app/state/historyTurns';
import {
  bakaHistorySteps,
  currentThinkingSummary,
  currentWorkStatus,
  currentRunningAction,
  bakaLiveSteps,
  runningAction,
  liveActivitySegment,
  liveHistoryTurn,
  liveStartedAt,
} from '../app/screens/chats/bakaActivity.ts';

const run = { runId: 'r', state: 'running' } as const;
const preview: LivePreviewSnapshot = {
  runId: 'r',
  thinking: '',
  body: '',
  bodyParts: [],
  activity: [],
  tools: [],
};
const tool = (name: string, running = true) => ({
  toolUseId: name,
  name,
  running,
  inputPreview: 'private command',
});

test('Baka reports the current run, not a pending request or tool from another run', () => {
  const active = { ...preview, tools: [tool('exec'), tool('Shell'), tool('Read', false)] };
  assert.equal(currentWorkStatus(run, active, false), 'Running a command');
  assert.equal(currentWorkStatus(run, active, true), 'Waiting for your response');
  assert.equal(
    currentWorkStatus({ ...run, state: 'waiting_for_user' }, active, false),
    'Waiting for your response',
  );
  assert.equal(
    currentWorkStatus({ ...run, recovery: 'interrupted' }, active, false),
    'Waiting to retry',
  );
  assert.equal(currentWorkStatus({ ...run, runId: 'next' }, active, false), 'Working…');
  assert.equal(
    currentWorkStatus(run, { ...preview, tools: [tool('Read', false)] }, false),
    'Preparing tool',
  );
});

test('a Baka status never interpolates tool arguments, arbitrary labels or thought content', () => {
  const thinking = { ...preview, thinking: 'private reasoning' };
  assert.equal(currentWorkStatus(run, preview, false), 'Working…');
  assert.equal(currentWorkStatus(run, thinking, false), 'Thinking…');
  assert.equal(
    currentWorkStatus(run, { ...thinking, body: 'partial answer' }, false),
    'Generating answer…',
  );
  const active = { ...thinking, tools: [tool('SessionCreate'), tool('unknown private text')] };
  assert.equal(currentWorkStatus(run, active, false), 'Running tool');
  assert.deepEqual(
    bakaLiveSteps(active, (key) => key).map((row) => row.label),
    ['Create conversation', 'Running tool'],
  );
});

test('Baka history keeps worker receipts in order while merging tool results and excluding prose', () => {
  const receipt = {
    key: 'receipt',
    first: {
      role: 'user',
      field: 'body',
      origin: { kind: 'session_completion', sessionId: 'worker' },
    },
    text: 'Worker finished',
  } as HistoryRow;
  const rows = [
    { first: { role: 'assistant', field: 'body' }, text: 'progress' },
    { first: { field: 'thinking' }, text: 'private reasoning' },
    {
      first: {
        tool: { toolUseId: 'a', call: { name: 'Shell', title: { fallback: 'private command' } } },
      },
    },
    receipt,
    { first: { tool: { toolUseId: 'a', result: { isError: true } } }, text: 'stderr' },
    { first: { tool: { toolUseId: 'b', call: { name: 'unknown private text' } } } },
  ] as HistoryRow[];
  assert.deepEqual(
    bakaHistorySteps(rows, (key) => key),
    [
      { kind: 'tool', key: 'tool:a', label: 'Run command', isError: true },
      { kind: 'body', key: 'body:receipt', row: receipt, projected: false },
      { kind: 'tool', key: 'tool:b', label: 'Tool call', isError: false },
    ],
  );
});

test('GetRuntimeSnapshot shows a localized action in live status and history steps', () => {
  const active = { ...preview, tools: [tool('GetRuntimeSnapshot')] };
  assert.equal(currentWorkStatus(run, active, false), 'Check runtime snapshot');
  const rows = [
    {
      first: {
        tool: {
          toolUseId: 'snap-1',
          call: {
            name: 'GetRuntimeSnapshot',
            presentation: 'maka.agent.Builtin@1/GetRuntimeSnapshot',
          },
        },
      },
    },
  ] as HistoryRow[];
  assert.deepEqual(
    bakaHistorySteps(rows, (key) => key),
    [{ kind: 'tool', key: 'tool:snap-1', label: 'Check runtime snapshot', isError: false }],
  );
});

test('GroupWork shows a safe live action and its localized task title in history', () => {
  const active = { ...preview, tools: [tool('GroupWork')] };
  assert.equal(currentWorkStatus(run, active, false), 'Group tasks');
  const call = {
    name: 'GroupWork',
    presentation: 'maka.agent.Builtin@1/GroupWork',
    title: { fallback: '归并任务 · Release (2)' },
  };
  const rows = [{ first: { tool: { toolUseId: 'a', call } } }] as HistoryRow[];
  assert.deepEqual(
    bakaHistorySteps(rows, (key) => key),
    [{ kind: 'tool', key: 'tool:a', label: '归并任务 · Release (2)', isError: false }],
  );
});

test('ordinary conversations preview the last thought paragraph alongside the current action', () => {
  const active = { ...preview, thinking: 'Old\n\n**Checking**\nchanges', tools: [tool('Shell')] };
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, active, false), active, run.runId, []),
    'Checking changes',
  );
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, active, true), active, run.runId, []),
    '',
  );
  assert.equal(
    currentThinkingSummary(
      currentWorkStatus({ ...run, runId: 'new' }, active, false),
      active,
      'new',
      [],
    ),
    '',
  );
});

test('ordinary preview hands off to the current live work thought after history catches up', () => {
  const work = (runId: string, thought?: string, kind = 'live') =>
    ({
      first: { runId, position: { kind }, work: { lastThought: thought && { text: thought } } },
    }) as HistoryRow;
  const previous = work('previous', 'Previous run');
  const current = work('r', 'Earlier\n\n**Current** thought');
  const running = { ...preview, thinking: 'Live thought', tools: [tool('Shell')] };
  const covered = { ...running, thinking: '' };

  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, running, false), running, run.runId, [
      previous,
      current,
    ]),
    'Live thought',
  );
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, covered, false), covered, run.runId, [
      previous,
      current,
    ]),
    'Current thought',
  );
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, preview, false), preview, run.runId, [
      previous,
      current,
    ]),
    'Current thought',
  );
  const stalePreview = { ...running, runId: 'previous' };
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, stalePreview, false), stalePreview, run.runId, [
      previous,
      current,
    ]),
    'Current thought',
  );
  const preparing = { ...preview, tools: [tool('Shell', false)] };
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, preparing, false), preparing, run.runId, [
      current,
    ]),
    'Current thought',
  );
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, preview, false), preview, run.runId, [previous]),
    '',
  );
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, preview, false), preview, run.runId, [
      current,
      work('r'),
    ]),
    '',
  );
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, preview, false), preview, run.runId, [
      work('r', 'Imported', 'imported'),
    ]),
    '',
  );
  assert.equal(
    currentThinkingSummary(currentWorkStatus(run, running, true), running, run.runId, [current]),
    '',
  );
  assert.equal(
    currentThinkingSummary(
      currentWorkStatus({ ...run, runId: 'new' }, running, false),
      running,
      'new',
      [current],
    ),
    '',
  );
});

test('ordinary live activity follows the latest running tool, never its input', () => {
  assert.equal(runningAction({ ...preview, tools: [tool('Shell'), tool('Read')] }), 'Read file');
  assert.equal(
    runningAction({ ...preview, tools: [tool('Shell'), tool('Read', false)] }),
    'Running a command',
  );
  assert.equal(runningAction({ ...preview, tools: [tool('Shell', false)] }), undefined);
});

test('live activity joins only the last matching live run and uses its unfinished timing', () => {
  const run = { runId: 'r', turnId: 't' };
  const row = (
    runId: string,
    turnId: string,
    startedAt: number,
    kind = 'live',
    finished: { at: number } | null = null,
  ) =>
    ({
      first: { runId, turnId, position: { kind }, timing: { startedAt, finished } },
    }) as HistoryRow;
  const current = row('r', 't', 100);
  const other = row('previous', 't', 10);
  assert.equal(liveStartedAt([current, other], run), 100);
  assert.equal(
    liveStartedAt([other, row('r', 'other', 20), row('r', 't', 30, 'imported')], run),
    undefined,
  );
  assert.equal(liveStartedAt([current, row('r', 't', 100, 'live', { at: 200 })], run), undefined);
  const turn = {
    role: 'assistant',
    first: current.first,
    activity: [current],
    groups: [],
  } as unknown as DisplayTurn;
  const previous = {
    role: 'assistant',
    first: other.first,
    activity: [other],
    groups: [],
  } as unknown as DisplayTurn;
  assert.equal(liveHistoryTurn([previous, turn], run), turn);
  assert.equal(liveHistoryTurn([turn, previous], run), undefined);
  assert.equal(liveHistoryTurn([turn], { ...run, turnId: 'other' }), undefined);
  assert.equal(liveHistoryTurn([turn], { ...run, runId: 'other' }), undefined);
});

test('priority statuses suppress a running tool subline', () => {
  const active = { ...preview, tools: [tool('Shell')] };
  for (const status of [
    'Waiting for your response',
    'Stopping reply…',
    'Waiting to retry',
  ] as const) {
    assert.equal(currentRunningAction(status, active), undefined);
  }
  assert.equal(
    currentRunningAction(currentWorkStatus(run, active, false), active),
    'Running a command',
  );
});

test('live footer identity survives its history handoff but not a steer in the same run', () => {
  const run = { runId: 'r', turnId: 't' };
  const user = { role: 'user', key: 'first' } as DisplayTurn;
  const followup = { role: 'user', key: 'followup' } as DisplayTurn;
  const work = {
    role: 'assistant',
    first: { runId: 'r', turnId: 't', position: { kind: 'live' } },
    activity: [{}],
    groups: [],
  } as unknown as DisplayTurn;
  const before = liveActivitySegment([user], run);
  assert.equal(liveHistoryTurn([user], run), undefined);
  assert.equal(liveActivitySegment([user, work], run), before);
  assert.equal(liveHistoryTurn([user, work], run), work);
  assert.notEqual(liveActivitySegment([user, work, followup], run), before);
  assert.equal(liveHistoryTurn([user, work, followup], run), undefined);
  assert.notEqual(liveActivitySegment([user], { ...run, turnId: 'next' }), before);
});

test('Baka history isolates internal control origins while keeping worker receipts, session/cross_root messages, and tools', () => {
  const triggerText =
    'Check PR review\n\n[Trigger context]\nSummary: [[9263,"review",["PRR_1:2027-01-01T01:12:13Z"]]]\nData: {"pr":9263}';
  const receipt = {
    key: 'receipt',
    first: {
      role: 'user',
      field: 'body',
      origin: { kind: 'session_completion', sessionId: 'worker-1', messageId: 'm-1' },
    },
    text: '<worker_result>\nPR merged\n</worker_result>',
  } as HistoryRow;
  const peerSession = {
    key: 'peer-session',
    first: {
      role: 'user',
      field: 'body',
      origin: {
        kind: 'session',
        execution: { sessionId: 'peer-1', turnId: 'pt-1', runId: 'pr-1' },
      },
    },
    text: 'Peer agent message',
  } as HistoryRow;
  const crossRoot = {
    key: 'cross-root',
    first: {
      role: 'user',
      field: 'body',
      origin: { kind: 'cross_root', rootId: 'r-1', sessionId: 's-1', hopCount: 1 },
    },
    text: 'Remote host update',
  } as HistoryRow;
  const rows = [
    {
      key: 'auto',
      first: {
        role: 'user',
        field: 'body',
        position: {
          kind: 'snapshot',
          path: [],
          snapshot: 'snap-1',
          sequence: 1,
          fact: 'f',
          itemIndex: 0,
        },
        origin: { kind: 'automation', automationId: 'a-1', title: 'PR watch' },
      },
      text: triggerText,
    },
    {
      key: 'disc',
      first: {
        role: 'user',
        field: 'body',
        origin: { kind: 'discovery', taskId: 'd-1', title: 'Nightly scan' },
      },
      text: triggerText,
    },
    {
      key: 'worker-wake',
      first: {
        role: 'user',
        field: 'body',
        origin: { kind: 'baka_worker', sessionId: 'worker-2' },
      },
      text: 'Internal worker wake',
    },
    {
      key: 'disc-report',
      first: {
        role: 'user',
        field: 'body',
        origin: { kind: 'discovery_report', sessionId: 'worker-3' },
      },
      text: 'Internal discovery report',
    },
    {
      key: 'delta',
      first: {
        role: 'user',
        field: 'body',
        origin: { kind: 'work_facts_delta' },
      },
      text: '<work_facts_delta/>',
    },
    {
      key: 'goal',
      first: {
        role: 'user',
        field: 'body',
        origin: { kind: 'goal', goalId: 'g-1', objective: 'Ship release' },
      },
      text: 'Internal goal wake',
    },
    receipt,
    peerSession,
    crossRoot,
    {
      key: 'send-user',
      first: {
        tool: { toolUseId: 'send-1', call: { name: 'SendUser' } },
      },
      text: '',
    },
    {
      key: 'sleep',
      first: {
        tool: { toolUseId: 'sleep-1', call: { name: 'sleep' } },
      },
      text: '',
    },
  ] as unknown as HistoryRow[];
  assert.deepEqual(
    bakaHistorySteps(rows, (key) => key),
    [
      { kind: 'body', key: 'body:receipt', row: receipt, projected: false },
      { kind: 'body', key: 'body:peer-session', row: peerSession, projected: false },
      { kind: 'body', key: 'body:cross-root', row: crossRoot, projected: false },
      { kind: 'tool', key: 'tool:send-1', label: 'Send a message to the user', isError: false },
      { kind: 'tool', key: 'tool:sleep-1', label: 'Wait for a new event', isError: false },
    ],
  );
});
