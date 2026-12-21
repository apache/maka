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
  isDiscoveryPlanEditable,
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

test('isNonNativeDiscoveryBackend matches AgentBackendPreference executor union without flagging native models', () => {
  assert.equal(isNonNativeDiscoveryBackend({ kind: 'executor' }), true);
  assert.equal(isNonNativeDiscoveryBackend({ kind: 'model' }), false);
  assert.equal(isNonNativeDiscoveryBackend(null), false);
  assert.equal(isNonNativeDiscoveryBackend(undefined), false);
});

test('isDiscoveryPlanEditable keeps active and paused plans mounted (including while pendingFire) and excludes terminal plans', () => {
  assert.equal(isDiscoveryPlanEditable(makeDetail({ task: { status: 'active' } })), true);
  assert.equal(isDiscoveryPlanEditable(makeDetail({ task: { status: 'paused' } })), true);
  assert.equal(
    isDiscoveryPlanEditable(
      makeDetail({ pendingFire: { id: 'fire-1', scheduledAt: 1 }, task: { status: 'active' } }),
    ),
    true,
  );
  assert.equal(isDiscoveryPlanEditable(makeDetail({ task: { status: 'completed' } })), false);
  assert.equal(isDiscoveryPlanEditable(makeDetail({ task: { status: 'expired' } })), false);
  assert.equal(isDiscoveryPlanEditable(null), false);
});
