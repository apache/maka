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
import { activeChoices, bakaHead, choiceRequest, type Choice } from '../app/state/bakaChoices.ts';

const card: Choice = {
  sequence: 7,
  at: 1,
  choices: {
    id: 'plan',
    prompt: 'Which?',
    mode: 'multi',
    allowOther: true,
    options: [
      { id: 'a', label: 'A' },
      { id: 'b', label: 'B' },
    ],
  },
};
const outbox = {
  enabled: true,
  isBaka: true,
  sessionId: 'baka',
  activeSessionId: 'baka',
  through: 7,
  readThrough: 0,
  preview: '',
  messages: [],
  openChoices: [card],
};

test('only a live active Baka head grants actions, even with an empty message page', () => {
  const head = bakaHead(undefined, outbox, 4);
  assert.equal(activeChoices(head, 'baka', 4).length, 1);
  assert.deepEqual(activeChoices(head, 'former', 4), []);
  assert.deepEqual(activeChoices(head, 'baka', 5), []);
  assert.deepEqual(activeChoices({ ...head, activeSessionId: null }, 'baka', 4), []);
});

test('in-place settlement survives replay while a later card with the same id stays actionable', () => {
  const head = bakaHead(undefined, outbox, 4);
  const closed = bakaHead(head, { ...outbox, openChoices: [] }, 4);
  const older = bakaHead(closed, { ...outbox, through: 6, openChoices: [] }, 4);
  const next = bakaHead(
    older,
    { ...outbox, through: 8, openChoices: [card, { ...card, sequence: 8 }] },
    4,
  );
  assert.deepEqual(
    activeChoices(next, 'baka', 4).map((c) => c.sequence),
    [8],
  );
  const replacement = bakaHead(next, { ...outbox, sessionId: 'new', activeSessionId: 'new' }, 4);
  assert.equal(activeChoices(replacement, 'new', 4).length, 1);
});

test('submit carries the exact card identity and draft; dismiss never sends draft text', () => {
  const target = { sessionId: 'baka', sequence: 7, choiceId: 'plan' };
  assert.deepEqual(choiceRequest('baka', card, { selectedIds: ['b', 'a'], note: ' why ' }), {
    method: 'respondBakaChoice',
    input: { ...target, selectedOptionIds: ['b', 'a'], note: 'why' },
  });
  assert.deepEqual(choiceRequest('baka', card, 'dismiss'), {
    method: 'dismissBakaChoice',
    input: target,
  });
  assert.equal(choiceRequest('baka', card, { selectedIds: [], note: ' ' }), undefined);
});
