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
  hasSettledSideAnswer,
  isRunningQuote,
  mergeLoadedSideQuotes,
  pendingSideQuotesForBakaMessage,
  pendingSideQuotesForRow,
  positionOfQuote,
  positionOfTurn,
  quoteFromSession,
  sideQuotesForRow,
  sideQuotesFromHistory,
  sideQuotesNeedAnchoredTurn,
  turnHasPosition,
  visibleSideNotes,
} from '../app/sideQuestionAnchors.ts';
import { historyTurnKey } from '../app/history.ts';

const live = (sequence, fact = `f${sequence}`, itemIndex = 0) => ({
  kind: 'live',
  sequence,
  fact,
  itemIndex,
});

const snapshot = (sequence, fact = `s${sequence}`, itemIndex = 0) => ({
  kind: 'snapshot',
  path: ['snap-1'],
  snapshot: 's0',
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

test('turnHasPosition resolves live and snapshot turns via historyTurnKey without scanning rows', () => {
  const snapRow = {
    position: snapshot(4),
    field: 'tool_result',
    turnId: 't-snap',
    messageId: 'ts1',
  };
  const liveRow = { position: live(9), field: 'body', turnId: 't-snap', messageId: 'l9' };
  const byTurn = new Map([
    [historyTurnKey(snapRow), [snapRow]],
    [historyTurnKey(liveRow), [liveRow]],
  ]);
  assert.equal(turnHasPosition(byTurn, 't-snap', snapshot(4)), true);
  assert.equal(turnHasPosition(byTurn, 't-snap', snapshot(4), historyTurnKey(snapRow)), true);
  assert.equal(turnHasPosition(byTurn, 't-snap', snapshot(4), historyTurnKey(liveRow)), false);
  assert.equal(turnHasPosition(byTurn, 't-snap', live(9), historyTurnKey(liveRow)), true);
  assert.equal(turnHasPosition(byTurn, 't-snap', live(99)), false);
});

test('positionOfQuote and quoteFromSession reject cross-session collisions', () => {
  const rows = [{ position: live(10), field: 'body', turnId: 't1', messageId: 'baka/1' }];
  const foreign = {
    text: 'hello',
    sourceMessageId: 'baka/1',
    sourceTurnId: 't1',
    source: { sessionId: 'other-session', sessionName: 'Other', capturedAt: 1, truncated: false },
  };
  const local = {
    text: 'hello',
    sourceMessageId: 'baka/1',
    sourceTurnId: 't1',
    source: { sessionId: 'baka-a', sessionName: 'Baka', capturedAt: 1, truncated: false },
  };

  assert.equal(quoteFromSession(foreign, 'baka-a'), false);
  assert.equal(positionOfQuote(foreign, 'baka-a', rows, null), null);
  assert.equal(quoteFromSession(local, 'baka-a'), true);
  assert.deepEqual(positionOfQuote(local, 'baka-a', rows, null), live(10));
});

test('active Baka turn quote is detected as running and resolves only after turn finishes', () => {
  const rows = [
    { position: live(1), field: 'body', turnId: 't0', messageId: 'u0' },
    { position: live(2), field: 'tool_result', turnId: 't0', messageId: 'tr0' },
    { position: live(3), field: 'body', turnId: 't1', messageId: 'u1' },
    { position: live(4), field: 'tool_call', turnId: 't1', messageId: 'tc1' },
  ];
  const runningBakaQuote = {
    text: 'partial Baka reply',
    sourceMessageId: 'baka/1',
    sourceTurnId: 't1',
    source: { sessionId: 'baka-a', sessionName: 'Baka', capturedAt: 100, truncated: false },
  };
  const runningMessageQuote = {
    text: 'tool output',
    sourceMessageId: 'tc1',
    source: { sessionId: 'baka-a', sessionName: 'Baka', capturedAt: 100, truncated: false },
  };
  const finishedQuote = {
    text: 'previous reply',
    sourceMessageId: 'baka/0',
    sourceTurnId: 't0',
    source: { sessionId: 'baka-a', sessionName: 'Baka', capturedAt: 50, truncated: false },
  };

  assert.equal(isRunningQuote(runningBakaQuote, 'baka-a', rows, 't1'), true);
  assert.equal(isRunningQuote(runningMessageQuote, 'baka-a', rows, 't1'), true);
  assert.equal(isRunningQuote(finishedQuote, 'baka-a', rows, 't1'), false);
  assert.equal(isRunningQuote(runningBakaQuote, 'other-session', rows, 't1'), false);

  assert.equal(positionOfQuote(runningBakaQuote, 'baka-a', rows, 't1'), null);
  assert.equal(positionOfQuote(runningMessageQuote, 'baka-a', rows, 't1'), null);

  assert.equal(isRunningQuote(runningBakaQuote, 'baka-a', rows, null), false);
  assert.deepEqual(positionOfQuote(runningBakaQuote, 'baka-a', rows, null), live(3));
  assert.deepEqual(positionOfQuote(runningMessageQuote, 'baka-a', rows, null), live(4));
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

test('mergeLoadedSideQuotes preserves in-memory fork quotes and skips caching until first live user turn exists', () => {
  const empty = new Map();
  // Before the first user message commits, null leaves the map untouched so later refreshes retry.
  assert.equal(mergeLoadedSideQuotes(empty, 'side-1', null), empty);

  // Once the first user message exists with quotes, history load populates the cache.
  const loaded = mergeLoadedSideQuotes(empty, 'side-1', [{ text: 'selected passage' }]);
  assert.deepEqual(loaded.get('side-1'), [{ text: 'selected passage' }]);

  // If ask() already populated richer in-memory quotes while history was in flight, do not overwrite.
  const inMemory = new Map([
    ['side-2', [{ text: 'in-flight passage', turnId: 't1', messageId: 'm1' }]],
  ]);
  assert.equal(mergeLoadedSideQuotes(inMemory, 'side-2', []), inMemory);
  assert.deepEqual(inMemory.get('side-2'), [
    { text: 'in-flight passage', turnId: 't1', messageId: 'm1' },
  ]);
});

test('pendingSideQuotes helpers match active draft side-card quotes to the exact row or Baka message', () => {
  const pending = [
    {
      text: 'agent passage',
      sourceMessageId: 'm-body-2',
      sourceTurnId: 't2',
      source: { sessionId: 'main-1', sessionName: 'Main', capturedAt: 1, truncated: false },
    },
    {
      text: 'baka passage',
      sourceMessageId: 'baka/3',
      sourceTurnId: 't-baka',
      source: { sessionId: 'main-1', sessionName: 'Main', capturedAt: 2, truncated: false },
    },
    {
      text: 'foreign passage',
      sourceMessageId: 'm-body-2',
      sourceTurnId: 't2',
      source: { sessionId: 'other', sessionName: 'Other', capturedAt: 3, truncated: false },
    },
  ];

  assert.deepEqual(
    pendingSideQuotesForRow(pending, 'main-1', { messageId: 'm-body-2', turnId: 't2' }),
    ['agent passage'],
  );
  assert.deepEqual(
    pendingSideQuotesForRow(pending, 'main-1', { messageId: 'm-body-1', turnId: 't2' }),
    [],
  );
  assert.deepEqual(pendingSideQuotesForBakaMessage(pending, 'main-1', 't-baka', 3), [
    'baka passage',
  ]);
  assert.deepEqual(pendingSideQuotesForBakaMessage(pending, 'main-1', 't-baka', 2), []);
});

test('sideQuotesFromHistory preserves source provenance, filters foreign sessions, and handles truncation', () => {
  const loaded = sideQuotesFromHistory(
    [
      {
        text: 'cross-turn passage…',
        truncated: true,
        sourceMessageId: 'm-early',
        sourceTurnId: 't1',
        sourceSessionId: 'main-1',
      },
      {
        text: 'foreign passage',
        truncated: false,
        sourceMessageId: 'm-other',
        sourceTurnId: 't1',
        sourceSessionId: 'other-session',
      },
      {
        text: 'legacy passage...',
        truncated: true,
        sourceMessageId: null,
        sourceTurnId: null,
        sourceSessionId: null,
      },
    ],
    'main-1',
  );
  assert.deepEqual(loaded, [
    { text: 'cross-turn passage', turnId: 't1', messageId: 'm-early' },
    { text: 'legacy passage' },
  ]);
  assert.equal(sideQuotesNeedAnchoredTurn([loaded[0]]), false);
  assert.equal(sideQuotesNeedAnchoredTurn(loaded), true);
  assert.deepEqual(sideQuotesForRow([loaded[0]], { messageId: 'm-early', turnId: 't1' }, false), [
    'cross-turn passage',
  ]);
  assert.deepEqual(sideQuotesForRow([loaded[0]], { messageId: 'm-dup', turnId: 't1' }, true), []);
});

test('sideQuotesForRow matches exact message/turn in memory and falls back to anchored turn after reload', () => {
  const inMemory = [
    { text: 'first body row', turnId: 't1', messageId: 'm1' },
    { text: 'turn-scoped', turnId: 't2' },
  ];
  assert.deepEqual(sideQuotesForRow(inMemory, { messageId: 'm1', turnId: 't1' }, true), [
    'first body row',
  ]);
  assert.deepEqual(sideQuotesForRow(inMemory, { messageId: 'm2', turnId: 't1' }, true), []);
  assert.deepEqual(sideQuotesForRow(inMemory, { messageId: 'm3', turnId: 't2' }, false), [
    'turn-scoped',
  ]);

  const reloaded = [{ text: 'from earlier row in anchored turn' }];
  assert.deepEqual(sideQuotesForRow(reloaded, { messageId: 'm1', turnId: 't1' }, true), [
    'from earlier row in anchored turn',
  ]);
  assert.deepEqual(sideQuotesForRow(reloaded, { messageId: 'm9', turnId: 't9' }, false), []);
});

test('visibleSideNotes hides underlined questions while open or idle, but surfaces closed working/waiting/unread ones', () => {
  const questions = [
    { id: 'unmarked', activity: 'idle', hasUnread: false },
    { id: 'idle-read', activity: 'idle', hasUnread: false },
    { id: 'working', activity: 'working', hasUnread: false },
    { id: 'waiting', activity: 'waiting', hasUnread: false },
    { id: 'unread', activity: 'idle', hasUnread: true },
  ];
  const marked = new Set(['idle-read', 'working', 'waiting', 'unread']);

  assert.deepEqual(
    visibleSideNotes(questions, marked, 'working').map((item) => item.id),
    ['unmarked', 'waiting', 'unread'],
  );

  assert.deepEqual(
    visibleSideNotes(questions, marked, null).map((item) => item.id),
    ['unmarked', 'working', 'waiting', 'unread'],
  );

  assert.deepEqual(
    visibleSideNotes(questions, marked, 'unread').map((item) => item.id),
    ['unmarked', 'working', 'waiting'],
  );
});
