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
  isModelSuitableForDictationPolish,
  pickRecommendedInstalledBuiltinModel,
  QWEN3_0_6B_Q4KM_ASSET_ID,
  QWEN3_1_7B_Q4KM_ASSET_ID,
  QWEN3_4B_Q4KM_ASSET_ID,
  resolveBuiltinLocalPolishNoticeKind,
  resolveLocalDictationPolishAction,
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
      {
        id: QWEN3_4B_Q4KM_ASSET_ID,
        kind: 'llm_model',
        modality: 'llm',
        tier: 'quality',
        displayName: 'Qwen3 4B (Quality)',
        version: 'qwen3-4b-q4km-22c9fc8a',
        license: 'Apache-2.0',
        expectedBytes: 2_497_281_312,
        installedBytes: 0,
        downloadedBytes: 0,
        state: 'not_installed',
        verified: false,
        error: null,
      },
    ],
  });

  assert.equal(views.length, 3);
  assert.equal(views[2].id, QWEN3_4B_Q4KM_ASSET_ID);
  assert.equal(views[2].tierKey, 'quality');
  assert.equal('license' in views[2], false);
  assert.equal(views[2].state, 'not_installed');
  assert.equal(views[2].progressPercent, 0);
  assert.equal(views[0].id, QWEN3_0_6B_Q4KM_ASSET_ID);
  assert.equal(views[0].tierKey, 'fast');
  assert.equal('license' in views[0], false);
  assert.equal(views[0].state, 'installed');
  assert.equal(views[0].progressPercent, 100);
  assert.equal(views[1].id, QWEN3_1_7B_Q4KM_ASSET_ID);
  assert.equal(views[1].tierKey, 'balanced');
  assert.equal('license' in views[1], false);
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
      provider: {
        packageId: BUILTIN_LOCAL_PROVIDER_PACKAGE_ID,
        name: BUILTIN_LOCAL_PROVIDER_NAME,
      },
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

test('pickRecommendedInstalledBuiltinModel and resolveLocalDictationPolishAction close local privacy loop', () => {
  const baseStatus = {
    assetsDir: '/tmp/voice-assets',
    totalDiskBytes: 0,
    installedBytes: 0,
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
        version: 'v1',
        license: 'Apache-2.0',
        expectedBytes: 396_705_472,
        installedBytes: 0,
        downloadedBytes: 0,
        state: 'not_installed',
        verified: false,
        error: null,
      },
      {
        id: QWEN3_1_7B_Q4KM_ASSET_ID,
        kind: 'llm_model',
        modality: 'llm',
        tier: 'balanced',
        displayName: 'Qwen3 1.7B (Balanced)',
        version: 'v1',
        license: 'Apache-2.0',
        expectedBytes: 1_107_409_472,
        installedBytes: 1_107_409_472,
        downloadedBytes: 1_107_409_472,
        state: 'installed',
        verified: true,
        error: null,
      },
      {
        id: QWEN3_4B_Q4KM_ASSET_ID,
        kind: 'llm_model',
        modality: 'llm',
        tier: 'quality',
        displayName: 'Qwen3 4B (Quality)',
        version: 'v1',
        license: 'Apache-2.0',
        expectedBytes: 2_497_281_312,
        installedBytes: 2_497_281_312,
        downloadedBytes: 2_497_281_312,
        state: 'installed',
        verified: true,
        error: null,
      },
    ],
  };

  // Prefers balanced over quality when fast is not installed.
  const picked = pickRecommendedInstalledBuiltinModel(baseStatus);
  assert.deepEqual(picked && { connectionId: picked.connectionId, id: picked.model.id }, {
    connectionId: 'conn-local-1',
    id: QWEN3_1_7B_Q4KM_ASSET_ID,
  });

  // Cloud polish target while in local dictation mode offers one-click switch to installed built-in model.
  assert.deepEqual(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: {
        connectionId: 'conn-openai',
        connectionName: 'OpenAI',
        providerName: 'openai',
        modelId: 'gpt-4.1-mini',
        isLoopback: false,
        isBuiltinLocal: false,
      },
      voiceAssetsStatus: baseStatus,
    }),
    {
      kind: 'use_installed',
      connectionId: 'conn-local-1',
      modelId: QWEN3_1_7B_Q4KM_ASSET_ID,
      displayName: 'Qwen3 1.7B (Balanced)',
    },
  );

  // Already using built-in local or loopback Ollama -> no extra CTA.
  assert.equal(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: {
        connectionId: 'conn-local-1',
        connectionName: 'Built-in Local',
        providerName: 'builtin-local',
        modelId: QWEN3_1_7B_Q4KM_ASSET_ID,
        isLoopback: true,
        isBuiltinLocal: true,
      },
      voiceAssetsStatus: baseStatus,
    }),
    null,
  );
  assert.equal(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: {
        connectionId: 'conn-ollama',
        connectionName: 'Ollama',
        providerName: 'ollama',
        modelId: 'qwen3:1.7b',
        isLoopback: true,
        isBuiltinLocal: false,
      },
      voiceAssetsStatus: baseStatus,
    }),
    null,
  );

  // When no local LLM is installed yet -> offers Download local model link.
  assert.deepEqual(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: null,
      voiceAssetsStatus: {
        ...baseStatus,
        builtinLocalConnectionId: null,
        assets: baseStatus.assets.map((a) => ({
          ...a,
          state: 'not_installed',
          installedBytes: 0,
        })),
      },
    }),
    { kind: 'download_local' },
  );

  // When a built-in LLM is already installed on disk but builtinLocalConnectionId has not
  // synced yet, stay quiet instead of misleadingly offering "Download local model".
  assert.equal(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: {
        connectionId: 'conn-openai',
        connectionName: 'OpenAI',
        providerName: 'openai',
        modelId: 'gpt-4.1-mini',
        isLoopback: false,
        isBuiltinLocal: false,
      },
      voiceAssetsStatus: {
        ...baseStatus,
        builtinLocalConnectionId: null,
      },
    }),
    null,
  );

  // CPU-only hardware suitability: only fast tier (0.6B) is recommended for dictation polish;
  // installing 4B or 1.7B alone on CPU must NOT steer dictation polish to timeout-prone tiers,
  // and instead prompts downloading a fast local model while keeping 4B usable for chat.
  assert.equal(isModelSuitableForDictationPolish('fast', 'metal'), true);
  assert.equal(isModelSuitableForDictationPolish('balanced', 'metal'), true);
  assert.equal(isModelSuitableForDictationPolish('quality', 'metal'), true);
  assert.equal(isModelSuitableForDictationPolish('fast', 'cpu'), true);
  assert.equal(isModelSuitableForDictationPolish('balanced', 'cpu'), false);
  assert.equal(isModelSuitableForDictationPolish('quality', 'cpu'), false);
  assert.equal(isModelSuitableForDictationPolish('fast', null), false);

  const cpuOnlyWith4bAnd17b = {
    ...baseStatus,
    localLlmAcceleration: 'cpu',
  };
  assert.equal(pickRecommendedInstalledBuiltinModel(cpuOnlyWith4bAnd17b), null);
  assert.deepEqual(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: {
        connectionId: 'conn-openai',
        connectionName: 'OpenAI',
        providerName: 'openai',
        modelId: 'gpt-4.1-mini',
        isLoopback: false,
        isBuiltinLocal: false,
      },
      voiceAssetsStatus: cpuOnlyWith4bAnd17b,
    }),
    { kind: 'download_local' },
  );

  // CPU-only with 0.6B Fast installed recommends 0.6B Fast immediately.
  const cpuWithFastInstalled = {
    ...cpuOnlyWith4bAnd17b,
    assets: baseStatus.assets.map((a) =>
      a.id === QWEN3_0_6B_Q4KM_ASSET_ID
        ? { ...a, state: 'installed', installedBytes: a.expectedBytes, verified: true }
        : a,
    ),
  };
  assert.deepEqual(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: {
        connectionId: 'conn-openai',
        connectionName: 'OpenAI',
        providerName: 'openai',
        modelId: 'gpt-4.1-mini',
        isLoopback: false,
        isBuiltinLocal: false,
      },
      voiceAssetsStatus: cpuWithFastInstalled,
    }),
    {
      kind: 'use_installed',
      connectionId: 'conn-local-1',
      modelId: QWEN3_0_6B_Q4KM_ASSET_ID,
      displayName: 'Qwen3 0.6B (Fast)',
    },
  );

  // Following default when the active built-in local target is 4B on CPU-only must NOT
  // short-circuit on isBuiltinLocal/isLoopback: offer switching to installed 0.6B Fast,
  // or downloading 0.6B Fast when only 4B is installed; explicit 4B selection stays respected.
  const builtin4bTarget = {
    connectionId: 'conn-local-1',
    connectionName: 'Built-in Local',
    providerName: 'builtin-local',
    modelId: QWEN3_4B_Q4KM_ASSET_ID,
    isLoopback: true,
    isBuiltinLocal: true,
  };
  assert.deepEqual(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: builtin4bTarget,
      voiceAssetsStatus: cpuWithFastInstalled,
      isFollowingDefault: true,
    }),
    {
      kind: 'use_installed',
      connectionId: 'conn-local-1',
      modelId: QWEN3_0_6B_Q4KM_ASSET_ID,
      displayName: 'Qwen3 0.6B (Fast)',
    },
  );
  const cpuDefault4bMissingFastAction = resolveLocalDictationPolishAction({
    isLocalMode: true,
    polishEnabled: true,
    polishTarget: builtin4bTarget,
    voiceAssetsStatus: cpuOnlyWith4bAnd17b,
    isFollowingDefault: true,
  });
  assert.deepEqual(cpuDefault4bMissingFastAction, { kind: 'download_local' });
  assert.equal(
    resolveBuiltinLocalPolishNoticeKind(cpuDefault4bMissingFastAction),
    'skipped_raw_fallback',
  );
  assert.equal(
    resolveBuiltinLocalPolishNoticeKind({
      kind: 'use_installed',
      connectionId: 'conn-local-1',
      modelId: QWEN3_0_6B_Q4KM_ASSET_ID,
      displayName: 'Qwen3 0.6B (Fast)',
    }),
    'running_locally',
  );
  assert.equal(resolveBuiltinLocalPolishNoticeKind(null), 'running_locally');
  assert.equal(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: builtin4bTarget,
      voiceAssetsStatus: cpuOnlyWith4bAnd17b,
      isFollowingDefault: false,
    }),
    null,
  );
  // Metal GPU following default 4B is already suitable -> no extra CTA.
  assert.equal(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: builtin4bTarget,
      voiceAssetsStatus: baseStatus,
      isFollowingDefault: true,
    }),
    null,
  );
  // CPU-only following default 0.6B Fast is already suitable -> no extra CTA.
  assert.equal(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: {
        ...builtin4bTarget,
        modelId: QWEN3_0_6B_Q4KM_ASSET_ID,
      },
      voiceAssetsStatus: cpuWithFastInstalled,
      isFollowingDefault: true,
    }),
    null,
  );

  // Before status loads (null) or when outside local mode / polish off -> null (no flash).
  assert.equal(
    resolveLocalDictationPolishAction({
      isLocalMode: true,
      polishEnabled: true,
      polishTarget: null,
      voiceAssetsStatus: null,
    }),
    null,
  );
  assert.equal(
    resolveLocalDictationPolishAction({
      isLocalMode: false,
      polishEnabled: true,
      polishTarget: null,
      voiceAssetsStatus: baseStatus,
    }),
    null,
  );
});
