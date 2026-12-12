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
const translate = (key) => {
  const value = enCatalog[key];
  assert.equal(typeof value, 'string', `Missing en.json key: ${key}`);
  return value;
};

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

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

test('real LLM prediction always takes priority over capability hints and pending prevents flicker', () => {
  const store = createCapabilityHintStore();
  const real = { sourceTurnId: 'turn-1', text: 'Run the test suite now' };

  assert.deepEqual(
    store.resolve({
      enabled: true,
      eligible: true,
      context: 'makabot',
      roundKey: 'bot-1:turn-1',
      realPrediction: real,
      realPredictionPending: false,
      translate,
    }),
    real,
  );

  assert.equal(
    store.resolve({
      enabled: true,
      eligible: true,
      context: 'makabot',
      roundKey: 'bot-1:turn-1',
      realPrediction: null,
      realPredictionPending: true,
      translate,
    }),
    null,
  );

  const fallback = store.resolve({
    enabled: true,
    eligible: true,
    context: 'makabot',
    roundKey: 'bot-1:turn-1',
    realPrediction: null,
    realPredictionPending: false,
    translate,
  });
  assert.ok(fallback);
  assert.equal(isCapabilityHintSource(fallback.sourceTurnId), true);
});

test('predictions.enabled === false silences both real predictions and capability hints', () => {
  const store = createCapabilityHintStore();

  assert.equal(
    store.resolve({
      enabled: false,
      eligible: true,
      context: 'makabot',
      roundKey: 'bot-1:empty',
      realPrediction: { sourceTurnId: 'turn-1', text: 'Continue' },
      realPredictionPending: false,
      translate,
    }),
    null,
  );

  assert.equal(
    store.resolve({
      enabled: false,
      eligible: true,
      context: 'workspace',
      roundKey: 'ws-1:empty',
      realPrediction: null,
      realPredictionPending: false,
      translate,
    }),
    null,
  );
});

test('ineligible states (occupied draft, busy run, approval blocked) suppress capability hints', () => {
  const store = createCapabilityHintStore();

  assert.equal(
    store.resolve({
      enabled: true,
      eligible: false,
      context: 'makabot',
      roundKey: 'bot-1:empty',
      realPrediction: null,
      realPredictionPending: false,
      translate,
    }),
    null,
  );

  assert.equal(
    store.resolve({
      enabled: true,
      eligible: true,
      context: null,
      roundKey: 'ws-1:turn-3',
      realPrediction: null,
      realPredictionPending: false,
      translate,
    }),
    null,
  );
});

test('Esc dismisses current round without reappearing and rotates to a fresh hint next round', () => {
  const store = createCapabilityHintStore();

  const first = store.resolve({
    enabled: true,
    eligible: true,
    context: 'makabot',
    roundKey: 'bot-1:empty',
    realPrediction: null,
    realPredictionPending: false,
    translate,
  });
  assert.ok(first);

  store.dismiss('bot-1:empty', first.sourceTurnId, 'bot-1');

  assert.equal(
    store.resolve({
      enabled: true,
      eligible: true,
      context: 'makabot',
      roundKey: 'bot-1:empty',
      realPrediction: null,
      realPredictionPending: false,
      translate,
    }),
    null,
  );

  const nextRound = store.resolve({
    enabled: true,
    eligible: true,
    context: 'makabot',
    roundKey: 'bot-1:turn-2',
    realPrediction: null,
    realPredictionPending: false,
    translate,
  });
  assert.ok(nextRound);
  assert.notEqual(nextRound.sourceTurnId, first.sourceTurnId);

  // Dismissing a real LLM prediction also silences the same round so a hint does not pop in.
  store.dismiss('bot-1:turn-3', 'turn-3', 'bot-1');
  assert.equal(
    store.resolve({
      enabled: true,
      eligible: true,
      context: 'makabot',
      roundKey: 'bot-1:turn-3',
      realPrediction: null,
      realPredictionPending: false,
      translate,
    }),
    null,
  );
});

test('accepted hints are deduplicated only after send, and clearing draft avoids false deduplication', () => {
  const store = createCapabilityHintStore();

  const offered = store.resolve({
    enabled: true,
    eligible: true,
    context: 'workspace',
    roundKey: 'pending/1:empty',
    realPrediction: null,
    realPredictionPending: false,
    translate,
  });
  assert.ok(offered);
  const offeredId = capabilityHintIdFromSource(offered.sourceTurnId);
  assert.ok(offeredId);

  // Accept then clear draft without sending -> should NOT be marked permanently used.
  store.markAccepted('pending/1', offered.sourceTurnId, offered.text);
  store.dismiss('pending/1:empty', offered.sourceTurnId, 'pending/1');
  store.clearAccepted('pending/1');
  store.recordSent('pending/1', 'Unrelated question', translate);
  assert.equal(store.usedIds().has(offeredId), false);

  // Accept on a fresh round, tweak wording, then send -> marked permanently used.
  const offered2 = store.resolve({
    enabled: true,
    eligible: true,
    context: 'workspace',
    roundKey: 'pending/2:empty',
    realPrediction: null,
    realPredictionPending: false,
    translate,
  });
  assert.ok(offered2);
  const usedId = capabilityHintIdFromSource(offered2.sourceTurnId);
  assert.ok(usedId);
  store.markAccepted('pending/2', offered2.sourceTurnId, offered2.text);
  store.dismiss('pending/2:empty', offered2.sourceTurnId, 'pending/2');
  store.recordSent('pending/2', `${offered2.text} please`, translate);
  assert.equal(store.usedIds().has(usedId), true);

  // Future rounds never recommend the used hint again, and exhausting all hints returns null.
  const workspaceCount = COMPOSER_CAPABILITY_HINTS.filter((h) => h.context === 'workspace').length;
  for (let i = 3; i < 3 + workspaceCount + 2; i++) {
    const candidate = store.resolve({
      enabled: true,
      eligible: true,
      context: 'workspace',
      roundKey: `pending/${i}:empty`,
      realPrediction: null,
      realPredictionPending: false,
      translate,
    });
    if (!candidate) break;
    assert.notEqual(capabilityHintIdFromSource(candidate.sourceTurnId), usedId);
    store.recordSent(`pending/${i}`, candidate.text, translate);
  }
  assert.equal(
    store.resolve({
      enabled: true,
      eligible: true,
      context: 'workspace',
      roundKey: 'pending/99:empty',
      realPrediction: null,
      realPredictionPending: false,
      translate,
    }),
    null,
  );
});

test('MakaBot and ordinary workspace contexts stay separated and isolated per root', () => {
  const rootA = capabilityHintsFor('test-root-a');
  const rootB = capabilityHintsFor('test-root-b');
  rootA.reset();
  rootB.reset();

  const botHint = rootA.resolve({
    enabled: true,
    eligible: true,
    context: 'makabot',
    roundKey: 'sess:empty',
    realPrediction: null,
    realPredictionPending: false,
    translate,
  });
  const wsHint = rootA.resolve({
    enabled: true,
    eligible: true,
    context: 'workspace',
    roundKey: 'sess:empty',
    realPrediction: null,
    realPredictionPending: false,
    translate,
  });
  assert.ok(botHint && wsHint);
  assert.ok(capabilityHintIdFromSource(botHint.sourceTurnId)?.startsWith('makabot.'));
  assert.ok(capabilityHintIdFromSource(wsHint.sourceTurnId)?.startsWith('workspace.'));

  rootA.recordSent('sess', botHint.text, translate);
  assert.equal(rootA.usedIds().size, 1);
  assert.equal(rootB.usedIds().size, 0);

  rootA.reset();
  rootB.reset();
});

test('createMessagePrediction keeps pending true until real LLM prediction settles without flicker', async () => {
  const rootId = 'test-pred-pending-root';
  const prefs = makePrefs(5, true, false);
  observePredictionPreferences(prefs, rootId);

  let releaseBegin;
  const pendingStates = [];
  let currentReal = null;
  const store = createCapabilityHintStore();

  const controller = createMessagePrediction({
    rootId,
    sessionId: 'bot-session',
    preferences: async () => prefs,
    begin: async (input) => {
      await new Promise((resolve) => {
        releaseBegin = resolve;
      });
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
                  result: {
                    kind: 'success',
                    value: {
                      sourceTurnId: input.expectedTurnId,
                      policyRevision: 5,
                      suggestion: input.expectedTurnId === 'turn-real' ? 'Inspect the diff' : null,
                    },
                  },
                },
              },
            },
          };
        },
      };
    },
    changed(value) {
      currentReal = value;
    },
    statusChanged(pending) {
      pendingStates.push(pending);
    },
    report(err) {
      throw err;
    },
  });

  // 1. Turn with a real LLM prediction: stays pending while in-flight, then publishes real prediction.
  controller.source('turn-real', 'live');
  controller.eligible(true, 'empty');
  assert.equal(pendingStates.at(-1), true);
  assert.equal(
    store.resolve({
      enabled: true,
      eligible: true,
      context: 'makabot',
      roundKey: 'bot-session:turn-real',
      realPrediction: currentReal,
      realPredictionPending: pendingStates.at(-1) ?? false,
      translate,
    }),
    null,
  );

  await flush();
  assert.equal(pendingStates.at(-1), true);
  releaseBegin();
  await flush();
  assert.equal(pendingStates.at(-1), false);
  assert.deepEqual(currentReal, { sourceTurnId: 'turn-real', text: 'Inspect the diff' });
  assert.deepEqual(
    store.resolve({
      enabled: true,
      eligible: true,
      context: 'makabot',
      roundKey: 'bot-session:turn-real',
      realPrediction: currentReal,
      realPredictionPending: pendingStates.at(-1) ?? false,
      translate,
    }),
    currentReal,
  );

  // 2. Next turn where backend returns null: pending clears after settle and D2 gracefully fills in.
  controller.source('turn-null', 'live');
  assert.equal(pendingStates.at(-1), true);
  await flush();
  assert.equal(pendingStates.at(-1), true);
  releaseBegin();
  await flush();
  assert.equal(pendingStates.at(-1), false);
  assert.equal(currentReal, null);
  const fallback = store.resolve({
    enabled: true,
    eligible: true,
    context: 'makabot',
    roundKey: 'bot-session:turn-null',
    realPrediction: currentReal,
    realPredictionPending: pendingStates.at(-1) ?? false,
    translate,
  });
  assert.ok(fallback);
  assert.equal(isCapabilityHintSource(fallback.sourceTurnId), true);

  controller.dispose();
});
