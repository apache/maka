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
import {
  canAskDraftQuotes,
  isRunningQuote,
  latestRowPosition,
  positionOfQuote,
  positionOfTurn,
  quoteFromSession,
  resolveDraftQuotesAnchor,
  turnHasPosition,
} from '../app/sideQuestionAnchors.ts';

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

test('active Bot turn quote blocks DraftQuotes Ask beside instead of falling back to previous turn', () => {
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
  const finishedQuote = {
    text: 'previous reply',
    sourceMessageId: 'bot/0',
    sourceTurnId: 't0',
    source: { sessionId: 'bot-a', sessionName: 'Bot', capturedAt: 50, truncated: false },
  };
  const latestOf = (positions) => positions.at(-1);

  assert.equal(isRunningQuote(runningBotQuote, 'bot-a', rows, 't1'), true);
  assert.equal(isRunningQuote(finishedQuote, 'bot-a', rows, 't1'), false);
  assert.deepEqual(latestRowPosition(rows, 't1'), live(1));

  // While t1 is running, quoting from t1 must disable DraftQuotes Ask beside (no fallback to t0).
  assert.equal(canAskDraftQuotes([runningBotQuote], 'bot-a', rows, 't1'), false);
  assert.equal(resolveDraftQuotesAnchor([runningBotQuote], 'bot-a', rows, 't1', latestOf), null);
  // Mixing an older finished quote with a running quote also stays blocked until t1 finishes.
  assert.equal(canAskDraftQuotes([finishedQuote, runningBotQuote], 'bot-a', rows, 't1'), false);
  assert.equal(
    resolveDraftQuotesAnchor([finishedQuote, runningBotQuote], 'bot-a', rows, 't1', latestOf),
    null,
  );

  // Once t1 finishes (runningTurn = null), Ask beside becomes available and anchors to t1.
  assert.equal(canAskDraftQuotes([runningBotQuote], 'bot-a', rows, null), true);
  assert.deepEqual(
    resolveDraftQuotesAnchor([runningBotQuote], 'bot-a', rows, null, latestOf),
    live(3),
  );
});
