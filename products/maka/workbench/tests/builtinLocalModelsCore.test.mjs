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
  BUILTIN_LOCAL_PROVIDER_NAME,
  BUILTIN_LOCAL_PROVIDER_PACKAGE_ID,
  extractBuiltinLocalModelViews,
  formatAccelerationLabelKey,
  formatModelBytes,
  isActiveBuiltinPolishModel,
  isBuiltinLocalConnectionEntry,
  QWEN3_0_6B_Q4KM_ASSET_ID,
  QWEN3_1_7B_Q4KM_ASSET_ID,
  resolveLocalLlmAcceleration,
} from '../app/builtinLocalModelsCore.ts';

test('extractBuiltinLocalModelViews maps curated models with progress and installed state', () => {
  const views = extractBuiltinLocalModelViews({
    assetsDir: '/tmp/voice-assets',
    totalDiskBytes: 396_705_472,
    installedBytes: 396_705_472,
    stagingBytes: 0,
    localLlmAcceleration: 'metal',
    builtinLocalConnectionId: 'conn-local-1',
    ortRuntime: {
      state: 'missing',
      ready: false,
      loaded: false,
      source: 'missing',
      managedAssetId: null,
      detail: null,
    },
    localAsr: {
      modelId: 'whisper-base-int8',
      ready: false,
      assetsReady: false,
      ortReady: false,
      blockedReason: null,
      detail: null,
    },
    assets: [
      {
        id: QWEN3_0_6B_Q4KM_ASSET_ID,
        kind: 'llm_model',
        modality: 'llm',
        tier: 'fast',
        displayName: 'Qwen3 0.6B (Fast)',
        version: 'qwen3-0.6b-q4km-50968a44',
        license: 'Apache-2.0',
        expectedBytes: 396_705_472,
        installedBytes: 396_705_472,
        downloadedBytes: 396_705_472,
        state: 'installed',
        verified: true,
        error: null,
      },
      {
        id: QWEN3_1_7B_Q4KM_ASSET_ID,
        kind: 'llm_model',
        modality: 'llm',
        tier: 'balanced',
        displayName: 'Qwen3 1.7B (Balanced)',
        version: 'qwen3-1.7b-q4km-d7f544ee',
        license: '',
        expectedBytes: 1_107_409_472,
        installedBytes: 0,
        downloadedBytes: 553_704_736,
        state: 'downloading',
        verified: false,
        error: null,
      },
    ],
  });

  assert.equal(views.length, 2);
  assert.equal(views[0].id, QWEN3_0_6B_Q4KM_ASSET_ID);
  assert.equal(views[0].tierKey, 'fast');
  assert.equal(views[0].license, 'Apache-2.0');
  assert.equal(views[0].state, 'installed');
  assert.equal(views[0].progressPercent, 100);
  assert.equal(views[1].id, QWEN3_1_7B_Q4KM_ASSET_ID);
  assert.equal(views[1].tierKey, 'balanced');
  assert.equal(views[1].license, null);
  assert.equal(views[1].state, 'downloading');
  assert.equal(views[1].progressPercent, 50);
});

test('acceleration resolution, byte formatting, and dictation polish matching work cleanly', () => {
  assert.equal(resolveLocalLlmAcceleration(null), null);
  assert.deepEqual(extractBuiltinLocalModelViews(null), []);
  // Must not fall back to qwen3Acceleration when localLlmAcceleration is absent.
  assert.equal(
    resolveLocalLlmAcceleration({
      assetsDir: null,
      totalDiskBytes: 0,
      installedBytes: 0,
      stagingBytes: 0,
      qwen3Acceleration: 'metal',
      ortRuntime: {
        state: 'missing',
        ready: false,
        loaded: false,
        source: 'missing',
        managedAssetId: null,
        detail: null,
      },
      localAsr: {
        modelId: 'whisper-base-int8',
        ready: false,
        assetsReady: false,
        ortReady: false,
        blockedReason: null,
        detail: null,
      },
      assets: [],
    }),
    'cpu',
  );
  assert.equal(formatAccelerationLabelKey('metal'), 'Metal GPU');
  assert.equal(formatAccelerationLabelKey('cpu'), 'CPU');
  assert.equal(formatModelBytes(396_705_472), '378 MB');
  assert.equal(formatModelBytes(1_107_409_472), '1.03 GB');

  assert.equal(
    isActiveBuiltinPolishModel(
      {
        enabled: true,
        connectionId: 'conn-local-1',
        modelId: QWEN3_0_6B_Q4KM_ASSET_ID,
        dictionaryTerms: [],
      },
      'conn-local-1',
      QWEN3_0_6B_Q4KM_ASSET_ID,
    ),
    true,
  );
  assert.equal(
    isActiveBuiltinPolishModel(
      {
        enabled: false,
        connectionId: 'conn-local-1',
        modelId: QWEN3_0_6B_Q4KM_ASSET_ID,
        dictionaryTerms: [],
      },
      'conn-local-1',
      QWEN3_0_6B_Q4KM_ASSET_ID,
    ),
    false,
  );
  assert.equal(
    isBuiltinLocalConnectionEntry({
      provider: { packageId: BUILTIN_LOCAL_PROVIDER_PACKAGE_ID, name: BUILTIN_LOCAL_PROVIDER_NAME },
    }),
    true,
  );
  assert.equal(
    isActiveBuiltinPolishModel(
      {
        enabled: true,
        connectionId: 'conn-external',
        modelId: QWEN3_0_6B_Q4KM_ASSET_ID,
        dictionaryTerms: [],
      },
      null,
      QWEN3_0_6B_Q4KM_ASSET_ID,
    ),
    false,
  );
  assert.equal(
    isBuiltinLocalConnectionEntry({
      provider: { packageId: 'maka.api', name: 'openai' },
    }),
    false,
  );
  assert.equal(
    isBuiltinLocalConnectionEntry({
      provider: { packageId: 'maka.api', name: BUILTIN_LOCAL_PROVIDER_NAME },
    }),
    false,
  );
  assert.equal(
    isBuiltinLocalConnectionEntry({
      provider: { packageId: BUILTIN_LOCAL_PROVIDER_PACKAGE_ID, name: 'other' },
    }),
    false,
  );
});
