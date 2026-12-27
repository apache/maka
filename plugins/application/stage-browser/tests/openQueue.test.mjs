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
  BrowserOpenQueue,
  MAX_OPEN_QUEUE_SIZE,
  MAX_SESSION_ID_LENGTH,
  sanitizeSessionId,
} from '../openQueue.ts';

test('BrowserOpenQueue retains entries until emit acknowledgement and stays bounded under backpressure', () => {
  const queue = new BrowserOpenQueue();

  const badScheme = queue.enqueue({
    url: 'javascript:alert(1)',
    sessionId: 'sess-1',
  });
  assert.equal(badScheme.ok, false);
  if (!badScheme.ok) assert.equal(badScheme.reason, 'unsupported_scheme');

  const bareHost = queue.enqueue({
    url: 'localhost:3000',
    sessionId: 'sess-1',
  });
  assert.equal(bareHost.ok, false);

  let wakeCount = 0;
  let closed = false;
  const sub = queue.subscribe({
    afterSeq: 0,
    wake() {
      wakeCount += 1;
    },
    onClose() {
      closed = true;
    },
  });
  assert.equal(sub.active, true);
  assert.equal(queue.subscriberCount, 1);

  const initial = sub.nextEvent();
  assert.equal(initial.seq, 0);
  assert.deepEqual(initial.requests, []);
  sub.acknowledge(initial);

  const enqueued = queue.enqueue({
    url: 'http://localhost:3000/preview',
    title: 'Dev Preview',
    newTab: true,
    sessionId: '  sess-1  ',
    nowMs: 1700000000000,
  });
  assert.equal(enqueued.ok, true);
  if (enqueued.ok) assert.equal(enqueued.deliveredToActiveUi, true);
  assert.equal(wakeCount, 1);
  assert.equal(sub.hasPending(), true);

  // Entry remains in the ring buffer until acknowledged after a successful emit
  assert.equal(queue.snapshot().requests.length, 1);

  const live = sub.nextEvent();
  assert.equal(live.seq, 1);
  assert.equal(live.requests.length, 1);
  assert.equal(live.requests[0].url, 'http://localhost:3000/preview');
  assert.equal(live.requests[0].title, 'Dev Preview');
  assert.equal(live.requests[0].newTab, true);
  assert.equal(live.requests[0].sessionId, 'sess-1');
  sub.acknowledge(live);

  // Once acknowledged, delivered entries are drained so workbench reload does not replay them
  assert.equal(sub.hasPending(), false);
  assert.deepEqual(queue.snapshot().requests, []);

  // Under slow-consumer backpressure, the single ring buffer still enforces MAX_OPEN_QUEUE_SIZE
  for (let i = 0; i < MAX_OPEN_QUEUE_SIZE + 10; i += 1) {
    queue.enqueue({ url: `https://example.com/${i}`, sessionId: 'sess-cap' });
  }
  const snap = queue.snapshot();
  assert.equal(snap.requests.length, MAX_OPEN_QUEUE_SIZE);
  assert.equal(snap.requests[0].url, 'https://example.com/10');
  assert.equal(
    snap.requests[snap.requests.length - 1].url,
    `https://example.com/${MAX_OPEN_QUEUE_SIZE + 9}`,
  );

  // Unsubscribing without acknowledging leaves unacknowledged entries in the queue for reconnect
  sub.unsubscribe();
  assert.equal(closed, false);
  assert.equal(queue.subscriberCount, 0);
  assert.equal(queue.snapshot().requests.length, MAX_OPEN_QUEUE_SIZE);

  queue.close();
});

test('BrowserOpenQueue preserves unacknowledged initial batch across failed emit and closes cleanly', () => {
  const queue = new BrowserOpenQueue();
  const preQueued = queue.enqueue({
    url: 'https://queued.example.com/pending',
    sessionId: 'sess-1',
  });
  assert.equal(preQueued.ok, true);
  if (preQueued.ok) assert.equal(preQueued.deliveredToActiveUi, false);

  // First subscriber reads nextEvent() but disconnects before acknowledge()
  const failedSub = queue.subscribe({
    afterSeq: 0,
    wake() {},
    onClose() {},
  });
  assert.equal(failedSub.nextEvent().requests.length, 1);
  failedSub.unsubscribe();

  // Entry is still present in the ring buffer for the reconnecting subscriber
  assert.equal(queue.snapshot().requests.length, 1);

  let closeNotified = false;
  const recoveredSub = queue.subscribe({
    afterSeq: 0,
    bootId: queue.bootId,
    wake() {},
    onClose() {
      closeNotified = true;
    },
  });
  const recovered = recoveredSub.nextEvent();
  assert.equal(recovered.requests.length, 1);
  assert.equal(recovered.requests[0].url, 'https://queued.example.com/pending');
  recoveredSub.acknowledge(recovered);
  assert.deepEqual(queue.snapshot().requests, []);

  queue.close();
  assert.equal(closeNotified, true);
  assert.equal(queue.subscriberCount, 0);

  assert.equal(sanitizeSessionId(null), 'unknown');
  assert.equal(sanitizeSessionId('   '), 'unknown');
  assert.equal(
    sanitizeSessionId('a'.repeat(MAX_SESSION_ID_LENGTH + 50)).length,
    MAX_SESSION_ID_LENGTH,
  );
});

test('BrowserOpenQueue detects host restart via bootId even when seq === afterSeq', () => {
  const restarted = new BrowserOpenQueue({ bootId: 'boot-2' });
  restarted.enqueue({ url: 'https://after-restart.example.com/1', sessionId: 'sess-1' });
  restarted.enqueue({ url: 'https://after-restart.example.com/2', sessionId: 'sess-1' });

  const sub = restarted.subscribe({
    afterSeq: 2,
    bootId: 'boot-1',
    wake() {},
    onClose() {},
  });
  const initial = sub.nextEvent();
  assert.equal(initial.bootId, 'boot-2');
  assert.equal(initial.seq, 2);
  assert.equal(initial.requests.length, 2);
  assert.equal(initial.requests[0].url, 'https://after-restart.example.com/1');
  assert.equal(initial.requests[1].url, 'https://after-restart.example.com/2');
  sub.acknowledge(initial);
  assert.deepEqual(restarted.snapshot().requests, []);

  sub.unsubscribe();
  restarted.close();
});
