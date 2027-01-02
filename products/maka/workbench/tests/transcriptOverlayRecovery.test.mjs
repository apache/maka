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
import { rowOwnerIdentity, stableRowId } from '../app/history.ts';
import { TranscriptOverlay } from '../app/transcriptOverlay.ts';

const obs = (through, runId, recovery) => ({
  through,
  latestRunId: runId,
  lastCompletedTurnId: null,
  run: runId ? { backend: 'model', runId, turnId: 't1', state: 'running', recovery } : null,
  tools: [],
  parts: [],
  metrics: null,
});

const ev = (sequence, runId, fact) => ({ sequence, runId, turnId: 't1', fact });

const cut = (runId, attemptId, text) => ({
  kind: 'cut',
  runId,
  turnId: 't1',
  stepId: 's1',
  attemptId,
  dependsOn: 0,
  revision: 1,
  parts: [
    { messageId: 'm1', ordinal: 0, field: { kind: 'text', textKind: 'text' }, offset: 0, text },
  ],
  tools: [],
});

test('Chat only streams turns visible in its history without discarding Room activity', () => {
  const ov = new TranscriptOverlay();
  ov.history(new Map(), 10);
  ov.page(cut('r1', 'a1', 'Room result'));
  ov.event(
    ev(11, 'r1', {
      kind: 'tool_input_ready',
      stepId: 's1',
      attemptId: 'a1',
      toolUseId: 'tu1',
      name: 'RoomSpaceObserve',
    }),
  );
  const turns = new Map();
  assert.deepEqual(ov.snapshot(turns).rows, []);
  assert.deepEqual(ov.snapshot(turns).tools, []);
  turns.set('t1', [{ role: 'compaction' }]);
  assert.deepEqual(ov.snapshot(turns).rows, []);
  assert.deepEqual(ov.snapshot(turns).tools, []);

  const trajectory = ov.snapshot();
  assert.equal(trajectory.rows[0].text, 'Room result');
  assert.equal(trajectory.tools[0].name, 'RoomSpaceObserve');
  turns.get('t1').push({ role: 'user' });
  assert.deepEqual(ov.snapshot(turns), trajectory);

  for (const kind of ['room', 'room_space']) {
    const raw = [
      { role: 'user', field: 'body', origin: { kind } },
      { role: 'assistant', field: 'body' },
    ];
    turns.set('t1', raw);
    assert.deepEqual(ov.snapshot(turns).rows, []);
    assert.deepEqual(ov.snapshot(turns).tools, []);
    assert.deepEqual(ov.snapshot(), trajectory);
    assert.deepEqual(ov.snapshot(turns).tools, []);
    raw.push({ role: 'user', field: 'body' });
    assert.deepEqual(ov.snapshot(turns), trajectory);
  }
});

test('WS fallback, HTTP re-interrupt, reconnect observe, and first-output clearing', () => {
  const ov = new TranscriptOverlay();
  ov.history(new Map(), 100);
  ov.observe(obs(10, 'r1', undefined));

  ov.event(ev(11, 'r1', { kind: 'step_ended', stepId: 's1', attemptId: 'a0', completed: false }));
  assert.equal(ov.snapshot().recovery, null);

  ov.event(
    ev(12, 'r1', {
      kind: 'step_ended',
      stepId: 's1',
      attemptId: 'a1',
      completed: false,
      interrupted: true,
    }),
  );
  assert.deepEqual(ov.snapshot().recovery, { runId: 'r1', kind: 'interrupted', sequence: 12 });

  ov.event(ev(13, 'r1', { kind: 'transport_fallback', stepId: 's1', attemptId: 'a1' }));
  assert.deepEqual(ov.snapshot().recovery, {
    runId: 'r1',
    kind: 'transport_fallback',
    sequence: 13,
  });

  ov.observe(obs(12, 'r1', 'interrupted'));
  assert.equal(ov.snapshot().recovery?.kind, 'transport_fallback');

  ov.event(
    ev(14, 'r1', {
      kind: 'step_ended',
      stepId: 's1',
      attemptId: 'a2',
      completed: false,
      interrupted: true,
    }),
  );
  assert.deepEqual(ov.snapshot().recovery, { runId: 'r1', kind: 'interrupted', sequence: 14 });

  ov.page(cut('r1', 'a3', 'resumed'));
  assert.equal(ov.snapshot().recovery, null);
  ov.observe(obs(15, 'r1', 'interrupted'));
  assert.equal(ov.snapshot().recovery, null);
});

test('first tool_input_ready and cross-client stop_requested clear active recovery immediately', () => {
  const ov = new TranscriptOverlay();
  ov.history(new Map(), 100);
  ov.observe(obs(20, 'r1', 'transport_fallback'));
  assert.equal(ov.snapshot().recovery?.kind, 'transport_fallback');

  ov.event(
    ev(21, 'r1', {
      kind: 'tool_input_ready',
      stepId: 's1',
      attemptId: 'a2',
      toolUseId: 'tu1',
    }),
  );
  assert.equal(ov.snapshot().recovery, null);

  ov.event(ev(22, 'r1', { kind: 'transport_fallback', stepId: 's1', attemptId: 'a2' }));
  assert.equal(ov.snapshot().recovery?.kind, 'transport_fallback');
  ov.event(ev(23, 'r1', { kind: 'stop_requested' }));
  assert.equal(ov.snapshot().recovery, null);

  ov.event(
    ev(24, 'r1', {
      kind: 'step_ended',
      stepId: 's1',
      attemptId: 'a3',
      completed: false,
      interrupted: true,
    }),
  );
  assert.equal(ov.snapshot().recovery?.kind, 'interrupted');
  ov.event(
    ev(25, 'r1', {
      kind: 'delta',
      stepId: 's1',
      attemptId: 'a4',
      ordinal: 0,
      textKind: 'text',
      text: 'ok',
    }),
  );
  assert.equal(ov.snapshot().recovery, null);

  ov.event(ev(26, 'r1', { kind: 'transport_fallback', stepId: 's1', attemptId: 'a4' }));
  assert.equal(ov.snapshot().recovery?.kind, 'transport_fallback');
  ov.event(ev(27, 'r1', { kind: 'step_ended', stepId: 's1', attemptId: 'a5', completed: false }));
  assert.equal(ov.snapshot().recovery, null);

  ov.event(ev(28, 'r1', { kind: 'transport_fallback', stepId: 's1', attemptId: 'a5' }));
  ov.page({
    ...cut('r1', 'a6', ''),
    parts: [
      {
        messageId: 'm2',
        ordinal: null,
        field: { kind: 'tool_input', toolUseId: 'tu2', name: 'Shell' },
        offset: 0,
        text: '',
      },
    ],
  });
  assert.equal(ov.snapshot().recovery, null);
  ov.observe(obs(29, 'r1', 'transport_fallback'));
  assert.equal(ov.snapshot().recovery, null);
});

test('rowOwnerIdentity stays stable across native preview-to-canonical handoff', () => {
  const modelPart = { stepId: 's2', attemptId: 'a2', ordinal: 0 };
  const previewRow = {
    key: 'live/model/s2/a2/0',
    messageId: 'ephemeral-preview-id',
    field: 'body',
    modelPart,
    preview: { stepOrder: 2, ordinal: 0, revision: 12 },
  };
  const canonicalRow = {
    key: 'live:21:0/body',
    position: { kind: 'live', sequence: 21, fact: 'fact-21', itemIndex: 0 },
    messageId: 'fact-21',
    field: 'body',
    modelPart,
  };
  assert.equal(stableRowId(previewRow), stableRowId(canonicalRow));
  assert.equal(rowOwnerIdentity(previewRow), rowOwnerIdentity(canonicalRow));

  assert.notEqual(
    rowOwnerIdentity(canonicalRow),
    rowOwnerIdentity({ ...canonicalRow, field: 'thinking' }),
  );
  assert.notEqual(
    rowOwnerIdentity(canonicalRow),
    rowOwnerIdentity({ ...canonicalRow, modelPart: { ...modelPart, ordinal: 1 } }),
  );
  assert.notEqual(
    rowOwnerIdentity({ messageId: 'm1', field: 'body' }),
    rowOwnerIdentity({ messageId: 'm2', field: 'body' }),
  );
});

test('TranscriptOverlay keeps preview row visible across finish until canonical handoff', () => {
  const ov = new TranscriptOverlay();
  const canonical = new Map();
  ov.history(canonical, 18);
  ov.page({
    ...cut('r1', 'a2', '## Comparison\n\n| DB | Docs |\n| --- | --- |'),
    stepId: 's2',
    dependsOn: 18,
  });

  const expectedId = 'model/s2/a2/0';
  assert.equal(ov.snapshot().rows.length, 1);
  assert.equal(stableRowId(ov.snapshot().rows[0]), expectedId);

  ov.event(
    ev(21, 'r1', {
      kind: 'part_committed',
      stepId: 's2',
      attemptId: 'a2',
      messageId: 'fact-21',
      ordinal: 0,
    }),
  );
  ov.event(ev(22, 'r1', { kind: 'step_ended', stepId: 's2', attemptId: 'a2', completed: true }));
  ov.event(ev(23, 'r1', { kind: 'ended', failed: false }));
  assert.equal(ov.snapshot().rows.length, 1);
  assert.equal(stableRowId(ov.snapshot().rows[0]), expectedId);

  canonical.set(expectedId, {
    key: 'live:21:0/body',
    position: { kind: 'live', sequence: 21, fact: 'fact-21', itemIndex: 0 },
    messageId: 'fact-21',
    field: 'body',
    role: 'assistant',
    modelPart: { stepId: 's2', attemptId: 'a2', ordinal: 0 },
    text: '## Comparison\n\n| DB | Docs |\n| --- | --- |',
  });
  ov.history(canonical, 23);
  assert.equal(ov.snapshot().rows.length, 0);
  assert.equal(canonical.has(expectedId), true);
});
