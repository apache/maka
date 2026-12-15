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
import { watchUsageLimits } from '../app/usageLimitsReading.ts';

function limit(usedPercent) {
  return {
    kind: 'window',
    label: 'Gemini',
    period: { kind: 'duration', seconds: 18_000 },
    resetsAt: 1_700_000_000,
    usedPercent,
    models: ['Gemini 3 Pro'],
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function flushMicrotasks() {
  for (let i = 0; i < 6; i++) await Promise.resolve();
}

test('external refreshing: true immediately issues one non-forced follow-up and publishes fresh limits', async () => {
  const followup = deferred();
  const calls = [];
  const host = {
    async query(endpoint, method, input) {
      calls.push({ endpoint, method, input });
      if (calls.length === 1) {
        return { kind: 'ready', limits: [limit(10)], refreshing: true };
      }
      return await followup.promise;
    },
  };

  const observations = [];
  const stop = watchUsageLimits(host, { kind: 'external', runtime: 'antigravity' }, (obs) => {
    observations.push(obs);
  });
  try {
    await flushMicrotasks();
    assert.equal(calls.length, 2);
    assert.deepEqual(calls[0].input, { runtime: 'antigravity' });
    assert.deepEqual(calls[1].input, { runtime: 'antigravity' });
    assert.equal(observations.length, 1);
    assert.equal(observations[0].reading.refreshFailed, false);
    assert.equal(observations[0].reading.result.kind, 'ready');
    assert.equal(observations[0].reading.result.limits[0].usedPercent, 10);

    followup.resolve({ kind: 'ready', limits: [limit(42)] });
    await flushMicrotasks();
    assert.equal(calls.length, 2);
    assert.equal(observations.length, 2);
    assert.equal(observations[1].reading.refreshFailed, false);
    assert.equal(observations[1].reading.result.kind, 'ready');
    assert.equal(observations[1].reading.result.limits[0].usedPercent, 42);
  } finally {
    stop();
  }
});

test('failed follow-up after refreshing: true keeps stale limits and marks refreshFailed: true', async () => {
  const followup = deferred();
  let count = 0;
  const host = {
    async query() {
      count += 1;
      if (count === 1) {
        return { kind: 'ready', limits: [limit(25)], refreshing: true };
      }
      return await followup.promise;
    },
  };

  const observations = [];
  const stop = watchUsageLimits(host, { kind: 'external', runtime: 'antigravity' }, (obs) => {
    observations.push(obs);
  });
  try {
    await flushMicrotasks();
    assert.equal(count, 2);
    assert.equal(observations.length, 1);
    assert.equal(observations[0].reading.refreshFailed, false);

    followup.resolve({ kind: 'unavailable' });
    await flushMicrotasks();
    assert.equal(count, 2);
    assert.equal(observations.length, 2);
    assert.equal(observations[1].reading.refreshFailed, true);
    assert.equal(observations[1].reading.result.kind, 'ready');
    assert.equal(observations[1].reading.result.limits[0].usedPercent, 25);
  } finally {
    stop();
  }
});

test('warm external ready response without refreshing: true issues no follow-up request', async () => {
  let count = 0;
  const host = {
    async query() {
      count += 1;
      return { kind: 'ready', limits: [limit(15)] };
    },
  };

  const observations = [];
  const stop = watchUsageLimits(host, { kind: 'external', runtime: 'antigravity' }, (obs) => {
    observations.push(obs);
  });
  try {
    await flushMicrotasks();
    assert.equal(count, 1);
    assert.equal(observations.length, 1);
    assert.equal(observations[0].reading.refreshFailed, false);
    assert.equal(observations[0].reading.result.kind, 'ready');
    assert.equal(observations[0].reading.result.limits[0].usedPercent, 15);
  } finally {
    stop();
  }
});

test('unmounting before refreshing: true resolves does not pin stale cache for 60s', async () => {
  const first = deferred();
  const calls = [];
  const host = {
    async query(endpoint, method, input) {
      calls.push({ endpoint, method, input });
      if (calls.length === 1) return await first.promise;
      return { kind: 'ready', limits: [limit(58)] };
    },
  };

  const stop1 = watchUsageLimits(host, { kind: 'external', runtime: 'antigravity' }, () => {});
  assert.equal(calls.length, 1);
  stop1();

  first.resolve({ kind: 'ready', limits: [limit(12)], refreshing: true });
  await flushMicrotasks();
  assert.equal(calls.length, 1);

  const observations = [];
  const stop2 = watchUsageLimits(host, { kind: 'external', runtime: 'antigravity' }, (obs) => {
    observations.push(obs);
  });
  try {
    await flushMicrotasks();
    assert.equal(calls.length, 2);
    assert.equal(observations.at(-1).reading.result.kind, 'ready');
    assert.equal(observations.at(-1).reading.result.limits[0].usedPercent, 58);
  } finally {
    stop2();
  }
});
