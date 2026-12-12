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
  COMPOSER_CAPABILITY_HINTS,
  capabilityHintIdFromSource,
  capabilityHintsFor,
  createCapabilityHintStore,
  isCapabilityHintSource,
} from '../app/composerCapabilityHints.ts';
import { createMessagePrediction, observePredictionPreferences } from '../app/messagePrediction.ts';

const enCatalog = JSON.parse(readFileSync(new URL('../locales/en.json', import.meta.url), 'utf8'));
const zhCatalog = JSON.parse(
  readFileSync(new URL('../locales/zh-CN.json', import.meta.url), 'utf8'),
);
const translateFrom = (catalog) => (key) => {
  const value = catalog[key];
  assert.equal(typeof value, 'string', `Missing catalog key: ${key}`);
  return value;
};
const translateEn = translateFrom(enCatalog);
const translateZh = translateFrom(zhCatalog);

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

function resolveHint(store, overrides = {}) {
  return store.resolve({
    enabled: true,
    eligible: true,
    context: 'makabot',
    roundKey: 'bot-1:empty',
    realPrediction: null,
    realPredictionPending: false,
    translate: translateEn,
    ...overrides,
  });
}

function makePrefs(revision, enabled, ordinarySessionsOnly = false) {
  return {
    revision,
    language: 'auto',
    defaultSandboxMode: 'workspace_write',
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

function makeFinishedOperation(value) {
  let done = false;
  return {
    cancel() {},
    async next() {
      if (done) return null;
      done = true;
      return {
        kind: 'finished',
        cleanupError: null,
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: { kind: 'success', value },
            },
          },
        },
      };
    },
  };
}

test('real LLM prediction takes priority over capability hints and pending prevents flicker', () => {
  const store = createCapabilityHintStore();
  const real = { sourceTurnId: 'turn-1', text: 'Run the test suite now' };

  assert.deepEqual(resolveHint(store, { roundKey: 'bot-1:turn-1', realPrediction: real }), real);
  assert.equal(resolveHint(store, { roundKey: 'bot-1:turn-1', realPredictionPending: true }), null);

  const fallback = resolveHint(store, { roundKey: 'bot-1:turn-1' });
  assert.ok(fallback);
  assert.equal(isCapabilityHintSource(fallback.sourceTurnId), true);
});

test('predictions.enabled === false and ineligible states silence suggestions', () => {
  const store = createCapabilityHintStore();

  assert.equal(
    resolveHint(store, {
      enabled: false,
      realPrediction: { sourceTurnId: 'turn-1', text: 'Continue' },
    }),
    null,
  );
  assert.equal(resolveHint(store, { enabled: false, context: 'workspace' }), null);
  assert.equal(resolveHint(store, { eligible: false }), null);
  assert.equal(resolveHint(store, { context: null }), null);
});

test('Esc dismisses current round without reappearing and rotates to a fresh hint next round', () => {
  const store = createCapabilityHintStore();

  const first = resolveHint(store, { roundKey: 'bot-1:empty' });
  assert.ok(first);
  store.dismiss('bot-1:empty', first.sourceTurnId);
  assert.equal(resolveHint(store, { roundKey: 'bot-1:empty' }), null);

  const nextRound = resolveHint(store, { roundKey: 'bot-1:turn-2' });
  assert.ok(nextRound);
  assert.notEqual(nextRound.sourceTurnId, first.sourceTurnId);

  store.dismiss('bot-1:turn-3', 'turn-3');
  assert.equal(resolveHint(store, { roundKey: 'bot-1:turn-3' }), null);
});

test('accepted hints deduplicate across locales only after send and clearing draft avoids false deduplication', () => {
  const store = createCapabilityHintStore();

  const offered = resolveHint(store, { context: 'workspace', roundKey: 'pending/1:empty' });
  assert.ok(offered);
  const offeredId = capabilityHintIdFromSource(offered.sourceTurnId);
  assert.ok(offeredId);

  store.accept('pending/1', 'pending/1:empty', offered.sourceTurnId, offered.text);
  store.clearAccepted('pending/1');
  store.recordSent('pending/1', 'Unrelated question', translateEn);
  assert.equal(store.usedIds().has(offeredId), false);

  const offered2 = resolveHint(store, { context: 'workspace', roundKey: 'pending/2:empty' });
  assert.ok(offered2);
  const usedId = capabilityHintIdFromSource(offered2.sourceTurnId);
  assert.ok(usedId);
  store.accept('pending/2', 'pending/2:empty', offered2.sourceTurnId, offered2.text);
  store.recordSent('pending/2', `${offered2.text} please`, translateEn);
  assert.equal(store.usedIds().has(usedId), true);

  const workspaceCount = COMPOSER_CAPABILITY_HINTS.filter((h) => h.context === 'workspace').length;
  for (let i = 3; i < 3 + workspaceCount + 2; i++) {
    const candidate = resolveHint(store, {
      context: 'workspace',
      roundKey: `pending/${i}:empty`,
      translate: translateZh,
    });
    if (!candidate) break;
    assert.notEqual(capabilityHintIdFromSource(candidate.sourceTurnId), usedId);
    store.recordSent(`pending/${i}`, candidate.text, translateZh);
  }
  assert.equal(
    resolveHint(store, {
      context: 'workspace',
      roundKey: 'pending/99:empty',
      translate: translateZh,
    }),
    null,
  );
});

test('MakaBot and workspace contexts stay separated, isolated per root, and memory bounded', () => {
  const rootA = capabilityHintsFor('test-root-a');
  const rootB = capabilityHintsFor('test-root-b');
  rootA.reset();
  rootB.reset();

  const botHint = resolveHint(rootA, { context: 'makabot', roundKey: 'sess:empty' });
  const wsHint = resolveHint(rootA, { context: 'workspace', roundKey: 'sess:empty' });
  assert.ok(botHint && wsHint);
  assert.ok(capabilityHintIdFromSource(botHint.sourceTurnId)?.startsWith('makabot.'));
  assert.ok(capabilityHintIdFromSource(wsHint.sourceTurnId)?.startsWith('workspace.'));

  rootA.recordSent('sess', botHint.text, translateEn);
  assert.equal(rootA.usedIds().size, 1);
  assert.equal(rootB.usedIds().size, 0);

  for (let i = 0; i < 320; i++) {
    rootA.dismiss(`round-${i}`, 'turn-x');
  }
  for (let i = 0; i < 96; i++) {
    rootA.markAccepted(`target-${i}`, botHint.sourceTurnId, botHint.text);
  }
  assert.equal(rootA.dismissedRoundCount(), 256);
  assert.equal(rootA.pendingAcceptedCount(), 64);

  rootA.reset();
  rootB.reset();
});

test('createMessagePrediction keeps pending through live settle, tab switches, and retries without flicker', async () => {
  const rootId = 'test-pred-pending-root';
  const prefs = makePrefs(5, true, false);
  observePredictionPreferences(prefs, rootId);

  let releaseBegin;
  let releasePrefs;
  let holdPrefs = false;
  let currentReal = null;
  let pending = false;
  let isEligible = false;
  const snapshots = [];
  const store = createCapabilityHintStore();

  const recordSnapshot = () => {
    snapshots.push({
      pending,
      resolved: resolveHint(store, {
        eligible: isEligible,
        roundKey: 'bot-session:turn-real',
        realPrediction: currentReal,
        realPredictionPending: pending,
      }),
    });
  };

  const controller = createMessagePrediction({
    rootId,
    sessionId: 'bot-session',
    preferences: async () => {
      if (holdPrefs) {
        await new Promise((resolve) => {
          releasePrefs = resolve;
        });
      }
      return prefs;
    },
    begin: async (input) => {
      await new Promise((resolve) => {
        releaseBegin = resolve;
      });
      return makeFinishedOperation({
        sourceTurnId: input.expectedTurnId,
        policyRevision: 5,
        suggestion: input.expectedTurnId === 'turn-real' ? 'Inspect the diff' : null,
      });
    },
    changed(value) {
      currentReal = value;
      recordSnapshot();
    },
    statusChanged(next) {
      pending = next;
      recordSnapshot();
    },
    report(err) {
      throw err;
    },
  });

  controller.source('turn-real', 'live');
  isEligible = true;
  controller.eligible(true, 'empty');
  assert.equal(pending, true);
  await flush();
  assert.equal(pending, true);

  releaseBegin();
  await flush();
  assert.equal(pending, false);
  assert.deepEqual(currentReal, { sourceTurnId: 'turn-real', text: 'Inspect the diff' });
  assert.equal(
    snapshots.some((s) => s.resolved !== null && isCapabilityHintSource(s.resolved.sourceTurnId)),
    false,
  );

  snapshots.length = 0;
  holdPrefs = true;
  isEligible = false;
  controller.eligible(false, 'empty');
  assert.equal(currentReal, null);
  isEligible = true;
  controller.eligible(true, 'empty');
  assert.equal(pending, true);
  await flush();
  assert.equal(pending, true);
  assert.equal(
    resolveHint(store, {
      roundKey: 'bot-session:turn-real',
      realPrediction: currentReal,
      realPredictionPending: pending,
    }),
    null,
  );
  releasePrefs();
  await flush();
  assert.equal(pending, false);
  assert.deepEqual(currentReal, { sourceTurnId: 'turn-real', text: 'Inspect the diff' });
  assert.equal(
    snapshots.some((s) => s.resolved !== null && isCapabilityHintSource(s.resolved.sourceTurnId)),
    false,
  );

  holdPrefs = false;
  controller.source('turn-null', 'live');
  assert.equal(pending, true);
  await flush();
  releaseBegin();
  await flush();
  assert.equal(pending, false);
  assert.equal(currentReal, null);
  const fallback = resolveHint(store, {
    roundKey: 'bot-session:turn-null',
    realPrediction: currentReal,
    realPredictionPending: pending,
  });
  assert.ok(fallback);
  assert.equal(isCapabilityHintSource(fallback.sourceTurnId), true);

  controller.dispose();
});

test('createMessagePrediction never deadlocks pending on occupied skip, preference error, or cancelled race', async () => {
  const rootId = 'test-pred-edge-root';
  let activePrefs = makePrefs(10, true, false);
  observePredictionPreferences(activePrefs, rootId);

  let pending = false;
  let failPrefs = false;
  const reported = [];
  const beginGates = [];

  const controller = createMessagePrediction({
    rootId,
    sessionId: 'bot-edge',
    preferences: async () => {
      if (failPrefs) throw new Error('prefs unavailable');
      return activePrefs;
    },
    begin: async (input) => {
      const gate = { input, cancelled: false, resolve: null };
      beginGates.push(gate);
      await new Promise((resolve) => {
        gate.resolve = resolve;
      });
      return {
        cancel() {
          gate.cancelled = true;
        },
        async next() {
          return {
            kind: 'finished',
            cleanupError: null,
            reply: {
              receipt: {
                kind: 'recorded',
                outcome: {
                  kind: 'returned',
                  result: {
                    kind: 'success',
                    value: {
                      sourceTurnId: input.expectedTurnId,
                      policyRevision: activePrefs.revision,
                      suggestion: `Suggestion for ${input.expectedTurnId}`,
                    },
                  },
                },
              },
            },
          };
        },
      };
    },
    changed() {},
    statusChanged(next) {
      pending = next;
    },
    report(err) {
      reported.push(err);
    },
  });

  controller.eligible(true, 'occupied');
  controller.source('turn-occupied-source', 'live');
  await flush();
  controller.eligible(true, 'empty');
  await flush();
  assert.equal(pending, false);
  assert.equal(beginGates.length, 0);

  controller.eligible(true, 'occupied');
  activePrefs = makePrefs(11, true, false);
  observePredictionPreferences(activePrefs, rootId);
  await flush();
  controller.eligible(true, 'empty');
  await flush();
  assert.equal(pending, false);

  failPrefs = true;
  controller.source('turn-pref-fail', 'live');
  await flush();
  assert.equal(pending, false);
  assert.equal(reported.length, 1);

  failPrefs = false;
  controller.source('turn-race-1', 'live');
  await flush();
  assert.equal(beginGates.length, 1);
  assert.equal(pending, true);

  controller.source('turn-race-2', 'live');
  await flush();
  assert.equal(pending, true);

  beginGates[0].resolve();
  await flush();
  assert.equal(beginGates[0].cancelled, true);
  assert.equal(beginGates.length, 2);
  assert.equal(pending, true);

  beginGates[1].resolve();
  await flush();
  assert.equal(pending, false);

  controller.dispose();
});
