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
import './settingsTestHost.mjs';
import {
  isRunningQuote,
  positionOfQuote,
  positionOfTurn,
  quoteFromSession,
  turnHasPosition,
} from '../app/sideQuestionAnchors.ts';

const { hasSettledSideAnswer } = await import('../app/sideQuestions.ts');

const live = (sequence, fact = `f${sequence}`, itemIndex = 0) => ({
  kind: 'live',
  sequence,
  fact,
  itemIndex,
});

const snapshot = (sequence, fact = `s${sequence}`, itemIndex = 0) => ({
  kind: 'snapshot',
  path: ['snap-1'],
  sequence,
  fact,
  itemIndex,
});

test('positionOfTurn prefers body row, falls back to tool/snapshot row, and guards active turn', () => {
  const rows = [
    { position: live(1), field: 'body', turnId: 't0', messageId: 'm0' },
    { position: live(2), field: 'tool_call', turnId: 't1', messageId: 'tc1' },
    { position: live(3), field: 'tool_result', turnId: 't1', messageId: 'tr1' },
    { position: snapshot(4), field: 'tool_result', turnId: 't-snap', messageId: 'ts1' },
  ];

  assert.deepEqual(positionOfTurn(rows, 't0', null), live(1));
  assert.deepEqual(positionOfTurn(rows, 't1', null), live(3));
  assert.deepEqual(positionOfTurn(rows, 't-snap', null), snapshot(4));
  assert.equal(positionOfTurn(rows, 't1', 't1'), null);
  assert.deepEqual(positionOfTurn(rows, 't0', 't1'), live(1));
});

test('turnHasPosition matches snapshot turns even when byTurn uses a snapshot-prefixed key', () => {
  const rows = [
    { position: snapshot(4), field: 'tool_result', turnId: 't-snap', messageId: 'ts1' },
  ];
  const byTurn = new Map([['snap-1:t-snap', rows]]);
  assert.equal(turnHasPosition(rows, byTurn, 't-snap', snapshot(4)), true);
  assert.equal(turnHasPosition(rows, byTurn, 't-snap', live(9)), false);
});

test('positionOfQuote and quoteFromSession reject cross-session collisions', () => {
  const rows = [{ position: live(10), field: 'body', turnId: 't1', messageId: 'bot/1' }];
  const foreign = {
    text: 'hello',
    sourceMessageId: 'bot/1',
    sourceTurnId: 't1',
    source: { sessionId: 'other-session', sessionName: 'Other', capturedAt: 1, truncated: false },
  };
  const local = {
    text: 'hello',
    sourceMessageId: 'bot/1',
    sourceTurnId: 't1',
    source: { sessionId: 'bot-a', sessionName: 'Bot', capturedAt: 1, truncated: false },
  };

  assert.equal(quoteFromSession(foreign, 'bot-a'), false);
  assert.equal(positionOfQuote(foreign, 'bot-a', rows, null), null);
  assert.equal(quoteFromSession(local, 'bot-a'), true);
  assert.deepEqual(positionOfQuote(local, 'bot-a', rows, null), live(10));
});

test('active Bot turn quote is detected as running and resolves only after turn finishes', () => {
  const rows = [
    { position: live(1), field: 'body', turnId: 't0', messageId: 'u0' },
    { position: live(2), field: 'tool_result', turnId: 't0', messageId: 'tr0' },
    { position: live(3), field: 'body', turnId: 't1', messageId: 'u1' },
    { position: live(4), field: 'tool_call', turnId: 't1', messageId: 'tc1' },
  ];
  const runningBotQuote = {
    text: 'partial Bot reply',
    sourceMessageId: 'bot/1',
    sourceTurnId: 't1',
    source: { sessionId: 'bot-a', sessionName: 'Bot', capturedAt: 100, truncated: false },
  };
  const runningMessageQuote = {
    text: 'tool output',
    sourceMessageId: 'tc1',
    source: { sessionId: 'bot-a', sessionName: 'Bot', capturedAt: 100, truncated: false },
  };
  const finishedQuote = {
    text: 'previous reply',
    sourceMessageId: 'bot/0',
    sourceTurnId: 't0',
    source: { sessionId: 'bot-a', sessionName: 'Bot', capturedAt: 50, truncated: false },
  };

  assert.equal(isRunningQuote(runningBotQuote, 'bot-a', rows, 't1'), true);
  assert.equal(isRunningQuote(runningMessageQuote, 'bot-a', rows, 't1'), true);
  assert.equal(isRunningQuote(finishedQuote, 'bot-a', rows, 't1'), false);
  assert.equal(isRunningQuote(runningBotQuote, 'other-session', rows, 't1'), false);

  assert.equal(positionOfQuote(runningBotQuote, 'bot-a', rows, 't1'), null);
  assert.equal(positionOfQuote(runningMessageQuote, 'bot-a', rows, 't1'), null);

  assert.equal(isRunningQuote(runningBotQuote, 'bot-a', rows, null), false);
  assert.deepEqual(positionOfQuote(runningBotQuote, 'bot-a', rows, null), live(3));
  assert.deepEqual(positionOfQuote(runningMessageQuote, 'bot-a', rows, null), live(4));
});

test('hasSettledSideAnswer requires an own assistant text reply and ignores thinking, tool, work, and citation rows', () => {
  const snapshotRows = [
    { role: 'user', field: 'body', position: { kind: 'snapshot' } },
    { role: 'assistant', field: 'body', position: { kind: 'snapshot' } },
  ];
  assert.equal(hasSettledSideAnswer(snapshotRows), false);

  const userTurn = [...snapshotRows, { role: 'user', field: 'body', position: { kind: 'live' } }];
  assert.equal(hasSettledSideAnswer(userTurn), false);

  for (const nonAnswer of [
    { role: 'assistant', field: 'thinking', position: { kind: 'live' } },
    { role: 'assistant', field: 'body', tool: { toolUseId: 't1' }, position: { kind: 'live' } },
    { role: 'assistant', field: 'body', work: { kind: 'folded' }, position: { kind: 'live' } },
    { role: 'assistant', field: 'body', sourceCitation: true, position: { kind: 'live' } },
  ]) {
    assert.equal(hasSettledSideAnswer([...userTurn, nonAnswer]), false);
  }

  const answered = [
    ...userTurn,
    { role: 'assistant', field: 'body', tool: { toolUseId: 't1' }, position: { kind: 'live' } },
    { role: 'assistant', field: 'body', position: { kind: 'live' } },
  ];
  assert.equal(hasSettledSideAnswer(answered), true);

  assert.equal(
    hasSettledSideAnswer([
      ...answered,
      { role: 'user', field: 'body', position: { kind: 'live' } },
    ]),
    false,
  );
  assert.equal(
    hasSettledSideAnswer([
      ...answered,
      { role: 'user', field: 'body', position: { kind: 'live' } },
      { role: 'assistant', field: 'body', tool: { toolUseId: 't2' }, position: { kind: 'live' } },
    ]),
    false,
  );
  assert.equal(
    hasSettledSideAnswer([
      ...answered,
      { role: 'user', field: 'body', position: { kind: 'live' } },
      { role: 'assistant', field: 'body', position: { kind: 'live' } },
    ]),
    true,
  );
});
