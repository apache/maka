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
import { createUsageLimitsSubscription, invalidateUsageLimits } from '../app/usageLimitsReading.ts';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function readyResult(usedPercent, label = 'Primary') {
  return {
    kind: 'ready',
    limits: [{ kind: 'window', label, usedPercent }],
  };
}

function makeConnectionTarget(connectionId, revision = 1, sourceName = connectionId) {
  return {
    kind: 'connection',
    connectionId,
    sourceName,
    basis: { connectionId, revision },
  };
}

test('same target background -> active keeps last observation snapshot and updates when fresh data arrives', async () => {
  const firstFetch = deferred();
  const secondFetch = deferred();
  let calls = 0;
  const host = {
    query(_endpoint, method) {
      assert.equal(method, 'connectionUsageLimits');
      calls += 1;
      return calls === 1 ? firstFetch.promise : secondFetch.promise;
    },
  };

  const published = [];
  const sub = createUsageLimitsSubscription(host, (obs) => published.push(obs));
  const target = makeConnectionTarget('conn-a', 1, 'Account A');

  sub.sync(target, true);
  assert.deepEqual(published, [null]);

  firstFetch.resolve(readyResult(25));
  await firstFetch.promise;
  await Promise.resolve();
  assert.equal(published.length, 2);
  assert.equal(published.at(-1)?.reading.result.kind, 'ready');
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 25);

  // Window goes inactive: subscription detaches while keeping the last rendered snapshot.
  sub.sync(target, false);
  assert.equal(published.length, 2);

  // Even if cache entry was invalidated while inactive (forcing a fresh fetch on resume),
  // returning to active for the same target must not flash null before new data arrives.
  invalidateUsageLimits(host, target);
  sub.sync(target, true);
  assert.equal(published.length, 2, 'must not emit null when resuming same target');
  assert.equal(calls, 2);

  // Fresh observation overwrites smoothly once fetched.
  secondFetch.resolve(readyResult(40));
  await secondFetch.promise;
  await Promise.resolve();
  assert.equal(published.length, 3);
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 40);

  sub.dispose();
});

test('same target background -> active with warm cache never emits null', async () => {
  const fetchA = deferred();
  const host = {
    query() {
      return fetchA.promise;
    },
  };

  const published = [];
  const sub = createUsageLimitsSubscription(host, (obs) => published.push(obs));
  const target = { kind: 'external', runtime: 'codex' };

  sub.sync(target, true);
  fetchA.resolve(readyResult(10));
  await fetchA.promise;
  await Promise.resolve();

  const beforeResume = published.length;
  sub.sync(target, false);
  sub.sync(target, true);

  const emittedOnResume = published.slice(beforeResume);
  assert.equal(
    emittedOnResume.some((obs) => obs === null),
    false,
    'warm-cache resume must not emit null',
  );
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 10);

  sub.dispose();
});

test('switching target key, bumping revision, or clearing target immediately resets to null', async () => {
  const fetches = new Map();
  const host = {
    query(_endpoint, _method, input) {
      const key = input.connectionId + '@' + input.revision;
      const pending = deferred();
      fetches.set(key, pending);
      return pending.promise;
    },
  };

  const published = [];
  const sub = createUsageLimitsSubscription(host, (obs) => published.push(obs));
  const targetA1 = makeConnectionTarget('conn-a', 1, 'Account A');
  const targetA2 = makeConnectionTarget('conn-a', 2, 'Account A');
  const targetB1 = makeConnectionTarget('conn-b', 1, 'Account B');

  sub.sync(targetA1, true);
  fetches.get('conn-a@1').resolve(readyResult(30));
  await fetches.get('conn-a@1').promise;
  await Promise.resolve();
  assert.equal(published.at(-1)?.sourceName, 'Account A');

  // Switching to a different connection resets to null immediately.
  sub.sync(targetB1, true);
  assert.equal(published.at(-1), null);
  fetches.get('conn-b@1').resolve(readyResult(60));
  await fetches.get('conn-b@1').promise;
  await Promise.resolve();
  assert.equal(published.at(-1)?.sourceName, 'Account B');

  // Switching back to conn-a with a newer revision resets to null immediately.
  sub.sync(targetA2, true);
  assert.equal(published.at(-1), null);
  fetches.get('conn-a@2').resolve(readyResult(15));
  await fetches.get('conn-a@2').promise;
  await Promise.resolve();
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 15);

  // Clearing target (logout / disabled) immediately resets to null.
  sub.sync(null, true);
  assert.equal(published.at(-1), null);

  // Switching into targetA2 while inactive peeks cached revision cleanly.
  sub.sync(targetA2, false);
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 15);

  sub.dispose();
});
