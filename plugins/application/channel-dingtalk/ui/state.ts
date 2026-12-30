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
  DINGTALK_CHANNEL_KIND,
  DINGTALK_DEFAULT_API_BASE_URL,
  DINGTALK_PACKAGE_ID,
  type DingTalkChatScope,
  type TestConnectionOutput,
} from '../contract.js';
import {
  normalizeApiBaseUrl,
  readDingTalkConfigFields,
  serializeDingTalkCredential,
} from '../protocol.js';
import type { DingTalkMessageKey } from './i18n';

export type PairingDecision = 'pending' | 'approved' | 'denied';

export interface DingTalkPairingRecord {
  readonly conversationId: string;
  readonly senderId: string;
  readonly decision: PairingDecision;
  readonly generation: number;
  readonly replyDelivered: boolean;
  readonly proactiveEnabled: boolean;
  readonly updatedAt: number;
}

export interface DingTalkChannelAccount {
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
  readonly pairings: readonly DingTalkPairingRecord[];
}

export interface BakaInstallationOption {
  readonly id: string[];
  readonly name: string;
}

interface ChannelQuerySnapshot {
  readonly channels: readonly DingTalkChannelAccount[];
  readonly installations: readonly BakaInstallationOption[];
}

type ChannelUpdated =
  | { kind: 'applied'; revision: number; generation: number }
  | { kind: 'conflict' }
  | { kind: 'rejected' };

export interface FlattenedPairing {
  readonly key: string;
  readonly account: DingTalkChannelAccount;
  readonly pairing: DingTalkPairingRecord;
}

export interface TestFeedback {
  readonly ok: boolean;
  readonly apiBaseUrl?: string;
  readonly streamReady?: boolean;
  readonly detail?: string;
  readonly accountId?: string | null;
}

export interface ValidatedFormFields {
  readonly clientId: string;
  readonly clientSecret: string;
  readonly normalizedApiBaseUrl: string;
  readonly customApiBaseUrl: string;
}

export type FormValidationResult =
  | {
      readonly ok: true;
      readonly fields: ValidatedFormFields;
      readonly existing: DingTalkChannelAccount | null;
    }
  | {
      readonly ok: false;
      readonly errorKey: DingTalkMessageKey;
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

export const readAccountConfig = (account: DingTalkChannelAccount) =>
  readDingTalkConfigFields(account.config);

export function accountDisplayLabel(account: DingTalkChannelAccount, fallback: string): string {
  const cfg = readAccountConfig(account);
  return cfg.label || cfg.clientId || fallback;
}

export function validateDingTalkForm(input: {
  clientId: string;
  clientSecret: string;
  apiBaseUrl: string;
  existing: DingTalkChannelAccount | null;
  requireEnabledForSavedSecret: boolean;
}): FormValidationResult {
  const clientId = input.clientId.trim();
  const clientSecret = input.clientSecret.trim();
  const rawApiBaseUrl = input.apiBaseUrl.trim();

  if (!clientId) {
    return { ok: false, errorKey: 'error.clientIdRequired' };
  }

  let normalizedApiBaseUrl: string = DINGTALK_DEFAULT_API_BASE_URL;
  let customApiBaseUrl = '';
  if (rawApiBaseUrl) {
    try {
      normalizedApiBaseUrl = normalizeApiBaseUrl(rawApiBaseUrl);
      customApiBaseUrl = normalizedApiBaseUrl;
    } catch {
      return { ok: false, errorKey: 'error.invalidApiBaseUrl' };
    }
  }

  if (!clientSecret) {
    const existing = input.existing;
    if (!existing || !existing.credentialConfigured) {
      return { ok: false, errorKey: 'error.clientSecretRequired' };
    }
    if (input.requireEnabledForSavedSecret && !existing.enabled) {
      return { ok: false, errorKey: 'error.clientSecretRequired' };
    }
    if (input.requireEnabledForSavedSecret) {
      const saved = readAccountConfig(existing);
      let savedNormalized: string = DINGTALK_DEFAULT_API_BASE_URL;
      try {
        savedNormalized = normalizeApiBaseUrl(saved.apiBaseUrl);
      } catch {
        savedNormalized = saved.apiBaseUrl;
      }
      if (clientId !== saved.clientId || normalizedApiBaseUrl !== savedNormalized) {
        return { ok: false, errorKey: 'error.clientSecretRequired' };
      }
    }
  }

  return {
    ok: true,
    fields: {
      clientId,
      clientSecret,
      normalizedApiBaseUrl,
      customApiBaseUrl,
    },
    existing: input.existing,
  };
}

export function createDingTalkSettingsStore(
  settings: UiService | undefined,
  dingtalk: UiService | undefined,
  host?: Pick<UiHost, 'settingsMutation'> | undefined,
) {
  const accounts = signal<readonly DingTalkChannelAccount[]>([]);
  const installations = signal<readonly BakaInstallationOption[]>([]);
  const loading = signal(true);
  const busy = signal(false);
  const testingId = signal<string | null>(null);
  const errorKey = signal<DingTalkMessageKey | null>(null);
  const testFeedback = signal<TestFeedback | null>(null);
  const confirmRemoveId = signal<string | null>(null);

  const editingAccountId = signal<string | null>(null);
  const labelDraft = signal('');
  const clientIdDraft = signal('');
  const clientSecretDraft = signal('');
  const apiBaseUrlDraft = signal('');
  const chatScopeDraft = signal<DingTalkChatScope>('p2p_and_group_mentions');

  let disposed = false;
  let mountedCount = 0;
  let refreshTimer: ReturnType<typeof setInterval> | null = null;
  let loadGeneration = 0;

  const testing = (): boolean => testingId() !== null;

  const currentEditing = (): DingTalkChannelAccount | null => {
    const id = editingAccountId();
    if (!id) return null;
    return accounts().find((a) => a.id === id) ?? null;
  };

  const resetForm = () => {
    editingAccountId.set(null);
    labelDraft.set('');
    clientIdDraft.set('');
    clientSecretDraft.set('');
    apiBaseUrlDraft.set('');
    chatScopeDraft.set('p2p_and_group_mentions');
    errorKey.set(null);
    testFeedback.set(null);
  };

  const startEdit = (account: DingTalkChannelAccount) => {
    const cfg = readAccountConfig(account);
    editingAccountId.set(account.id);
    labelDraft.set(cfg.label);
    clientIdDraft.set(cfg.clientId);
    clientSecretDraft.set('');
    apiBaseUrlDraft.set(cfg.apiBaseUrl);
    chatScopeDraft.set(cfg.chatScope);
    errorKey.set(null);
    testFeedback.set(null);
    confirmRemoveId.set(null);
  };

  const isDirty = (): boolean => {
    const existing = currentEditing();
    if (!existing) {
      return Boolean(
        labelDraft().trim() ||
          clientIdDraft().trim() ||
          clientSecretDraft().trim() ||
          apiBaseUrlDraft().trim() ||
          chatScopeDraft() !== 'p2p_and_group_mentions',
      );
    }
    const cfg = readAccountConfig(existing);
    return (
      labelDraft().trim() !== cfg.label ||
      clientIdDraft().trim() !== cfg.clientId ||
      clientSecretDraft().trim().length > 0 ||
      apiBaseUrlDraft().trim() !== cfg.apiBaseUrl ||
      chatScopeDraft() !== cfg.chatScope
    );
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

  const runBusy = async (fallbackError: DingTalkMessageKey, fn: () => Promise<void>) => {
    if (busy() || disposed) return;
    busy.set(true);
    errorKey.set(null);
    try {
      await fn();
    } catch {
      if (!disposed) errorKey.set(fallbackError);
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  let loadedOnce = false;
  const load = async (silent = false) => {
    if (!settings || disposed) {
      if (!disposed) loading.set(false);
      return;
    }
    const gen = ++loadGeneration;
    if (!silent) loading.set(true);
    try {
      const snap = (await settings.query('channelQuery', {
        channelKind: DINGTALK_CHANNEL_KIND,
      })) as ChannelQuerySnapshot;
      if (disposed || gen !== loadGeneration) return;
      const own = (snap.channels ?? []).filter(
        (acc) =>
          acc.providerPackage === DINGTALK_PACKAGE_ID && acc.channelKind === DINGTALK_CHANNEL_KIND,
      );
      accounts.set(own);
      installations.set(snap.installations ?? []);
      loadedOnce = true;
      if (!silent || errorKey() === 'error.loadFailed') errorKey.set(null);
      if (editingAccountId() && !own.some((a) => a.id === editingAccountId())) {
        resetForm();
      }
    } catch {
      if (!disposed && !silent) errorKey.set('error.loadFailed');
    } finally {
      if (!disposed && gen === loadGeneration) loading.set(false);
    }
  };

  const validateTestableForm = (): FormValidationResult =>
    validateDingTalkForm({
      clientId: clientIdDraft(),
      clientSecret: clientSecretDraft(),
      apiBaseUrl: apiBaseUrlDraft(),
      existing: currentEditing(),
      requireEnabledForSavedSecret: true,
    });

  const validateSaveableForm = (): FormValidationResult =>
    validateDingTalkForm({
      clientId: clientIdDraft(),
      clientSecret: clientSecretDraft(),
      apiBaseUrl: apiBaseUrlDraft(),
      existing: currentEditing(),
      requireEnabledForSavedSecret: false,
    });

  const applyTestResult = (res: TestConnectionOutput, accountId: string | null) => {
    testFeedback.set({
      ok: res.ok,
      apiBaseUrl: res.apiBaseUrl,
      streamReady: res.streamReady,
      detail: res.message ?? res.errorCode,
      accountId,
    });
  };

  const canTestForm = (): boolean => !busy() && !testing() && validateTestableForm().ok;

  const saveForm = async (): Promise<boolean> => {
    if (busy() || testing() || disposed) return false;
    if (!settings || !host) {
      errorKey.set('error.serviceUnavailable');
      return false;
    }
    errorKey.set(null);
    testFeedback.set(null);

    const validated = validateSaveableForm();
    if (!validated.ok) {
      errorKey.set(validated.errorKey);
      return false;
    }

    const { fields, existing } = validated;
    const targetInst = existing ? null : installations()[0];
    if (!existing && !targetInst) {
      errorKey.set('account.noInstallation');
      return false;
    }

    const label = labelDraft().trim();
    const config: Record<string, unknown> = {
      clientId: fields.clientId,
      chatScope: chatScopeDraft(),
      ...(label ? { label } : {}),
      ...(fields.customApiBaseUrl ? { apiBaseUrl: fields.customApiBaseUrl } : {}),
    };

    let applied = false;
    await runBusy('error.saveFailed', async () => {
      const updated = await mutateSettings<ChannelUpdated>(
        'channelSave',
        {
          id: existing ? existing.id : generateUuid(),
          expectedRevision: existing ? existing.revision : 0,
          installationId: existing ? existing.installationId : targetInst!.id,
          providerPackage: DINGTALK_PACKAGE_ID,
          channelKind: DINGTALK_CHANNEL_KIND,
          enabled: existing ? existing.enabled : true,
          config,
          credential: fields.clientSecret ? 'replace' : 'keep',
          resetGeneration: existing?.status === 'error',
          resetPairings: false,
        },
        fields.clientSecret ? serializeDingTalkCredential(fields.clientSecret) : null,
      );
      if (updated.kind !== 'applied') {
        errorKey.set(updated.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
        await load(true);
        return;
      }
      if (dingtalk) await dingtalk.mutation('reconcileNow', {}).catch(() => {});
      if (!disposed) resetForm();
      await load(true);
      applied = true;
    });
    return applied;
  };

  const testFormConnection = async (): Promise<void> => {
    if (busy() || testing() || disposed) return;
    if (!dingtalk) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    errorKey.set(null);
    testFeedback.set(null);

    const validated = validateTestableForm();
    if (!validated.ok) {
      errorKey.set(validated.errorKey);
      return;
    }

    const { fields, existing } = validated;
    testingId.set('form');
    try {
      await runBusy('error.testFailed', async () => {
        const res = (await dingtalk.query('testConnection', {
          ...(existing ? { accountId: existing.id, generation: existing.generation } : {}),
          clientId: fields.clientId,
          ...(fields.clientSecret ? { clientSecret: fields.clientSecret } : {}),
          ...(fields.customApiBaseUrl ? { apiBaseUrl: fields.customApiBaseUrl } : {}),
        })) as TestConnectionOutput;
        if (disposed) return;
        applyTestResult(res, existing?.id ?? null);
      });
    } finally {
      if (!disposed) testingId.set(null);
    }
  };

  const testAccountConnection = async (account: DingTalkChannelAccount): Promise<void> => {
    if (busy() || testing() || disposed || !account.enabled || !account.credentialConfigured) {
      return;
    }
    if (!dingtalk) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    testFeedback.set(null);
    testingId.set(account.id);
    try {
      await runBusy('error.testFailed', async () => {
        const res = (await dingtalk.query('testConnection', {
          accountId: account.id,
          generation: account.generation,
        })) as TestConnectionOutput;
        if (disposed) return;
        applyTestResult(res, account.id);
      });
    } finally {
      if (!disposed) testingId.set(null);
    }
  };

  const toggleAccountEnabled = (account: DingTalkChannelAccount) =>
    runBusy('error.saveFailed', async () => {
      const res = await mutateSettings<ChannelUpdated>('channelSave', {
        id: account.id,
        expectedRevision: account.revision,
        installationId: account.installationId,
        providerPackage: DINGTALK_PACKAGE_ID,
        channelKind: DINGTALK_CHANNEL_KIND,
        enabled: !account.enabled,
        config: account.config,
        credential: 'keep',
        resetGeneration: false,
        resetPairings: false,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
      }
      if (dingtalk) await dingtalk.mutation('reconcileNow', {}).catch(() => {});
      await load(true);
    });

  const removeAccount = (account: DingTalkChannelAccount) =>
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
      if (dingtalk) await dingtalk.mutation('reconcileNow', {}).catch(() => {});
      await load(true);
    });

  const pairMutation = (
    account: DingTalkChannelAccount,
    pairing: DingTalkPairingRecord,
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
    loading,
    busy,
    testing,
    testingId,
    errorKey,
    testFeedback,
    confirmRemoveId,
    editingAccountId,
    labelDraft,
    clientIdDraft,
    clientSecretDraft,
    apiBaseUrlDraft,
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
      account: DingTalkChannelAccount,
      pairing: DingTalkPairingRecord,
      decision: 'approved' | 'denied',
    ) => pairMutation(account, pairing, decision),
    setPairingProactive: (
      account: DingTalkChannelAccount,
      pairing: DingTalkPairingRecord,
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

export type DingTalkSettingsStore = ReturnType<typeof createDingTalkSettingsStore>;

export function attachDingTalkSettingsNavigation<Element>(
  input: SettingsPageInput<Element> | undefined,
  store: Pick<DingTalkSettingsStore, 'isDirty' | 'resetForm' | 'busy' | 'editingAccountId'>,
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
