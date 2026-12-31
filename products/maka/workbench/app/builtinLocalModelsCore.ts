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
  DictationStatus,
  VoiceAssetItemSummary,
  VoiceAssetsStatus,
} from './dictationSettingsCore';

export const BUILTIN_LOCAL_PROVIDER_PACKAGE_ID = 'maka.builtin-local';
export const BUILTIN_LOCAL_PROVIDER_NAME = 'builtin-local';
export const BUILTIN_LOCAL_MODELS_ANCHOR_ID = 'builtin-local-models';
export const QWEN3_0_6B_Q4KM_ASSET_ID = 'qwen3-0.6b-q4km';
export const QWEN3_1_7B_Q4KM_ASSET_ID = 'qwen3-1.7b-q4km';
export const QWEN3_4B_Q4KM_ASSET_ID = 'qwen3-4b-q4km';

export type LocalLlmAcceleration = 'metal' | 'cpu';

export type BuiltinLocalModelTier = 'fast' | 'balanced' | 'quality';

export type BuiltinLocalModelView = {
  id: string;
  displayName: string;
  tierKey: BuiltinLocalModelTier | null;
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

function resolveTierKey(asset: VoiceAssetItemSummary): BuiltinLocalModelTier | null {
  if (asset.tier === 'fast' || asset.tier === 'balanced' || asset.tier === 'quality') {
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

export type LocalDictationPolishAction =
  | {
      kind: 'use_installed';
      connectionId: string;
      modelId: string;
      displayName: string;
    }
  | {
      kind: 'download_local';
    };

export type BuiltinLocalPolishNoticeKind = 'running_locally' | 'skipped_raw_fallback';

/**
 * Determine whether an active built-in local polish target will polish locally
 * or fall back to keeping raw transcripts as-is (e.g., CPU-only follow-default
 * on an unsuitable tier like 4B when no fast tier is installed).
 */
export function resolveBuiltinLocalPolishNoticeKind(
  localAction: LocalDictationPolishAction | null,
): BuiltinLocalPolishNoticeKind {
  return localAction?.kind === 'download_local' ? 'skipped_raw_fallback' : 'running_locally';
}

/**
 * Whether a built-in local LLM tier can reliably finish on-device dictation
 * polishing within the 12s local timeout on the detected hardware backend.
 *
 * - Metal GPU: all curated tiers (fast / balanced / quality) finish in ~0.3-2.0s.
 * - CPU-only: only the `fast` tier (0.6B) stays comfortably inside the 12s budget
 *   with custom dictionary prompts; larger tiers remain available for regular chats
 *   and offline Q&A without steering dictation polish into timeouts.
 */
function inferBuiltinLocalModelTier(modelId: string): BuiltinLocalModelTier | null {
  if (modelId === QWEN3_0_6B_Q4KM_ASSET_ID) return 'fast';
  if (modelId === QWEN3_1_7B_Q4KM_ASSET_ID) return 'balanced';
  if (modelId === QWEN3_4B_Q4KM_ASSET_ID) return 'quality';
  return null;
}

export function isModelSuitableForDictationPolish(
  tierKey: BuiltinLocalModelTier | null,
  acceleration: LocalLlmAcceleration | null,
): boolean {
  if (acceleration === 'metal') {
    return tierKey === 'fast' || tierKey === 'balanced' || tierKey === 'quality';
  }
  if (acceleration === 'cpu') {
    return tierKey === 'fast';
  }
  return false;
}

/**
 * Pick the recommended installed built-in local LLM for low-latency offline
 * dictation polishing (respecting hardware acceleration suitability and
 * preferring fast -> balanced -> quality).
 */
export function pickRecommendedInstalledBuiltinModel(
  status: VoiceAssetsStatus | null,
): { connectionId: string; model: BuiltinLocalModelView } | null {
  const connectionId = status?.builtinLocalConnectionId?.trim() ?? '';
  if (!connectionId) return null;
  const acceleration = resolveLocalLlmAcceleration(status);
  const installed = extractBuiltinLocalModelViews(status).filter(
    (item) =>
      item.state === 'installed' && isModelSuitableForDictationPolish(item.tierKey, acceleration),
  );
  if (installed.length === 0) return null;
  const preferredOrder: BuiltinLocalModelTier[] = ['fast', 'balanced', 'quality'];
  for (const tier of preferredOrder) {
    const match = installed.find((item) => item.tierKey === tier);
    if (match) return { connectionId, model: match };
  }
  return { connectionId, model: installed[0]! };
}

/**
 * Determine whether the Dictation Post-processing callout should offer a direct
 * action to close the on-device privacy loop (either one-click switch to an
 * already-installed suitable built-in local model or a direct link to download one).
 */
export function resolveLocalDictationPolishAction(input: {
  isLocalMode: boolean;
  polishEnabled: boolean;
  polishTarget: DictationStatus['polishTarget'] | null;
  voiceAssetsStatus: VoiceAssetsStatus | null;
  isFollowingDefault?: boolean;
}): LocalDictationPolishAction | null {
  if (!input.isLocalMode || !input.polishEnabled) return null;
  if (input.polishTarget?.isBuiltinLocal) {
    if (!input.isFollowingDefault) {
      return null;
    }
    const acceleration = resolveLocalLlmAcceleration(input.voiceAssetsStatus);
    if (!acceleration) {
      return null;
    }
    const targetView = extractBuiltinLocalModelViews(input.voiceAssetsStatus).find(
      (item) => item.id === input.polishTarget?.modelId,
    );
    const targetTier =
      targetView?.tierKey ?? inferBuiltinLocalModelTier(input.polishTarget.modelId);
    if (targetTier === null || isModelSuitableForDictationPolish(targetTier, acceleration)) {
      return null;
    }
    // Following default on an unsuitable built-in local tier (e.g., 4B on CPU-only):
    // fall through so the notice offers switching to an installed fast tier or downloading one.
  } else if (input.polishTarget?.isLoopback) {
    return null;
  }
  const installed = pickRecommendedInstalledBuiltinModel(input.voiceAssetsStatus);
  if (installed) {
    return {
      kind: 'use_installed',
      connectionId: installed.connectionId,
      modelId: installed.model.id,
      displayName: installed.model.displayName,
    };
  }
  if (input.voiceAssetsStatus === null) {
    return null;
  }
  // If a polish-suitable built-in LLM is already installed on disk while the managed
  // connection ID has not finished syncing yet, stay quiet rather than prompting to
  // re-download. If only non-suitable tiers (e.g., 4B on CPU-only) are installed,
  // still offer downloading the fast tier for reliable offline dictation polishing.
  const acceleration = resolveLocalLlmAcceleration(input.voiceAssetsStatus);
  const hasSuitableInstalledBuiltinModel = extractBuiltinLocalModelViews(
    input.voiceAssetsStatus,
  ).some(
    (item) =>
      item.state === 'installed' && isModelSuitableForDictationPolish(item.tierKey, acceleration),
  );
  if (hasSuitableInstalledBuiltinModel) {
    return null;
  }
  return { kind: 'download_local' };
}
