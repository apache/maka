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
  FEISHU_CHANNEL_KIND,
  FEISHU_PACKAGE_ID,
  type AccountProfilesOutput,
  type FeishuAccountProfile,
  type FeishuChatScope,
  type FeishuDomain,
  type TestConnectionOutput,
} from '../contract.js';
import {
  normalizeCustomBaseUrl,
  readFeishuConfigFields,
  serializeFeishuCredential,
} from '../protocol.js';
import type { FeishuMessageKey } from './i18n';

export type PairingDecision = 'pending' | 'approved' | 'denied';

export interface FeishuPairingRecord {
  readonly conversationId: string;
  readonly senderId: string;
  readonly decision: PairingDecision;
  readonly generation: number;
  readonly replyDelivered: boolean;
  readonly proactiveEnabled: boolean;
  readonly updatedAt: number;
}

export interface FeishuChannelAccount {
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
  readonly pairings: readonly FeishuPairingRecord[];
}

export interface BakaInstallationOption {
  readonly id: string[];
  readonly name: string;
}

interface ChannelQuerySnapshot {
  readonly channels: readonly FeishuChannelAccount[];
  readonly installations: readonly BakaInstallationOption[];
}

type ChannelUpdated =
  | { kind: 'applied'; revision: number; generation: number }
  | { kind: 'conflict' }
  | { kind: 'rejected' };

export interface FlattenedPairing {
  readonly key: string;
  readonly account: FeishuChannelAccount;
  readonly pairing: FeishuPairingRecord;
}

export interface TestFeedback {
  readonly ok: boolean;
  readonly botName?: string;
  readonly botOpenId?: string;
  readonly baseUrl?: string;
  readonly detail?: string;
  readonly accountId?: string | null;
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

export const readAccountConfig = (account: FeishuChannelAccount) =>
  readFeishuConfigFields(account.config);

export function accountDisplayLabel(
  account: FeishuChannelAccount,
  fallback: string,
  profiles?: Readonly<Record<string, FeishuAccountProfile>>,
): string {
  const cfg = readAccountConfig(account);
  return cfg.label || profiles?.[account.id]?.botName?.trim() || cfg.appId || fallback;
}

export function createFeishuSettingsStore(
  settings: UiService | undefined,
  feishu: UiService | undefined,
  host?: Pick<UiHost, 'settingsMutation'> | undefined,
) {
  const accounts = signal<readonly FeishuChannelAccount[]>([]);
  const installations = signal<readonly BakaInstallationOption[]>([]);
  const profiles = signal<Record<string, FeishuAccountProfile>>({});
  const loading = signal(true);
  const busy = signal(false);
  const testingId = signal<string | null>(null);
  const errorKey = signal<FeishuMessageKey | null>(null);
  const testFeedback = signal<TestFeedback | null>(null);
  const confirmRemoveId = signal<string | null>(null);

  const editingAccountId = signal<string | null>(null);
  const labelDraft = signal('');
  const appIdDraft = signal('');
  const appSecretDraft = signal('');
  const domainDraft = signal<FeishuDomain>('feishu');
  const baseUrlDraft = signal('');
  const chatScopeDraft = signal<FeishuChatScope>('p2p');

  let disposed = false;
  let mountedCount = 0;
  let refreshTimer: ReturnType<typeof setInterval> | null = null;

  const currentEditing = () => {
    const id = editingAccountId();
    return id ? (accounts().find((a) => a.id === id) ?? null) : null;
  };

  const applyTestResult = (res: TestConnectionOutput, accountId: string | null) => {
    testFeedback.set({
      ok: res.ok,
      ...(res.botName ? { botName: res.botName } : {}),
      ...(res.botOpenId ? { botOpenId: res.botOpenId } : {}),
      ...(res.baseUrl ? { baseUrl: res.baseUrl } : {}),
      ...(res.message ? { detail: res.message } : {}),
      accountId,
    });
  };

  const resetForm = () => {
    editingAccountId.set(null);
    labelDraft.set('');
    appIdDraft.set('');
    appSecretDraft.set('');
    domainDraft.set('feishu');
    baseUrlDraft.set('');
    chatScopeDraft.set('p2p');
    testFeedback.set(null);
    errorKey.set(null);
  };

  const startEdit = (account: FeishuChannelAccount) => {
    if (busy() || disposed) return;
    const cfg = readAccountConfig(account);
    editingAccountId.set(account.id);
    labelDraft.set(cfg.label);
    appIdDraft.set(cfg.appId);
    appSecretDraft.set('');
    domainDraft.set(cfg.domain);
    baseUrlDraft.set(cfg.baseUrl);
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
        appIdDraft().trim() !== '' ||
        appSecretDraft().trim() !== '' ||
        domainDraft() !== 'feishu' ||
        baseUrlDraft().trim() !== '' ||
        chatScopeDraft() !== 'p2p'
      );
    }
    if (!existing) {
      return (
        labelDraft().trim() !== '' ||
        appIdDraft().trim() !== '' ||
        appSecretDraft().trim() !== '' ||
        baseUrlDraft().trim() !== ''
      );
    }
    const saved = readAccountConfig(existing);
    return (
      labelDraft().trim() !== saved.label ||
      appIdDraft().trim() !== saved.appId ||
      domainDraft() !== saved.domain ||
      (domainDraft() === 'custom' && baseUrlDraft().trim() !== saved.baseUrl) ||
      chatScopeDraft() !== saved.chatScope ||
      appSecretDraft().trim() !== ''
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
          channelKind: FEISHU_CHANNEL_KIND,
        }) as Promise<ChannelQuerySnapshot>,
        feishu
          ? (feishu
              .query('accountProfiles', {})
              .catch(() => null) as Promise<AccountProfilesOutput | null>)
          : Promise.resolve(null),
      ]);
      if (disposed) return;
      const own = (snapshot.channels ?? []).filter(
        (ch) => ch.providerPackage === FEISHU_PACKAGE_ID && ch.channelKind === FEISHU_CHANNEL_KIND,
      );
      accounts.set(own);
      installations.set(snapshot.installations ?? []);
      loadedOnce = true;

      const validIds = new Set(own.map((ch) => ch.id));
      const nextProfiles: Record<string, FeishuAccountProfile> = {};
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

  const runBusy = async (fallbackErr: FeishuMessageKey, fn: () => Promise<void>) => {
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

  const validateFormFields = () => {
    const appId = appIdDraft().trim();
    if (!appId) {
      errorKey.set('error.appIdRequired');
      return null;
    }
    const domain = domainDraft();
    let normalizedBaseUrl: string | undefined;
    if (domain === 'custom') {
      try {
        normalizedBaseUrl = normalizeCustomBaseUrl(baseUrlDraft());
      } catch {
        errorKey.set('error.invalidBaseUrl');
        return null;
      }
    }
    return { appId, appSecret: appSecretDraft().trim(), domain, normalizedBaseUrl };
  };

  const saveForm = async (): Promise<boolean> => {
    if (busy() || disposed) return false;
    if (!settings || !host) {
      errorKey.set('error.serviceUnavailable');
      return false;
    }
    errorKey.set(null);
    testFeedback.set(null);

    const existing = currentEditing();
    const fields = validateFormFields();
    if (!fields) return false;
    if ((!existing || !existing.credentialConfigured) && !fields.appSecret) {
      errorKey.set('error.appSecretRequired');
      return false;
    }
    const targetInst = existing ? null : installations()[0];
    if (!existing && !targetInst) {
      errorKey.set('account.noInstallation');
      return false;
    }

    const label = labelDraft().trim();
    const config: Record<string, unknown> = {
      appId: fields.appId,
      domain: fields.domain,
      chatScope: chatScopeDraft(),
      ...(label ? { label } : {}),
      ...(fields.domain === 'custom' && fields.normalizedBaseUrl
        ? { baseUrl: fields.normalizedBaseUrl }
        : {}),
    };

    let applied = false;
    await runBusy('error.saveFailed', async () => {
      const updated = await mutateSettings<ChannelUpdated>(
        'channelSave',
        {
          id: existing ? existing.id : generateUuid(),
          expectedRevision: existing ? existing.revision : 0,
          installationId: existing ? existing.installationId : targetInst!.id,
          providerPackage: FEISHU_PACKAGE_ID,
          channelKind: FEISHU_CHANNEL_KIND,
          enabled: existing ? existing.enabled : true,
          config,
          credential: fields.appSecret ? 'replace' : 'keep',
          resetGeneration: false,
          resetPairings: false,
        },
        fields.appSecret ? serializeFeishuCredential(fields.appSecret) : null,
      );
      if (updated.kind !== 'applied') {
        errorKey.set(updated.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
        await load(true);
        return;
      }
      if (feishu) await feishu.mutation('reconcileNow', {}).catch(() => {});
      if (!disposed) resetForm();
      await load(true);
      applied = true;
    });
    return applied;
  };

  const canTestForm = (): boolean => {
    if (busy() || !appIdDraft().trim()) return false;
    const domain = domainDraft();
    let normalizedBaseUrl: string | undefined;
    if (domain === 'custom') {
      if (!baseUrlDraft().trim()) return false;
      try {
        normalizedBaseUrl = normalizeCustomBaseUrl(baseUrlDraft());
      } catch {
        return false;
      }
    }
    if (appSecretDraft().trim()) return true;
    const existing = currentEditing();
    if (!existing || !existing.enabled || !existing.credentialConfigured) return false;
    const saved = readAccountConfig(existing);
    return (
      appIdDraft().trim() === saved.appId &&
      domain === saved.domain &&
      (domain !== 'custom' || (normalizedBaseUrl ?? '') === saved.baseUrl)
    );
  };

  const testFormConnection = async (): Promise<void> => {
    if (busy() || disposed) return;
    if (!feishu) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    errorKey.set(null);
    testFeedback.set(null);

    const existing = currentEditing();
    const fields = validateFormFields();
    if (!fields) return;
    if (!fields.appSecret) {
      if (!existing || !existing.credentialConfigured || !existing.enabled) {
        errorKey.set('error.appSecretRequired');
        return;
      }
      const saved = readAccountConfig(existing);
      if (
        fields.appId !== saved.appId ||
        fields.domain !== saved.domain ||
        (fields.domain === 'custom' && (fields.normalizedBaseUrl ?? '') !== saved.baseUrl)
      ) {
        errorKey.set('error.appSecretRequired');
        return;
      }
    }

    testingId.set('form');
    try {
      await runBusy('error.testFailed', async () => {
        const res = (await feishu.query('testConnection', {
          ...(existing ? { accountId: existing.id, generation: existing.generation } : {}),
          appId: fields.appId,
          ...(fields.appSecret ? { appSecret: fields.appSecret } : {}),
          domain: fields.domain,
          ...(fields.domain === 'custom' && fields.normalizedBaseUrl
            ? { baseUrl: fields.normalizedBaseUrl }
            : {}),
        })) as TestConnectionOutput;
        if (disposed) return;
        applyTestResult(res, existing?.id ?? null);
        if (res.ok && existing && !fields.appSecret) await load(true);
      });
    } finally {
      if (!disposed) testingId.set(null);
    }
  };

  const testAccountConnection = async (account: FeishuChannelAccount): Promise<void> => {
    if (busy() || disposed || !account.enabled || !account.credentialConfigured) return;
    if (!feishu) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    testFeedback.set(null);
    testingId.set(account.id);
    try {
      await runBusy('error.testFailed', async () => {
        const res = (await feishu.query('testConnection', {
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

  const toggleAccountEnabled = (account: FeishuChannelAccount) =>
    runBusy('error.saveFailed', async () => {
      const res = await mutateSettings<ChannelUpdated>('channelSave', {
        id: account.id,
        expectedRevision: account.revision,
        installationId: account.installationId,
        providerPackage: FEISHU_PACKAGE_ID,
        channelKind: FEISHU_CHANNEL_KIND,
        enabled: !account.enabled,
        config: account.config,
        credential: 'keep',
        resetGeneration: false,
        resetPairings: false,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
      }
      if (feishu) await feishu.mutation('reconcileNow', {}).catch(() => {});
      await load(true);
    });

  const removeAccount = (account: FeishuChannelAccount) =>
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
      if (feishu) await feishu.mutation('reconcileNow', {}).catch(() => {});
      await load(true);
    });

  const pairMutation = (
    account: FeishuChannelAccount,
    pairing: FeishuPairingRecord,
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
    testingId,
    errorKey,
    testFeedback,
    confirmRemoveId,
    editingAccountId,
    labelDraft,
    appIdDraft,
    appSecretDraft,
    domainDraft,
    baseUrlDraft,
    chatScopeDraft,
    isDirty,
    resetForm,
    startEdit,
    load,
    canTestForm,
    saveForm,
    testFormConnection,
    testAccountConnection,
    toggleAccountEnabled,
    removeAccount,
    decidePairing: (
      account: FeishuChannelAccount,
      pairing: FeishuPairingRecord,
      decision: 'approved' | 'denied',
    ) => pairMutation(account, pairing, decision),
    setPairingProactive: (
      account: FeishuChannelAccount,
      pairing: FeishuPairingRecord,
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
          if (!busy() && !disposed) void load(true);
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

export type FeishuSettingsStore = ReturnType<typeof createFeishuSettingsStore>;

/** Attaches unsaved-draft leave protection and busy locking to the parent Settings container. */
export function attachFeishuSettingsNavigation<Element>(
  input: SettingsPageInput<Element> | undefined,
  store: Pick<FeishuSettingsStore, 'isDirty' | 'resetForm' | 'busy' | 'editingAccountId'>,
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
