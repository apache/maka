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
import type { AgentHistoryChunk, AgentObservation, AgentPreviewPage } from '../app/bridge';
import { historyBodyKey, LivePreviewAccumulator } from '../app/streaming.ts';

const observation = (
  runId: string,
  through: number,
  toolSeeds: AgentObservation['toolSeeds'] = [],
): AgentObservation => ({
  session: { id: 'chat' } as AgentObservation['session'],
  lastCompletedTurnId: null,
  compacting: null,
  run: { runId, turnId: runId, backend: 'model', state: 'running' },
  through,
  parts: [],
  toolSeeds,
});

function cut(runId: string, dependsOn: number): AgentPreviewPage {
  return {
    kind: 'cut',
    hostEpoch: 'host',
    runId,
    turnId: runId,
    stepId: 'step',
    attemptId: 'attempt',
    revision: 1,
    dependsOn,
    first: true,
    last: true,
    parts: (['thinking', 'text'] as const).map((textKind, ordinal) => ({
      ordinal,
      messageId: textKind,
      startedAt: ordinal,
      field: { kind: 'text', textKind },
      offset: 0,
      totalBytes: Buffer.byteLength(textKind + runId),
      text: textKind + runId,
    })),
  };
}

const dispatch = (runId: string, sequence: number, name: string) => ({
  runId,
  turnId: runId,
  sequence,
  fact: { kind: 'tool_dispatched' as const, toolUseId: name, name },
});

function activePreview() {
  const live = new LivePreviewAccumulator();
  const first = observation('A', 10);
  live.history([], 10);
  live.observe(first);
  live.applyPreviewPage(cut('A', 10));
  live.event(dispatch('A', 11, 'Shell'), first);
  return live;
}

test('reconnecting to a different run hides the old preview before history arrives', () => {
  const live = activePreview();
  live.reconnect();
  assert.deepEqual(live.observe(observation('B', 20)), {
    runId: 'B',
    thinking: '',
    body: '',
    bodyParts: [],
    tools: [],
    activity: [],
  });
  live.history([], 20);
  const current = live.applyPreviewPage(cut('B', 20));
  assert.equal(current.thinking, 'thinkingB');
  assert.equal(current.body, 'textB');
});

test('a watch page can open a new run and dispatch its own tool before observation', () => {
  const live = activePreview();
  live.event({ runId: 'B', turnId: 'B', sequence: 20, fact: { kind: 'opened' } }, null);
  live.event(dispatch('B', 21, 'Read'), null);
  const current = live.publish();
  assert.equal(current.thinking, '');
  assert.equal(current.body, '');
  assert.deepEqual(
    current.tools.map((tool) => tool.name),
    ['Read'],
  );
});

test('same-run reconnect keeps model bytes and a seeded tool until history takes over', () => {
  const live = activePreview();
  live.reconnect();
  live.history([], 11);
  const resumed = live.observe(observation('A', 11, [{ toolUseId: 'Shell', startSequence: 11 }]));
  assert.equal(resumed.thinking, 'thinkingA');
  assert.equal(resumed.body, 'textA');
  assert.equal(resumed.tools[0]?.name, 'Shell');
  live.event(
    { runId: 'A', turnId: 'A', sequence: 12, fact: { kind: 'ended', failed: false } },
    null,
  );
  assert.equal(live.publish().body, 'textA');
  assert.equal(live.history([], 12).body, '');
});

test('a committed prefix hands its exact part identity to history without renumbering other cards', () => {
  const live = new LivePreviewAccumulator();
  const page = cut('A', 10);
  if (page.kind !== 'cut') throw Error('Expected preview');
  const text = page.parts[1]!;
  const [first, second] = live.applyPreviewPage({
    ...page,
    parts: [text, { ...text, ordinal: 2, messageId: 'another' }],
  }).bodyParts;
  const history = {
    runId: page.runId,
    modelPart: { stepId: page.stepId, attemptId: page.attemptId, ordinal: text.ordinal },
    position: { kind: 'live' },
    role: 'assistant',
    field: 'body',
    offset: 0,
    text: text.text,
  } as AgentHistoryChunk;
  assert.equal(historyBodyKey(history), first.key);
  assert.notEqual(first.key, second.key);
  assert.deepEqual(live.history([history], 11).bodyParts, [second]);
});
