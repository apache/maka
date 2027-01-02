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

import { mount, signal, Text, View } from 'nsh';
import { ConnectionSettings } from '../../app/ConnectionSettings';
import { createModelSettings } from '../../app/settings';
import {
  BUILTIN_LOCAL_PROVIDER_NAME,
  BUILTIN_LOCAL_PROVIDER_PACKAGE_ID,
  QWEN3_0_6B_Q4KM_ASSET_ID,
  QWEN3_1_7B_Q4KM_ASSET_ID,
  QWEN3_4B_Q4KM_ASSET_ID,
} from '../../app/builtinLocalModelsCore';
import { createVoiceAssetsController } from '../../app/dictationSettingsCore';
import { createSettingsOperations, settingsValue } from '../../app/settingsOperations';
import { FONT_SIZES, useResolvedTheme } from '@maka-agent/ui';
import type { Host } from '../../app/host';

function okReply(result: unknown) {
  return {
    reply: {
      kind: 'ok' as const,
      result,
    },
  };
}

function Fixture() {
  const installed = signal<Record<string, boolean>>({
    [QWEN3_0_6B_Q4KM_ASSET_ID]: true,
    [QWEN3_1_7B_Q4KM_ASSET_ID]: false,
    [QWEN3_4B_Q4KM_ASSET_ID]: false,
  });
  const polishModelId = signal<string | null>(QWEN3_0_6B_Q4KM_ASSET_ID);
  const polishEnabled = signal(true);

  const buildAssetsStatus = () => {
    const q06Installed = installed()[QWEN3_0_6B_Q4KM_ASSET_ID];
    const q17Installed = installed()[QWEN3_1_7B_Q4KM_ASSET_ID];
    const q4Installed = installed()[QWEN3_4B_Q4KM_ASSET_ID];
    const installedBytes =
      (q06Installed ? 396_705_472 : 0) +
      (q17Installed ? 1_107_409_472 : 0) +
      (q4Installed ? 2_497_281_312 : 0);
    return {
      assetsDir: '/Users/demo/Library/Application Support/Maka/voice-assets',
      totalDiskBytes: installedBytes,
      installedBytes,
      stagingBytes: 0,
      qwen3Acceleration: 'metal' as const,
      localLlmAcceleration: 'metal' as const,
      builtinLocalConnectionId:
        q06Installed || q17Installed || q4Installed ? 'conn-builtin-local' : null,
      ortRuntime: {
        state: 'loaded' as const,
        ready: true,
        loaded: true,
        source: 'asset' as const,
        managedAssetId: 'onnx-runtime',
        detail: null,
      },
      localAsr: {
        modelId: 'qwen3-asr-0.6b-q8',
        ready: true,
        assetsReady: true,
        ortReady: true,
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
          installedBytes: q06Installed ? 396_705_472 : 0,
          downloadedBytes: q06Installed ? 396_705_472 : 0,
          state: q06Installed ? ('installed' as const) : ('not_installed' as const),
          verified: q06Installed,
          error: null,
        },
        {
          id: QWEN3_1_7B_Q4KM_ASSET_ID,
          kind: 'llm_model',
          modality: 'llm',
          tier: 'balanced',
          displayName: 'Qwen3 1.7B (Balanced)',
          version: 'qwen3-1.7b-q4km-d7f544ee',
          license: 'Apache-2.0',
          expectedBytes: 1_107_409_472,
          installedBytes: q17Installed ? 1_107_409_472 : 0,
          downloadedBytes: q17Installed ? 1_107_409_472 : 0,
          state: q17Installed ? ('installed' as const) : ('not_installed' as const),
          verified: q17Installed,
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
          installedBytes: q4Installed ? 2_497_281_312 : 0,
          downloadedBytes: q4Installed ? 2_497_281_312 : 0,
          state: q4Installed ? ('installed' as const) : ('not_installed' as const),
          verified: q4Installed,
          error: null,
        },
      ],
    };
  };

  const host = {
    rootId: 'local',
    async pendingSettings() {
      return [];
    },
    async query(endpoint: string, method: string) {
      if (endpoint !== 'settings') return {};
      if (method === 'connections') {
        const q06 = installed()[QWEN3_0_6B_Q4KM_ASSET_ID];
        const q17 = installed()[QWEN3_1_7B_Q4KM_ASSET_ID];
        const localCount = (q06 ? 1 : 0) + (q17 ? 1 : 0);
        return {
          revision: 4,
          connections: [
            {
              basis: { connectionId: 'conn-openai', revision: 2 },
              slug: 'openai',
              name: 'OpenAI',
              provider: {
                scope: 'profile',
                packageId: 'maka.api',
                entryId: 'maka.api',
                name: 'openai',
              },
              enabled: true,
              enabledModelCount: 2,
              editable: true,
              usageLimits: false,
            },
            ...(localCount > 0
              ? [
                  {
                    basis: { connectionId: 'conn-builtin-local', revision: 1 },
                    slug: 'builtin-local',
                    name: 'Built-in Local',
                    provider: {
                      scope: 'profile',
                      packageId: BUILTIN_LOCAL_PROVIDER_PACKAGE_ID,
                      entryId: BUILTIN_LOCAL_PROVIDER_PACKAGE_ID,
                      name: BUILTIN_LOCAL_PROVIDER_NAME,
                    },
                    enabled: true,
                    enabledModelCount: localCount,
                    editable: false,
                    usageLimits: false,
                  },
                ]
              : []),
          ],
          next: null,
          defaultModel: null,
        };
      }
      if (method === 'models') {
        const choices = [
          {
            selection: { connectionId: 'conn-openai', modelId: 'gpt-4.1-mini' },
            label: 'GPT-4.1 Mini',
            connectionName: 'OpenAI',
            providerId: 'openai',
            thinkingLevels: [],
            canUseAsChatDefault: true,
            supportsVision: true,
          },
        ];
        if (installed()[QWEN3_0_6B_Q4KM_ASSET_ID]) {
          choices.push({
            selection: {
              connectionId: 'conn-builtin-local',
              modelId: QWEN3_0_6B_Q4KM_ASSET_ID,
            },
            label: 'Qwen3 0.6B (Fast)',
            connectionName: 'Built-in Local',
            providerId: BUILTIN_LOCAL_PROVIDER_NAME,
            thinkingLevels: [],
            canUseAsChatDefault: true,
            supportsVision: false,
          });
        }
        if (installed()[QWEN3_1_7B_Q4KM_ASSET_ID]) {
          choices.push({
            selection: {
              connectionId: 'conn-builtin-local',
              modelId: QWEN3_1_7B_Q4KM_ASSET_ID,
            },
            label: 'Qwen3 1.7B (Balanced)',
            connectionName: 'Built-in Local',
            providerId: BUILTIN_LOCAL_PROVIDER_NAME,
            thinkingLevels: [],
            canUseAsChatDefault: true,
            supportsVision: false,
          });
        }
        return {
          kind: 'ready',
          defaultModel: {
            kind: 'ready',
            choice: choices[choices.length > 1 ? 1 : 0],
          },
          choices,
          next: null,
        };
      }
      if (method === 'providers') {
        return { providers: [], next: null };
      }
      if (method === 'voiceAssetsStatus') {
        return buildAssetsStatus();
      }
      if (method === 'dictationStatus') {
        return {
          revision: 3,
          policy: {
            target: { kind: 'local_native', modelId: 'qwen3-asr-0.6b-q8' },
            allowLoopback: true,
            language: null,
            prompt: null,
            polish: {
              enabled: polishEnabled(),
              connectionId: polishModelId() ? 'conn-builtin-local' : null,
              modelId: polishModelId(),
              dictionaryTerms: ['Maka', 'Candle', 'Qwen3'],
            },
          },
          choices: [],
          resolved: null,
          localNative: {
            modelId: 'qwen3-asr-0.6b-q8',
            ready: true,
            assetsReady: true,
            ortReady: true,
            blockedReason: null,
            detail: null,
          },
          polishTarget: polishModelId()
            ? {
                connectionId: 'conn-builtin-local',
                connectionName: 'Built-in Local',
                providerName: BUILTIN_LOCAL_PROVIDER_NAME,
                modelId: polishModelId()!,
                isLoopback: true,
                isBuiltinLocal: true,
                endpointHost: 'local',
              }
            : null,
        };
      }
      return {};
    },
    async beginSetting(endpoint: string, method: string, input: Record<string, unknown>) {
      return {
        operationId: 'op-' + method,
        async next() {
          if (endpoint === 'settings' && method === 'voiceAssetInstall') {
            const id = String(input.assetId ?? '');
            installed.set({ ...installed(), [id]: true });
            return {
              kind: 'finished' as const,
              reply: okReply({
                assetId: id,
                status: 'installed',
                freedBytes: 0,
                message: null,
              }).reply,
              cleanupError: null,
            };
          }
          if (endpoint === 'settings' && method === 'voiceAssetRemove') {
            const id = String(input.assetId ?? '');
            installed.set({ ...installed(), [id]: false });
            if (polishModelId() === id) polishModelId.set(null);
            return {
              kind: 'finished' as const,
              reply: okReply({
                assetId: id,
                status: 'removed',
                freedBytes: 396_705_472,
                message: null,
              }).reply,
              cleanupError: null,
            };
          }
          return {
            kind: 'finished' as const,
            reply: okReply({}).reply,
            cleanupError: null,
          };
        },
        cancel() {},
      };
    },
    async settingsMutation() {
      return okReply({});
    },
  } as unknown as Host;

  const operations = createSettingsOperations(host);
  operations.pendingKnown.set(true);
  const owner = createModelSettings(host, operations, () => true);
  const voiceAssets = createVoiceAssetsController({
    host: host as unknown as Parameters<typeof createVoiceAssetsController>[0]['host'],
    signal,
    operations,
    extractMutationValue: settingsValue,
  });

  owner.activate();

  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        backgroundColor: useResolvedTheme().colors.background,
        paddingTop: 14,
      }}
    >
      <View style={{ paddingHorizontal: 22, paddingBottom: 10 }}>
        <Text
          style={{
            fontSize: FONT_SIZES.title,
            fontWeight: '600',
            color: useResolvedTheme().colors.text,
          }}
        >
          Models & Connections
        </Text>
      </View>
      <ConnectionSettings
        owner={owner}
        operations={operations}
        voiceAssets={voiceAssets}
        polishPolicy={() => ({
          enabled: polishEnabled(),
          connectionId: polishModelId() ? 'conn-builtin-local' : null,
          modelId: polishModelId(),
          dictionaryTerms: ['Maka', 'Candle', 'Qwen3'],
        })}
        onSelectDictationPolish={async (_connectionId, modelId) => {
          polishModelId.set(modelId);
          polishEnabled.set(true);
        }}
      />
    </View>
  );
}

mount(() => <Fixture />);
