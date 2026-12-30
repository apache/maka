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

import type {
  DictationPolishPolicy,
  VoiceAssetItemSummary,
  VoiceAssetsStatus,
} from './dictationSettingsCore';

export const BUILTIN_LOCAL_PROVIDER_PACKAGE_ID = 'maka.builtin-local';
export const BUILTIN_LOCAL_PROVIDER_NAME = 'builtin-local';
export const QWEN3_0_6B_Q4KM_ASSET_ID = 'qwen3-0.6b-q4km';
export const QWEN3_1_7B_Q4KM_ASSET_ID = 'qwen3-1.7b-q4km';

export type LocalLlmAcceleration = 'metal' | 'cpu';

export type CuratedBuiltinLocalModel = {
  id: string;
  displayName: string;
  tierKey: 'fast' | 'balanced';
  expectedBytes: number;
  license: string;
};

export const CURATED_BUILTIN_LOCAL_MODELS: readonly CuratedBuiltinLocalModel[] = [
  {
    id: QWEN3_0_6B_Q4KM_ASSET_ID,
    displayName: 'Qwen3 0.6B (Fast)',
    tierKey: 'fast',
    expectedBytes: 396_705_472,
    license: 'Apache-2.0',
  },
  {
    id: QWEN3_1_7B_Q4KM_ASSET_ID,
    displayName: 'Qwen3 1.7B (Balanced)',
    tierKey: 'balanced',
    expectedBytes: 1_107_409_472,
    license: 'Apache-2.0',
  },
];

export type BuiltinLocalModelView = {
  id: string;
  displayName: string;
  tierKey: 'fast' | 'balanced';
  license: string;
  state: VoiceAssetItemSummary['state'];
  expectedBytes: number;
  installedBytes: number;
  downloadedBytes: number;
  progressPercent: number;
  verified: boolean;
  error: string | null;
};

export function resolveLocalLlmAcceleration(
  status: VoiceAssetsStatus | null,
): LocalLlmAcceleration {
  if (status?.localLlmAcceleration === 'metal' || status?.localLlmAcceleration === 'cpu') {
    return status.localLlmAcceleration;
  }
  if (status?.qwen3Acceleration === 'metal') {
    return 'metal';
  }
  return 'cpu';
}

export function formatAccelerationLabelKey(
  acceleration: LocalLlmAcceleration,
): 'Metal GPU' | 'CPU' {
  return acceleration === 'metal' ? 'Metal GPU' : 'CPU';
}

export function formatModelBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 MB';
  const gib = 1024 * 1024 * 1024;
  const mib = 1024 * 1024;
  if (bytes >= gib) {
    return `${(bytes / gib).toFixed(2)} GB`;
  }
  return `${Math.max(1, Math.round(bytes / mib))} MB`;
}

export function extractBuiltinLocalModelViews(
  status: VoiceAssetsStatus | null,
): BuiltinLocalModelView[] {
  const byId = new Map<string, VoiceAssetItemSummary>();
  for (const item of status?.assets ?? []) {
    if (item.kind === 'llm_model' || item.modality === 'llm') {
      byId.set(item.id, item);
    }
  }

  return CURATED_BUILTIN_LOCAL_MODELS.map((curated) => {
    const live = byId.get(curated.id);
    if (!live) {
      return {
        id: curated.id,
        displayName: curated.displayName,
        tierKey: curated.tierKey,
        license: curated.license,
        state: 'not_installed',
        expectedBytes: curated.expectedBytes,
        installedBytes: 0,
        downloadedBytes: 0,
        progressPercent: 0,
        verified: false,
        error: null,
      };
    }
    const expected = live.expectedBytes > 0 ? live.expectedBytes : curated.expectedBytes;
    const downloaded = Math.max(0, Math.min(live.downloadedBytes, expected));
    const progressPercent =
      live.state === 'installed'
        ? 100
        : live.state === 'downloading' && expected > 0
          ? Math.max(0, Math.min(100, Math.round((downloaded / expected) * 100)))
          : 0;
    return {
      id: live.id,
      displayName: live.displayName || curated.displayName,
      tierKey: curated.tierKey,
      license: live.license || curated.license,
      state: live.state,
      expectedBytes: expected,
      installedBytes: live.installedBytes,
      downloadedBytes: downloaded,
      progressPercent,
      verified: live.verified,
      error: live.error ?? null,
    };
  });
}

export function isActiveBuiltinPolishModel(
  policy: DictationPolishPolicy | null | undefined,
  builtinConnectionId: string | null | undefined,
  modelId: string,
): boolean {
  if (!policy?.enabled || policy.modelId !== modelId) return false;
  if (!policy.connectionId) return false;
  if (builtinConnectionId) {
    return policy.connectionId === builtinConnectionId;
  }
  return true;
}

export function isBuiltinLocalConnectionEntry(entry: {
  provider: { packageId?: string; name?: string };
}): boolean {
  return (
    entry.provider.packageId === BUILTIN_LOCAL_PROVIDER_PACKAGE_ID ||
    entry.provider.name === BUILTIN_LOCAL_PROVIDER_NAME
  );
}
