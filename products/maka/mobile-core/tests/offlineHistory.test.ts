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
import { groupHistoryTurns } from '../app/state/historyTurns.ts';
import { bakaRows } from '../app/screens/chats/bakaTranscript.ts';
import { visibleHistory, historyPatch, type Projection } from '../app/state/offlineHistory.ts';
import type { HistoryRow } from '../app/state/chat';

function row(n: number, text: string, props: object = {}): HistoryRow {
  const first = {
    order: { path: [n], itemIndex: 0 },
    role: 'user',
    position: { kind: 'live' },
    offset: 0,
    totalBytes: Buffer.byteLength(text),
    text,
    field: 'body',
    turnId: 't' + n,
    ...props,
  };
  return { first, last: first, text, key: String(n) } as unknown as HistoryRow;
}

test('persist only visible plain bodies and publications, never structured or internal rows', () => {
  const rows = [
    row(1, '中文 input', { quotes: [{ text: 'private' }], attachments: [{ name: 'private' }] }),
    row(2, 'internal', { origin: { kind: 'session' } }),
    row(3, 'goal', { origin: { kind: 'goal' } }),
    row(4, 'private', { role: 'tool_call' }),
    row(5, 'private', { role: 'tool_result' }),
    row(6, 'private', { role: 'assistant', field: 'thinking' }),
    row(7, 'private', { role: 'assistant', tool: { call: 'private' } }),
    row(8, 'private', { role: 'system' }),
    row(9, 'private', { role: 'assistant', sourceCitation: true }),
    row(10, 'answer', { role: 'assistant' }),
    row(11, 'wake', { origin: { kind: 'work_facts_delta' } }),
    row(12, 'partial', { offset: 4 }),
    row(13, 'private', { role: 'context' }),
  ];
  const replies = bakaRows(3, [
    {
      turnId: 't10',
      sequence: 8,
      text: 'public',
      attachments: [
        { name: 'private', id: 'private', mimeType: 'text/plain', bytes: 3, kind: 'document' },
      ],
    },
  ]);
  assert.deepEqual(visibleHistory(groupHistoryTurns(rows, replies)), [
    { mine: true, text: '中文 input', order: [[1], 0, 0] },
    { mine: false, text: 'answer', order: [[10], 0, 0] },
    { mine: false, text: 'public', order: [[10], 0, 9] },
  ]);
});

test('history updates replay only the changed suffix, including retractions', () => {
  const rows = visibleHistory(groupHistoryTurns([row(1, '1'), row(2, '2'), row(3, '3')]));
  const before: Projection = { rows, baka: false, complete: true };
  assert.equal(historyPatch(before, before), undefined);
  const edit = historyPatch(before, { ...before, rows: [rows[0], { ...rows[1], text: 'new' }] });
  assert.deepEqual(edit?.start, rows[1].order);
  assert.deepEqual(
    edit?.rows.map((r) => r.text),
    ['new'],
  );
  const retract = historyPatch(before, { ...before, rows: rows.slice(0, 2) });
  assert.deepEqual(retract?.start, rows[2].order);
  assert.deepEqual(retract?.rows, []);
});

test('paging 100 times sends 4000 bodies and never replaces the unchanged suffix', () => {
  const rows = visibleHistory(
    groupHistoryTurns(Array.from({ length: 4000 }, (_, i) => row(i + 1, String(i + 1)))),
  );
  let before: Projection | undefined;
  let count = 0;
  for (let start = 3960; start >= 0; start -= 40) {
    const next: Projection = {
      start: rows[start].order,
      complete: start === 0,
      baka: false,
      rows: rows.slice(start),
    };
    const patch = historyPatch(before, next)!;
    assert.deepEqual(patch.end, before?.rows[0].order);
    count += patch.rows.length;
    before = next;
  }
  assert.equal(count, 4000);
});

test('partial leading chunks and a concurrent edit do not discard or skip visible history', () => {
  const rows = visibleHistory(
    groupHistoryTurns([row(1, 'first'), row(2, 'second'), row(3, 'last')]),
  );
  const before: Projection = { rows: rows.slice(1), baka: false, complete: false };
  const patch = historyPatch(before, { ...before, rows });
  assert.deepEqual(patch?.rows, [rows[0]]);
  assert.deepEqual(patch?.end, rows[1].order);
  const edited = [rows[0], { ...rows[1], text: 'updated' }];
  assert.deepEqual(historyPatch(before, { ...before, rows: edited, complete: true }), {
    ...before,
    rows: edited,
    complete: true,
  });
});
