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
import { botRows, visibleBotRead } from '../app/screens/chats/botTranscript.ts';

const head = { sessionId: 'baka', readThrough: 1, through: 3 };
const messages = [
  { sequence: 2, turnId: 'turn', text: 'First' },
  { sequence: 3, turnId: 'turn', text: 'Second' },
];

test('a second publication in a visible turn needs its own visibility event', () => {
  const [first, second] = botRows(7, messages).get('turn')!;
  assert.equal(visibleBotRead(7, 'baka', head, []), undefined);
  assert.equal(visibleBotRead(7, 'baka', head, [first]), undefined);
  assert.equal(visibleBotRead(7, 'baka', head, [second]), 3);
  assert.equal(visibleBotRead(7, 'baka', { ...head, through: 4 }, [second]), undefined);
});

test('reconnect, replacement and the read receipt invalidate old visibility', () => {
  const visible = botRows(7, messages).get('turn')!;
  assert.equal(visibleBotRead(8, 'baka', head, visible), undefined);
  assert.equal(visibleBotRead(7, 'other', head, visible), undefined);
  assert.equal(visibleBotRead(7, 'baka', { ...head, readThrough: 3 }, visible), undefined);
});

test('no phantom read row for empty or unanchored publications', () => {
  const rows = botRows(7, [
    { sequence: 1, turnId: null, text: 'No turn' },
    { sequence: 2, turnId: 'turn', text: ' ' },
    {
      sequence: 3,
      turnId: 'turn',
      text: '',
      attachments: [
        { id: 'a', name: 'report.pdf', kind: 'pdf', bytes: 42, mimeType: 'application/pdf' },
      ],
    },
  ]);
  assert.deepEqual(
    rows.get('turn')?.map(({ text }) => text),
    ['report.pdf'],
  );
});
