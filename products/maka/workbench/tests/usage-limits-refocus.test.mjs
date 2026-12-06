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
import { setImmediate } from 'node:timers/promises';
import {
  createUsageLimitsSubscription,
  invalidateExternalUsageLimits,
  invalidateUsageLimits,
  watchUsageLimits,
} from '../app/usageLimitsReading.ts';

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

test('same target background -> active after natural expiry and cache eviction retains snapshot until fresh data arrives', async (t) => {
  let now = 1_000_000;
  t.mock.method(Date, 'now', () => now);

  const firstFetch = deferred();
  const secondFetch = deferred();
  const otherFetch = deferred();
  let connACalls = 0;
  const host = {
    query(_endpoint, method, input) {
      if (method === 'externalUsageLimits') return otherFetch.promise;
      assert.equal(method, 'connectionUsageLimits');
      assert.equal(input.connectionId, 'conn-a');
      connACalls += 1;
      return connACalls === 1 ? firstFetch.promise : secondFetch.promise;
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
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 25);

  // Window goes inactive, >60s passes so cache expires naturally, and another target evicts it.
  sub.sync(target, false);
  now += 61_000;
  const stopOther = watchUsageLimits(host, { kind: 'external', runtime: 'codex' }, () => {});
  stopOther();

  // Returning to active for the same target must keep the last snapshot while refetching.
  sub.sync(target, true);
  assert.equal(published.length, 2, 'natural expiry resume must not flash null');
  assert.equal(connACalls, 2);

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

test('explicit invalidateUsageLimits while inactive clears snapshot immediately on foreground resume', async (t) => {
  const firstUsage = deferred();
  const secondUsage = deferred();
  let usageCalls = 0;
  const host = {
    async query(_endpoint, method, input) {
      if (method === 'connection') {
        return {
          kind: 'ready',
          enabled: true,
          name: usageCalls === 0 ? 'Old Account' : 'New Account',
          target: { connectionId: input.connectionId, revision: usageCalls + 1 },
        };
      }
      assert.equal(method, 'connectionUsageLimits');
      usageCalls += 1;
      return usageCalls === 1 ? firstUsage.promise : secondUsage.promise;
    },
  };

  const published = [];
  const sub = createUsageLimitsSubscription(host, (obs) => published.push(obs));
  t.after(() => sub.dispose());
  // Target without basis/revision (as used by ComposerUsageLimits).
  const target = { kind: 'connection', connectionId: 'oauth-conn' };

  sub.sync(target, true);
  await setImmediate();
  firstUsage.resolve(readyResult(80));
  await setImmediate();
  assert.equal(published.at(-1)?.sourceName, 'Old Account');
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 80);

  // Window goes inactive; OAuth account switches or logs out via invalidateUsageLimits.
  sub.sync(target, false);
  invalidateUsageLimits(host, target);

  // Resuming active MUST immediately emit null instead of showing old account limits.
  sub.sync(target, true);
  assert.equal(published.at(-1), null);

  await setImmediate();
  secondUsage.resolve(readyResult(12));
  await setImmediate();
  assert.equal(published.at(-1)?.sourceName, 'New Account');
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 12);

  // Subsequent ordinary background -> active resume keeps new account snapshot.
  const beforeOrdinaryResume = published.length;
  sub.sync(target, false);
  sub.sync(target, true);
  assert.equal(
    published.slice(beforeOrdinaryResume).some((obs) => obs === null),
    false,
  );
});

test('explicit invalidateExternalUsageLimits while inactive clears snapshot even after cache eviction', async (t) => {
  let now = 2_000_000;
  t.mock.method(Date, 'now', () => now);

  const firstFetch = deferred();
  const secondFetch = deferred();
  const otherFetch = deferred();
  let codexCalls = 0;
  const host = {
    query(_endpoint, _method, input) {
      if (input.runtime === 'claude') return otherFetch.promise;
      codexCalls += 1;
      return codexCalls === 1 ? firstFetch.promise : secondFetch.promise;
    },
  };

  const published = [];
  const sub = createUsageLimitsSubscription(host, (obs) => published.push(obs));
  const target = { kind: 'external', runtime: 'codex' };

  sub.sync(target, true);
  firstFetch.resolve(readyResult(55));
  await firstFetch.promise;
  await Promise.resolve();
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 55);

  // Inactive + natural eviction + explicit external invalidation.
  sub.sync(target, false);
  now += 61_000;
  const stopOther = watchUsageLimits(host, { kind: 'external', runtime: 'claude' }, () => {});
  stopOther();
  invalidateExternalUsageLimits(host);

  sub.sync(target, true);
  assert.equal(published.at(-1), null);

  secondFetch.resolve(readyResult(5));
  await secondFetch.promise;
  await Promise.resolve();
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 5);

  sub.dispose();
});

test('foreground invalidateUsageLimits updates epoch so next background -> active does not flash null', async () => {
  const firstFetch = deferred();
  const secondFetch = deferred();
  let calls = 0;
  const host = {
    query() {
      calls += 1;
      return calls === 1 ? firstFetch.promise : secondFetch.promise;
    },
  };

  const published = [];
  const sub = createUsageLimitsSubscription(host, (obs) => published.push(obs));
  const target = { kind: 'external', runtime: 'codex' };

  sub.sync(target, true);
  firstFetch.resolve(readyResult(20));
  await firstFetch.promise;
  await Promise.resolve();

  invalidateUsageLimits(host, target);
  assert.equal(published.at(-1), null);
  secondFetch.resolve(readyResult(35));
  await secondFetch.promise;
  await Promise.resolve();
  assert.equal(published.at(-1)?.reading.result.limits[0].usedPercent, 35);

  const beforePause = published.length;
  sub.sync(target, false);
  sub.sync(target, true);
  assert.equal(
    published.slice(beforePause).some((obs) => obs === null),
    false,
  );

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

test('dispose prevents subsequent sync calls from re-attaching or publishing', async () => {
  let queryCalls = 0;
  const host = {
    query() {
      queryCalls += 1;
      return Promise.resolve(readyResult(50));
    },
  };

  const published = [];
  const sub = createUsageLimitsSubscription(host, (obs) => published.push(obs));
  sub.dispose();

  sub.sync({ kind: 'external', runtime: 'codex' }, true);
  sub.sync(null, true);
  assert.equal(queryCalls, 0);
  assert.deepEqual(published, []);
});
