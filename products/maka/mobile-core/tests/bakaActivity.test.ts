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
import {
  bakaHistorySteps,
  bakaLiveStatus,
  bakaLiveSteps,
} from '../app/screens/chats/bakaActivity.ts';

const run = { runId: 'r', state: 'running' } as const;
const preview: LivePreviewSnapshot = {
  runId: 'r',
  thinking: '',
  body: '',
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
  assert.equal(bakaLiveStatus(run, active, false), 'Running a command');
  assert.equal(bakaLiveStatus(run, active, true), 'Waiting for your response');
  assert.equal(
    bakaLiveStatus({ ...run, state: 'waiting_for_user' }, active, false),
    'Waiting for your response',
  );
  assert.equal(
    bakaLiveStatus({ ...run, recovery: 'interrupted' }, active, false),
    'Waiting to retry',
  );
  assert.equal(bakaLiveStatus({ ...run, runId: 'next' }, active, false), 'Working…');
  assert.equal(
    bakaLiveStatus(run, { ...preview, tools: [tool('Read', false)] }, false),
    'Preparing tool',
  );
});

test('a Baka status never interpolates tool arguments, arbitrary labels or thought content', () => {
  const thinking = { ...preview, thinking: 'private reasoning' };
  assert.equal(bakaLiveStatus(run, preview, false), 'Working…');
  assert.equal(bakaLiveStatus(run, thinking, false), 'Thinking…');
  assert.equal(
    bakaLiveStatus(run, { ...thinking, body: 'partial answer' }, false),
    'Generating answer…',
  );
  const active = { ...thinking, tools: [tool('SessionCreate'), tool('unknown private text')] };
  assert.equal(bakaLiveStatus(run, active, false), 'Running tool');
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
