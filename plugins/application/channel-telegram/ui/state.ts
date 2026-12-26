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

import { signal } from 'nsh';
import type {
  UiHost,
  UiOperation,
  UiService,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import {
  DEFAULT_TELEGRAM_API_BASE_URL,
  TELEGRAM_CHANNEL_KIND,
  TELEGRAM_PACKAGE_ID,
  type TelegramAccountProfile,
  type TelegramAccountProfilesOutput,
  type TelegramBotProbeOutput,
  type TelegramChatScope,
} from '../contract.js';
import {
  normalizeChatScope,
  normalizeTelegramApiBaseUrl,
  normalizeTelegramBotToken,
  serializeVaultCredential,
} from '../protocol.js';
import type { TelegramMessageKey } from './i18n';

export type PairingDecision = 'pending' | 'approved' | 'denied';

export interface ChannelPairing {
  conversationId: string;
  senderId: string;
  decision: PairingDecision;
  generation: number;
  replyDelivered: boolean;
  proactiveEnabled?: boolean;
  updatedAt: number;
}

export interface TelegramChannelAccount {
  id: string;
  revision: number;
  generation: number;
  installationId: string[];
  providerPackage: string;
  channelKind: string;
  enabled: boolean;
  config: Record<string, unknown>;
  credentialConfigured: boolean;
  status: string;
  statusDetail?: string | null;
  updatedAt: number;
  pairings: ChannelPairing[];
}

export interface ChannelInstallation {
  id: string[];
  name: string;
}

export interface ChannelsSnapshot {
  channels: TelegramChannelAccount[];
  installations: ChannelInstallation[];
}

export interface FlattenedPairing {
  key: string;
  account: TelegramChannelAccount;
  pairing: ChannelPairing;
}

export type ProbeStatus =
  | { kind: 'ok'; botId: string; username?: string; firstName?: string }
  | { kind: 'error'; messageKey: TelegramMessageKey };

type ChannelUpdated =
  | { kind: 'applied'; revision: number; generation: number }
  | { kind: 'conflict' }
  | { kind: 'rejected' };

interface EditBaseline {
  label: string;
  apiBaseUrl: string;
  chatScope: TelegramChatScope;
}

const REFRESH_INTERVAL_MS = 5_000;

export function accountConfigLabel(account: TelegramChannelAccount): string {
  return typeof account.config?.label === 'string' ? account.config.label.trim() : '';
}

export function accountConfigApiBaseUrl(account: TelegramChannelAccount): string {
  return typeof account.config?.apiBaseUrl === 'string' ? account.config.apiBaseUrl.trim() : '';
}

export function accountConfigChatScope(account: TelegramChannelAccount): TelegramChatScope {
  return normalizeChatScope(account.config?.chatScope);
}

export function accountProfile(
  account: TelegramChannelAccount,
  profiles: Record<string, TelegramAccountProfile>,
): TelegramAccountProfile | null {
  return profiles[account.id] ?? null;
}

export function accountDisplayLabel(
  account: TelegramChannelAccount,
  fallback: string,
  profiles: Record<string, TelegramAccountProfile> = {},
): string {
  const custom = accountConfigLabel(account);
  if (custom) return custom;
  const prof = profiles[account.id];
  if (prof?.username) return `@${prof.username}`;
  if (prof?.firstName) return prof.firstName;
  return fallback;
}

export function customEndpointHost(apiBaseUrl: string): string | null {
  const trimmed = apiBaseUrl.trim();
  if (!trimmed || trimmed === DEFAULT_TELEGRAM_API_BASE_URL) return null;
  const match = /^https?:\/\/([^/?#]+)/i.exec(trimmed);
  return match ? match[1]! : trimmed;
}

function probeErrorKey(errorCode?: string): TelegramMessageKey {
  switch (errorCode) {
    case 'invalid_token':
      return 'probe.invalidToken';
    case 'invalid_endpoint':
      return 'probe.invalidEndpoint';
    case 'unauthorized':
      return 'probe.unauthorized';
    case 'rate_limited':
      return 'probe.rateLimited';
    case 'missing_token':
      return 'probe.missingToken';
    case 'conflict':
      return 'probe.conflict';
    default:
      return 'probe.failed';
  }
}

function toProbeStatus(result: TelegramBotProbeOutput): ProbeStatus {
  if (result.ok) {
    return {
      kind: 'ok',
      botId: result.botId ?? '',
      username: result.username,
      firstName: result.firstName,
    };
  }
  return { kind: 'error', messageKey: probeErrorKey(result.errorCode) };
}

export function generateUuid(): string {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  if (typeof globalThis.crypto?.getRandomValues === 'function') {
    globalThis.crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < 16; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  bytes[6] = (bytes[6]! & 0x0f) | 0x40;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function createTelegramSettingsStore(
  settings: UiService | undefined,
  telegram: UiService | undefined,
  application?: Pick<UiHost, 'settingsMutation'>,
) {
  const accounts = signal<TelegramChannelAccount[]>([]);
  const installations = signal<ChannelInstallation[]>([]);
  const profiles = signal<Record<string, TelegramAccountProfile>>({});
  const loading = signal(false);
  const busy = signal(false);
  const errorKey = signal<TelegramMessageKey | null>(null);

  const editingAccountId = signal<string | null>(null);
  const editBaseline = signal<EditBaseline>({
    label: '',
    apiBaseUrl: '',
    chatScope: 'private',
  });
  const labelDraft = signal('');
  const tokenDraft = signal('');
  const apiBaseUrlDraft = signal('');
  const chatScopeDraft = signal<TelegramChatScope>('private');
  const formProbe = signal<ProbeStatus | null>(null);
  const accountProbes = signal<Record<string, ProbeStatus>>({});
  const confirmRemoveId = signal<string | null>(null);

  let disposed = false;
  let refreshTimer: ReturnType<typeof setInterval> | null = null;

  const clearError = () => errorKey.set(null);

  const hasUnsavedDraft = (): boolean => {
    const label = labelDraft().trim();
    const token = tokenDraft().trim();
    const apiBaseUrl = apiBaseUrlDraft().trim();
    const chatScope = chatScopeDraft();
    if (editingAccountId() === null) {
      return (
        label.length > 0 || token.length > 0 || apiBaseUrl.length > 0 || chatScope !== 'private'
      );
    }
    const base = editBaseline();
    return (
      token.length > 0 ||
      label !== base.label ||
      apiBaseUrl !== base.apiBaseUrl ||
      chatScope !== base.chatScope
    );
  };

  const canTestForm = (): boolean => {
    if (busy()) return false;
    if (tokenDraft().trim().length > 0) return true;
    const editId = editingAccountId();
    if (editId === null) return false;
    const current = accounts().find((a) => a.id === editId) ?? null;
    return current !== null && current.enabled && current.credentialConfigured;
  };

  const resetForm = () => {
    editingAccountId.set(null);
    editBaseline.set({ label: '', apiBaseUrl: '', chatScope: 'private' });
    labelDraft.set('');
    tokenDraft.set('');
    apiBaseUrlDraft.set('');
    chatScopeDraft.set('private');
    formProbe.set(null);
  };

  const discardDraft = () => {
    resetForm();
    clearError();
  };

  const startEdit = (account: TelegramChannelAccount) => {
    if (busy() || disposed) return;
    clearError();
    confirmRemoveId.set(null);
    const baseline: EditBaseline = {
      label: accountConfigLabel(account),
      apiBaseUrl: accountConfigApiBaseUrl(account),
      chatScope: accountConfigChatScope(account),
    };
    editingAccountId.set(account.id);
    editBaseline.set(baseline);
    labelDraft.set(baseline.label);
    tokenDraft.set('');
    apiBaseUrlDraft.set(baseline.apiBaseUrl);
    chatScopeDraft.set(baseline.chatScope);
    formProbe.set(null);
  };

  const cancelEdit = () => {
    if (busy() || disposed) return;
    resetForm();
    clearError();
  };

  const mutateSettings = async <T>(method: string, input: unknown): Promise<T> => {
    if (!settings) throw new Error('settings_unavailable');
    const op = await settings.mutation(method, input);
    return settingsValue(op.reply) as T;
  };

  const saveChannel = async (
    input: Record<string, unknown>,
    secret?: string,
  ): Promise<ChannelUpdated> => {
    if (secret !== undefined) {
      if (!application) throw new Error('application_unavailable');
      const op = (await application.settingsMutation(
        'settings',
        'channelSave',
        input,
        secret,
      )) as UiOperation;
      return settingsValue(op.reply) as ChannelUpdated;
    }
    return await mutateSettings<ChannelUpdated>('channelSave', input);
  };

  const mutateTelegram = async <T>(method: string, input: unknown): Promise<T> => {
    if (!telegram) throw new Error('telegram_unavailable');
    const op = await telegram.mutation(method, input);
    return settingsValue(op.reply) as T;
  };

  let loadedOnce = false;
  const load = async (silent = false): Promise<void> => {
    if (!settings || disposed) return;
    if (!silent) loading.set(true);
    try {
      const [snapshot, profilesRes] = await Promise.all([
        settings.query('channelQuery', {
          channelKind: TELEGRAM_CHANNEL_KIND,
        }) as Promise<ChannelsSnapshot>,
        telegram
          ? (telegram.query('accountProfiles', {}) as Promise<TelegramAccountProfilesOutput>).catch(
              () => null,
            )
          : Promise.resolve(null),
      ]);
      if (disposed) return;
      const own = (snapshot.channels ?? []).filter(
        (ch) =>
          ch.providerPackage === TELEGRAM_PACKAGE_ID && ch.channelKind === TELEGRAM_CHANNEL_KIND,
      );
      accounts.set(own);
      installations.set(snapshot.installations ?? []);
      loadedOnce = true;
      const validIds = new Set(own.map((ch) => ch.id));
      const nextProfiles: Record<string, TelegramAccountProfile> = {};
      for (const [id, profile] of Object.entries(profiles())) {
        if (validIds.has(id)) nextProfiles[id] = profile;
      }
      if (profilesRes && Array.isArray(profilesRes.profiles)) {
        for (const profile of profilesRes.profiles) {
          if (profile && typeof profile.accountId === 'string' && validIds.has(profile.accountId)) {
            nextProfiles[profile.accountId] = profile;
          }
        }
      }
      profiles.set(nextProfiles);

      const nextAccountProbes: Record<string, ProbeStatus> = {};
      for (const [id, probe] of Object.entries(accountProbes())) {
        if (validIds.has(id)) nextAccountProbes[id] = probe;
      }
      accountProbes.set(nextAccountProbes);

      const activeEdit = editingAccountId();
      if (activeEdit !== null && !validIds.has(activeEdit)) {
        resetForm();
      }
      if (!silent || errorKey() === 'error.loadFailed') clearError();
    } catch {
      if (!disposed && !silent) errorKey.set('error.loadFailed');
    } finally {
      if (!disposed && !silent) loading.set(false);
    }
  };

  const buildValidatedConfig = (): {
    config: Record<string, unknown>;
    normalizedApiBaseUrl: string;
  } | null => {
    const rawUrl = apiBaseUrlDraft().trim();
    let normalizedApiBaseUrl: string;
    try {
      normalizedApiBaseUrl = normalizeTelegramApiBaseUrl(rawUrl || null);
    } catch {
      errorKey.set('error.invalidEndpoint');
      return null;
    }
    const config: Record<string, unknown> = {
      chatScope: chatScopeDraft(),
    };
    const label = labelDraft().trim();
    if (label) {
      config.label = label;
    }
    if (normalizedApiBaseUrl !== DEFAULT_TELEGRAM_API_BASE_URL) {
      config.apiBaseUrl = normalizedApiBaseUrl;
    }
    return { config, normalizedApiBaseUrl };
  };

  const testFormConnection = async (): Promise<void> => {
    if (busy() || disposed) return;
    if (!telegram) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    clearError();
    formProbe.set(null);

    const rawUrl = apiBaseUrlDraft().trim();
    let normalizedApiBaseUrl: string;
    try {
      normalizedApiBaseUrl = normalizeTelegramApiBaseUrl(rawUrl || null);
    } catch {
      formProbe.set({ kind: 'error', messageKey: 'probe.invalidEndpoint' });
      return;
    }

    const rawToken = tokenDraft().trim();
    const editId = editingAccountId();
    if (!rawToken && editId !== null) {
      const target = accounts().find((a) => a.id === editId);
      if (!target || !target.enabled) {
        formProbe.set({ kind: 'error', messageKey: 'probe.conflict' });
        return;
      }
      if (!target.credentialConfigured) {
        formProbe.set({ kind: 'error', messageKey: 'probe.missingToken' });
        return;
      }
      let savedApiBaseUrl = '';
      try {
        savedApiBaseUrl = normalizeTelegramApiBaseUrl(accountConfigApiBaseUrl(target) || null);
      } catch {
        savedApiBaseUrl = '';
      }
      if (normalizedApiBaseUrl !== savedApiBaseUrl) {
        formProbe.set({ kind: 'error', messageKey: 'probe.reenterTokenForEndpoint' });
        return;
      }
      busy.set(true);
      try {
        const res = (await telegram.query('verifyAccount', {
          accountId: target.id,
          generation: target.generation,
        })) as TelegramBotProbeOutput;
        if (disposed) return;
        formProbe.set(toProbeStatus(res));
        if (res.ok && res.botId) {
          profiles.set({
            ...profiles(),
            [target.id]: {
              accountId: target.id,
              botId: res.botId,
              username: res.username,
              firstName: res.firstName,
            },
          });
        }
      } catch {
        if (!disposed) formProbe.set({ kind: 'error', messageKey: 'probe.failed' });
      } finally {
        if (!disposed) busy.set(false);
      }
      return;
    }

    let token: string;
    try {
      token = normalizeTelegramBotToken(rawToken);
    } catch {
      formProbe.set({ kind: 'error', messageKey: 'probe.invalidToken' });
      return;
    }

    busy.set(true);
    try {
      const res = (await telegram.query('testConnection', {
        botToken: token,
        apiBaseUrl: normalizedApiBaseUrl,
      })) as TelegramBotProbeOutput;
      if (disposed) return;
      formProbe.set(toProbeStatus(res));
    } catch {
      if (!disposed) formProbe.set({ kind: 'error', messageKey: 'probe.failed' });
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const verifyAccount = async (account: TelegramChannelAccount): Promise<void> => {
    if (busy() || disposed) return;
    if (!telegram) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    clearError();
    busy.set(true);
    try {
      const res = (await telegram.query('verifyAccount', {
        accountId: account.id,
        generation: account.generation,
      })) as TelegramBotProbeOutput;
      if (disposed) return;
      const status = toProbeStatus(res);
      accountProbes.set({ ...accountProbes(), [account.id]: status });
      if (res.ok && res.botId) {
        profiles.set({
          ...profiles(),
          [account.id]: {
            accountId: account.id,
            botId: res.botId,
            username: res.username,
            firstName: res.firstName,
          },
        });
      }
    } catch {
      if (!disposed) {
        accountProbes.set({
          ...accountProbes(),
          [account.id]: { kind: 'error', messageKey: 'probe.failed' },
        });
      }
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const submitForm = async (): Promise<boolean> => {
    if (busy() || disposed) return false;
    if (!settings || !telegram) {
      errorKey.set('error.serviceUnavailable');
      return false;
    }
    clearError();

    const validated = buildValidatedConfig();
    if (!validated) return false;

    const editId = editingAccountId();
    const rawToken = tokenDraft().trim();

    if (editId === null) {
      let token: string;
      try {
        token = normalizeTelegramBotToken(rawToken);
      } catch {
        errorKey.set('error.invalidToken');
        return false;
      }
      const installation = installations()[0];
      if (!installation || !application) {
        errorKey.set('error.serviceUnavailable');
        return false;
      }
      busy.set(true);
      try {
        const saved = await saveChannel(
          {
            id: generateUuid(),
            expectedRevision: 0,
            installationId: installation.id,
            providerPackage: TELEGRAM_PACKAGE_ID,
            channelKind: TELEGRAM_CHANNEL_KIND,
            enabled: true,
            config: validated.config,
            credential: 'replace',
            resetGeneration: false,
            resetPairings: false,
          },
          serializeVaultCredential({ token }),
        );
        if (disposed) return false;
        if (saved.kind !== 'applied') {
          errorKey.set(saved.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
          await load(true);
          return false;
        }
        await mutateTelegram('reconcileNow', {}).catch(() => {});
        resetForm();
        await load(true);
        return true;
      } catch {
        if (!disposed) errorKey.set('error.saveFailed');
        return false;
      } finally {
        if (!disposed) busy.set(false);
      }
    }

    const existing = accounts().find((a) => a.id === editId);
    if (!existing) {
      errorKey.set('error.conflict');
      resetForm();
      await load(true);
      return false;
    }

    let validatedToken: string | null = null;
    if (rawToken.length > 0) {
      try {
        validatedToken = normalizeTelegramBotToken(rawToken);
      } catch {
        errorKey.set('error.invalidToken');
        return false;
      }
      if (!application) {
        errorKey.set('error.serviceUnavailable');
        return false;
      }
    }

    busy.set(true);
    try {
      const saved = await saveChannel(
        {
          id: existing.id,
          expectedRevision: existing.revision,
          installationId: existing.installationId,
          providerPackage: TELEGRAM_PACKAGE_ID,
          channelKind: TELEGRAM_CHANNEL_KIND,
          enabled: existing.enabled,
          config: validated.config,
          credential: validatedToken !== null ? 'replace' : 'keep',
          resetGeneration: validatedToken !== null,
          resetPairings: false,
        },
        validatedToken !== null ? serializeVaultCredential({ token: validatedToken }) : undefined,
      );
      if (disposed) return false;
      if (saved.kind !== 'applied') {
        errorKey.set(saved.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
        await load(true);
        return false;
      }
      await mutateTelegram('reconcileNow', {}).catch(() => {});
      resetForm();
      await load(true);
      return true;
    } catch {
      if (!disposed) errorKey.set('error.saveFailed');
      return false;
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const toggleAccountEnabled = async (account: TelegramChannelAccount): Promise<void> => {
    if (busy() || disposed) return;
    clearError();
    busy.set(true);
    try {
      const res = await mutateSettings<ChannelUpdated>('channelSave', {
        id: account.id,
        expectedRevision: account.revision,
        installationId: account.installationId,
        providerPackage: TELEGRAM_PACKAGE_ID,
        channelKind: TELEGRAM_CHANNEL_KIND,
        enabled: !account.enabled,
        config: account.config,
        credential: 'keep',
        resetGeneration: false,
        resetPairings: false,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
      }
      if (telegram) {
        await mutateTelegram('reconcileNow', {}).catch(() => {});
      }
      await load(true);
    } catch {
      if (!disposed) errorKey.set('error.saveFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const removeAccount = async (account: TelegramChannelAccount): Promise<void> => {
    if (busy() || disposed) return;
    clearError();
    busy.set(true);
    confirmRemoveId.set(null);
    try {
      if (editingAccountId() === account.id) {
        resetForm();
      }
      const res = await mutateSettings<ChannelUpdated>('channelRemove', {
        id: account.id,
        expectedRevision: account.revision,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.removeFailed');
      }
      if (telegram) {
        await mutateTelegram('reconcileNow', {}).catch(() => {});
      }
      await load(true);
    } catch {
      if (!disposed) errorKey.set('error.removeFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const decidePairing = async (
    account: TelegramChannelAccount,
    pairing: ChannelPairing,
    decision: 'approved' | 'denied',
  ): Promise<void> => {
    if (busy() || disposed) return;
    clearError();
    busy.set(true);
    try {
      const res = await mutateSettings<ChannelUpdated>('channelPair', {
        id: account.id,
        expectedRevision: account.revision,
        conversationId: pairing.conversationId,
        senderId: pairing.senderId,
        decision,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.pairFailed');
      }
      await load(true);
    } catch {
      if (!disposed) errorKey.set('error.pairFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const setPairingProactive = async (
    account: TelegramChannelAccount,
    pairing: ChannelPairing,
    proactiveEnabled: boolean,
  ): Promise<void> => {
    if (busy() || disposed || pairing.decision !== 'approved') return;
    clearError();
    busy.set(true);
    try {
      const res = await mutateSettings<ChannelUpdated>('channelPair', {
        id: account.id,
        expectedRevision: account.revision,
        conversationId: pairing.conversationId,
        senderId: pairing.senderId,
        decision: 'approved',
        proactiveEnabled,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.pairFailed');
      }
      await load(true);
    } catch {
      if (!disposed) errorKey.set('error.pairFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const pendingPairings = (): FlattenedPairing[] => {
    const out: FlattenedPairing[] = [];
    for (const account of accounts()) {
      for (const pairing of account.pairings) {
        if (pairing.decision === 'pending') {
          out.push({
            key: `${account.id}:${pairing.conversationId}:${pairing.senderId}`,
            account,
            pairing,
          });
        }
      }
    }
    return out.sort((a, b) => b.pairing.updatedAt - a.pairing.updatedAt);
  };

  const reviewedPairings = (): FlattenedPairing[] => {
    const out: FlattenedPairing[] = [];
    for (const account of accounts()) {
      for (const pairing of account.pairings) {
        if (pairing.decision === 'approved' || pairing.decision === 'denied') {
          out.push({
            key: `${account.id}:${pairing.conversationId}:${pairing.senderId}`,
            account,
            pairing,
          });
        }
      }
    }
    return out.sort((a, b) => b.pairing.updatedAt - a.pairing.updatedAt);
  };

  const installationName = (installationId: readonly string[]): string => {
    const key = JSON.stringify(installationId);
    const match = installations().find((inst) => JSON.stringify(inst.id) === key);
    return match ? match.name : installationId.join(' / ');
  };

  const mount = () => {
    if (refreshTimer === null) {
      refreshTimer = setInterval(() => {
        if (!disposed) void load(true);
      }, REFRESH_INTERVAL_MS);
    }
    if (loadedOnce) clearError();
    void load(loadedOnce);
  };

  const unmount = () => {
    if (refreshTimer !== null) {
      clearInterval(refreshTimer);
      refreshTimer = null;
    }
  };

  const dispose = () => {
    disposed = true;
    unmount();
  };

  return {
    accounts,
    installations,
    profiles,
    loading,
    busy,
    errorKey,
    editingAccountId,
    labelDraft,
    tokenDraft,
    apiBaseUrlDraft,
    chatScopeDraft,
    formProbe,
    accountProbes,
    confirmRemoveId,
    hasUnsavedDraft,
    canTestForm,
    discardDraft,
    startEdit,
    cancelEdit,
    pendingPairings,
    reviewedPairings,
    installationName,
    load,
    testFormConnection,
    verifyAccount,
    submitForm,
    toggleAccountEnabled,
    removeAccount,
    decidePairing,
    setPairingProactive,
    mount,
    unmount,
    dispose,
  };
}

export type TelegramSettingsStore = ReturnType<typeof createTelegramSettingsStore>;
