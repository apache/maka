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
  MAX_OPEN_QUEUE_WAITERS,
  MAX_SESSION_ID_LENGTH,
  sanitizeSessionId,
} from '../openQueue.ts';

test('BrowserOpenQueue validates URLs, enforces bounded ring buffer, and wakes long-poll waiters', async () => {
  const queue = new BrowserOpenQueue();

  // Reject unsafe & non-explicit schemes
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

  // Start long-poll before enqueue
  const waitPromise = queue.poll(0, 5000);
  const enqueued = queue.enqueue({
    url: 'http://localhost:3000/preview',
    title: 'Dev Preview',
    newTab: true,
    sessionId: '  sess-1  ',
    nowMs: 1700000000000,
  });
  assert.equal(enqueued.ok, true);

  const pollReply = await waitPromise;
  assert.equal(pollReply.seq, 1);
  assert.equal(pollReply.requests.length, 1);
  assert.equal(pollReply.requests[0].url, 'http://localhost:3000/preview');
  assert.equal(pollReply.requests[0].title, 'Dev Preview');
  assert.equal(pollReply.requests[0].newTab, true);
  assert.equal(pollReply.requests[0].sessionId, 'sess-1');

  // Once delivered to an active waiter, the request is drained so workbench reload does not replay it
  const afterDeliveredSnap = queue.snapshot();
  assert.equal(afterDeliveredSnap.seq, 1);
  assert.deepEqual(afterDeliveredSnap.requests, []);

  // Requests enqueued without any active waiter stay queued for immediate poll / snapshot
  const queuedNoWaiter = queue.enqueue({
    url: 'https://queued.example.com/pending',
    sessionId: 'sess-1',
  });
  assert.equal(queuedNoWaiter.ok, true);
  if (queuedNoWaiter.ok) assert.equal(queuedNoWaiter.deliveredToActiveUi, false);
  const immediate = await queue.poll(1, 5000);
  assert.equal(immediate.requests.length, 1);
  assert.equal(immediate.requests[0].url, 'https://queued.example.com/pending');

  // Polling with the acknowledged cursor drains the pre-activation request so future reloads stay clean
  const acked = await queue.poll(2, 0);
  assert.deepEqual(acked.requests, []);
  assert.deepEqual(queue.snapshot().requests, []);

  // Ring buffer cap (enqueued while no active UI waiter is listening)
  for (let i = 0; i < MAX_OPEN_QUEUE_SIZE + 10; i++) {
    const res = queue.enqueue({
      url: `https://example.com/${i}`,
      sessionId: 'sess-1',
    });
    assert.equal(res.ok, true);
  }
  const snap = queue.snapshot();
  assert.equal(snap.requests.length, MAX_OPEN_QUEUE_SIZE);
  assert.equal(snap.seq, 2 + MAX_OPEN_QUEUE_SIZE + 10);

  // Closing wakes any pending poll immediately
  const closingWait = queue.poll(snap.seq, 10_000);
  queue.close();
  const afterClose = await closingWait;
  assert.deepEqual(afterClose.requests, []);
});

test('BrowserOpenQueue caps concurrent waiters and sanitizes sessionId', async () => {
  assert.equal(sanitizeSessionId('   '), 'unknown');
  assert.equal(sanitizeSessionId(null), 'unknown');
  assert.equal(sanitizeSessionId('a'.repeat(400)).length, MAX_SESSION_ID_LENGTH);

  const queue = new BrowserOpenQueue();
  const pending = [];
  for (let i = 0; i < MAX_OPEN_QUEUE_WAITERS + 4; i++) {
    pending.push(queue.poll(0, 10_000));
  }
  assert.equal(queue.waiterCount, MAX_OPEN_QUEUE_WAITERS);

  // The 4 oldest evicted waiters should already have resolved with empty requests
  const evicted = await Promise.all(pending.slice(0, 4));
  for (const res of evicted) {
    assert.deepEqual(res.requests, []);
  }

  queue.close();
  await Promise.all(pending.slice(4));
  assert.equal(queue.waiterCount, 0);
});

test('BrowserOpenQueue reports deliveredToActiveUi accurately and detects host restart via bootId even when seq === afterSeq', async () => {
  const queue1 = new BrowserOpenQueue({ bootId: 'boot-1' });
  const rNoWaiter = queue1.enqueue({ url: 'https://example.com/a', sessionId: 'sess-1' });
  assert.equal(rNoWaiter.ok, true);
  if (rNoWaiter.ok) assert.equal(rNoWaiter.deliveredToActiveUi, false);

  const poll1 = queue1.poll(1, 5000, 'boot-1');
  const rWithWaiter = queue1.enqueue({ url: 'https://example.com/b', sessionId: 'sess-1' });
  assert.equal(rWithWaiter.ok, true);
  if (rWithWaiter.ok) assert.equal(rWithWaiter.deliveredToActiveUi, true);
  const reply1 = await poll1;
  assert.equal(reply1.bootId, 'boot-1');
  assert.equal(reply1.seq, 2);

  // Simulate host restart with new bootId and the SAME seq (2 === cursor 2)
  const queue2 = new BrowserOpenQueue({ bootId: 'boot-2' });
  queue2.enqueue({ url: 'https://example.com/after-restart-1', sessionId: 'sess-1' });
  queue2.enqueue({ url: 'https://example.com/after-restart-2', sessionId: 'sess-1' });

  const restartReply = await queue2.poll(2, 5000, 'boot-1');
  assert.equal(restartReply.bootId, 'boot-2');
  assert.equal(restartReply.seq, 2);
  assert.deepEqual(
    restartReply.requests.map((r) => r.url),
    ['https://example.com/after-restart-1', 'https://example.com/after-restart-2'],
  );
  queue1.close();
  queue2.close();
});
