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

import { Clipboard, signal } from 'nsh';
import type { UiService } from '../../../../packages/plugin-sdk/src/workbench.js';
import { pairingQr } from '../../../../products/maka/workbench/app/pairingQr';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import {
  DEFAULT_ILINK_BASE_URL,
  WECHAT_CHANNEL_KIND,
  WECHAT_PACKAGE_ID,
  type PollQrLoginOutput,
  type StartQrLoginOutput,
} from '../contract.js';
import type { WechatMessageKey } from './i18n';

export type PairingDecision = 'pending' | 'approved' | 'denied';

export interface WechatPairingRecord {
  readonly conversationId: string;
  readonly senderId: string;
  readonly decision: PairingDecision;
  readonly generation: number;
  readonly replyDelivered: boolean;
  readonly updatedAt: number;
}

export interface WechatChannelAccount {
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
  readonly pairings: readonly WechatPairingRecord[];
}

export interface BotInstallationOption {
  readonly id: string[];
  readonly name: string;
}

interface ChannelQuerySnapshot {
  readonly channels: readonly WechatChannelAccount[];
  readonly installations: readonly BotInstallationOption[];
}

type ChannelUpdated =
  | { kind: 'applied'; revision: number; generation: number }
  | { kind: 'conflict' }
  | { kind: 'rejected' };

export type QrFlowStatus =
  | 'idle'
  | 'loading'
  | 'waiting'
  | 'scanned'
  | 'confirmed'
  | 'expired'
  | 'conflict';

export interface QrFlowState {
  readonly status: QrFlowStatus;
  readonly loginId: string | null;
  readonly accountId: string | null;
  readonly generation: number;
  readonly isNewDraft: boolean;
  readonly qrContent: string | null;
  readonly qrMatrix: Uint8Array[] | null;
  readonly expiresAt: number;
  readonly secondsLeft: number;
}

const IDLE_QR: QrFlowState = {
  status: 'idle',
  loginId: null,
  accountId: null,
  generation: 0,
  isNewDraft: false,
  qrContent: null,
  qrMatrix: null,
  expiresAt: 0,
  secondsLeft: 0,
};

export interface FlattenedPairing {
  readonly key: string;
  readonly account: WechatChannelAccount;
  readonly pairing: WechatPairingRecord;
}

const REFRESH_INTERVAL_MS = 3_000;
const QR_POLL_PAUSE_MS = 900;

export function accountDisplayLabel(account: WechatChannelAccount, fallback: string): string {
  const cfg = account.config;
  const label = typeof cfg?.label === 'string' ? cfg.label.trim() : '';
  if (label) return label;
  const botId = typeof cfg?.botId === 'string' ? cfg.botId.trim() : '';
  if (botId) return botId;
  return fallback;
}

export function accountBotId(account: WechatChannelAccount): string | null {
  const botId = typeof account.config?.botId === 'string' ? account.config.botId.trim() : '';
  return botId || null;
}

function generateUuid(): string {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  for (let i = 0; i < 16; i += 1) {
    bytes[i] = Math.floor(Math.random() * 256);
  }
  bytes[6] = (bytes[6]! & 0x0f) | 0x40;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function createWechatSettingsStore(
  settings: UiService | undefined,
  wechat: UiService | undefined,
) {
  const accounts = signal<readonly WechatChannelAccount[]>([]);
  const installations = signal<readonly BotInstallationOption[]>([]);
  const loading = signal(true);
  const busy = signal(false);
  const errorKey = signal<WechatMessageKey | null>(null);
  const labelDraft = signal('');
  const confirmRemoveId = signal<string | null>(null);
  const copiedLink = signal(false);
  const qrFlow = signal<QrFlowState>(IDLE_QR);

  let disposed = false;
  let refreshTimer: ReturnType<typeof setInterval> | null = null;
  let countdownTimer: ReturnType<typeof setInterval> | null = null;
  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  let qrPollRun = 0;

  const clearError = () => errorKey.set(null);

  const stopCountdown = () => {
    if (countdownTimer !== null) {
      clearInterval(countdownTimer);
      countdownTimer = null;
    }
  };

  const startCountdown = (expiresAt: number) => {
    stopCountdown();
    const tick = () => {
      if (disposed) return;
      const cur = qrFlow();
      if (cur.status !== 'waiting' && cur.status !== 'scanned') {
        stopCountdown();
        return;
      }
      const left = Math.max(0, Math.ceil((expiresAt - Date.now()) / 1000));
      qrFlow.set({ ...cur, secondsLeft: left });
    };
    tick();
    countdownTimer = setInterval(tick, 1000);
  };

  const load = async (silent = false): Promise<void> => {
    if (disposed) return;
    if (!settings) {
      loading.set(false);
      errorKey.set('error.serviceUnavailable');
      return;
    }
    if (!silent) loading.set(true);
    try {
      const snapshot = (await settings.query('channelQuery', {
        channelKind: WECHAT_CHANNEL_KIND,
      })) as ChannelQuerySnapshot;
      if (disposed) return;
      const own = (snapshot.channels ?? []).filter(
        (ch) => ch.providerPackage === WECHAT_PACKAGE_ID && ch.channelKind === WECHAT_CHANNEL_KIND,
      );
      accounts.set(own);
      installations.set(snapshot.installations ?? []);
      if (!silent) clearError();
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

  const mutateWechat = async <T>(method: string, input: unknown): Promise<T> => {
    if (!wechat) throw new Error('wechat_unavailable');
    const op = await wechat.mutation(method, input);
    return settingsValue(op.reply) as T;
  };

  const startQrPollLoop = (loginId: string, accountId: string, isNewDraft: boolean) => {
    const run = ++qrPollRun;
    const step = async () => {
      while (!disposed && run === qrPollRun) {
        let res: PollQrLoginOutput;
        try {
          res = await mutateWechat<PollQrLoginOutput>('pollQrLogin', { loginId });
        } catch {
          if (disposed || run !== qrPollRun) return;
          errorKey.set('error.qrPollFailed');
          qrFlow.set({ ...qrFlow(), status: 'expired' });
          stopCountdown();
          return;
        }
        if (disposed || run !== qrPollRun) return;

        if (res.status === 'waiting' || res.status === 'scanned') {
          const left = Math.max(0, Math.ceil((res.expiresAt - Date.now()) / 1000));
          qrFlow.set({
            ...qrFlow(),
            status: res.status,
            expiresAt: res.expiresAt,
            secondsLeft: left,
          });
          await new Promise((resolve) => setTimeout(resolve, QR_POLL_PAUSE_MS));
          continue;
        }

        stopCountdown();
        if (res.status === 'expired' || res.status === 'not_found') {
          qrFlow.set({ ...qrFlow(), status: 'expired', secondsLeft: 0 });
          return;
        }
        if (res.status === 'stale_generation' || res.status === 'revoked') {
          qrFlow.set({ ...qrFlow(), status: 'conflict', secondsLeft: 0 });
          await load(true);
          return;
        }
        if (res.status === 'confirmed') {
          qrFlow.set({
            ...qrFlow(),
            status: 'confirmed',
            qrContent: null,
            qrMatrix: null,
            secondsLeft: 0,
          });
          // Store non-secret display metadata (botId, baseUrl) on the account record.
          await load(true);
          const current = accounts().find((a) => a.id === accountId);
          if (current && !disposed) {
            const nextConfig: Record<string, unknown> = {
              ...current.config,
              botId: res.botId,
              userId: res.userId,
              baseUrl: res.baseUrl,
            };
            const changed =
              current.config.botId !== res.botId ||
              current.config.userId !== res.userId ||
              current.config.baseUrl !== res.baseUrl;
            if (changed) {
              try {
                await mutateSettings<ChannelUpdated>('channelSave', {
                  id: current.id,
                  expectedRevision: current.revision,
                  installationId: current.installationId,
                  providerPackage: WECHAT_PACKAGE_ID,
                  channelKind: WECHAT_CHANNEL_KIND,
                  enabled: true,
                  config: nextConfig,
                  credential: 'keep',
                  resetGeneration: false,
                  resetPairings: false,
                });
              } catch {
                // Credential is already safely stored in Vault; display metadata update is best-effort.
              }
            }
          }
          if (wechat) {
            await mutateWechat('reconcileNow', {}).catch(() => {});
          }
          await load(true);
          if (isNewDraft) {
            labelDraft.set('');
          }
          return;
        }
      }
    };
    void step();
  };

  const launchQrForAccount = async (
    accountId: string,
    generation: number,
    baseUrl: string | null,
    isNewDraft: boolean,
  ): Promise<void> => {
    qrPollRun += 1;
    stopCountdown();
    qrFlow.set({
      ...IDLE_QR,
      status: 'loading',
      accountId,
      generation,
      isNewDraft,
    });
    try {
      const started = await mutateWechat<StartQrLoginOutput>('startQrLogin', {
        accountId,
        generation,
        baseUrl: baseUrl || DEFAULT_ILINK_BASE_URL,
      });
      if (disposed) return;
      const isDataImage = started.qrContent.startsWith('data:image/png;base64,');
      const matrix = isDataImage ? null : pairingQr(started.qrContent);
      const secondsLeft = Math.max(0, Math.ceil((started.expiresAt - Date.now()) / 1000));
      qrFlow.set({
        status: 'waiting',
        loginId: started.loginId,
        accountId,
        generation,
        isNewDraft,
        qrContent: started.qrContent,
        qrMatrix: matrix,
        expiresAt: started.expiresAt,
        secondsLeft,
      });
      startCountdown(started.expiresAt);
      startQrPollLoop(started.loginId, accountId, isNewDraft);
    } catch {
      if (disposed) return;
      qrFlow.set(IDLE_QR);
      errorKey.set('error.qrStartFailed');
    }
  };

  const startNewAccountLogin = async (): Promise<void> => {
    if (busy() || disposed) return;
    if (!settings || !wechat) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    const targetInst = installations()[0];
    if (!targetInst) {
      errorKey.set('account.noInstallation');
      return;
    }
    clearError();
    busy.set(true);
    try {
      const newId = generateUuid();
      const label = labelDraft().trim();
      const config: Record<string, unknown> = {
        baseUrl: DEFAULT_ILINK_BASE_URL,
        ...(label ? { label } : {}),
      };
      const updated = await mutateSettings<ChannelUpdated>('channelSave', {
        id: newId,
        expectedRevision: 0,
        installationId: targetInst.id,
        providerPackage: WECHAT_PACKAGE_ID,
        channelKind: WECHAT_CHANNEL_KIND,
        enabled: true,
        config,
        credential: 'keep',
        resetGeneration: false,
        resetPairings: false,
      });
      if (updated.kind !== 'applied') {
        errorKey.set(updated.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
        await load(true);
        return;
      }
      await load(true);
      await launchQrForAccount(newId, updated.generation, DEFAULT_ILINK_BASE_URL, true);
    } catch {
      if (!disposed) errorKey.set('error.qrStartFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const reloginAccount = async (account: WechatChannelAccount): Promise<void> => {
    if (busy() || disposed) return;
    if (!settings || !wechat) {
      errorKey.set('error.serviceUnavailable');
      return;
    }
    clearError();
    busy.set(true);
    try {
      let generation = account.generation;
      if (!account.enabled) {
        const enabledRes = await mutateSettings<ChannelUpdated>('channelSave', {
          id: account.id,
          expectedRevision: account.revision,
          installationId: account.installationId,
          providerPackage: WECHAT_PACKAGE_ID,
          channelKind: WECHAT_CHANNEL_KIND,
          enabled: true,
          config: account.config,
          credential: 'keep',
          resetGeneration: true,
          resetPairings: false,
        });
        if (enabledRes.kind !== 'applied') {
          errorKey.set(enabledRes.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
          await load(true);
          return;
        }
        generation = enabledRes.generation;
      } else {
        const bumped = await mutateSettings<ChannelUpdated>('channelBumpGeneration', {
          id: account.id,
          expectedRevision: account.revision,
        });
        if (bumped.kind !== 'applied') {
          errorKey.set(bumped.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
          await load(true);
          return;
        }
        generation = bumped.generation;
      }
      await load(true);
      const baseUrl =
        typeof account.config?.baseUrl === 'string' && account.config.baseUrl.trim()
          ? account.config.baseUrl.trim()
          : DEFAULT_ILINK_BASE_URL;
      await launchQrForAccount(account.id, generation, baseUrl, false);
    } catch {
      if (!disposed) errorKey.set('error.qrStartFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const regenerateQr = async (): Promise<void> => {
    const cur = qrFlow();
    if (!cur.accountId || busy() || disposed) return;
    const acc = accounts().find((a) => a.id === cur.accountId);
    if (!acc) {
      qrFlow.set(IDLE_QR);
      return;
    }
    const baseUrl =
      typeof acc.config?.baseUrl === 'string' && acc.config.baseUrl.trim()
        ? acc.config.baseUrl.trim()
        : DEFAULT_ILINK_BASE_URL;
    await launchQrForAccount(acc.id, acc.generation, baseUrl, cur.isNewDraft);
  };

  const cancelQrLogin = async (): Promise<void> => {
    const cur = qrFlow();
    qrPollRun += 1;
    stopCountdown();
    qrFlow.set(IDLE_QR);
    if (cur.loginId && wechat) {
      await mutateWechat('cancelQrLogin', { loginId: cur.loginId }).catch(() => {});
    }
    if (cur.isNewDraft && cur.accountId && settings) {
      const draft = accounts().find((a) => a.id === cur.accountId);
      if (draft && !draft.credentialConfigured) {
        await mutateSettings('channelRemove', {
          id: draft.id,
          expectedRevision: draft.revision,
        }).catch(() => {});
        await load(true);
      }
    }
  };

  const toggleAccountEnabled = async (account: WechatChannelAccount): Promise<void> => {
    if (busy() || disposed) return;
    clearError();
    busy.set(true);
    try {
      const res = await mutateSettings<ChannelUpdated>('channelSave', {
        id: account.id,
        expectedRevision: account.revision,
        installationId: account.installationId,
        providerPackage: WECHAT_PACKAGE_ID,
        channelKind: WECHAT_CHANNEL_KIND,
        enabled: !account.enabled,
        config: account.config,
        credential: 'keep',
        resetGeneration: false,
        resetPairings: false,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
      }
      if (wechat) {
        await mutateWechat('reconcileNow', {}).catch(() => {});
      }
      await load(true);
    } catch {
      if (!disposed) errorKey.set('error.saveFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const removeAccount = async (account: WechatChannelAccount): Promise<void> => {
    if (busy() || disposed) return;
    clearError();
    busy.set(true);
    confirmRemoveId.set(null);
    try {
      if (qrFlow().accountId === account.id) {
        const loginId = qrFlow().loginId;
        qrPollRun += 1;
        stopCountdown();
        qrFlow.set(IDLE_QR);
        if (loginId && wechat) {
          await mutateWechat('cancelQrLogin', { loginId }).catch(() => {});
        }
      }
      const res = await mutateSettings<ChannelUpdated>('channelRemove', {
        id: account.id,
        expectedRevision: account.revision,
      });
      if (res.kind !== 'applied') {
        errorKey.set(res.kind === 'conflict' ? 'error.conflict' : 'error.removeFailed');
      }
      if (wechat) {
        await mutateWechat('reconcileNow', {}).catch(() => {});
      }
      await load(true);
    } catch {
      if (!disposed) errorKey.set('error.removeFailed');
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const decidePairing = async (
    account: WechatChannelAccount,
    pairing: WechatPairingRecord,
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

  const copyQrLink = async (link: string): Promise<void> => {
    try {
      await Clipboard.writeText(link);
      if (disposed) return;
      copiedLink.set(true);
      if (copyTimer !== null) clearTimeout(copyTimer);
      copyTimer = setTimeout(() => {
        if (!disposed) copiedLink.set(false);
      }, 2000);
    } catch {
      // Ignore clipboard write failure on unsupported shells.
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
    void load(false);
    if (refreshTimer === null) {
      refreshTimer = setInterval(() => {
        if (!disposed) void load(true);
      }, REFRESH_INTERVAL_MS);
    }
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
    stopCountdown();
    qrPollRun += 1;
    if (copyTimer !== null) {
      clearTimeout(copyTimer);
      copyTimer = null;
    }
    const activeLogin = qrFlow().loginId;
    if (activeLogin && wechat) {
      void mutateWechat('cancelQrLogin', { loginId: activeLogin }).catch(() => {});
    }
  };

  return {
    accounts,
    installations,
    loading,
    busy,
    errorKey,
    labelDraft,
    confirmRemoveId,
    copiedLink,
    qrFlow,
    pendingPairings,
    reviewedPairings,
    installationName,
    load,
    startNewAccountLogin,
    reloginAccount,
    regenerateQr,
    cancelQrLogin,
    toggleAccountEnabled,
    removeAccount,
    decidePairing,
    copyQrLink,
    mount,
    unmount,
    dispose,
  };
}

export type WechatSettingsStore = ReturnType<typeof createWechatSettingsStore>;
