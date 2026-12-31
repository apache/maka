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

export type BuiltinLocalModelView = {
  id: string;
  displayName: string;
  tierKey: 'fast' | 'balanced' | null;
  license: string | null;
  state: VoiceAssetItemSummary['state'];
  expectedBytes: number;
  installedBytes: number;
  downloadedBytes: number;
  progressPercent: number;
  verified: boolean;
  error: string | null;
};

/**
 * Resolve reported local LLM hardware acceleration from backend status.
 * Returns `null` while initial status has not resolved so the UI never flashes a fake CPU badge.
 */
export function resolveLocalLlmAcceleration(
  status: VoiceAssetsStatus | null,
): LocalLlmAcceleration | null {
  if (!status) return null;
  return status.localLlmAcceleration === 'metal' ? 'metal' : 'cpu';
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

function resolveTierKey(asset: VoiceAssetItemSummary): 'fast' | 'balanced' | null {
  if (asset.tier === 'fast' || asset.tier === 'balanced') {
    return asset.tier;
  }
  return null;
}

/**
 * Project built-in local LLM models directly from backend `voiceAssetsStatus.assets`
 * (single source of truth; no duplicated catalog, tier guessing, or default license
 * fabrication in frontend code). Returns an empty array while `status` is `null`.
 */
export function extractBuiltinLocalModelViews(
  status: VoiceAssetsStatus | null,
): BuiltinLocalModelView[] {
  if (!status) return [];
  const views: BuiltinLocalModelView[] = [];
  for (const live of status.assets) {
    if (live.kind !== 'llm_model' && live.modality !== 'llm') continue;
    const expected = Math.max(0, live.expectedBytes);
    const downloaded = Math.max(
      0,
      Math.min(live.downloadedBytes, expected || live.downloadedBytes),
    );
    const progressPercent =
      live.state === 'installed'
        ? 100
        : live.state === 'downloading' && expected > 0
          ? Math.max(0, Math.min(100, Math.round((downloaded / expected) * 100)))
          : 0;
    const license =
      typeof live.license === 'string' && live.license.trim() ? live.license.trim() : null;
    views.push({
      id: live.id,
      displayName: live.displayName || live.id,
      tierKey: resolveTierKey(live),
      license,
      state: live.state,
      expectedBytes: expected,
      installedBytes: live.installedBytes,
      downloadedBytes: downloaded,
      progressPercent,
      verified: live.verified,
      error: live.error ?? null,
    });
  }
  return views;
}

export function isActiveBuiltinPolishModel(
  policy: DictationPolishPolicy | null | undefined,
  builtinConnectionId: string | null | undefined,
  modelId: string,
): boolean {
  if (!policy?.enabled || policy.modelId !== modelId) return false;
  if (!builtinConnectionId || !policy.connectionId) return false;
  return policy.connectionId === builtinConnectionId;
}

export function isBuiltinLocalConnectionEntry(entry: {
  provider: { packageId?: string; name?: string };
}): boolean {
  return (
    entry.provider.packageId === BUILTIN_LOCAL_PROVIDER_PACKAGE_ID &&
    entry.provider.name === BUILTIN_LOCAL_PROVIDER_NAME
  );
}
