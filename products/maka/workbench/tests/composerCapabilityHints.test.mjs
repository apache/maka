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
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  createPredictionController,
  createPreferencesOwner,
} from '../../../../packages/plugin-sdk/src/message-prediction.ts';
import {
  COMPOSER_CAPABILITY_HINTS,
  COMPOSER_HINTS_STORAGE_KEY,
  capabilityHintIdFromSource,
  capabilityHintsAllowed,
  createCapabilityHintStore,
  isCapabilityHintSource,
} from '../app/composerCapabilityHints.ts';
import {
  createMessagePrediction,
  ensurePredictionPreferences,
  invalidatePredictionPreferences,
  observePredictionPreferences,
  predictionPreferences,
} from '../app/messagePrediction.ts';

const enCatalog = JSON.parse(readFileSync(new URL('../locales/en.json', import.meta.url), 'utf8'));
const zhCatalog = JSON.parse(
  readFileSync(new URL('../locales/zh-CN.json', import.meta.url), 'utf8'),
);
const translateEn = (key) => enCatalog[key];
const translateZh = (key) => zhCatalog[key];
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

function makePrefs(revision, enabled, ordinarySessionsOnly = false) {
  return {
    revision,
    language: 'auto',
    defaultSandboxMode: 'workspace-write',
    defaultWorkspaceDirectory: null,
    predictions: {
      enabled,
      ordinarySessionsOnly,
      liveSamplePercent: 100,
      catchUpSamplePercent: 100,
      prompt: null,
    },
    defaultPredictionPrompt: 'Default',
    decisions: { enabled: false, backend: null },
    imageGeneration: { enabled: false, backend: null },
    promptTemplates: [],
    workspaces: [],
  };
}

function makeMemoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  return {
    data,
    async getItem(key) {
      return data.has(key) ? data.get(key) : null;
    },
    async setItem(key, value) {
      data.set(key, value);
    },
  };
}

test('createPredictionController statusChanged avoids flicker and never deadlocks on occupied-skip or errors', async () => {
  const owner = createPreferencesOwner();
  const prefs = makePrefs(1, true, false);
  owner.observe(prefs);

  let holdPrefs = false;
  let failPrefs = false;
  let releasePrefs = () => {};
  const gates = [];
  let shown = null;
  let pending = false;
  const snapshots = [];
  const reported = [];

  const controller = createPredictionController(
    {
      sessionId: 'sess-1',
      async preferences() {
        if (holdPrefs) {
          await new Promise((resolve) => {
            releasePrefs = resolve;
          });
        }
        if (failPrefs) throw new Error('prefs unavailable');
        return prefs;
      },
      async generate(input, onCancel) {
        const gate = { input, cancelled: false, resolve: () => {} };
        onCancel(() => {
          gate.cancelled = true;
        });
        gates.push(gate);
        await new Promise((resolve) => {
          gate.resolve = resolve;
        });
        return {
          sourceTurnId: input.expectedTurnId,
          policyRevision: prefs.revision,
          suggestion:
            input.expectedTurnId === 'turn-null' ? null : `Next for ${input.expectedTurnId}`,
        };
      },
      changed(value) {
        shown = value;
        snapshots.push({ shown, pending });
      },
      statusChanged(next) {
        pending = next;
        snapshots.push({ shown, pending });
      },
      report(reason) {
        reported.push(reason);
      },
    },
    owner,
  );

  controller.source('turn-1', 'live');
  controller.eligible(true, 'empty');
  assert.equal(pending, true);
  await flush();
  assert.equal(gates.length, 1);
  gates[0].resolve();
  await flush();
  assert.equal(pending, false);
  assert.deepEqual(shown, { sourceTurnId: 'turn-1', text: 'Next for turn-1' });
  assert.equal(
    snapshots.some((s) => s.shown === null && s.pending === false),
    false,
  );

  snapshots.length = 0;
  holdPrefs = true;
  controller.eligible(false, 'empty');
  assert.equal(pending, false);
  assert.equal(shown, null);
  snapshots.length = 0;
  controller.eligible(true, 'empty');
  assert.equal(pending, true);
  await flush();
  assert.equal(pending, true);
  releasePrefs();
  await flush();
  assert.equal(pending, false);
  assert.deepEqual(shown, { sourceTurnId: 'turn-1', text: 'Next for turn-1' });
  assert.equal(
    snapshots.some((s) => s.shown === null && s.pending === false),
    false,
  );

  holdPrefs = false;
  controller.source('turn-null', 'live');
  await flush();
  gates[1].resolve();
  await flush();
  assert.equal(pending, false);
  assert.equal(shown, null);

  controller.source('turn-inflight', 'live');
  await flush();
  assert.equal(gates.length, 3);
  assert.equal(pending, true);
  controller.eligible(true, 'occupied');
  controller.source('turn-skipped', 'live');
  assert.equal(gates[2].cancelled, true);
  assert.equal(pending, false);
  gates[2].resolve();
  await flush();
  controller.eligible(true, 'empty');
  await flush();
  assert.equal(pending, false);
  assert.equal(gates.length, 3);

  failPrefs = true;
  controller.source('turn-pref-fail', 'live');
  await flush();
  assert.equal(pending, false);
  assert.equal(reported.length, 1);

  controller.dispose();
});

test('capabilityHintsAllowed honors predictions.enabled and predictions.ordinarySessionsOnly', () => {
  const allEnabled = makePrefs(1, true, false);
  const ordinaryOnly = makePrefs(2, true, true);
  const disabled = makePrefs(3, false, false);

  assert.equal(capabilityHintsAllowed(null, 'workspace'), false);
  assert.equal(capabilityHintsAllowed(disabled, 'workspace'), false);
  assert.equal(capabilityHintsAllowed(disabled, 'makabaka'), false);
  assert.equal(capabilityHintsAllowed(allEnabled, 'makabaka'), true);
  assert.equal(capabilityHintsAllowed(allEnabled, 'workspace'), true);
  assert.equal(capabilityHintsAllowed(ordinaryOnly, 'makabaka'), false);
  assert.equal(capabilityHintsAllowed(ordinaryOnly, 'workspace'), true);
});

test('capability hint dismissal persists via Storage, never loops back, and deduplicates across locales', async () => {
  const storage = makeMemoryStorage();
  const store = createCapabilityHintStore(storage);

  assert.equal(store.pick('workspace', 'pending/1', translateEn), null);
  await store.ready();

  const seenIds = new Set();
  const workspaceCount = COMPOSER_CAPABILITY_HINTS.filter((h) => h.context === 'workspace').length;
  for (let i = 0; i < workspaceCount; i++) {
    const picked = store.pick('workspace', `pending/${i}`, i === 0 ? translateEn : translateZh);
    assert.ok(picked);
    assert.equal(isCapabilityHintSource(picked.sourceTurnId), true);
    const id = capabilityHintIdFromSource(picked.sourceTurnId);
    assert.ok(id && !seenIds.has(id));
    seenIds.add(id);
    store.retire(picked.sourceTurnId);
  }
  await flush();
  assert.equal(store.pick('workspace', 'pending/99', translateEn), null);

  const restarted = createCapabilityHintStore(storage);
  await restarted.ready();
  assert.equal(restarted.pick('workspace', 'pending/100', translateEn), null);
  assert.equal(restarted.pick('workspace', 'pending/100', translateZh), null);
  const bakaHint = restarted.pick('makabaka', 'baka-1', translateEn);
  assert.ok(bakaHint);
  assert.ok(capabilityHintIdFromSource(bakaHint.sourceTurnId)?.startsWith('makabaka.'));

  const stored = JSON.parse(storage.data.get(COMPOSER_HINTS_STORAGE_KEY));
  assert.equal(stored.dismissed.length, workspaceCount);
});

test('ensurePredictionPreferences deduplicates concurrent reads per root and propagates errors', async () => {
  const rootId = 'dedup-prefs-root';
  let calls = 0;
  let release = () => {};
  const read = async () => {
    calls += 1;
    await new Promise((resolve) => {
      release = resolve;
    });
    return makePrefs(7, true, false);
  };

  const p1 = ensurePredictionPreferences(read, rootId);
  const p2 = ensurePredictionPreferences(read, rootId);
  assert.equal(calls, 1);
  release();
  const [r1, r2] = await Promise.all([p1, p2]);
  assert.equal(r1.revision, 7);
  assert.equal(r2.revision, 7);

  await assert.rejects(
    ensurePredictionPreferences(async () => {
      throw new Error('boom');
    }, rootId),
    /boom/,
  );

  observePredictionPreferences(makePrefs(8, true, false), rootId);
  let pending = false;
  const controller = createMessagePrediction({
    rootId,
    sessionId: 'sess-dedup',
    preferences: async () => makePrefs(8, true, false),
    begin: async () => ({
      cancel() {},
      async next() {
        return { kind: 'not_dispatched' };
      },
    }),
    changed() {},
    statusChanged(next) {
      pending = next;
    },
    report(err) {
      throw err;
    },
  });
  controller.source('turn-a', 'live');
  controller.eligible(true, 'empty');
  assert.equal(pending, true);
  await flush();
  assert.equal(pending, false);
  controller.dispose();
});

test('invalidatePredictionPreferences drops stale inflight read without clobbering newer inflight read', async () => {
  const rootId = 'invalidate-inflight-root';
  let releaseOld = () => {};
  let releaseFresh = () => {};
  let calls = 0;

  const oldRead = ensurePredictionPreferences(async () => {
    calls += 1;
    await new Promise((resolve) => {
      releaseOld = resolve;
    });
    return makePrefs(10, true, false);
  }, rootId);

  invalidatePredictionPreferences(11, rootId);
  assert.equal(predictionPreferences(rootId), null);

  const freshRead1 = ensurePredictionPreferences(async () => {
    calls += 1;
    await new Promise((resolve) => {
      releaseFresh = resolve;
    });
    return makePrefs(11, true, false);
  }, rootId);
  const freshRead2 = ensurePredictionPreferences(async () => {
    calls += 1;
    return makePrefs(99, true, false);
  }, rootId);
  assert.equal(calls, 2);
  assert.equal(freshRead1, freshRead2);

  releaseOld();
  await oldRead;
  assert.equal(predictionPreferences(rootId), null);

  const coalescedAfterOldSettled = ensurePredictionPreferences(async () => {
    calls += 1;
    return makePrefs(99, true, false);
  }, rootId);
  assert.equal(calls, 2);
  assert.equal(coalescedAfterOldSettled, freshRead1);

  releaseFresh();
  await freshRead1;
  assert.equal(predictionPreferences(rootId)?.revision, 11);
});

test('retire before initial storage load preserves persisted IDs and logs storage failures', async () => {
  let releaseLoad = () => {};
  const backing = new Map([
    [COMPOSER_HINTS_STORAGE_KEY, JSON.stringify({ dismissed: ['workspace.overview'] })],
  ]);
  const delayedStorage = {
    async getItem(key) {
      await new Promise((resolve) => {
        releaseLoad = resolve;
      });
      return backing.get(key) ?? null;
    },
    async setItem(key, value) {
      backing.set(key, value);
    },
  };

  const store = createCapabilityHintStore(delayedStorage);
  void store.ready();
  store.retire('composer-hint:workspace.changes');
  releaseLoad();
  await flush();

  const saved = JSON.parse(backing.get(COMPOSER_HINTS_STORAGE_KEY));
  assert.deepEqual(saved.dismissed.sort(), ['workspace.changes', 'workspace.overview']);

  const warnings = [];
  const originalWarn = console.warn;
  console.warn = (...args) => warnings.push(args);
  try {
    const failingStore = createCapabilityHintStore({
      async getItem() {
        throw new Error('read denied');
      },
      async setItem() {
        throw new Error('write denied');
      },
    });
    await failingStore.ready();
    const picked = failingStore.pick('workspace', 'pending/err', translateEn);
    assert.ok(picked);
    failingStore.retire(picked.sourceTurnId);
    await flush();
    assert.equal(warnings.length, 2);
  } finally {
    console.warn = originalWarn;
  }
});

test('each tab preserves capability hints dismissed elsewhere without restoring cleared IDs', async () => {
  const storage = makeMemoryStorage();
  const first = createCapabilityHintStore(storage);
  const second = createCapabilityHintStore(storage);
  await Promise.all([first.ready(), second.ready()]);
  first.retire('composer-hint:workspace.nextSteps');
  await flush();
  second.retire('composer-hint:workspace.overview');
  await flush();

  const reopened = createCapabilityHintStore(storage);
  await reopened.ready();
  assert.equal(
    reopened.pick('workspace', 'pending/1', translateEn)?.sourceTurnId,
    'composer-hint:workspace.changes',
  );
  const saved = () => JSON.parse(storage.data.get(COMPOSER_HINTS_STORAGE_KEY)).dismissed;
  assert.deepEqual(saved().sort(), ['workspace.nextSteps', 'workspace.overview']);

  storage.data.delete(COMPOSER_HINTS_STORAGE_KEY);
  first.retire('composer-hint:workspace.changes');
  await flush();
  assert.deepEqual(saved(), ['workspace.changes']);
});

test('unread capability hints stay untouched until a later dismissal can read them', async () => {
  const storage = makeMemoryStorage();
  const store = createCapabilityHintStore(storage);
  await store.ready();
  const read = storage.getItem;
  storage.getItem = async () => {
    throw new Error('unavailable');
  };
  store.retire('composer-hint:workspace.overview');
  await flush();
  assert.equal(storage.data.has(COMPOSER_HINTS_STORAGE_KEY), false);
  storage.getItem = read;
  storage.data.set(
    COMPOSER_HINTS_STORAGE_KEY,
    JSON.stringify({ dismissed: ['workspace.changes'] }),
  );
  store.retire('composer-hint:workspace.nextSteps');
  await flush();
  assert.deepEqual(JSON.parse(storage.data.get(COMPOSER_HINTS_STORAGE_KEY)).dismissed.sort(), [
    'workspace.changes',
    'workspace.nextSteps',
    'workspace.overview',
  ]);
});

test('a readable invalid hint record is repaired only by an explicit retirement', async () => {
  for (const raw of ['', '{', 'null', '{"dismissed":{}}']) {
    const storage = makeMemoryStorage({ [COMPOSER_HINTS_STORAGE_KEY]: raw });
    const store = createCapabilityHintStore(storage);
    await store.ready();
    assert.equal(storage.data.get(COMPOSER_HINTS_STORAGE_KEY), raw);
    store.retire('composer-hint:workspace.overview');
    await flush();
    assert.deepEqual(JSON.parse(storage.data.get(COMPOSER_HINTS_STORAGE_KEY)), {
      dismissed: ['workspace.overview'],
    });
  }
});
