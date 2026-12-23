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
import test, { type TestContext } from 'node:test';
import {
  canSubmitInteraction,
  createApprovalDeck,
  type DeckFocus,
  matchingOutcome,
  pendingRequests,
  reconnectInteractions,
} from '../app/approvalDeck.ts';

const execution = { sessionId: 'chat', runId: 'run', turnId: 'turn' };
const a = { requestId: 'a', execution };
const b = { requestId: 'b', execution };
const c = { requestId: 'c', execution };

function mount(t: TestContext) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let focus: DeckFocus = { requestId: null, index: -1, locked: false };
  const handoffs: (string | null)[] = [];
  const deck = createApprovalDeck(
    (next) => {
      focus = next;
    },
    (id) => handoffs.push(id),
  );
  return {
    ...deck,
    handoffs,
    focus: () => focus,
    tick: (ms: number) => t.mock.timers.tick(ms),
  };
}

test('empty and single queues do not cycle; the first request is immediately actionable', (t) => {
  const deck = mount(t);
  deck.sync([], -1);
  assert.equal(deck.focus().requestId, null);
  assert.equal(deck.canRespond('a', [], false), false);
  deck.sync([a]);
  deck.sync([a], 1);
  assert.equal(deck.canRespond('a', [a], false), true);
  assert.equal(deck.canRespond('a', [a], true), false);
  deck.sync([b, a]);
  assert.deepEqual(deck.focus(), { requestId: 'a', index: 1, locked: false });
  deck.sync([a]);
  assert.deepEqual(deck.focus(), { requestId: 'a', index: 0, locked: false });
});

test('handoff targets only the settled replacement or the composer, never a stale card', (t) => {
  const deck = mount(t);
  deck.sync([a, b]);
  deck.sync([b, a]);
  deck.tick(500);
  assert.deepEqual(deck.handoffs, []);
  deck.sync([b]);
  deck.tick(300);
  deck.sync([]);
  deck.sync([c]);
  deck.tick(449);
  assert.deepEqual(deck.handoffs, []);
  deck.tick(1);
  assert.deepEqual(deck.handoffs, ['c']);
  deck.sync([]);
  deck.tick(450);
  assert.deepEqual(deck.handoffs, ['c', null]);
  deck.sync([a, b]);
  deck.sync([a, b], 1);
  deck.dispose();
  deck.tick(500);
  assert.deepEqual(deck.handoffs, ['c', null]);
});

test('navigation wraps in both directions and only the latest handoff may unlock', (t) => {
  const deck = mount(t);
  const rows = [a, b, c];
  deck.sync(rows);
  assert.equal(deck.canRespond('a', rows, false), true);
  deck.sync(rows, -1);
  assert.equal(deck.focus().requestId, 'c');
  assert.equal(deck.canRespond('c', rows, false), false);
  deck.tick(400);
  deck.sync(rows, 1);
  assert.equal(deck.focus().requestId, 'a');
  deck.tick(50);
  assert.equal(deck.canRespond('a', rows, false), false);
  deck.tick(400);
  assert.equal(deck.canRespond('a', rows, false), true);
  assert.deepEqual(deck.handoffs, []);
});

test('remote updates preserve identity, replace a removed middle card in place and clamp the tail', (t) => {
  const deck = mount(t);
  deck.sync([a, b, c]);
  deck.sync([a, b, c], 1);
  deck.tick(450);
  deck.sync([b, c]);
  assert.deepEqual(deck.focus(), { requestId: 'b', index: 0, locked: false });
  deck.sync([c, b, a]);
  assert.deepEqual(deck.focus(), { requestId: 'b', index: 1, locked: false });
  deck.sync([c, a]);
  assert.deepEqual(deck.focus(), { requestId: 'a', index: 1, locked: true });
  deck.sync([c]);
  assert.deepEqual(deck.focus(), { requestId: 'c', index: 0, locked: true });
  deck.sync([]);
  assert.equal(deck.focus().requestId, null);
});

test('a completed request hands off to a locked single card even across a refresh', (t) => {
  const deck = mount(t);
  deck.sync([a, b]);
  assert.equal(deck.canRespond('a', [b], false), false);
  deck.sync([b]);
  assert.equal(deck.focus().locked, true);
  assert.equal(deck.canRespond('b', [b], false), false);
  deck.tick(300);
  deck.sync([c, b]);
  deck.sync([b]);
  deck.tick(149);
  assert.equal(deck.canRespond('b', [b], false), false);
  deck.tick(1);
  assert.equal(deck.focus().locked, false);
  assert.equal(deck.canRespond('b', [b], false), true);
  assert.equal(deck.canRespond('a', [b], false), false);
});

test('overlapping receipts skip completed rows without stealing focus from a newer request', (t) => {
  const deck = mount(t);
  const rows = [a, b, c];
  deck.sync(rows);
  const first = { record: a, accepted: false };
  const second = { record: b, accepted: true };
  deck.sync(pendingRequests(rows, [first]));
  assert.deepEqual(deck.focus(), { requestId: 'b', index: 0, locked: true });
  deck.tick(450);
  const pending = pendingRequests(rows, [second, first]);
  assert.deepEqual(pending, [c]);
  deck.sync(pending);
  assert.equal(deck.canRespond('c', pending, false), false);
  deck.tick(450);
  deck.sync(pendingRequests([c], [second]));
  assert.equal(deck.canRespond('c', [c], false), true);
});

test('a short empty refresh cannot turn a handoff into a cold mount', (t) => {
  const deck = mount(t);
  deck.sync([a]);
  deck.sync([]);
  deck.tick(200);
  deck.sync([b]);
  deck.tick(449);
  assert.equal(deck.canRespond('b', [b], false), false);
  deck.tick(1);
  assert.equal(deck.canRespond('b', [b], false), true);
  deck.sync([]);
  deck.tick(5000);
  deck.sync([c]);
  assert.equal(deck.canRespond('c', [c], false), true);
});

test('late approval and denial receipts belong only to the submitted request', (t) => {
  const deck = mount(t);
  deck.sync([a, b]);
  deck.sync([a, b], 1);
  deck.tick(450);
  for (const outcome of ['allow', 'deny']) {
    const receipt = { ...a, outcome };
    assert.equal(matchingOutcome(b, receipt), null);
    assert.equal(matchingOutcome(a, receipt), outcome);
  }
  assert.equal(matchingOutcome(a, null), null);
  assert.equal(deck.canRespond('a', [a, b], false), false);
  assert.equal(deck.canRespond('b', [a, b], false), true);
});

test('reconnect keeps the focused question draft but only a refreshed record can submit', (t) => {
  const deck = mount(t);
  // Like keyed question editors, drafts live only as long as their row stays mounted.
  const drafts = new Map<string, string>();
  function render(rows: (typeof a)[]) {
    for (const id of drafts.keys()) {
      if (!rows.some((row) => row.requestId === id)) drafts.delete(id);
    }
    deck.sync(rows);
  }

  const rows = [a, b, c];
  render(rows);
  deck.sync(rows, 1);
  deck.tick(450);
  drafts.set('b', 'unfinished answer');
  drafts.set('c', 'removed remotely');

  const loading = reconnectInteractions({ rows, sync: 'ready', responding: b });
  render(loading.rows);
  assert.equal(loading.responding, null);
  assert.equal(deck.focus().requestId, 'b');
  assert.equal(canSubmitInteraction(loading, b), false);

  const refreshed = { ...b };
  const ready = { ...loading, rows: [refreshed, { ...a }], sync: 'ready' as const };
  render(ready.rows);
  assert.deepEqual(deck.focus(), { requestId: 'b', index: 0, locked: false });
  assert.equal(drafts.get('b'), 'unfinished answer');
  assert.equal(drafts.has('c'), false);
  assert.equal(canSubmitInteraction(ready, b), false);
  assert.equal(canSubmitInteraction(ready, refreshed), true);
});

test('unmount cancels pending unlock and invalidates queued actions', (t) => {
  const deck = mount(t);
  deck.sync([a]);
  deck.sync([b]);
  deck.dispose();
  deck.tick(1000);
  assert.equal(deck.focus().locked, true);
  assert.equal(deck.canRespond('b', [b], false), false);
});

test('the same request id cannot consume a receipt from a different chat, turn or run', () => {
  for (const key of ['sessionId', 'turnId', 'runId']) {
    const receipt = { ...a, execution: { ...execution, [key]: 'other' }, outcome: 'allow' };
    assert.equal(matchingOutcome(a, receipt), null);
  }
});

test('remote removal during a submit keeps the replacement guarded until both locks release', (t) => {
  const deck = mount(t);
  deck.sync([a, b]);
  deck.sync([b]);
  assert.equal(deck.canRespond('a', [a, b], false), false);
  assert.equal(deck.canRespond('b', [b], true), false);
  deck.tick(450);
  assert.equal(deck.canRespond('b', [b], true), false);
  assert.equal(deck.canRespond('b', [b], false), true);
});

test('reordering is silent and a disposed deck cannot be reactivated by a queued event', (t) => {
  const deck = mount(t);
  deck.sync([a, b]);
  assert.equal(deck.sync([b, a]), false);
  assert.equal(deck.sync([b, a], 1), true);
  const last = deck.focus();
  deck.dispose();
  assert.equal(deck.sync([a, b], 1), false);
  deck.tick(500);
  assert.deepEqual(deck.focus(), last);
  assert.equal(deck.canRespond('a', [a, b], false), false);
  assert.equal(deck.canRespond('b', [a, b], false), false);
});
