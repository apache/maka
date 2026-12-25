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
  createSessionHistoryCache,
  createStableProjectionCache,
  EMPTY_HOT_POOL,
  evictHotSession,
  evictRevealSession,
  expireRevealGrace,
  heldPreviousSession,
  hotSessionPoolLimit,
  INITIAL_REVEAL_STATE,
  markRevealReady,
  resolvePresentedHandle,
  selectRevealSession,
  sessionSlotPresentation,
  touchHotSession,
} from '../../../../plugins/agent/conversations/ui/sessionPoolCore.ts';

test('hotSessionPoolLimit disables pooling for compact and terminal views', () => {
  assert.equal(hotSessionPoolLimit('desktop', false), 4);
  assert.equal(hotSessionPoolLimit('phone', false), 2);
  assert.equal(hotSessionPoolLimit('tablet', false), 2);
  assert.equal(hotSessionPoolLimit('terminal', false), 1);
  assert.equal(hotSessionPoolLimit('desktop', true), 1);
});

test('touchHotSession preserves mount order, enforces LRU eviction, and respects protected ids', () => {
  let pool = EMPTY_HOT_POOL;
  for (const id of ['s1', 's2', 's3', 's4']) {
    pool = touchHotSession(pool, id, 4).pool;
  }
  assert.deepEqual(pool.mounted, ['s1', 's2', 's3', 's4']);
  assert.deepEqual(pool.recency, ['s1', 's2', 's3', 's4']);

  // Touching s1 refreshes recency without reordering mounted list children.
  const touched = touchHotSession(pool, 's1', 4);
  assert.deepEqual(touched.evicted, []);
  assert.deepEqual(touched.pool.mounted, ['s1', 's2', 's3', 's4']);
  assert.deepEqual(touched.pool.recency, ['s2', 's3', 's4', 's1']);

  // Protecting s2 causes s3 (oldest unprotected) to be evicted when s5 enters.
  const protectedEvict = touchHotSession(touched.pool, 's5', 4, new Set(['s2']));
  assert.deepEqual(protectedEvict.evicted, ['s3']);
  assert.deepEqual(protectedEvict.pool.mounted, ['s1', 's2', 's4', 's5']);
  assert.deepEqual(protectedEvict.pool.recency, ['s2', 's4', 's1', 's5']);

  const dropped = evictHotSession(protectedEvict.pool, 's4');
  assert.deepEqual(dropped.mounted, ['s1', 's2', 's5']);
  assert.deepEqual(dropped.recency, ['s2', 's1', 's5']);

  // Hard-pinned ids (e.g., presented during Hold-Previous) are never evicted even when all slots are protected.
  let full = EMPTY_HOT_POOL;
  for (const id of ['p1', 'p2', 'p3', 'p4']) {
    full = touchHotSession(full, id, 4).pool;
  }
  const allStreaming = new Set(['p1', 'p2', 'p3', 'p4']);
  const hardPinned = new Set(['p1', 'p5']);
  const withHold = touchHotSession(full, 'p5', 4, allStreaming, hardPinned);
  assert.deepEqual(withHold.evicted, ['p2']);
  assert.ok(withHold.pool.mounted.includes('p1'));
  assert.ok(withHold.pool.mounted.includes('p5'));
});

test('reveal state machine holds previous on cold switch, swaps atomically on ready, and ignores stale switches', () => {
  let state = selectRevealSession(INITIAL_REVEAL_STATE, 'a', false, true);
  assert.deepEqual(state, { selected: 'a', presented: 'a', fallbackToSelected: false });

  // Cold switch to b holds a visible while b stages offscreen.
  state = selectRevealSession(state, 'b', false, true);
  assert.equal(state.selected, 'b');
  assert.equal(state.presented, 'a');
  assert.equal(sessionSlotPresentation(state, 'a'), 'visible');
  assert.equal(sessionSlotPresentation(state, 'b'), 'staging');
  assert.equal(sessionSlotPresentation(state, 'c'), 'hidden');

  // Rapid switch to c supersedes b; late ready signal from b is ignored.
  state = selectRevealSession(state, 'c', false, true);
  assert.equal(state.selected, 'c');
  assert.equal(state.presented, 'a');
  const ignored = markRevealReady(state, 'b');
  assert.equal(ignored, state);

  // Ready signal from c swaps atomically.
  state = markRevealReady(state, 'c');
  assert.deepEqual(state, { selected: 'c', presented: 'c', fallbackToSelected: false });

  // Hot switch back to already-ready a reveals immediately without staging.
  state = selectRevealSession(state, 'a', true, true);
  assert.deepEqual(state, { selected: 'a', presented: 'a', fallbackToSelected: false });

  // Grace timeout reveals slow target so skeleton can appear.
  state = selectRevealSession(state, 'd', false, true);
  state = expireRevealGrace(state, 'd');
  assert.deepEqual(state, { selected: 'd', presented: 'd', fallbackToSelected: true });

  // Evicting the held presented session snaps presented to selected immediately.
  state = selectRevealSession(state, 'e', false, true);
  assert.deepEqual(state, { selected: 'e', presented: 'd', fallbackToSelected: false });
  state = evictRevealSession(state, 'd');
  assert.deepEqual(state, { selected: 'e', presented: 'e', fallbackToSelected: false });
  state = evictRevealSession(state, 'e');
  assert.deepEqual(state, { selected: null, presented: null, fallbackToSelected: false });
});

test('SessionHistoryCache enforces LRU, char budget, TTL, inflight dedupe, and invalidation race safety', async () => {
  let clock = 1000;
  const cache = createSessionHistoryCache({
    maxEntries: 2,
    maxTotalChars: 2000,
    ttlMs: 5000,
    now: () => clock,
  });

  // Oversized single entry (> maxTotalChars / 4) is skipped so it cannot evict everything.
  cache.set('huge', 'chat', { id: 'huge' }, 1000);
  assert.equal(cache.get('huge', 'chat'), null);

  cache.set('s1', 'chat', { id: 's1' }, 100);
  cache.set('s2', 'chat', { id: 's2' }, 100);
  // Refresh s1 so s2 becomes LRU.
  assert.deepEqual(cache.get('s1', 'chat'), { id: 's1' });
  cache.set('s3', 'chat', { id: 's3' }, 100);
  assert.equal(cache.get('s2', 'chat'), null);
  assert.deepEqual(cache.get('s1', 'chat'), { id: 's1' });
  assert.deepEqual(cache.get('s3', 'chat'), { id: 's3' });

  // TTL expiration drops stale entries.
  clock += 6000;
  assert.equal(cache.get('s1', 'chat'), null);

  // Prefetch deduplicates concurrent loads and exposes getInFlight.
  let loads = 0;
  let resolveLoad;
  const loadPromise = () =>
    new Promise((resolve) => {
      loads += 1;
      resolveLoad = resolve;
    });
  const p1 = cache.prefetch('s4', 'chat', loadPromise, () => 50);
  const p2 = cache.prefetch('s4', 'chat', loadPromise, () => 50);
  assert.equal(loads, 1);
  assert.equal(cache.getInFlight('s4', 'chat'), p1);
  resolveLoad({ id: 's4' });
  assert.deepEqual(await p1, { id: 's4' });
  assert.deepEqual(await p2, { id: 's4' });
  assert.equal(cache.getInFlight('s4', 'chat'), null);
  assert.deepEqual(cache.get('s4', 'chat'), { id: 's4' });

  // Invalidating during an in-flight prefetch drops the stale result for both cache and awaiting callers.
  let resolveStale;
  const staleTask = cache.prefetch(
    's5',
    'chat',
    () =>
      new Promise((resolve) => {
        resolveStale = resolve;
      }),
    () => 50,
  );
  cache.invalidate('s5');
  resolveStale({ id: 's5-stale' });
  assert.equal(await staleTask, null);
  assert.equal(cache.get('s5', 'chat'), null);

  // Clearing during an in-flight prefetch also resolves awaiting callers to null.
  let resolveCleared;
  const clearedTask = cache.prefetch(
    's5b',
    'chat',
    () =>
      new Promise((resolve) => {
        resolveCleared = resolve;
      }),
    () => 50,
  );
  cache.clear();
  resolveCleared({ id: 's5b-stale' });
  assert.equal(await clearedTask, null);
  assert.equal(cache.get('s5b', 'chat'), null);

  // Rolling over many invalidated session ids keeps generations bounded without weakening guards.
  const genBeforeMany = cache.generation('old-session');
  for (let i = 0; i < 80; i += 1) {
    cache.invalidate(`churn-${i}`);
  }
  assert.equal(
    cache.setIfGeneration('old-session', 'chat', { id: 'stale-after-churn' }, 50, genBeforeMany),
    false,
  );

  // Generation-guarded writes reject stale results after invalidate() or clear().
  const genBeforeInvalidate = cache.generation('s6');
  cache.invalidate('s6');
  assert.equal(
    cache.setIfGeneration('s6', 'chat', { id: 'stale' }, 50, genBeforeInvalidate),
    false,
  );
  assert.equal(cache.get('s6', 'chat'), null);

  const genBeforeClear = cache.generation('s7');
  cache.clear();
  assert.equal(
    cache.setIfGeneration('s7', 'chat', { id: 'stale-clear' }, 50, genBeforeClear),
    false,
  );
  const genAfterClear = cache.generation('s7');
  assert.equal(cache.setIfGeneration('s7', 'chat', { id: 'fresh' }, 50, genAfterClear), true);
  assert.deepEqual(cache.get('s7', 'chat'), { id: 'fresh' });
});

test('createStableProjectionCache + resolvePresentedHandle preserve reference identity across A -> B(hold) -> A', () => {
  let projections = 0;
  const project = createStableProjectionCache((owner) => {
    projections += 1;
    return { sessionId: owner.sessionId, projectionId: projections };
  });

  const handleA = { sessionId: 'A' };
  const handleB = { sessionId: 'B' };
  const handles = new Map([['A', handleA]]);

  let reveal = selectRevealSession(INITIAL_REVEAL_STATE, 'A', true, false);
  const initialA = project(resolvePresentedHandle(reveal, 'A', 4, handles));
  assert.equal(initialA?.sessionId, 'A');
  assert.equal(projections, 1);

  reveal = selectRevealSession(reveal, 'B', false, true);
  assert.equal(reveal.selected, 'B');
  assert.equal(reveal.presented, 'A');
  const heldBeforeBAttach = project(resolvePresentedHandle(reveal, 'B', 4, handles));
  assert.equal(heldBeforeBAttach, initialA);

  const handlesWithB = new Map(handles);
  handlesWithB.set('B', handleB);
  const heldAfterBAttach = project(resolvePresentedHandle(reveal, 'B', 4, handlesWithB));
  assert.equal(heldAfterBAttach, initialA);
  assert.equal(projections, 1);

  reveal = selectRevealSession(reveal, 'A', true, true);
  assert.equal(reveal.selected, 'A');
  assert.equal(reveal.presented, 'A');
  const returnedA = project(resolvePresentedHandle(reveal, 'A', 4, handlesWithB));
  assert.equal(returnedA, initialA);
  assert.equal(projections, 1);

  reveal = selectRevealSession(reveal, 'B', true, true);
  const projectedB = project(resolvePresentedHandle(reveal, 'B', 4, handlesWithB));
  assert.equal(projectedB?.sessionId, 'B');
  assert.equal(project(resolvePresentedHandle(reveal, 'B', 4, handlesWithB)), projectedB);
  assert.equal(projections, 2);

  const remountedA = { sessionId: 'A' };
  const freshA = project(remountedA);
  assert.notEqual(freshA, initialA);
  assert.equal(projections, 3);
});

test('heldPreviousSession reports the outgoing session only while it is presented in place of the selection', () => {
  let reveal = selectRevealSession(INITIAL_REVEAL_STATE, 'A', true, false);
  assert.equal(heldPreviousSession(reveal, 'A', 4), null);

  reveal = selectRevealSession(reveal, 'B', false, true);
  assert.equal(heldPreviousSession(reveal, 'B', 4), 'A');
  assert.equal(heldPreviousSession(reveal, 'B', 1), null);

  const superseded = selectRevealSession(reveal, 'C', false, true);
  assert.equal(heldPreviousSession(superseded, 'C', 4), 'A');

  assert.equal(heldPreviousSession(markRevealReady(reveal, 'B'), 'B', 4), null);
  assert.equal(heldPreviousSession(expireRevealGrace(reveal, 'B'), 'B', 4), null);
  assert.equal(heldPreviousSession(evictRevealSession(reveal, 'A'), 'B', 4), null);
  assert.equal(heldPreviousSession(selectRevealSession(reveal, 'A', true, true), 'A', 4), null);
  assert.equal(heldPreviousSession(selectRevealSession(reveal, null, false, false), null, 4), null);

  const handleB = { sessionId: 'B' };
  assert.equal(resolvePresentedHandle(reveal, 'B', 4, new Map([['B', handleB]])), handleB);
});
