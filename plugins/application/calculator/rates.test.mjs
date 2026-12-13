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
  createExchangeRatesStore,
  EXCHANGE_RATES_FAILURE_COOLDOWN_MS,
  EXCHANGE_RATES_STORAGE_KEY,
  EXCHANGE_RATES_TTL_MS,
  parseStoredExchangeRates,
} from './rates.ts';

function createMemoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  const stats = { getCalls: 0, setCalls: 0 };
  return {
    data,
    stats,
    async getItem(key) {
      stats.getCalls++;
      return data.has(key) ? data.get(key) : null;
    },
    async setItem(key, value) {
      stats.setCalls++;
      data.set(key, value);
    },
  };
}

function makeSnapshot(fetchedAt, date = '2026-12-13', cny = 7.25) {
  return {
    base: 'USD',
    date,
    fetchedAt,
    rates: { USD: 1, CNY: cny, EUR: 0.95 },
  };
}

test('is strictly lazy: constructing the store performs zero storage or network operations', () => {
  const storage = createMemoryStorage();
  let fetchCalls = 0;
  const store = createExchangeRatesStore({
    storage,
    fetcher: async () => {
      fetchCalls++;
      return makeSnapshot(1_000_000);
    },
    now: () => 1_000_000,
    warn: () => {},
  });

  assert.equal(store.getState().status, 'idle');
  assert.equal(store.getState().snapshot, null);
  assert.equal(storage.stats.getCalls, 0);
  assert.equal(fetchCalls, 0);
});

test('fresh persisted cache returns immediately with zero network fetches', async () => {
  const nowMs = 10_000_000;
  const cached = makeSnapshot(nowMs - 60_000, '2026-12-13', 7.21);
  const storage = createMemoryStorage({
    [EXCHANGE_RATES_STORAGE_KEY]: JSON.stringify(cached),
  });
  let fetchCalls = 0;
  const store = createExchangeRatesStore({
    storage,
    fetcher: async () => {
      fetchCalls++;
      return makeSnapshot(nowMs, '2026-12-14', 7.3);
    },
    now: () => nowMs,
    warn: () => {},
  });

  const first = await store.ensureLoaded();
  assert.equal(first?.rates.CNY, 7.21);
  assert.equal(store.getState().status, 'ready');
  assert.equal(storage.stats.getCalls, 1);
  assert.equal(fetchCalls, 0);

  // Subsequent calls hit memory directly without even touching storage.
  const second = await store.ensureLoaded();
  assert.equal(second?.rates.CNY, 7.21);
  assert.equal(storage.stats.getCalls, 1);
  assert.equal(fetchCalls, 0);
});

test('stale-while-revalidate serves expired cache immediately and refreshes silently in background', async () => {
  const nowMs = 50_000_000;
  const stale = makeSnapshot(nowMs - EXCHANGE_RATES_TTL_MS - 1_000, '2026-12-12', 7.18);
  const fresh = makeSnapshot(nowMs, '2026-12-13', 7.26);
  const storage = createMemoryStorage({
    [EXCHANGE_RATES_STORAGE_KEY]: JSON.stringify(stale),
  });

  let resolveFetch;
  let fetchCalls = 0;
  const store = createExchangeRatesStore({
    storage,
    fetcher: () => {
      fetchCalls++;
      return new Promise((resolve) => {
        resolveFetch = resolve;
      });
    },
    now: () => nowMs,
    warn: () => {},
  });

  const observed = [];
  store.subscribe((s) => observed.push({ status: s.status, cny: s.snapshot?.rates.CNY ?? null }));

  const immediate = await store.ensureLoaded();
  assert.equal(immediate?.date, '2026-12-12');
  assert.equal(immediate?.rates.CNY, 7.18);
  assert.equal(fetchCalls, 1);

  // Concurrent call while background refresh is in flight reuses the single in-flight fetch.
  const duringRefresh = await store.ensureLoaded();
  assert.equal(duringRefresh?.rates.CNY, 7.18);
  assert.equal(fetchCalls, 1);

  resolveFetch(fresh);
  await new Promise((r) => setTimeout(r, 0));

  assert.equal(store.getState().status, 'ready');
  assert.equal(store.getState().snapshot?.date, '2026-12-13');
  assert.equal(store.getState().snapshot?.rates.CNY, 7.26);
  assert.equal(storage.stats.setCalls, 1);
  assert.equal(observed.at(-1)?.cny, 7.26);
});

test('background refresh failure preserves valid cached snapshot and enters cooldown', async () => {
  let nowMs = 50_000_000;
  const stale = makeSnapshot(nowMs - EXCHANGE_RATES_TTL_MS - 1_000, '2026-12-12', 7.18);
  const storage = createMemoryStorage({
    [EXCHANGE_RATES_STORAGE_KEY]: JSON.stringify(stale),
  });
  let fetchCalls = 0;
  const store = createExchangeRatesStore({
    storage,
    fetcher: async () => {
      fetchCalls++;
      throw new Error('offline');
    },
    now: () => nowMs,
    warn: () => {},
  });

  const first = await store.ensureLoaded();
  assert.equal(first?.rates.CNY, 7.18);
  await new Promise((r) => setTimeout(r, 0));

  assert.equal(fetchCalls, 1);
  assert.equal(store.getState().status, 'ready');
  assert.equal(store.getState().snapshot?.rates.CNY, 7.18);

  // Within cooldown, typing again does not spam network requests.
  nowMs += 10_000;
  const duringCooldown = await store.ensureLoaded();
  assert.equal(duringCooldown?.rates.CNY, 7.18);
  assert.equal(fetchCalls, 1);
});

test('deduplicates concurrent cold fetches and applies failure cooldown with manual retry', async () => {
  let nowMs = 100_000;
  const storage = createMemoryStorage();
  let fetchCalls = 0;
  let shouldFail = true;
  let releaseFetch;

  const store = createExchangeRatesStore({
    storage,
    fetcher: () => {
      fetchCalls++;
      return new Promise((resolve, reject) => {
        releaseFetch = () => {
          if (shouldFail) reject(new Error('network down'));
          else resolve(makeSnapshot(nowMs, '2026-12-13', 7.29));
        };
      });
    },
    now: () => nowMs,
    warn: () => {},
  });

  const p1 = store.ensureLoaded();
  const p2 = store.ensureLoaded();
  assert.equal(store.getState().status, 'loading');
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(fetchCalls, 1);

  releaseFetch();
  const [r1, r2] = await Promise.all([p1, p2]);
  assert.equal(r1, null);
  assert.equal(r2, null);
  assert.equal(store.getState().status, 'error');

  // Cooldown suppresses repeated automatic retries on keystrokes.
  nowMs += EXCHANGE_RATES_FAILURE_COOLDOWN_MS - 1_000;
  assert.equal(await store.ensureLoaded(), null);
  assert.equal(fetchCalls, 1);

  // After cooldown expires, automatic ensureLoaded() retries once more.
  nowMs += 2_000;
  const autoRetryPromise = store.ensureLoaded();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(fetchCalls, 2);
  releaseFetch();
  assert.equal(await autoRetryPromise, null);
  assert.equal(store.getState().status, 'error');

  // Manual retry bypasses the fresh cooldown immediately.
  shouldFail = false;
  const retryPromise = store.retry();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(fetchCalls, 3);
  releaseFetch();
  const recovered = await retryPromise;
  assert.equal(recovered?.rates.CNY, 7.29);
  assert.equal(store.getState().status, 'ready');
  assert.equal(storage.stats.setCalls, 1);
});

test('gracefully recovers from corrupted storage JSON with a warning', async () => {
  const nowMs = 5_000_000;
  const storage = createMemoryStorage({
    [EXCHANGE_RATES_STORAGE_KEY]: '{not valid json',
  });
  const warnings = [];
  const store = createExchangeRatesStore({
    storage,
    fetcher: async () => makeSnapshot(nowMs, '2026-12-13', 7.24),
    now: () => nowMs,
    warn: (message) => warnings.push(message),
  });

  const loaded = await store.ensureLoaded();
  assert.equal(loaded?.rates.CNY, 7.24);
  assert.equal(store.getState().status, 'ready');
  assert.equal(warnings.length, 1);
  assert.equal(storage.stats.setCalls, 1);
});

test('parseStoredExchangeRates rejects invalid shapes and sanitizes rate maps', () => {
  const warnings = [];
  const warn = (m) => warnings.push(m);

  assert.equal(parseStoredExchangeRates(null, warn), null);
  assert.equal(parseStoredExchangeRates('', warn), null);
  assert.equal(parseStoredExchangeRates('{bad', warn), null);
  assert.equal(
    parseStoredExchangeRates(
      JSON.stringify({ base: 'EUR', date: '2026-12-13', fetchedAt: 1, rates: { USD: 1.1 } }),
      warn,
    ),
    null,
  );
  assert.equal(
    parseStoredExchangeRates(
      JSON.stringify({ base: 'USD', date: 'not-a-date', fetchedAt: 1, rates: { CNY: 7.2 } }),
      warn,
    ),
    null,
  );
  assert.equal(
    parseStoredExchangeRates(
      JSON.stringify({ base: 'USD', date: '2026-12-13', fetchedAt: 1, rates: { USD: 1 } }),
      warn,
    ),
    null,
  );
  assert.ok(warnings.length >= 4);

  const valid = parseStoredExchangeRates(
    JSON.stringify({
      base: 'USD',
      date: '2026-12-13',
      fetchedAt: 123456,
      rates: { cny: 7.25, BAD: -1, ZRO: 0, LONG: 2 },
    }),
    warn,
  );
  assert.deepEqual(valid, {
    base: 'USD',
    date: '2026-12-13',
    fetchedAt: 123456,
    rates: Object.assign(Object.create(null), { CNY: 7.25, USD: 1 }),
  });
});

test('treats future-dated cache and backward clock skew as stale/uncooled', async () => {
  let nowMs = 10_000_000;
  const futureCached = makeSnapshot(nowMs + 60_000, '2026-12-14', 7.11);
  const storage = createMemoryStorage({
    [EXCHANGE_RATES_STORAGE_KEY]: JSON.stringify(futureCached),
  });
  let fetchCalls = 0;
  const store = createExchangeRatesStore({
    storage,
    fetcher: async () => {
      fetchCalls++;
      return makeSnapshot(nowMs, '2026-12-13', 7.28);
    },
    now: () => nowMs,
    warn: () => {},
  });

  // Future fetchedAt must not be treated as fresh forever; triggers background refresh.
  const immediate = await store.ensureLoaded();
  assert.equal(immediate?.rates.CNY, 7.11);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(fetchCalls, 1);
  assert.equal(store.getState().snapshot?.rates.CNY, 7.28);

  // Backward clock skew after failure must not trap the store in cooldown.
  let failNowMs = 500_000;
  let coldCalls = 0;
  const coldStore = createExchangeRatesStore({
    storage: createMemoryStorage(),
    fetcher: async () => {
      coldCalls++;
      if (coldCalls === 1) throw new Error('offline');
      return makeSnapshot(failNowMs, '2026-12-13', 7.31);
    },
    now: () => failNowMs,
    warn: () => {},
  });
  assert.equal(await coldStore.ensureLoaded(), null);
  assert.equal(coldCalls, 1);
  failNowMs -= 5_000;
  const recovered = await coldStore.ensureLoaded();
  assert.equal(coldCalls, 2);
  assert.equal(recovered?.rates.CNY, 7.31);
});

test('clears in-flight handle before notifying subscribers and handles invalid host payloads', async () => {
  const nowMs = 1_000_000;
  let calls = 0;
  let retryPromise = null;
  const store = createExchangeRatesStore({
    storage: createMemoryStorage(),
    fetcher: async () => {
      calls++;
      if (calls === 1) return { base: 'USD', date: 'bad-date', fetchedAt: nowMs, rates: {} };
      return makeSnapshot(nowMs, '2026-12-13', 7.33);
    },
    now: () => nowMs,
    warn: () => {},
  });

  store.subscribe((next) => {
    if (next.status === 'error' && retryPromise === null) {
      retryPromise = store.retry();
    }
  });

  const first = await store.ensureLoaded();
  assert.equal(first, null);
  assert.ok(retryPromise !== null);
  const second = await retryPromise;
  assert.equal(calls, 2);
  assert.equal(second?.rates.CNY, 7.33);
  assert.equal(store.getState().status, 'ready');
});

test('recovers cleanly when fetcher throws synchronously before returning a Promise', async () => {
  const nowMs = 2_000_000;
  let calls = 0;
  const store = createExchangeRatesStore({
    storage: createMemoryStorage(),
    fetcher: () => {
      calls++;
      if (calls === 1) {
        throw new Error('sync host failure');
      }
      return Promise.resolve(makeSnapshot(nowMs, '2026-12-13', 7.35));
    },
    now: () => nowMs,
    warn: () => {},
  });

  assert.equal(await store.ensureLoaded(), null);
  assert.equal(calls, 1);
  assert.equal(store.getState().status, 'error');

  // Retrying must not be stuck on a stale settled in-flight Promise.
  const recovered = await store.retry();
  assert.equal(calls, 2);
  assert.equal(recovered?.rates.CNY, 7.35);
  assert.equal(store.getState().status, 'ready');
});

test('recovers cleanly when storage.getItem throws synchronously during hydration', async () => {
  const nowMs = 3_000_000;
  let getCalls = 0;
  let fetchCalls = 0;
  const warnings = [];
  const store = createExchangeRatesStore({
    storage: {
      getItem() {
        getCalls++;
        throw new Error('sync storage failure');
      },
      async setItem() {},
    },
    fetcher: async () => {
      fetchCalls++;
      return makeSnapshot(nowMs, '2026-12-13', 7.36);
    },
    now: () => nowMs,
    warn: (message) => warnings.push(message),
  });

  const first = await store.ensureLoaded();
  assert.equal(getCalls, 1);
  assert.equal(fetchCalls, 1);
  assert.equal(warnings.length, 1);
  assert.equal(first?.rates.CNY, 7.36);
  assert.equal(store.getState().status, 'ready');

  // Subsequent ensureLoaded and retry must continue working cleanly without stuck hydrating state.
  const again = await store.ensureLoaded();
  assert.equal(again?.rates.CNY, 7.36);
  assert.equal(getCalls, 1);
});
