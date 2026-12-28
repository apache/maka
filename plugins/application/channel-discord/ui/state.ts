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

import { type Signal, signal } from 'nsh';
import type {
  UiHost,
  UiOperation,
  UiService,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import {
  DEFAULT_DISCORD_API_BASE_URL,
  DISCORD_CHANNEL_KIND,
  DISCORD_PACKAGE_ID,
  type DiscordAccountProfilesOutput,
  type DiscordChatScope,
  type TestConnectionOutput,
} from '../contract.js';
import { normalizeChatScope, serializeCredential, validateApiBaseUrl } from '../protocol.js';
import type { DiscordMessageKey } from './i18n';

export type PairingDecision = 'pending' | 'approved' | 'denied';

export interface DiscordPairingRecord {
  readonly conversationId: string;
  readonly senderId: string;
  readonly decision: PairingDecision;
  readonly generation: number;
  readonly replyDelivered: boolean;
  readonly proactiveEnabled: boolean;
  readonly updatedAt: number;
}

export interface DiscordChannelAccount {
  readonly id: string;
  readonly revision: number;
  readonly generation: number;
  readonly installationId: string[];
  readonly providerPackage: string;
  readonly channelKind: string;
  readonly enabled: boolean;
  readonly config: Record<string, unknown>;
  readonly credentialConfigured: boolean;
  readonly status: string;
  readonly statusDetail?: string | null;
  readonly updatedAt: number;
  readonly pairings: readonly DiscordPairingRecord[];
}

export interface BakaInstallationOption {
  readonly id: string[];
  readonly name: string;
}

export interface BotProfileMeta {
  readonly botId: string;
  readonly username: string;
}

export type TestFeedbackState =
  | { kind: 'ok'; botId: string; username: string; accountId: string | null }
  | { kind: 'error'; message: string; accountId: string | null };

interface ChannelQuerySnapshot {
  readonly channels: readonly DiscordChannelAccount[];
  readonly installations: readonly BakaInstallationOption[];
}

type ChannelUpdated =
  | { kind: 'applied'; revision: number; generation: number }
  | { kind: 'conflict' }
  | { kind: 'rejected' };

export interface FlattenedPairing {
  readonly key: string;
  readonly account: DiscordChannelAccount;
  readonly pairing: DiscordPairingRecord;
}

export interface DiscordSettingsStore {
  readonly accounts: () => readonly DiscordChannelAccount[];
  readonly installations: () => readonly BakaInstallationOption[];
  readonly profiles: () => Readonly<Record<string, BotProfileMeta>>;
  readonly loading: () => boolean;
  readonly busy: () => boolean;
  readonly testing: () => boolean;
  readonly errorKey: () => DiscordMessageKey | null;
  readonly testFeedback: () => TestFeedbackState | null;
  readonly editingAccountId: () => string | null;
  readonly labelDraft: Signal<string>;
  readonly botTokenDraft: Signal<string>;
  readonly apiBaseUrlDraft: Signal<string>;
  readonly chatScopeDraft: Signal<DiscordChatScope>;
  readonly confirmRemoveId: Signal<string | null>;
  isDirty(): boolean;
  canTestForm(): boolean;
  discardDraft(): void;
  startEdit(account: DiscordChannelAccount): void;
  load(silent?: boolean): Promise<void>;
  saveForm(): Promise<boolean>;
  testConnection(account?: DiscordChannelAccount): Promise<void>;
  toggleAccountEnabled(account: DiscordChannelAccount): Promise<void>;
  removeAccount(account: DiscordChannelAccount): Promise<void>;
  decidePairing(
    account: DiscordChannelAccount,
    pairing: DiscordPairingRecord,
    decision: 'approved' | 'denied',
  ): Promise<void>;
  setPairingProactive(
    account: DiscordChannelAccount,
    pairing: DiscordPairingRecord,
    enabled: boolean,
  ): Promise<void>;
  pendingPairings(): FlattenedPairing[];
  reviewedPairings(): FlattenedPairing[];
  installationName(installationId: readonly string[]): string;
  mount(): void;
  unmount(): void;
  dispose(): void;
}

const REFRESH_INTERVAL_MS = 5_000;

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

export function accountLabel(account: DiscordChannelAccount): string {
  return typeof account.config?.label === 'string' ? account.config.label.trim() : '';
}

export function accountApiBaseUrl(account: DiscordChannelAccount): string {
  return typeof account.config?.apiBaseUrl === 'string' ? account.config.apiBaseUrl.trim() : '';
}

export function accountChatScope(account: DiscordChannelAccount): DiscordChatScope {
  return normalizeChatScope(account.config?.chatScope);
}

export function accountDisplayLabel(
  account: DiscordChannelAccount,
  fallbackLabel: string,
  profiles?: Readonly<Record<string, BotProfileMeta>>,
): string {
  const configured = accountLabel(account);
  if (configured) return configured;
  const profile = profiles?.[account.id];
  if (profile?.username) return `@${profile.username}`;
  return fallbackLabel;
}

export function filterDiscordAccounts(
  channels: readonly DiscordChannelAccount[] | null | undefined,
): DiscordChannelAccount[] {
  if (!Array.isArray(channels)) return [];
  return channels.filter(
    (ch) => ch.providerPackage === DISCORD_PACKAGE_ID && ch.channelKind === DISCORD_CHANNEL_KIND,
  );
}

export function createDiscordSettingsStore(
  settings: UiService | undefined,
  discord: UiService | undefined,
  host?: Pick<UiHost, 'settingsMutation'> | undefined,
): DiscordSettingsStore {
  const accounts = signal<readonly DiscordChannelAccount[]>([]);
  const installations = signal<readonly BakaInstallationOption[]>([]);
  const profiles = signal<Readonly<Record<string, BotProfileMeta>>>({});
  const loading = signal(true);
  const busy = signal(false);
  const testing = signal(false);
  const errorKey = signal<DiscordMessageKey | null>(null);
  const testFeedback = signal<TestFeedbackState | null>(null);
  const editingAccountId = signal<string | null>(null);
  const labelDraft = signal('');
  const botTokenDraft = signal('');
  const apiBaseUrlDraft = signal('');
  const chatScopeDraft = signal<DiscordChatScope>('dm');
  const confirmRemoveId = signal<string | null>(null);

  let disposed = false;
  let mounted = false;
  let refreshTimer: ReturnType<typeof setInterval> | null = null;

  const clearError = () => errorKey.set(null);

  const findEditingAccount = (): DiscordChannelAccount | null => {
    const editId = editingAccountId();
    return editId ? (accounts().find((acc) => acc.id === editId) ?? null) : null;
  };

  const isDirty = (): boolean => {
    const saved = findEditingAccount();
    const baseLabel = saved ? accountLabel(saved) : '';
    const baseApiUrl = saved ? accountApiBaseUrl(saved) : '';
    const baseScope: DiscordChatScope = saved ? accountChatScope(saved) : 'dm';
    return (
      labelDraft().trim() !== baseLabel ||
      apiBaseUrlDraft().trim() !== baseApiUrl ||
      chatScopeDraft() !== baseScope ||
      botTokenDraft().trim().length > 0
    );
  };

  const validateFormTestRequest = ():
    | {
        ok: true;
        input: {
          botToken: string | null;
          accountId: string | null;
          generation: number | null;
          apiBaseUrl: string | null;
        };
        targetAccountId: string | null;
        usedStoredCredential: boolean;
      }
    | { ok: false; errorKey: DiscordMessageKey | null } => {
    const rawApiUrl = apiBaseUrlDraft().trim();
    let normalizedDraftUrl: string = DEFAULT_DISCORD_API_BASE_URL;
    if (rawApiUrl.length > 0) {
      try {
        normalizedDraftUrl = validateApiBaseUrl(rawApiUrl);
      } catch {
        return { ok: false, errorKey: 'error.invalidApiBaseUrl' };
      }
    }
    const existing = findEditingAccount();
    const rawToken = botTokenDraft().trim();
    if (!rawToken) {
      if (!existing || !existing.credentialConfigured) {
        return { ok: false, errorKey: 'error.tokenRequired' };
      }
      if (!existing.enabled) {
        return { ok: false, errorKey: null };
      }
      const savedRaw = accountApiBaseUrl(existing);
      let normalizedSavedUrl: string = DEFAULT_DISCORD_API_BASE_URL;
      if (savedRaw.length > 0) {
        try {
          normalizedSavedUrl = validateApiBaseUrl(savedRaw);
        } catch {
          return { ok: false, errorKey: 'error.invalidApiBaseUrl' };
        }
      }
      if (normalizedDraftUrl !== normalizedSavedUrl) {
        return { ok: false, errorKey: 'error.tokenRequired' };
      }
    }
    return {
      ok: true,
      targetAccountId: existing?.id ?? null,
      usedStoredCredential: !rawToken && Boolean(existing?.credentialConfigured),
      input: {
        botToken: rawToken || null,
        accountId: existing?.id ?? null,
        generation: existing?.generation ?? null,
        apiBaseUrl: rawApiUrl || null,
      },
    };
  };

  const canTestForm = (): boolean => {
    if (busy() || testing()) return false;
    return validateFormTestRequest().ok;
  };

  const discardDraft = (): void => {
    editingAccountId.set(null);
    labelDraft.set('');
    botTokenDraft.set('');
    apiBaseUrlDraft.set('');
    chatScopeDraft.set('dm');
    testFeedback.set(null);
    clearError();
  };

  const startEdit = (account: DiscordChannelAccount): void => {
    editingAccountId.set(account.id);
    labelDraft.set(accountLabel(account));
    botTokenDraft.set('');
    apiBaseUrlDraft.set(accountApiBaseUrl(account));
    chatScopeDraft.set(accountChatScope(account));
    testFeedback.set(null);
    confirmRemoveId.set(null);
    clearError();
  };

  let loadedOnce = false;
  const load = async (silent = false): Promise<void> => {
    if (disposed) return;
    if (!settings) {
      loading.set(false);
      errorKey.set('error.serviceUnavailable');
      return;
    }
    if (!silent) loading.set(true);
    try {
      const [snapshot, profilesRes] = await Promise.all([
        settings.query('channelQuery', {
          channelKind: DISCORD_CHANNEL_KIND,
        }) as Promise<ChannelQuerySnapshot>,
        discord
          ? (discord
              .query('accountProfiles', {})
              .catch(() => null) as Promise<DiscordAccountProfilesOutput | null>)
          : Promise.resolve(null),
      ]);
      if (disposed) return;
      const own = filterDiscordAccounts(snapshot.channels);
      accounts.set(own);
      installations.set(snapshot.installations ?? []);
      loadedOnce = true;
      const validIds = new Set(own.map((ch) => ch.id));
      const nextProfiles: Record<string, BotProfileMeta> = {};
      for (const [id, profile] of Object.entries(profiles())) {
        if (validIds.has(id)) nextProfiles[id] = profile;
      }
      if (profilesRes && Array.isArray(profilesRes.profiles)) {
        for (const profile of profilesRes.profiles) {
          if (
            profile &&
            typeof profile.accountId === 'string' &&
            typeof profile.botId === 'string' &&
            typeof profile.username === 'string' &&
            validIds.has(profile.accountId) &&
            profile.botId.trim() &&
            profile.username.trim()
          ) {
            nextProfiles[profile.accountId] = {
              botId: profile.botId.trim(),
              username: profile.username.trim(),
            };
          }
        }
      }
      profiles.set(nextProfiles);
      if (editingAccountId() !== null && !validIds.has(editingAccountId()!)) {
        discardDraft();
      }
      if (!silent || errorKey() === 'error.loadFailed') clearError();
    } catch {
      if (!disposed && !silent) errorKey.set('error.loadFailed');
    } finally {
      if (!disposed && !silent) loading.set(false);
    }
  };

  const mutateSettings = async <T>(method: string, input: unknown): Promise<T> => {
    if (!settings) throw new Error('settings_unavailable');
    const op = await settings.mutation(method, input);
    return settingsValue(op.reply) as T;
  };

  const saveChannelAtomic = async (
    input: Record<string, unknown>,
    secret: string | null,
  ): Promise<ChannelUpdated> => {
    if (host?.settingsMutation) {
      const op = (await host.settingsMutation(
        'settings',
        'channelSave',
        input,
        secret,
      )) as UiOperation;
      return settingsValue(op.reply) as ChannelUpdated;
    }
    if (secret !== null) {
      throw new Error('settings_secret_mutation_unavailable');
    }
    return await mutateSettings<ChannelUpdated>('channelSave', input);
  };

  const mutateDiscord = async <T>(method: string, input: unknown): Promise<T> => {
    if (!discord) throw new Error('discord_unavailable');
    const op = await discord.mutation(method, input);
    return settingsValue(op.reply) as T;
  };

  const saveForm = async (): Promise<boolean> => {
    if (busy() || disposed) return false;
    if (!settings || !host?.settingsMutation) {
      errorKey.set('error.serviceUnavailable');
      return false;
    }
    clearError();

    const existing = findEditingAccount();
    const rawApiUrl = apiBaseUrlDraft().trim();
    let normalizedApiUrl: string | null = null;
    if (rawApiUrl.length > 0) {
      try {
        const validated = validateApiBaseUrl(rawApiUrl);
        normalizedApiUrl = validated === DEFAULT_DISCORD_API_BASE_URL ? null : validated;
      } catch {
        errorKey.set('error.invalidApiBaseUrl');
        return false;
      }
    }

    const rawToken = botTokenDraft().trim();
    let serializedSecret: string | null = null;
    if (rawToken.length > 0) {
      try {
        serializedSecret = serializeCredential(rawToken);
      } catch {
        errorKey.set('error.invalidToken');
        return false;
      }
    } else if (!existing || !existing.credentialConfigured) {
      errorKey.set('error.tokenRequired');
      return false;
    }

    const installationId = existing ? existing.installationId : installations()[0]?.id;
    if (!installationId) {
      errorKey.set('error.serviceUnavailable');
      return false;
    }

    const accountId = existing ? existing.id : generateUuid();
    const label = labelDraft().trim();
    const config: Record<string, unknown> = {
      chatScope: chatScopeDraft(),
    };
    if (label) config.label = label;
    if (normalizedApiUrl) config.apiBaseUrl = normalizedApiUrl;

    busy.set(true);
    try {
      const saved = await saveChannelAtomic(
        {
          id: accountId,
          expectedRevision: existing ? existing.revision : 0,
          installationId,
          providerPackage: DISCORD_PACKAGE_ID,
          channelKind: DISCORD_CHANNEL_KIND,
          enabled: existing ? existing.enabled : true,
          config,
          credential: serializedSecret ? 'replace' : 'keep',
          resetGeneration: false,
          resetPairings: false,
        },
        serializedSecret,
      );
      if (saved.kind !== 'applied') {
        errorKey.set(saved.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
        await load(true);
        return false;
      }
      if (discord) {
        await mutateDiscord('reconcileNow', {}).catch(() => {});
      }
      discardDraft();
      await load(true);
      return true;
    } catch {
      if (!disposed) errorKey.set('error.saveFailed');
      return false;
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const testConnection = async (account?: DiscordChannelAccount): Promise<void> => {
    if (busy() || testing() || disposed) return;
    if (!discord) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    clearError();
    testFeedback.set(null);

    let input: {
      botToken?: string | null;
      accountId?: string | null;
      generation?: number | null;
      apiBaseUrl?: string | null;
    };
    let targetAccountId: string | null = null;
    let usedStoredCredential = false;

    if (account) {
      if (!account.enabled || !account.credentialConfigured) {
        return;
      }
      targetAccountId = account.id;
      usedStoredCredential = true;
      input = {
        accountId: account.id,
        generation: account.generation,
        apiBaseUrl: accountApiBaseUrl(account) || null,
      };
    } else {
      const validated = validateFormTestRequest();
      if (!validated.ok) {
        if (validated.errorKey) errorKey.set(validated.errorKey);
        return;
      }
      targetAccountId = validated.targetAccountId;
      usedStoredCredential = validated.usedStoredCredential;
      input = validated.input;
    }

    testing.set(true);
    try {
      const result = (await discord.query('testConnection', input)) as TestConnectionOutput;
      if (disposed) return;
      if (result && result.ok) {
        testFeedback.set({
          kind: 'ok',
          botId: result.botId,
          username: result.username,
          accountId: targetAccountId,
        });
        if (usedStoredCredential && targetAccountId) {
          profiles.set({
            ...profiles(),
            [targetAccountId]: { botId: result.botId, username: result.username },
          });
        }
      } else {
        testFeedback.set({
          kind: 'error',
          message: result?.message || 'Connection test failed',
          accountId: targetAccountId,
        });
      }
    } catch {
      if (!disposed) errorKey.set('error.testFailed');
    } finally {
      if (!disposed) testing.set(false);
    }
  };

  const toggleAccountEnabled = async (account: DiscordChannelAccount): Promise<void> => {
    if (busy() || disposed) return;
    clearError();
    busy.set(true);
    try {
      const res = await saveChannelAtomic(
        {
          id: account.id,
          expectedRevision: account.revision,
          installationId: account.installationId,
          providerPackage: DISCORD_PACKAGE_ID,
          channelKind: DISCORD_CHANNEL_KIND,
          enabled: !account.enabled,
          config: account.config,
          credential: 'keep',
          resetGeneration: false,
          resetPairings: false,
        },
        null,
      );
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
      }
      if (discord) {
        await mutateDiscord('reconcileNow', {}).catch(() => {});
      }
      await load(true);
    } catch {
      if (!disposed) errorKey.set('error.saveFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const removeAccount = async (account: DiscordChannelAccount): Promise<void> => {
    if (busy() || disposed) return;
    clearError();
    busy.set(true);
    confirmRemoveId.set(null);
    try {
      const res = await mutateSettings<ChannelUpdated>('channelRemove', {
        id: account.id,
        expectedRevision: account.revision,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.removeFailed');
      }
      if (editingAccountId() === account.id) {
        discardDraft();
      }
      if (discord) {
        await mutateDiscord('reconcileNow', {}).catch(() => {});
      }
      await load(true);
    } catch {
      if (!disposed) errorKey.set('error.removeFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const decidePairing = async (
    account: DiscordChannelAccount,
    pairing: DiscordPairingRecord,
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
    account: DiscordChannelAccount,
    pairing: DiscordPairingRecord,
    enabled: boolean,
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
        proactiveEnabled: enabled,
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

  const filterPairings = (
    predicate: (pairing: DiscordPairingRecord) => boolean,
  ): FlattenedPairing[] => {
    const out: FlattenedPairing[] = [];
    for (const account of accounts()) {
      for (const pairing of account.pairings) {
        if (predicate(pairing)) {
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

  const pendingPairings = (): FlattenedPairing[] => filterPairings((p) => p.decision === 'pending');
  const reviewedPairings = (): FlattenedPairing[] =>
    filterPairings((p) => p.decision === 'approved' || p.decision === 'denied');

  const installationName = (installationId: readonly string[]): string => {
    const key = installationId.join('/');
    const found = installations().find((i) => i.id.join('/') === key);
    return found ? found.name : (installationId[installationId.length - 1] ?? 'maka');
  };

  const mount = () => {
    if (disposed) return;
    mounted = true;
    if (refreshTimer === null) {
      refreshTimer = setInterval(() => {
        if (!disposed && mounted && !busy()) {
          void load(true);
        }
      }, REFRESH_INTERVAL_MS);
    }
    if (loadedOnce) clearError();
    void load(loadedOnce);
  };

  const unmount = () => {
    mounted = false;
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
    testing,
    errorKey,
    testFeedback,
    editingAccountId,
    labelDraft,
    botTokenDraft,
    apiBaseUrlDraft,
    chatScopeDraft,
    confirmRemoveId,
    isDirty,
    canTestForm,
    discardDraft,
    startEdit,
    load,
    saveForm,
    testConnection,
    toggleAccountEnabled,
    removeAccount,
    decidePairing,
    setPairingProactive,
    pendingPairings,
    reviewedPairings,
    installationName,
    mount,
    unmount,
    dispose,
  };
}
