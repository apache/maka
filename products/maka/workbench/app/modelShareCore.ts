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

import type { Host, Input } from './host';
import { settingsValue } from './settingsReply.ts';
import { ActionPending, UiError } from './text-value.ts';

export type ModelShareScopeMode = 'none' | 'all' | 'selected';
export type ModelShareStatus = 'pending' | 'active' | 'revoked' | 'expired' | 'exhausted';
export type ModelShareSourceStatus = ModelShareStatus;
export type ModelShareConnectionStatus =
  | 'connecting'
  | 'online'
  | 'offline'
  | 'routeExpired'
  | 'revoked'
  | 'expired';

export interface ScopedModelRef {
  connectionId: string;
  modelId: string;
}

export type ModelShareScope =
  | { mode: 'none' }
  | { mode: 'all' }
  | { mode: 'selected'; connectionIds?: string[]; models?: ScopedModelRef[] };

export type ExternalAgentShareScope =
  | { mode: 'none' }
  | { mode: 'all' }
  | { mode: 'selected'; runtimes?: string[] };

export interface ShareScope {
  models: ModelShareScope;
  externalAgents: ExternalAgentShareScope;
}

export interface ModelShareScopeSummary {
  modelsMode: ModelShareScopeMode;
  connectionCount: number;
  modelCount: number;
  externalMode: ModelShareScopeMode;
  externalCount: number;
}

export interface ShareUsage {
  tokenLimit?: number | null;
  tokensUsed: number;
}

export interface ModelShareSummary extends ShareUsage {
  shareId: string;
  status: ModelShareStatus;
  scope: ShareScope;
  scopeSummary: ModelShareScopeSummary;
  note: string;
  inviteExpiresAtMs: number;
  grantExpiresAtMs?: number | null;
  createdAtMs: number;
  updatedAtMs: number;
  redeemedAtMs?: number | null;
  consumerPeerId?: string | null;
  consumerName: string;
  lastSeenAtMs?: number | null;
  revokedAtMs?: number | null;
  connected: boolean;
}

export interface ModelShareSourceSummary extends ShareUsage {
  sourceId: string;
  shareId: string;
  providerRootId: string;
  providerPeerId: string;
  providerName: string;
  note: string;
  state: ModelShareSourceStatus;
  connectionStatus: ModelShareConnectionStatus;
  needsReconnectTicket: boolean;
  alsoInSameServer: boolean;
  scopeSummary: ModelShareScopeSummary;
  expiresAtMs?: number | null;
  createdAtMs: number;
  updatedAtMs: number;
  lastConnectedAtMs?: number | null;
}

export interface ModelSharesSnapshot {
  shares: ModelShareSummary[];
  sources: ModelShareSourceSummary[];
}

export interface ModelShareUriDelivery {
  shareId: string;
  uri: string;
  inviteExpiresAtMs: number;
  directOnly: boolean;
}

export interface ModelSharePreview extends ShareUsage {
  shareId: string;
  providerName: string;
  providerRootId: string;
  providerPeerId: string;
  note?: string | null;
  scopeSummary: ModelShareScopeSummary;
  inviteExpiresAtMs: number;
  grantExpiresAtMs?: number | null;
  expired: boolean;
  isSelf: boolean;
  existingSourceId?: string | null;
  alsoInSameServer: boolean;
}

export type ExpiryPreset = 'never' | '24h' | '7d' | '30d' | 'keep';

export const tokenPresets = ['10M', '100M', '500M', '1B'] as const;
export type TokenPreset = 'unlimited' | (typeof tokenPresets)[number] | 'custom' | 'keep';

export interface ShareDraft {
  mode: 'create' | 'edit';
  shareId: string | null;
  modelsMode: ModelShareScopeMode;
  selectedConnectionIds: string[];
  selectedModels: ScopedModelRef[];
  externalMode: ModelShareScopeMode;
  selectedRuntimes: string[];
  note: string;
  expiryPreset: ExpiryPreset;
  existingGrantExpiresAtMs: number | null;
  tokenPreset: TokenPreset;
  customTokens: string;
  existingTokenLimit: number | null;
}

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;
const MODEL_SHARE_URI_PREFIX = 'maka://model/';

export function createShareDraft(
  initialConnectionId?: string | null,
  hasConnections = true,
): ShareDraft {
  if (initialConnectionId) {
    return {
      mode: 'create',
      shareId: null,
      modelsMode: 'selected',
      selectedConnectionIds: [initialConnectionId],
      selectedModels: [],
      externalMode: 'none',
      selectedRuntimes: [],
      note: '',
      expiryPreset: 'never',
      existingGrantExpiresAtMs: null,
      tokenPreset: 'unlimited',
      customTokens: '',
      existingTokenLimit: null,
    };
  }
  return {
    mode: 'create',
    shareId: null,
    modelsMode: hasConnections ? 'all' : 'none',
    selectedConnectionIds: [],
    selectedModels: [],
    externalMode: 'none',
    selectedRuntimes: [],
    note: '',
    expiryPreset: 'never',
    existingGrantExpiresAtMs: null,
    tokenPreset: 'unlimited',
    customTokens: '',
    existingTokenLimit: null,
  };
}

export function editShareDraft(share: ModelShareSummary): ShareDraft {
  const modelsMode = share.scope.models.mode;
  const selectedConnectionIds =
    share.scope.models.mode === 'selected' ? [...(share.scope.models.connectionIds ?? [])] : [];
  const selectedModels =
    share.scope.models.mode === 'selected'
      ? (share.scope.models.models ?? []).map((item) => ({
          connectionId: item.connectionId,
          modelId: item.modelId,
        }))
      : [];
  const externalMode = share.scope.externalAgents.mode;
  const selectedRuntimes =
    share.scope.externalAgents.mode === 'selected'
      ? [...(share.scope.externalAgents.runtimes ?? [])]
      : [];
  const existingGrantExpiresAtMs =
    typeof share.grantExpiresAtMs === 'number' ? share.grantExpiresAtMs : null;
  return {
    mode: 'edit',
    shareId: share.shareId,
    modelsMode,
    selectedConnectionIds,
    selectedModels,
    externalMode,
    selectedRuntimes,
    note: share.note ?? '',
    expiryPreset: existingGrantExpiresAtMs === null ? 'never' : 'keep',
    existingGrantExpiresAtMs,
    tokenPreset: share.tokenLimit == null ? 'unlimited' : 'keep',
    customTokens: share.tokenLimit?.toString() ?? '',
    existingTokenLimit: share.tokenLimit ?? null,
  };
}

export function toggleConnectionSelection(draft: ShareDraft, connectionId: string): ShareDraft {
  const hasConnection = draft.selectedConnectionIds.includes(connectionId);
  const selectedConnectionIds = hasConnection
    ? draft.selectedConnectionIds.filter((id) => id !== connectionId)
    : [...draft.selectedConnectionIds, connectionId];
  const selectedModels = draft.selectedModels.filter((m) => m.connectionId !== connectionId);
  return {
    ...draft,
    modelsMode: 'selected',
    selectedConnectionIds,
    selectedModels,
  };
}

export function toggleModelSelection(
  draft: ShareDraft,
  connectionId: string,
  modelId: string,
  allModelIdsInConnection: readonly string[],
): ShareDraft {
  if (draft.selectedConnectionIds.includes(connectionId)) {
    const remainingConnectionIds = draft.selectedConnectionIds.filter((id) => id !== connectionId);
    const expandedModels = allModelIdsInConnection
      .filter((id) => id !== modelId)
      .map((id) => ({ connectionId, modelId: id }));
    const otherModels = draft.selectedModels.filter((m) => m.connectionId !== connectionId);
    return {
      ...draft,
      modelsMode: 'selected',
      selectedConnectionIds: remainingConnectionIds,
      selectedModels: [...otherModels, ...expandedModels],
    };
  }
  const exists = draft.selectedModels.some(
    (m) => m.connectionId === connectionId && m.modelId === modelId,
  );
  const selectedModels = exists
    ? draft.selectedModels.filter(
        (m) => !(m.connectionId === connectionId && m.modelId === modelId),
      )
    : [...draft.selectedModels, { connectionId, modelId }];
  return {
    ...draft,
    modelsMode: 'selected',
    selectedModels,
  };
}

export function toggleRuntimeSelection(draft: ShareDraft, runtimeId: string): ShareDraft {
  const exists = draft.selectedRuntimes.includes(runtimeId);
  const selectedRuntimes = exists
    ? draft.selectedRuntimes.filter((id) => id !== runtimeId)
    : [...draft.selectedRuntimes, runtimeId];
  return {
    ...draft,
    externalMode: 'selected',
    selectedRuntimes,
  };
}

export function buildShareScope(draft: ShareDraft): ShareScope {
  let models: ModelShareScope;
  if (draft.modelsMode === 'all') {
    models = { mode: 'all' };
  } else if (draft.modelsMode === 'selected') {
    const connectionIds = [
      ...new Set(draft.selectedConnectionIds.filter((id) => id.length > 0)),
    ].sort();
    const connSet = new Set(connectionIds);
    const seen = new Set<string>();
    const modelRefs: ScopedModelRef[] = [];
    for (const ref of draft.selectedModels) {
      if (!ref.connectionId || !ref.modelId || connSet.has(ref.connectionId)) continue;
      const key = ref.connectionId + '\0' + ref.modelId;
      if (seen.has(key)) continue;
      seen.add(key);
      modelRefs.push({ connectionId: ref.connectionId, modelId: ref.modelId });
    }
    modelRefs.sort((a, b) =>
      a.connectionId === b.connectionId
        ? a.modelId.localeCompare(b.modelId)
        : a.connectionId.localeCompare(b.connectionId),
    );
    models =
      connectionIds.length === 0 && modelRefs.length === 0
        ? { mode: 'none' }
        : { mode: 'selected', connectionIds, models: modelRefs };
  } else {
    models = { mode: 'none' };
  }

  let externalAgents: ExternalAgentShareScope;
  if (draft.externalMode === 'all') {
    externalAgents = { mode: 'all' };
  } else if (draft.externalMode === 'selected') {
    const runtimes = [...new Set(draft.selectedRuntimes.filter((id) => id.length > 0))].sort();
    externalAgents = runtimes.length === 0 ? { mode: 'none' } : { mode: 'selected', runtimes };
  } else {
    externalAgents = { mode: 'none' };
  }

  return { models, externalAgents };
}

export function draftSharesExternalAgents(draft: ShareDraft): boolean {
  return (
    draft.externalMode === 'all' ||
    (draft.externalMode === 'selected' && draft.selectedRuntimes.length > 0)
  );
}

export function parseTokenLimit(raw: string): number | null {
  const match = /^(\d+)(?:\.(\d+))?([kmb])?$/i.exec(raw.trim());
  if (!match) return null;
  const [, whole, fraction = '', suffix = ''] = match;
  const places = ['', 'K', 'M', 'B'].indexOf(suffix.toUpperCase()) * 3;
  const digits = fraction.replace(/0+$/, '');
  if ((!suffix && fraction) || digits.length > places) return null;
  const value = Number(whole + digits.padEnd(places, '0'));
  return Number.isSafeInteger(value) && value > 0 ? value : null;
}

export function resolveTokenLimit(draft: ShareDraft): number | null | undefined {
  switch (draft.tokenPreset) {
    case 'keep':
      return undefined;
    case 'unlimited':
      return null;
    case 'custom':
      return parseTokenLimit(draft.customTokens);
    default:
      return parseTokenLimit(draft.tokenPreset);
  }
}

export function formatTokenCount(count: number): string {
  const units = ['', 'K', 'M', 'B'];
  let unit = 0;
  while (count >= 999.95 && unit < units.length - 1) {
    count /= 1000;
    unit++;
  }
  return String(Math.round(count * 10) / 10) + units[unit];
}

export function isShareDraftValid(draft: ShareDraft): boolean {
  if (draft.tokenPreset === 'custom' && resolveTokenLimit(draft) === null) return false;
  const scope = buildShareScope(draft);
  return scope.models.mode !== 'none' || scope.externalAgents.mode !== 'none';
}

export function resolveGrantExpiresAtMs(
  preset: ExpiryPreset,
  nowMs: number,
): number | null | undefined {
  switch (preset) {
    case 'never':
      return null;
    case '24h':
      return nowMs + DAY_MS;
    case '7d':
      return nowMs + 7 * DAY_MS;
    case '30d':
      return nowMs + 30 * DAY_MS;
    case 'keep':
      return undefined;
  }
}

export function normalizeModelShareUri(raw: string): string {
  let trimmed = raw.trim();
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")) ||
      (trimmed.startsWith('`') && trimmed.endsWith('`')))
  ) {
    trimmed = trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

export function isPlausibleModelShareUri(raw: string): boolean {
  const normalized = normalizeModelShareUri(raw);
  if (!normalized.startsWith(MODEL_SHARE_URI_PREFIX)) return false;
  const payload = normalized.slice(MODEL_SHARE_URI_PREFIX.length);
  return payload.length > 0 && !/\s/.test(payload);
}

export function extractUriDelivery(value: unknown): ModelShareUriDelivery | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  if (
    typeof record.shareId !== 'string' ||
    typeof record.uri !== 'string' ||
    typeof record.inviteExpiresAtMs !== 'number' ||
    typeof record.directOnly !== 'boolean'
  ) {
    return null;
  }
  return {
    shareId: record.shareId,
    uri: record.uri,
    inviteExpiresAtMs: record.inviteExpiresAtMs,
    directOnly: record.directOnly,
  };
}

export type SourceStatusKey =
  | 'online'
  | 'offline'
  | 'connecting'
  | 'revoked'
  | 'expired'
  | 'exhausted'
  | 'needs_new_link';

export type StatusTone = 'success' | 'warning' | 'danger' | 'muted';

export function sourceStatusMeta(
  source: Pick<ModelShareSourceSummary, 'state' | 'connectionStatus' | 'needsReconnectTicket'>,
): { key: SourceStatusKey; tone: StatusTone } {
  if (source.state === 'revoked' || source.connectionStatus === 'revoked') {
    return { key: 'revoked', tone: 'danger' };
  }
  if (source.state === 'expired' || source.connectionStatus === 'expired') {
    return { key: 'expired', tone: 'danger' };
  }
  if (source.state === 'exhausted') return { key: 'exhausted', tone: 'warning' };
  if (source.needsReconnectTicket || source.connectionStatus === 'routeExpired') {
    return { key: 'needs_new_link', tone: 'warning' };
  }
  if (source.connectionStatus === 'online') {
    return { key: 'online', tone: 'success' };
  }
  if (source.connectionStatus === 'connecting') {
    return { key: 'connecting', tone: 'warning' };
  }
  return { key: 'offline', tone: 'muted' };
}

export function partitionProviderShares(shares: readonly ModelShareSummary[]): {
  pending: ModelShareSummary[];
  connected: ModelShareSummary[];
} {
  const pending: ModelShareSummary[] = [];
  const connected: ModelShareSummary[] = [];
  for (const share of shares) {
    if (share.status === 'revoked') continue;
    if (share.status === 'pending') pending.push(share);
    else connected.push(share);
  }
  pending.sort(
    (a, b) =>
      b.updatedAtMs - a.updatedAtMs ||
      b.createdAtMs - a.createdAtMs ||
      a.shareId.localeCompare(b.shareId),
  );
  connected.sort((a, b) => {
    const aActive = a.status === 'active' ? 1 : 0;
    const bActive = b.status === 'active' ? 1 : 0;
    if (aActive !== bActive) return bActive - aActive;
    if (a.connected !== b.connected) return a.connected ? -1 : 1;
    return b.updatedAtMs - a.updatedAtMs || a.shareId.localeCompare(b.shareId);
  });
  return { pending, connected };
}

export type ExpiryStatus =
  | { kind: 'never' }
  | { kind: 'expired' }
  | { kind: 'minutes'; count: number }
  | { kind: 'hours'; count: number }
  | { kind: 'days'; count: number };

export function classifyExpiry(
  expiresAtMs: number | null | undefined,
  nowMs: number,
): ExpiryStatus {
  if (expiresAtMs === null || expiresAtMs === undefined) return { kind: 'never' };
  const remaining = expiresAtMs - nowMs;
  if (remaining <= 0) return { kind: 'expired' };
  if (remaining < HOUR_MS) {
    return { kind: 'minutes', count: Math.max(1, Math.ceil(remaining / 60_000)) };
  }
  if (remaining < DAY_MS) {
    return { kind: 'hours', count: Math.max(1, Math.ceil(remaining / HOUR_MS)) };
  }
  return { kind: 'days', count: Math.max(1, Math.ceil(remaining / DAY_MS)) };
}

export async function runInviteWithProgress<
  M extends 'createModelShareInvite' | 'reissueModelShareInvite',
>(
  host: Host,
  method: M,
  input: Input<'settings', M>,
): Promise<{ summary: ModelShareSummary; delivery: ModelShareUriDelivery | null }> {
  const mutation = await host.beginSetting('settings', method, input, null);
  let delivery: ModelShareUriDelivery | null = null;
  for (;;) {
    const event = await mutation.next();
    if (!event) throw new ActionPending();
    if (event.kind === 'not_dispatched') {
      throw new UiError('The share request was cancelled before it started.');
    }
    if (event.kind === 'progress') {
      const parsed = extractUriDelivery(event.value);
      if (parsed) delivery = parsed;
      continue;
    }
    const summary = settingsValue(event.reply) as ModelShareSummary;
    return { summary, delivery };
  }
}
