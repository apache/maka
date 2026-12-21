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
  canEditDiscoveryModel,
  isNonNativeDiscoveryBackend,
  pickFallbackNativeModel,
} from '../app/discoveryCore.ts';

function makeChoice(connectionId, modelId, label = modelId) {
  return {
    selection: { connectionId, modelId },
    label,
    connectionName: connectionId,
    providerId: 'openai',
    thinkingLevels: [],
  };
}

function makeDetail(overrides = {}) {
  return {
    revision: 1,
    approved: true,
    pendingFire: null,
    timezone: 'UTC',
    task: {
      id: 'disc-1',
      status: 'active',
      ...(overrides.task ?? {}),
    },
    ...overrides,
    ...(overrides.task ? { task: { id: 'disc-1', status: 'active', ...overrides.task } } : {}),
  };
}

test('pickFallbackNativeModel prefers ready defaultModel and falls back to first enabled choice', () => {
  const first = makeChoice('conn-a', 'model-a');
  const second = makeChoice('conn-b', 'model-b');

  assert.equal(
    pickFallbackNativeModel({
      choices: [first, second],
      defaultModel: { kind: 'ready', choice: second, defaults: null },
    }),
    second,
  );

  assert.equal(
    pickFallbackNativeModel({
      choices: [first, second],
      defaultModel: { kind: 'none' },
    }),
    first,
  );

  assert.equal(
    pickFallbackNativeModel({
      choices: [first, second],
      defaultModel: {
        kind: 'unavailable',
        target: { connectionId: 'conn-missing', modelId: 'old' },
      },
    }),
    first,
  );

  assert.equal(
    pickFallbackNativeModel({
      choices: [],
      defaultModel: { kind: 'none' },
    }),
    null,
  );
});

test('isNonNativeDiscoveryBackend detects external executors without flagging native models or empty backend', () => {
  assert.equal(isNonNativeDiscoveryBackend({ kind: 'external' }), true);
  assert.equal(isNonNativeDiscoveryBackend({ kind: 'model' }), false);
  assert.equal(isNonNativeDiscoveryBackend(null), false);
  assert.equal(isNonNativeDiscoveryBackend(undefined), false);
});

test('canEditDiscoveryModel allows active and paused plans only when idle and non-stale', () => {
  assert.equal(canEditDiscoveryModel(makeDetail({ task: { status: 'active' } })), true);
  assert.equal(canEditDiscoveryModel(makeDetail({ task: { status: 'paused' } })), true);
  assert.equal(
    canEditDiscoveryModel(makeDetail({ approved: false, task: { status: 'paused' } })),
    true,
  );

  // Non-editable states: completed, expired, pendingFire, triggering, stale, or missing.
  assert.equal(canEditDiscoveryModel(makeDetail({ task: { status: 'completed' } })), false);
  assert.equal(canEditDiscoveryModel(makeDetail({ task: { status: 'expired' } })), false);
  assert.equal(
    canEditDiscoveryModel(makeDetail({ pendingFire: { id: 'fire-1', scheduledAt: 1 } })),
    false,
  );
  assert.equal(canEditDiscoveryModel(makeDetail(), { stale: true }), false);
  assert.equal(canEditDiscoveryModel(makeDetail(), { triggeringTaskId: 'disc-1' }), false);
  assert.equal(canEditDiscoveryModel(makeDetail(), { triggeringTaskId: 'other' }), true);
  assert.equal(canEditDiscoveryModel(null), false);
});
