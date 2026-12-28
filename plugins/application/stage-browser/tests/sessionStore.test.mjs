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
import { BrowserOpenQueue } from '../openQueue.ts';
import {
  BrowserOpenSyncState,
  browserScopeKey,
  MAX_BROWSER_SCOPES,
  probeWebViewAvailability,
  resolveStageTarget,
  ScopedBrowserStore,
} from '../sessionStore.ts';
import { getActiveTab } from '../tabState.ts';

test('ScopedBrowserStore isolates tabs and active webpage context strictly per session', () => {
  const store = new ScopedBrowserStore();

  // Session A opens a private URL
  const resA = store.consumeRouteParams('session-a', {
    url: 'https://internal-a.example.com/secret',
    title: 'Secret A',
    requestSeq: -1,
  });
  assert.equal(resA.applied, true);
  assert.equal(resA.ok, true);
  assert.equal(
    getActiveTab(store.getState('session-a')).url,
    'https://internal-a.example.com/secret',
  );

  // Session B opening Browser starts clean (no tab or webpage URL leaked from Session A)
  assert.equal(store.peekState('session-b'), null);
  const stateB = store.getState('session-b');
  assert.equal(stateB.tabs.length, 1);
  assert.equal(getActiveTab(stateB).url, null);

  // Session A and Session B remain completely independent
  store.consumeRouteParams('session-b', {
    url: 'https://public-b.example.com/',
    requestSeq: -2,
  });
  assert.equal(
    getActiveTab(store.getState('session-a')).url,
    'https://internal-a.example.com/secret',
  );
  assert.equal(getActiveTab(store.getState('session-b')).url, 'https://public-b.example.com/');
  assert.notEqual(browserScopeKey('session-a'), browserScopeKey('session-b'));
});

test('resolveStageTarget uses instance.path (deployment path) instead of context.instance UUID so resources.ts lookup matches', () => {
  const uuidInstance = ['11111111-2222-3333-4444-555555555555'];
  const deploymentPath = ['root', 'stage-browser'];
  const stages = [
    {
      id: 'files',
      instance: {
        instance: ['aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee'],
        path: ['root', 'workspace-files'],
        package: { id: 'maka.agent.workspace-files' },
      },
    },
    {
      id: 'browser',
      instance: {
        instance: uuidInstance,
        path: deploymentPath,
        package: { id: 'maka.stage-browser' },
      },
    },
  ];

  const target = resolveStageTarget(stages, uuidInstance, 'maka.stage-browser', 'browser');
  assert.deepEqual(target, { path: deploymentPath, id: 'browser' });

  // Exact resources.ts:614-625 matching predicate succeeds with resolved target and would fail with UUID
  const matchesTarget = stages.find(
    (item) =>
      item.id === target.id &&
      item.instance.path.length === target.path.length &&
      item.instance.path.every((seg, idx) => seg === target.path[idx]),
  );
  assert.ok(matchesTarget);
  assert.equal(matchesTarget.id, 'browser');

  const uuidMatch = stages.find(
    (item) =>
      item.id === 'browser' &&
      item.instance.path.length === uuidInstance.length &&
      item.instance.path.every((seg, idx) => seg === uuidInstance[idx]),
  );
  assert.equal(uuidMatch, undefined);
});

test('ScopedBrowserStore keeps consumed route param keys across Stage view unmount/remount so switching Stage tabs never duplicates tabs', () => {
  const store = new ScopedBrowserStore();
  const routeParams = {
    url: 'https://docs.example.com/',
    title: 'Docs',
    newTab: true,
    requestSeq: -7,
  };

  // First mount consumes params and opens Docs in a new tab (alongside initial blank tab)
  const first = store.consumeRouteParams('session-1', routeParams);
  assert.equal(first.applied, true);
  assert.equal(first.ok, true);
  const countAfterFirst = store.getState('session-1').tabs.length;
  assert.equal(countAfterFirst, 2);

  // Switch to Files (BrowserStageView unmounts) and back to Browser (remounts with identical params)
  const replay = store.consumeRouteParams('session-1', routeParams);
  assert.equal(replay.applied, false);
  assert.equal(store.getState('session-1').tabs.length, countAfterFirst);
});

test('BrowserOpenSyncState delivers pre-activation queued requests, recovers after host restart even when seq === cursor, and applies batches without overwriting earlier items', async () => {
  const store = new ScopedBrowserStore();
  const openedSessions = [];
  const onBatch = (bootId, requests) => {
    const applied = store.applyHostOpenBatch(bootId, requests);
    openedSessions.push(...applied.sessionsToOpen);
  };

  // 1. Requests queued BEFORE UI activates must be delivered on initial sync
  let activeQueue = new BrowserOpenQueue({ bootId: 'boot-A' });
  activeQueue.enqueue({
    url: 'http://localhost:3000/one',
    newTab: true,
    sessionId: 'sess-1',
  });
  activeQueue.enqueue({
    url: 'http://localhost:3000/two',
    newTab: true,
    sessionId: 'sess-1',
  });
  activeQueue.enqueue({
    url: 'http://localhost:3000/three',
    newTab: true,
    sessionId: 'sess-1',
  });

  const control = {
    async subscribe(_method, input) {
      const queue = activeQueue;
      let sentInitial = false;
      let closed = false;
      let wake = null;
      const notify = () => {
        const resolve = wake;
        wake = null;
        resolve?.();
      };
      const sub = queue.subscribe({
        afterSeq: input.afterSeq,
        bootId: input.bootId,
        wake: notify,
        onClose() {
          closed = true;
          notify();
        },
      });
      return {
        async next() {
          if (!sentInitial) {
            sentInitial = true;
            const initial = sub.nextEvent();
            sub.acknowledge(initial);
            return initial;
          }
          while (!closed && sub.active) {
            if (sub.hasPending()) {
              const event = sub.nextEvent();
              sub.acknowledge(event);
              return event;
            }
            await new Promise((resolve) => {
              wake = resolve;
            });
          }
          return null;
        },
        async close() {
          closed = true;
          sub.unsubscribe();
          notify();
        },
      };
    },
  };

  const sync = new BrowserOpenSyncState();
  const streamA = await sync.openSubscription(control);
  const initialEvent = await streamA.next();
  assert.ok(initialEvent);
  sync.consumeEvent(initialEvent, onBatch);

  // All 3 items in the batch were applied without overwriting tab.params, and openStage only needed once!
  const tabsAfterInitial = store.getState('sess-1').tabs.filter((t) => t.url !== null);
  assert.deepEqual(
    tabsAfterInitial.map((t) => t.url),
    ['http://localhost:3000/one', 'http://localhost:3000/two', 'http://localhost:3000/three'],
  );
  assert.deepEqual(openedSessions, ['sess-1']);
  assert.equal(sync.cursor, 3);
  assert.equal(sync.bootId, 'boot-A');

  // Re-consuming the same bootId event must not duplicate tabs
  const countBeforeResync = store.getState('sess-1').tabs.length;
  sync.consumeEvent(initialEvent, onBatch);
  assert.equal(store.getState('sess-1').tabs.length, countBeforeResync);

  // 2. Host restarts with a new bootId and receives 3 new requests (so post-restart seq === cursor === 3!)
  activeQueue.close();
  assert.equal(await streamA.next(), null);
  await streamA.close();

  activeQueue = new BrowserOpenQueue({ bootId: 'boot-B' });
  activeQueue.enqueue({
    url: 'https://after-restart.example.com/1',
    newTab: true,
    sessionId: 'sess-2',
  });
  activeQueue.enqueue({
    url: 'https://after-restart.example.com/2',
    newTab: true,
    sessionId: 'sess-2',
  });
  activeQueue.enqueue({
    url: 'https://after-restart.example.com/3',
    newTab: true,
    sessionId: 'sess-2',
  });

  const streamB = await sync.openSubscription(control);
  const restartEvent = await streamB.next();
  assert.ok(restartEvent);
  const outcome = sync.consumeEvent(restartEvent, onBatch);
  assert.equal(outcome.restarted, true);
  assert.equal(outcome.receivedCount, 3);
  await streamB.close();
  assert.equal(sync.bootId, 'boot-B');
  assert.equal(sync.cursor, 3);
  assert.deepEqual(
    store
      .getState('sess-2')
      .tabs.filter((t) => t.url !== null)
      .map((t) => t.url),
    [
      'https://after-restart.example.com/1',
      'https://after-restart.example.com/2',
      'https://after-restart.example.com/3',
    ],
  );
  // Session 1 remained isolated from Session 2
  assert.equal(store.getState('sess-1').tabs.length, countBeforeResync);

  activeQueue.close();
});

test('probeWebViewAvailability gracefully handles terminal, unavailable platforms (iOS/Web), and thrown errors', async () => {
  let called = false;
  assert.equal(
    await probeWebViewAvailability(true, async () => {
      called = true;
      return true;
    }),
    'unavailable',
  );
  assert.equal(called, false);

  assert.equal(await probeWebViewAvailability(false, async () => true), 'available');
  assert.equal(await probeWebViewAvailability(false, async () => false), 'unavailable');
  assert.equal(
    await probeWebViewAvailability(false, async () => {
      throw new Error('ERR_ACCESS_DENIED');
    }),
    'unavailable',
  );
});

test('Launchpad open-tab search can re-select a previously visited tab via distinct requestSeq', () => {
  const store = new ScopedBrowserStore();

  // Open Tab A and Tab B in the same session
  store.consumeRouteParams('sess-repeat', {
    url: 'https://a.example.com',
    newTab: false,
    requestSeq: -1,
  });
  store.consumeRouteParams('sess-repeat', {
    url: 'https://b.example.com',
    newTab: true,
    requestSeq: -2,
  });
  const tabs = store.getState('sess-repeat').tabs;
  assert.equal(tabs.length, 2);
  const tabA = tabs[0].id;
  const tabB = tabs[1].id;
  assert.equal(store.getState('sess-repeat').activeTabId, tabB);

  // First Launchpad click selects Tab A with requestSeq -3
  const pickA1 = store.consumeRouteParams('sess-repeat', {
    tabId: tabA,
    requestSeq: -3,
  });
  assert.equal(pickA1.applied, true);
  assert.equal(store.getState('sess-repeat').activeTabId, tabA);

  // User switches back to Tab B (e.g. via tab strip or Launchpad)
  const pickB = store.consumeRouteParams('sess-repeat', {
    tabId: tabB,
    requestSeq: -4,
  });
  assert.equal(pickB.applied, true);
  assert.equal(store.getState('sess-repeat').activeTabId, tabB);

  // Re-clicking Tab A from Launchpad with a fresh requestSeq (-5) must select Tab A again
  const pickA2 = store.consumeRouteParams('sess-repeat', {
    tabId: tabA,
    requestSeq: -5,
  });
  assert.equal(pickA2.applied, true);
  assert.equal(store.getState('sess-repeat').activeTabId, tabA);

  // Remounting Stage with the same already-consumed requestSeq (-5) still does not replay
  const replayA2 = store.consumeRouteParams('sess-repeat', {
    tabId: tabA,
    requestSeq: -5,
  });
  assert.equal(replayA2.applied, false);
});

test('ScopedBrowserStore invokes onScopeEvict when LRU cap is exceeded and recreates fresh state on revisit', () => {
  const evicted = [];
  const fakeSignals = new Map();
  const store = new ScopedBrowserStore({
    onScopeChange(scopeKey, nextState) {
      if (fakeSignals.has(scopeKey)) fakeSignals.set(scopeKey, nextState);
    },
    onScopeEvict(scopeKey) {
      evicted.push(scopeKey);
      fakeSignals.delete(scopeKey);
    },
  });

  // Populate MAX_BROWSER_SCOPES + 2 distinct sessions
  for (let i = 0; i < MAX_BROWSER_SCOPES + 2; i++) {
    const sid = `sess-lru-${i}`;
    const key = browserScopeKey(sid);
    fakeSignals.set(key, store.getState(sid));
    store.consumeRouteParams(sid, {
      url: `https://lru-${i}.example.com`,
      requestSeq: -(i + 1),
    });
  }

  // The two oldest scopes (0 and 1) must be evicted and notified via onScopeEvict
  assert.deepEqual(evicted, [browserScopeKey('sess-lru-0'), browserScopeKey('sess-lru-1')]);
  assert.equal(fakeSignals.has(browserScopeKey('sess-lru-0')), false);
  assert.equal(fakeSignals.has(browserScopeKey('sess-lru-1')), false);
  assert.equal(fakeSignals.size, MAX_BROWSER_SCOPES);

  // Revisiting evicted scope yields a clean fresh state with no stale tabs
  const revisited = store.getState('sess-lru-0');
  assert.equal(revisited.tabs.length, 1);
  assert.equal(revisited.tabs[0].url, null);
});
