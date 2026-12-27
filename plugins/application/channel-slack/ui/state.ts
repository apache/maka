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
import type {
  SettingsPageInput,
  SettingsPageNavigation,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { createSettingsDiscard } from '../../../../products/maka/workbench/app/settingsDiscard';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import {
  SLACK_CHANNEL_KIND,
  SLACK_PACKAGE_ID,
  type AccountProfilesOutput,
  type SlackAccountProfile,
  type SlackChatScope,
  type TestConnectionInput,
  type TestConnectionOutput,
} from '../contract.js';
import {
  normalizeSlackApiBaseUrl,
  normalizeSlackToken,
  readSlackConfigFields,
  serializeSlackCredentials,
} from '../protocol.js';
import type { SlackMessageKey } from './i18n';

export type PairingDecision = 'pending' | 'approved' | 'denied';

export interface SlackPairingRecord {
  readonly conversationId: string;
  readonly senderId: string;
  readonly decision: PairingDecision;
  readonly generation: number;
  readonly replyDelivered: boolean;
  readonly proactiveEnabled: boolean;
  readonly updatedAt: number;
}

export interface SlackChannelAccount {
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
  readonly pairings: readonly SlackPairingRecord[];
}

export interface BakaInstallationOption {
  readonly id: string[];
  readonly name: string;
}

interface ChannelQuerySnapshot {
  readonly channels: readonly SlackChannelAccount[];
  readonly installations: readonly BakaInstallationOption[];
}

type ChannelUpdated =
  | { kind: 'applied'; revision: number; generation: number }
  | { kind: 'conflict' }
  | { kind: 'rejected' };

export interface FlattenedPairing {
  readonly key: string;
  readonly account: SlackChannelAccount;
  readonly pairing: SlackPairingRecord;
}

export interface TestFeedback {
  readonly ok: boolean;
  readonly botName?: string;
  readonly botUserId?: string;
  readonly teamName?: string;
  readonly apiBaseUrl?: string;
  readonly detail?: string;
  readonly accountId?: string | null;
}

export type FormTestValidation =
  | {
      readonly ok: true;
      readonly request: TestConnectionInput;
      readonly usingVault: boolean;
      readonly accountId: string | null;
    }
  | {
      readonly ok: false;
      readonly errorKey: SlackMessageKey;
    };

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

export const readAccountConfig = (account: SlackChannelAccount) =>
  readSlackConfigFields(account.config);

export function accountDisplayLabel(
  account: SlackChannelAccount,
  fallback: string,
  profiles?: Readonly<Record<string, SlackAccountProfile>>,
): string {
  const cfg = readAccountConfig(account);
  const profile = profiles?.[account.id];
  if (cfg.label) return cfg.label;
  if (profile?.teamName && profile?.botName) return `${profile.teamName} (@${profile.botName})`;
  if (profile?.botName) return `@${profile.botName}`;
  if (profile?.teamName) return profile.teamName;
  return fallback;
}

export function createSlackSettingsStore(
  settings: UiService | undefined,
  slack: UiService | undefined,
  host?: Pick<UiHost, 'settingsMutation'> | undefined,
) {
  const accounts = signal<readonly SlackChannelAccount[]>([]);
  const installations = signal<readonly BakaInstallationOption[]>([]);
  const profiles = signal<Record<string, SlackAccountProfile>>({});
  const loading = signal(true);
  const busy = signal(false);
  const testingId = signal<string | null>(null);
  const errorKey = signal<SlackMessageKey | null>(null);
  const testFeedback = signal<TestFeedback | null>(null);
  const confirmRemoveId = signal<string | null>(null);

  const editingAccountId = signal<string | null>(null);
  const labelDraft = signal('');
  const botTokenDraft = signal('');
  const appTokenDraft = signal('');
  const apiBaseUrlDraft = signal('');
  const chatScopeDraft = signal<SlackChatScope>('dm');

  let disposed = false;
  let mountedCount = 0;
  let refreshTimer: ReturnType<typeof setInterval> | null = null;

  const testing = () => testingId() !== null;

  const currentEditing = (): SlackChannelAccount | null => {
    const id = editingAccountId();
    return id ? (accounts().find((acc) => acc.id === id) ?? null) : null;
  };

  const resetForm = () => {
    editingAccountId.set(null);
    labelDraft.set('');
    botTokenDraft.set('');
    appTokenDraft.set('');
    apiBaseUrlDraft.set('');
    chatScopeDraft.set('dm');
    testFeedback.set(null);
    errorKey.set(null);
  };

  const startEdit = (account: SlackChannelAccount) => {
    const cfg = readAccountConfig(account);
    editingAccountId.set(account.id);
    labelDraft.set(cfg.label);
    botTokenDraft.set('');
    appTokenDraft.set('');
    apiBaseUrlDraft.set(cfg.apiBaseUrl);
    chatScopeDraft.set(cfg.chatScope);
    testFeedback.set(null);
    confirmRemoveId.set(null);
    errorKey.set(null);
  };

  const isDirty = (): boolean => {
    const existing = currentEditing();
    if (!editingAccountId()) {
      return (
        labelDraft().trim() !== '' ||
        botTokenDraft().trim() !== '' ||
        appTokenDraft().trim() !== '' ||
        apiBaseUrlDraft().trim() !== '' ||
        chatScopeDraft() !== 'dm'
      );
    }
    if (!existing) {
      return (
        labelDraft().trim() !== '' ||
        botTokenDraft().trim() !== '' ||
        appTokenDraft().trim() !== '' ||
        apiBaseUrlDraft().trim() !== ''
      );
    }
    const saved = readAccountConfig(existing);
    return (
      labelDraft().trim() !== saved.label ||
      apiBaseUrlDraft().trim() !== saved.apiBaseUrl ||
      chatScopeDraft() !== saved.chatScope ||
      botTokenDraft().trim() !== '' ||
      appTokenDraft().trim() !== ''
    );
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
          channelKind: SLACK_CHANNEL_KIND,
        }) as Promise<ChannelQuerySnapshot>,
        slack
          ? (slack
              .query('accountProfiles', {})
              .catch(() => null) as Promise<AccountProfilesOutput | null>)
          : Promise.resolve(null),
      ]);
      if (disposed) return;
      const own = (snapshot.channels ?? []).filter(
        (ch) => ch.providerPackage === SLACK_PACKAGE_ID && ch.channelKind === SLACK_CHANNEL_KIND,
      );
      accounts.set(own);
      installations.set(snapshot.installations ?? []);
      loadedOnce = true;

      const validIds = new Set(own.map((ch) => ch.id));
      const nextProfiles: Record<string, SlackAccountProfile> = {};
      for (const [id, p] of Object.entries(profiles())) if (validIds.has(id)) nextProfiles[id] = p;
      for (const p of profilesRes?.profiles ?? []) {
        if (p && typeof p.accountId === 'string' && validIds.has(p.accountId)) {
          nextProfiles[p.accountId] = p;
        }
      }
      profiles.set(nextProfiles);

      const editId = editingAccountId();
      if (editId && !validIds.has(editId)) resetForm();
      if (!silent || errorKey() === 'error.loadFailed') errorKey.set(null);
    } catch {
      if (!disposed && !silent) errorKey.set('error.loadFailed');
    } finally {
      if (!disposed && !silent) loading.set(false);
    }
  };

  const mutateSettings = async <T>(
    method: string,
    input: unknown,
    secret?: string | null,
  ): Promise<T> => {
    if ((secret !== undefined && secret !== null) || (host && method === 'channelSave')) {
      if (!host) throw new Error('settings_host_unavailable');
      const op = (await host.settingsMutation(
        'settings',
        method,
        input,
        secret ?? null,
      )) as UiOperation;
      return settingsValue(op.reply) as T;
    }
    if (!settings) throw new Error('settings_unavailable');
    return settingsValue((await settings.mutation(method, input)).reply) as T;
  };

  const runBusy = async (fallbackErr: SlackMessageKey, fn: () => Promise<void>) => {
    if (busy() || disposed) return;
    errorKey.set(null);
    busy.set(true);
    try {
      await fn();
    } catch {
      if (!disposed) errorKey.set(fallbackErr);
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const validateFormTestRequest = (): FormTestValidation => {
    const rawBaseUrl = apiBaseUrlDraft().trim();
    let normalizedBaseUrl: string;
    try {
      normalizedBaseUrl = normalizeSlackApiBaseUrl(rawBaseUrl);
    } catch {
      return { ok: false, errorKey: 'error.invalidBaseUrl' };
    }

    const rawBot = botTokenDraft().trim();
    const rawApp = appTokenDraft().trim();
    if (Boolean(rawBot) !== Boolean(rawApp)) {
      return { ok: false, errorKey: 'error.bothTokensRequired' };
    }

    const existing = currentEditing();
    if (rawBot && rawApp) {
      const botToken = normalizeSlackToken(rawBot);
      const appToken = normalizeSlackToken(rawApp);
      if (!botToken || !appToken) {
        return { ok: false, errorKey: 'error.invalidTokens' };
      }
      return {
        ok: true,
        usingVault: false,
        accountId: existing?.id ?? null,
        request: {
          ...(existing ? { accountId: existing.id, generation: existing.generation } : {}),
          botToken,
          appToken,
          ...(rawBaseUrl ? { apiBaseUrl: normalizedBaseUrl } : {}),
        },
      };
    }

    if (!existing || !existing.enabled || !existing.credentialConfigured) {
      return { ok: false, errorKey: 'error.tokensRequired' };
    }

    const saved = readAccountConfig(existing);
    let savedNormalizedBaseUrl: string;
    try {
      savedNormalizedBaseUrl = normalizeSlackApiBaseUrl(saved.apiBaseUrl);
    } catch {
      return { ok: false, errorKey: 'error.invalidBaseUrl' };
    }
    if (normalizedBaseUrl !== savedNormalizedBaseUrl) {
      return { ok: false, errorKey: 'error.tokensRequiredForOverride' };
    }

    return {
      ok: true,
      usingVault: true,
      accountId: existing.id,
      request: {
        accountId: existing.id,
        generation: existing.generation,
        ...(rawBaseUrl ? { apiBaseUrl: normalizedBaseUrl } : {}),
      },
    };
  };

  const canTestForm = (): boolean => !busy() && !testing() && validateFormTestRequest().ok;

  const saveForm = async (): Promise<boolean> => {
    if (busy() || testing() || disposed) return false;
    if (!settings || !host) {
      errorKey.set('error.serviceUnavailable');
      return false;
    }
    errorKey.set(null);
    testFeedback.set(null);

    const rawBaseUrl = apiBaseUrlDraft().trim();
    let normalizedBaseUrl: string | undefined;
    if (rawBaseUrl) {
      try {
        normalizedBaseUrl = normalizeSlackApiBaseUrl(rawBaseUrl);
      } catch {
        errorKey.set('error.invalidBaseUrl');
        return false;
      }
    }

    const existing = currentEditing();
    const rawBot = botTokenDraft().trim();
    const rawApp = appTokenDraft().trim();
    if (Boolean(rawBot) !== Boolean(rawApp)) {
      errorKey.set('error.bothTokensRequired');
      return false;
    }

    let serializedSecret: string | null = null;
    if (rawBot && rawApp) {
      const botToken = normalizeSlackToken(rawBot);
      const appToken = normalizeSlackToken(rawApp);
      if (!botToken || !appToken) {
        errorKey.set('error.invalidTokens');
        return false;
      }
      serializedSecret = serializeSlackCredentials({ botToken, appToken });
    } else if (!existing || !existing.credentialConfigured) {
      errorKey.set('error.tokensRequired');
      return false;
    }

    const targetInst = existing ? null : installations()[0];
    if (!existing && !targetInst) {
      errorKey.set('account.noInstallation');
      return false;
    }

    const label = labelDraft().trim();
    const config: Record<string, unknown> = {
      chatScope: chatScopeDraft(),
      ...(label ? { label } : {}),
      ...(normalizedBaseUrl ? { apiBaseUrl: normalizedBaseUrl } : {}),
    };

    let applied = false;
    await runBusy('error.saveFailed', async () => {
      const updated = await mutateSettings<ChannelUpdated>(
        'channelSave',
        {
          id: existing ? existing.id : generateUuid(),
          expectedRevision: existing ? existing.revision : 0,
          installationId: existing ? existing.installationId : targetInst!.id,
          providerPackage: SLACK_PACKAGE_ID,
          channelKind: SLACK_CHANNEL_KIND,
          enabled: existing ? existing.enabled : true,
          config,
          credential: serializedSecret ? 'replace' : 'keep',
          resetGeneration: existing?.status === 'error',
          resetPairings: false,
        },
        serializedSecret,
      );
      if (updated.kind !== 'applied') {
        errorKey.set(updated.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
        await load(true);
        return;
      }
      if (slack) await slack.mutation('reconcileNow', {}).catch(() => {});
      if (!disposed) resetForm();
      await load(true);
      applied = true;
    });
    return applied;
  };

  const applyTestResult = (res: TestConnectionOutput, accountId: string | null) => {
    testFeedback.set({
      ok: res.ok,
      ...(res.botName ? { botName: res.botName } : {}),
      ...(res.botUserId ? { botUserId: res.botUserId } : {}),
      ...(res.teamName ? { teamName: res.teamName } : {}),
      ...(res.apiBaseUrl ? { apiBaseUrl: res.apiBaseUrl } : {}),
      ...(res.message ? { detail: res.message } : {}),
      accountId,
    });
  };

  const testFormConnection = async (): Promise<void> => {
    if (busy() || testing() || disposed) return;
    if (!slack) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    errorKey.set(null);
    testFeedback.set(null);

    const validated = validateFormTestRequest();
    if (!validated.ok) {
      errorKey.set(validated.errorKey);
      return;
    }

    testingId.set('form');
    try {
      await runBusy('error.testFailed', async () => {
        const res = (await slack.query(
          'testConnection',
          validated.request,
        )) as TestConnectionOutput;
        if (disposed) return;
        applyTestResult(res, validated.accountId);
        if (res.ok && validated.usingVault) await load(true);
      });
    } finally {
      if (!disposed) testingId.set(null);
    }
  };

  const testAccountConnection = async (account: SlackChannelAccount): Promise<void> => {
    if (busy() || testing() || disposed || !account.enabled || !account.credentialConfigured)
      return;
    if (!slack) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    testFeedback.set(null);
    testingId.set(account.id);
    try {
      await runBusy('error.testFailed', async () => {
        const res = (await slack.query('testConnection', {
          accountId: account.id,
          generation: account.generation,
        })) as TestConnectionOutput;
        if (disposed) return;
        applyTestResult(res, account.id);
        if (res.ok) await load(true);
      });
    } finally {
      if (!disposed) testingId.set(null);
    }
  };

  const toggleAccountEnabled = (account: SlackChannelAccount) =>
    runBusy('error.saveFailed', async () => {
      const res = await mutateSettings<ChannelUpdated>('channelSave', {
        id: account.id,
        expectedRevision: account.revision,
        installationId: account.installationId,
        providerPackage: SLACK_PACKAGE_ID,
        channelKind: SLACK_CHANNEL_KIND,
        enabled: !account.enabled,
        config: account.config,
        credential: 'keep',
        resetGeneration: false,
        resetPairings: false,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
      }
      if (slack) await slack.mutation('reconcileNow', {}).catch(() => {});
      await load(true);
    });

  const removeAccount = (account: SlackChannelAccount) =>
    runBusy('error.removeFailed', async () => {
      confirmRemoveId.set(null);
      if (editingAccountId() === account.id) resetForm();
      const res = await mutateSettings<ChannelUpdated>('channelRemove', {
        id: account.id,
        expectedRevision: account.revision,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.removeFailed');
      }
      if (slack) await slack.mutation('reconcileNow', {}).catch(() => {});
      await load(true);
    });

  const pairMutation = (
    account: SlackChannelAccount,
    pairing: SlackPairingRecord,
    decision: 'approved' | 'denied',
    proactiveEnabled?: boolean,
  ) =>
    runBusy('error.pairFailed', async () => {
      const res = await mutateSettings<ChannelUpdated>('channelPair', {
        id: account.id,
        expectedRevision: account.revision,
        conversationId: pairing.conversationId,
        senderId: pairing.senderId,
        decision,
        ...(proactiveEnabled !== undefined ? { proactiveEnabled } : {}),
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.pairFailed');
      }
      await load(true);
    });

  const flattenPairings = (pending: boolean): FlattenedPairing[] =>
    accounts()
      .flatMap((account) =>
        account.pairings
          .filter((p) => (p.decision === 'pending') === pending)
          .map((pairing) => ({
            key: `${account.id}:${pairing.conversationId}:${pairing.senderId}`,
            account,
            pairing,
          })),
      )
      .sort((a, b) => b.pairing.updatedAt - a.pairing.updatedAt);

  const stopTimer = () => {
    if (refreshTimer !== null) {
      clearInterval(refreshTimer);
      refreshTimer = null;
    }
  };

  return {
    accounts,
    installations,
    profiles,
    loading,
    busy,
    testing,
    testingId,
    errorKey,
    testFeedback,
    confirmRemoveId,
    editingAccountId,
    labelDraft,
    botTokenDraft,
    appTokenDraft,
    apiBaseUrlDraft,
    chatScopeDraft,
    isDirty,
    resetForm,
    startEdit,
    load,
    validateFormTestRequest,
    canTestForm,
    saveForm,
    testFormConnection,
    testAccountConnection,
    toggleAccountEnabled,
    removeAccount,
    decidePairing: (
      account: SlackChannelAccount,
      pairing: SlackPairingRecord,
      decision: 'approved' | 'denied',
    ) => pairMutation(account, pairing, decision),
    setPairingProactive: (
      account: SlackChannelAccount,
      pairing: SlackPairingRecord,
      enabled: boolean,
    ) =>
      pairing.decision === 'approved'
        ? pairMutation(account, pairing, 'approved', enabled)
        : Promise.resolve(),
    pendingPairings: () => flattenPairings(true),
    reviewedPairings: () => flattenPairings(false),
    mount() {
      mountedCount += 1;
      if (mountedCount === 1) {
        if (loadedOnce) errorKey.set(null);
        void load(loadedOnce);
        refreshTimer = setInterval(() => {
          if (!busy() && !testing() && !disposed) void load(true);
        }, REFRESH_INTERVAL_MS);
      }
    },
    unmount() {
      mountedCount = Math.max(0, mountedCount - 1);
      if (mountedCount === 0) stopTimer();
    },
    dispose() {
      disposed = true;
      stopTimer();
    },
  };
}

export type SlackSettingsStore = ReturnType<typeof createSlackSettingsStore>;

/** Attaches unsaved-draft leave protection and busy locking to the parent Settings container. */
export function attachSlackSettingsNavigation<Element>(
  input: SettingsPageInput<Element> | undefined,
  store: Pick<SlackSettingsStore, 'isDirty' | 'resetForm' | 'busy' | 'editingAccountId'>,
  title: () => string,
  options?: {
    onReset?: () => void;
    back?: () => boolean;
  },
) {
  const discard = createSettingsDiscard(
    () => store.isDirty(),
    () => {
      store.resetForm();
      options?.onReset?.();
    },
  );
  const navigation: SettingsPageNavigation<Element> = {
    title,
    navigation: () => (store.editingAccountId() ? `edit:${store.editingAccountId()}` : ''),
    nested: () => false,
    leave: discard.leave,
    busy: () => store.busy(),
    back() {
      if (discard.back()) return false;
      if (store.editingAccountId()) {
        store.resetForm();
        options?.onReset?.();
        return false;
      }
      if (options?.back?.()) return false;
      return true;
    },
  };
  const detach = input?.settings?.attach(navigation);
  return { discard, navigation, detach: () => detach?.() };
}
