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
  createTranscriptRecovery,
  createWatchStreamProgressTracker,
  nextRunBackendOnExecution,
  nextRunBackendOnOpened,
  shouldObserveForRunBackend,
  nextTranscriptRetryAfterHistoryFollow,
  nextTranscriptRetryAfterWatchPage,
  transcriptErrorMessage,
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
  assert.equal(cache.readTail('s4', 'chat', loadPromise), p1);
  resolveLoad({ id: 's4' });
  assert.deepEqual(await p1, { id: 's4' });
  assert.deepEqual(await p2, { id: 's4' });
  assert.deepEqual(await cache.readTail('s4', 'chat', async () => ({ id: 'new' })), { id: 'new' });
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

test('overlapping tail reads share one request per session and view until invalidated', async () => {
  const cache = createSessionHistoryCache();
  const first = Promise.withResolvers();
  const next = Promise.withResolvers();
  const a = cache.readTail('a', 'chat', () => first.promise);
  const b = cache.readTail('b', 'chat', async () => ['b1']);
  const trajectory = cache.readTail('a', 'conversation', async () => ['step']);
  const back = cache.readTail('a', 'chat', () => assert.fail('duplicated tail'));
  assert.deepEqual(await Promise.all([b, trajectory]), [['b1'], ['step']]);
  cache.invalidate('a');
  const fresh = cache.readTail('a', 'chat', () => next.promise);
  first.resolve(['a1', 'a2']);
  assert.deepEqual(await Promise.all([a, back]), [
    ['a1', 'a2'],
    ['a1', 'a2'],
  ]);
  const joined = cache.readTail('a', 'chat', () => assert.fail('lost newer request'));
  next.resolve(['a1', 'a2', 'a3']);
  assert.deepEqual(await Promise.all([fresh, joined]), [
    ['a1', 'a2', 'a3'],
    ['a1', 'a2', 'a3'],
  ]);
});

test('a failed prefetch reaches the active reader and leaves the next read free to recover', async () => {
  const cache = createSessionHistoryCache();
  const load = Promise.withResolvers();
  const warm = cache.prefetch(
    'a',
    'chat',
    () => load.promise,
    () => 1,
  );
  const foreground = cache.readTail('a', 'chat', () => assert.fail('duplicate after prefetch'));
  load.reject(new Error('busy'));
  await Promise.all([assert.rejects(warm, /busy/), assert.rejects(foreground, /busy/)]);
  assert.deepEqual(await cache.readTail('a', 'chat', async () => ['a1']), ['a1']);
});

test('initial queue/interactions/preview watch snapshots do not reset transcript retry budget', async () => {
  const statuses = [];
  const recordedBudgets = [];
  let genericError = '';
  let attempts = 0;
  let scheduled = [];
  let allowSuccessOnAttempt = null;
  let openDone = Promise.withResolvers();

  const recovery = createTranscriptRecovery({
    open: async (run) => {
      attempts += 1;
      run.noteWatchPage('queue', false, false);
      run.noteWatchPage('interactions', false, false);
      run.noteWatchPage('preview', false, false);
      if (allowSuccessOnAttempt === attempts) {
        // Record retry budgets outside assertions so recovery catch cannot swallow failures.
        run.noteWatchPage('events', true, true);
        const beforeProgress = run.retryBudget();
        run.noteHistoryFollow({ previousThrough: 20, nextThrough: 21, metadataChanged: false });
        const afterProgress = run.retryBudget();
        recordedBudgets.push({ beforeProgress, afterProgress });
        await openDone.promise;
        return;
      }
      // Events that still await follow() must not reset retry budget before follow succeeds.
      run.noteWatchPage('events', true, true);
      throw new Error('history read denied');
    },
    onStatus: (state) => statuses.push(state),
    onDisconnect: () => {},
    onStart: () => {
      genericError = '';
    },
    onFailure: (message) => {
      genericError = message;
    },
    isCancelled: (reason) =>
      reason instanceof Error && reason.message === 'client subscription cancelled',
    formatError: (reason) => (reason instanceof Error ? reason.message : String(reason)),
    endedMessage: () => 'Live updates ended.',
    scheduleDelay: (_ms, onDone) => {
      scheduled.push(onDone);
      return () => {};
    },
  });

  recovery.start();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 1);
  assert.equal(scheduled.length, 1);
  assert.equal(transcriptErrorMessage(statuses.at(-1)), 'history read denied');

  // Unrelated clear of the shared banner error must not degrade transcript failure state.
  genericError = '';
  assert.equal(genericError, '');
  assert.equal(transcriptErrorMessage(statuses.at(-1)), 'history read denied');

  // Fire the single delayed automatic retry; it still fails after receiving initial queue snapshot.
  const fireDelayed = scheduled.shift();
  fireDelayed();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 2);
  assert.equal(scheduled.length, 0);
  assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'history read denied' });

  // Manual Retry remains available and starts a fresh bounded cycle.
  recovery.retry();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 3);
  assert.equal(scheduled.length, 1);
  assert.equal(transcriptErrorMessage(statuses.at(-1)), 'history read denied');

  // Confirmed progress restores immediate retry budget for future transient drops.
  allowSuccessOnAttempt = 4;
  scheduled.shift()();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 4);
  assert.deepEqual(recordedBudgets, [{ beforeProgress: 'manual', afterProgress: 'immediate' }]);
  recovery.dispose();
  openDone.resolve();
});

test('repeated EOF after initial queue snapshot stops after bounded retries', async () => {
  const statuses = [];
  let attempts = 0;
  const scheduled = [];

  const recovery = createTranscriptRecovery({
    open: async (run) => {
      attempts += 1;
      run.noteWatchPage('queue', false, false);
      throw run.retryBudget() === 'immediate'
        ? new Error('client subscription cancelled')
        : new Error('Live updates ended.');
    },
    onStatus: (state) => statuses.push(state),
    onDisconnect: () => {},
    isCancelled: (reason) =>
      reason instanceof Error && reason.message === 'client subscription cancelled',
    formatError: (reason) => (reason instanceof Error ? reason.message : String(reason)),
    endedMessage: () => 'Live updates ended.',
    scheduleDelay: (_ms, onDone) => {
      scheduled.push(onDone);
      return () => {};
    },
  });

  recovery.start();
  await new Promise((r) => setTimeout(r, 0));
  // Attempt 1 (immediate cancelled) -> Attempt 2 (delayed failure) -> schedules 1 delayed retry.
  assert.equal(attempts, 2);
  assert.equal(scheduled.length, 1);
  assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'Live updates ended.' });

  scheduled.shift()();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 3);
  assert.equal(scheduled.length, 0);
  assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'Live updates ended.' });
  recovery.dispose();
});

test('history follow restores retry budget only on watermark advance or real metadata change', async () => {
  // Mid-history no-op follow (no tail read, no metadata change) preserves existing budget.
  assert.equal(
    nextTranscriptRetryAfterHistoryFollow('manual', {
      previousThrough: null,
      nextThrough: null,
      metadataChanged: false,
    }),
    'manual',
  );
  // Active-run reconnect reading identical metadata at the same fence does not reset budget.
  assert.equal(
    nextTranscriptRetryAfterHistoryFollow('manual', {
      previousThrough: 20,
      nextThrough: 20,
      metadataChanged: false,
    }),
    'manual',
  );
  // Real watermark advance or real metadata mutation restores immediate retry budget.
  assert.equal(
    nextTranscriptRetryAfterHistoryFollow('manual', {
      previousThrough: 20,
      nextThrough: 21,
      metadataChanged: false,
    }),
    'immediate',
  );
  assert.equal(
    nextTranscriptRetryAfterHistoryFollow('manual', {
      previousThrough: null,
      nextThrough: null,
      metadataChanged: true,
    }),
    'immediate',
  );

  // Mid-history no-op follow and same-fence unchanged metadata refresh under repeated EOF
  // must stay bounded and stop at manual Retry instead of looping forever.
  for (const followProgress of [
    { previousThrough: null, nextThrough: null, metadataChanged: false },
    { previousThrough: 20, nextThrough: 20, metadataChanged: false },
  ]) {
    const statuses = [];
    const budgetsPerAttempt = [];
    let attempts = 0;
    const scheduled = [];

    const recovery = createTranscriptRecovery({
      open: async (run) => {
        attempts += 1;
        run.noteHistoryFollow(followProgress);
        run.noteWatchPage('queue', false, false);
        budgetsPerAttempt.push(run.retryBudget());
        throw run.retryBudget() === 'immediate'
          ? new Error('client subscription cancelled')
          : new Error('Live updates ended.');
      },
      onStatus: (state) => statuses.push(state),
      onDisconnect: () => {},
      isCancelled: (reason) =>
        reason instanceof Error && reason.message === 'client subscription cancelled',
      formatError: (reason) => (reason instanceof Error ? reason.message : String(reason)),
      endedMessage: () => 'Live updates ended.',
      scheduleDelay: (_ms, onDone) => {
        scheduled.push(onDone);
        return () => {};
      },
    });

    recovery.start();
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(attempts, 2);
    assert.equal(scheduled.length, 1);
    assert.deepEqual(budgetsPerAttempt, ['immediate', 'delayed']);
    assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'Live updates ended.' });

    scheduled.shift()();
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(attempts, 3);
    assert.equal(scheduled.length, 0);
    assert.deepEqual(budgetsPerAttempt, ['immediate', 'delayed', 'manual']);
    assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'Live updates ended.' });

    // Manual retry starts one fresh bounded cycle.
    recovery.retry();
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(attempts, 5);
    assert.equal(scheduled.length, 1);
    assert.deepEqual(budgetsPerAttempt, ['immediate', 'delayed', 'manual', 'immediate', 'delayed']);
    recovery.dispose();
  }
});

test('nextTranscriptRetryAfterWatchPage restores immediate budget on real queue/interactions/preview progress only', () => {
  for (const kind of ['events', 'queue', 'interactions', 'preview']) {
    assert.equal(nextTranscriptRetryAfterWatchPage('manual', kind, false, false), 'manual');
    assert.equal(nextTranscriptRetryAfterWatchPage('manual', kind, true, true), 'manual');
    assert.equal(nextTranscriptRetryAfterWatchPage('manual', kind, true, false), 'immediate');
  }
  assert.equal(nextTranscriptRetryAfterWatchPage('manual', 'unknown', true, false), 'manual');
});

test('createTranscriptRecovery silent transientGraceMs absorbs one transient drop without flashing failed state', async () => {
  const statuses = [];
  const failures = [];
  const delays = [];
  let attempts = 0;
  let openDone = Promise.withResolvers();

  const recovery = createTranscriptRecovery({
    open: async () => {
      attempts += 1;
      if (attempts === 1) throw new Error('database is locked');
      await openDone.promise;
    },
    onStatus: (state) => statuses.push(state),
    onDisconnect: () => {},
    onFailure: (msg) => failures.push(msg),
    isCancelled: () => false,
    formatError: (reason) => (reason instanceof Error ? reason.message : String(reason)),
    endedMessage: () => 'Live updates ended.',
    transientGraceMs: 400,
    delayMs: 2000,
    scheduleDelay: (ms, onDone) => {
      delays.push({ ms, onDone });
      return () => {};
    },
  });

  recovery.start();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 1);
  assert.equal(failures.length, 0);
  assert.equal(
    statuses.some((state) => state.kind === 'failed'),
    false,
  );
  assert.equal(delays.length, 1);
  assert.equal(delays[0].ms, 400);

  delays.shift().onDone();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 2);
  assert.equal(failures.length, 0);
  assert.equal(
    statuses.some((state) => state.kind === 'failed'),
    false,
  );
  recovery.dispose();
  openDone.resolve();
});

test('createTranscriptRecovery surfaces persistent failure after transientGraceMs and stays bounded', async () => {
  const statuses = [];
  const failures = [];
  const delays = [];
  let attempts = 0;

  const recovery = createTranscriptRecovery({
    open: async () => {
      attempts += 1;
      throw new Error('host unreachable');
    },
    onStatus: (state) => statuses.push(state),
    onDisconnect: () => {},
    onFailure: (msg) => failures.push(msg),
    isCancelled: () => false,
    formatError: (reason) => (reason instanceof Error ? reason.message : String(reason)),
    endedMessage: () => 'Live updates ended.',
    transientGraceMs: 400,
    delayMs: 2000,
    scheduleDelay: (ms, onDone) => {
      delays.push({ ms, onDone });
      return () => {};
    },
  });

  recovery.start();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 1);
  assert.equal(failures.length, 0);
  assert.equal(delays.length, 1);
  assert.equal(delays[0].ms, 400);

  // Silent grace retry still fails -> immediately surfaces failed state and schedules bounded retry.
  delays.shift().onDone();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 2);
  assert.deepEqual(failures, ['host unreachable']);
  assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'host unreachable' });
  assert.equal(delays.length, 1);
  assert.equal(delays[0].ms, 2000);

  // Final automatic retry fails -> stops at manual Retry.
  delays.shift().onDone();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 3);
  assert.equal(delays.length, 0);
  assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'host unreachable' });
  recovery.dispose();
});

test('per-stream watch snapshot baselines prevent infinite retry resets across reconnecting streams', async () => {
  const statuses = [];
  const delays = [];
  let attempts = 0;
  let globalQueueRev = 10;
  let globalInteractionsRev = 20;

  const recovery = createTranscriptRecovery({
    open: async (run) => {
      attempts += 1;
      const streamProgress = createWatchStreamProgressTracker();
      // Even if background work increments queue/interactions between streams,
      // the first snapshot on each new stream only establishes its baseline.
      globalQueueRev += 1;
      globalInteractionsRev += 1;
      run.noteWatchPage('queue', streamProgress.noteQueue(globalQueueRev), false);
      run.noteWatchPage(
        'interactions',
        streamProgress.noteInteractions(globalInteractionsRev),
        false,
      );
      run.noteWatchPage('preview', streamProgress.notePreview(`1/r1/s1/a1:${attempts}`), false);
      throw run.retryBudget() === 'immediate'
        ? new Error('client subscription cancelled')
        : new Error('Live updates ended.');
    },
    onStatus: (state) => statuses.push(state),
    onDisconnect: () => {},
    isCancelled: (reason) =>
      reason instanceof Error && reason.message === 'client subscription cancelled',
    formatError: (reason) => (reason instanceof Error ? reason.message : String(reason)),
    endedMessage: () => 'Live updates ended.',
    scheduleDelay: (ms, onDone) => {
      delays.push({ ms, onDone });
      return () => {};
    },
  });

  recovery.start();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 2);
  assert.equal(delays.length, 1);
  assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'Live updates ended.' });

  delays.shift().onDone();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(attempts, 3);
  assert.equal(delays.length, 0);
  assert.deepEqual(statuses.at(-1), { kind: 'failed', message: 'Live updates ended.' });
  recovery.dispose();

  // Within a single live stream, advancing revisions after baseline restores immediate budget.
  const tracker = createWatchStreamProgressTracker();
  assert.equal(tracker.noteQueue(5), false);
  assert.equal(tracker.noteQueue(5), false);
  assert.equal(tracker.noteQueue(6), true);
  assert.equal(tracker.noteInteractions(2), false);
  assert.equal(tracker.noteInteractions(3), true);
  assert.equal(tracker.notePreview('1/r/s/a:1'), false);
  assert.equal(tracker.notePreview('1/r/s/a:2'), true);
});

test('runBackend helpers use authoritative opened backend or same-run cache without guessing from session preference', () => {
  // Authoritative admitted backend on opened takes effect immediately for a new run.
  assert.equal(
    nextRunBackendOnOpened({
      currentRunId: 'run-1',
      currentRunBackend: 'model',
      openedRunId: 'run-2',
      openedBackend: 'executor',
    }),
    'executor',
  );
  // Same run without openedBackend retains confirmed runBackend.
  assert.equal(
    nextRunBackendOnOpened({
      currentRunId: 'run-1',
      currentRunBackend: 'executor',
      openedRunId: 'run-1',
      openedBackend: null,
    }),
    'executor',
  );
  // New run without openedBackend must stay null rather than guessing.
  assert.equal(
    nextRunBackendOnOpened({
      currentRunId: 'run-1',
      currentRunBackend: 'model',
      openedRunId: 'run-2',
      openedBackend: null,
    }),
    null,
  );
  assert.equal(
    nextRunBackendOnExecution({
      currentRunId: 'run-1',
      currentRunBackend: 'executor',
      executionRunId: 'run-1',
    }),
    'executor',
  );
  assert.equal(
    nextRunBackendOnExecution({
      currentRunId: 'run-1',
      currentRunBackend: 'model',
      executionRunId: 'run-2',
    }),
    null,
  );
});

test('shouldObserveForRunBackend settles realtime/no-backend runs without execution<->observe loops', () => {
  // Simulate a live realtime voice call where agent.execution reports an active run
  // while agent.observe intentionally returns run: null at the same watermark.
  let runId = null;
  let runBackend = null;
  let settledNoBackendRunId = null;
  let observeCalls = 0;
  let executionCalls = 0;

  const runObserve = (replyRun) => {
    observeCalls += 1;
    if (replyRun) {
      settledNoBackendRunId = null;
      runId = replyRun.runId;
      runBackend = replyRun.backend;
    } else if (runId !== null) {
      settledNoBackendRunId = runId;
    }
    // observe() increments executionRevision, triggering a follow-up execution read.
    runExecution(runId, replyRun);
  };

  const runExecution = (execRunId, observeReply) => {
    executionCalls += 1;
    assert.ok(executionCalls <= 6, 'execution<->observe loop exceeded bounded requests');
    const nextBackend = nextRunBackendOnExecution({
      currentRunId: runId,
      currentRunBackend: runBackend,
      executionRunId: execRunId,
    });
    runId = execRunId;
    runBackend = nextBackend;
    if (
      shouldObserveForRunBackend({
        runId: execRunId,
        runBackend: nextBackend,
        pendingObserve: false,
        settledNoBackendRunId,
      })
    ) {
      runObserve(observeReply);
    }
  };

  // Realtime run: at most 1 fallback observe() before settling, even if execution refreshes again.
  runExecution('realtime-run-1', null);
  assert.equal(observeCalls, 1);
  assert.equal(executionCalls, 2);
  assert.equal(settledNoBackendRunId, 'realtime-run-1');

  // Further execution updates on the same realtime run do not trigger observe() again.
  runExecution('realtime-run-1', null);
  assert.equal(observeCalls, 1);
  assert.equal(executionCalls, 3);

  // A subsequent model run still triggers observe() once and populates runBackend.
  observeCalls = 0;
  executionCalls = 0;
  runExecution('model-run-2', { runId: 'model-run-2', backend: 'model' });
  assert.equal(observeCalls, 1);
  assert.equal(executionCalls, 2);
  assert.equal(runBackend, 'model');
  assert.equal(settledNoBackendRunId, null);
});
