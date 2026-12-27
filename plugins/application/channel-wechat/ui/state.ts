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
  ILINK_CONTEXT_EXPIRED_DETAIL,
  WECHAT_CHANNEL_KIND,
  WECHAT_PACKAGE_ID,
  type AccountProfilesOutput,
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
  readonly proactiveEnabled: boolean;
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

export interface BakaInstallationOption {
  readonly id: string[];
  readonly name: string;
}

interface ChannelQuerySnapshot {
  readonly channels: readonly WechatChannelAccount[];
  readonly installations: readonly BakaInstallationOption[];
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
  readonly hadCredentialBefore: boolean;
  readonly qrContent: string | null;
  readonly qrMatrix: Uint8Array[] | null;
  readonly expiresAt: number;
}

const IDLE_QR: QrFlowState = {
  status: 'idle',
  loginId: null,
  accountId: null,
  generation: 0,
  isNewDraft: false,
  hadCredentialBefore: false,
  qrContent: null,
  qrMatrix: null,
  expiresAt: 0,
};

export interface FlattenedPairing {
  readonly key: string;
  readonly account: WechatChannelAccount;
  readonly pairing: WechatPairingRecord;
}

const REFRESH_INTERVAL_MS = 3_000;
const QR_POLL_PAUSE_MS = 900;

export function accountBotId(
  account: WechatChannelAccount,
  botIds?: Readonly<Record<string, string>>,
): string | null {
  const live = botIds?.[account.id]?.trim();
  if (live) return live;
  const cfgBotId = typeof account.config?.botId === 'string' ? account.config.botId.trim() : '';
  return cfgBotId || null;
}

export type AccountStatusTone = 'success' | 'warning' | 'danger' | 'secondary' | 'muted';

export interface AccountStatusDisplay {
  readonly key: WechatMessageKey;
  readonly params?: Record<string, string | number>;
  readonly tone: AccountStatusTone;
}

export function accountStatusDisplay(account: WechatChannelAccount): AccountStatusDisplay {
  if (!account.enabled) {
    return { key: 'status.disabled', tone: 'muted' };
  }
  switch (account.status) {
    case 'connected':
      if (account.statusDetail === ILINK_CONTEXT_EXPIRED_DETAIL) {
        return { key: 'status.context_expired', tone: 'warning' };
      }
      return { key: 'status.connected', tone: 'success' };
    case 'connecting':
      return { key: 'status.connecting', tone: 'secondary' };
    case 'reconnecting':
      return { key: 'status.reconnecting', tone: 'secondary' };
    case 'session_expired':
      return { key: 'status.session_expired', tone: 'danger' };
    case 'awaiting_login':
      return { key: 'status.awaiting_login', tone: 'secondary' };
    case 'stopped':
      return {
        key: account.credentialConfigured ? 'status.stopped' : 'status.awaiting_login',
        tone: 'muted',
      };
    case 'error':
      return { key: 'status.error', tone: 'danger' };
    default:
      return { key: 'status.unknown', params: { status: account.status }, tone: 'secondary' };
  }
}

export function accountDisplayLabel(
  account: WechatChannelAccount,
  fallback: string,
  botIds?: Readonly<Record<string, string>>,
): string {
  const cfg = account.config;
  const label = typeof cfg?.label === 'string' ? cfg.label.trim() : '';
  if (label) return label;
  const botId = accountBotId(account, botIds);
  if (botId) return botId;
  return fallback;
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
  const installations = signal<readonly BakaInstallationOption[]>([]);
  const botIds = signal<Readonly<Record<string, string>>>({});
  const loading = signal(true);
  const busy = signal(false);
  const errorKey = signal<WechatMessageKey | null>(null);
  const labelDraft = signal('');
  const confirmRemoveId = signal<string | null>(null);
  const copiedLink = signal(false);
  const qrFlow = signal<QrFlowState>(IDLE_QR);
  const qrSecondsLeft = signal(0);

  let disposed = false;
  let mounted = false;
  let mountRun = 0;
  let refreshTimer: ReturnType<typeof setInterval> | null = null;
  let countdownTimer: ReturnType<typeof setInterval> | null = null;
  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  let pollPauseTimer: ReturnType<typeof setTimeout> | null = null;
  let pollPauseResolve: (() => void) | null = null;
  let qrPollRun = 0;

  const clearError = () => errorKey.set(null);

  const stopCountdown = () => {
    if (countdownTimer !== null) {
      clearInterval(countdownTimer);
      countdownTimer = null;
    }
  };

  const stopQrPolling = () => {
    qrPollRun += 1;
    if (pollPauseTimer !== null) {
      clearTimeout(pollPauseTimer);
      pollPauseTimer = null;
    }
    if (pollPauseResolve !== null) {
      const resolve = pollPauseResolve;
      pollPauseResolve = null;
      resolve();
    }
  };

  const waitPollPause = (): Promise<void> =>
    new Promise((resolve) => {
      pollPauseResolve = resolve;
      pollPauseTimer = setTimeout(() => {
        pollPauseTimer = null;
        pollPauseResolve = null;
        resolve();
      }, QR_POLL_PAUSE_MS);
    });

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
      qrSecondsLeft.set(left);
    };
    tick();
    countdownTimer = setInterval(tick, 1000);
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
          channelKind: WECHAT_CHANNEL_KIND,
        }) as Promise<ChannelQuerySnapshot>,
        wechat
          ? (wechat
              .query('accountProfiles', {})
              .catch(() => null) as Promise<AccountProfilesOutput | null>)
          : Promise.resolve(null),
      ]);
      if (disposed) return;
      const own = (snapshot.channels ?? []).filter(
        (ch) => ch.providerPackage === WECHAT_PACKAGE_ID && ch.channelKind === WECHAT_CHANNEL_KIND,
      );
      accounts.set(own);
      installations.set(snapshot.installations ?? []);
      loadedOnce = true;
      const validIds = new Set(own.map((ch) => ch.id));
      const nextBotIds: Record<string, string> = {};
      for (const [id, botId] of Object.entries(botIds())) {
        if (validIds.has(id) && botId) nextBotIds[id] = botId;
      }
      if (profilesRes && Array.isArray(profilesRes.profiles)) {
        for (const profile of profilesRes.profiles) {
          if (
            profile &&
            typeof profile.accountId === 'string' &&
            typeof profile.botId === 'string' &&
            validIds.has(profile.accountId) &&
            profile.botId.trim()
          ) {
            nextBotIds[profile.accountId] = profile.botId.trim();
          }
        }
      }
      botIds.set(nextBotIds);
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

  const mutateWechat = async <T>(method: string, input: unknown): Promise<T> => {
    if (!wechat) throw new Error('wechat_unavailable');
    const op = await wechat.mutation(method, input);
    return settingsValue(op.reply) as T;
  };

  const startQrPollLoop = (
    loginId: string,
    accountId: string,
    isNewDraft: boolean,
    run: number,
  ) => {
    const step = async () => {
      while (!disposed && run === qrPollRun) {
        let res: PollQrLoginOutput;
        try {
          res = await mutateWechat<PollQrLoginOutput>('pollQrLogin', { loginId });
        } catch {
          if (disposed || run !== qrPollRun) return;
          errorKey.set('error.qrPollFailed');
          qrSecondsLeft.set(0);
          qrFlow.set({ ...qrFlow(), status: 'expired' });
          stopCountdown();
          return;
        }
        if (disposed || run !== qrPollRun) return;

        if (res.status === 'waiting' || res.status === 'scanned') {
          const left = Math.max(0, Math.ceil((res.expiresAt - Date.now()) / 1000));
          qrSecondsLeft.set(left);
          const cur = qrFlow();
          if (cur.status !== res.status || cur.expiresAt !== res.expiresAt) {
            qrFlow.set({
              ...cur,
              status: res.status,
              expiresAt: res.expiresAt,
            });
          }
          await waitPollPause();
          continue;
        }

        stopCountdown();
        qrSecondsLeft.set(0);
        if (res.status === 'expired' || res.status === 'not_found') {
          qrFlow.set({ ...qrFlow(), status: 'expired' });
          return;
        }
        if (res.status === 'stale_generation' || res.status === 'revoked') {
          qrFlow.set({ ...qrFlow(), status: 'conflict' });
          await load(true);
          return;
        }
        if (res.status === 'confirmed') {
          if (res.botId.trim()) {
            botIds.set({ ...botIds(), [accountId]: res.botId.trim() });
          }
          qrFlow.set({
            ...qrFlow(),
            status: 'confirmed',
            qrContent: null,
            qrMatrix: null,
          });
          if (isNewDraft) {
            labelDraft.set('');
          }
          await load(true);
          if (!disposed && qrFlow().loginId === loginId) {
            qrFlow.set(IDLE_QR);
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
    isNewDraft: boolean,
    hadCredentialBefore: boolean,
  ): Promise<boolean> => {
    stopQrPolling();
    const run = qrPollRun;
    stopCountdown();
    qrSecondsLeft.set(0);
    qrFlow.set({
      ...IDLE_QR,
      status: 'loading',
      accountId,
      generation,
      isNewDraft,
      hadCredentialBefore,
    });
    try {
      const started = await mutateWechat<StartQrLoginOutput>('startQrLogin', {
        accountId,
        generation,
        baseUrl: DEFAULT_ILINK_BASE_URL,
      });
      if (disposed || run !== qrPollRun) {
        if (wechat) {
          void mutateWechat('cancelQrLogin', { loginId: started.loginId }).catch(() => {});
        }
        return false;
      }
      const isDataImage = started.qrContent.startsWith('data:image/png;base64,');
      const matrix = isDataImage ? null : pairingQr(started.qrContent);
      const secondsLeft = Math.max(0, Math.ceil((started.expiresAt - Date.now()) / 1000));
      qrSecondsLeft.set(secondsLeft);
      qrFlow.set({
        status: 'waiting',
        loginId: started.loginId,
        accountId,
        generation,
        isNewDraft,
        hadCredentialBefore,
        qrContent: started.qrContent,
        qrMatrix: matrix,
        expiresAt: started.expiresAt,
      });
      startCountdown(started.expiresAt);
      startQrPollLoop(started.loginId, accountId, isNewDraft, run);
      return true;
    } catch {
      if (disposed || run !== qrPollRun) return false;
      qrSecondsLeft.set(0);
      qrFlow.set(IDLE_QR);
      errorKey.set('error.qrStartFailed');
      return false;
    }
  };

  const cleanupDraftAccount = async (
    accountId: string,
    fallbackRevision: number,
    hadLoadedDraft: boolean,
  ): Promise<void> => {
    if (!settings) return;
    const draft = accounts().find((a) => a.id === accountId);
    if (draft) {
      if (draft.credentialConfigured) return;
      await mutateSettings('channelRemove', {
        id: draft.id,
        expectedRevision: draft.revision,
      }).catch(() => {});
      await load(true);
      return;
    }
    if (!hadLoadedDraft) {
      await mutateSettings('channelRemove', {
        id: accountId,
        expectedRevision: fallbackRevision,
      }).catch(() => {});
      await load(true);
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
      const config: Record<string, unknown> = label ? { label } : {};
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
      const hadLoadedDraft = accounts().some((a) => a.id === newId);
      const started = await launchQrForAccount(newId, updated.generation, true, false);
      if (!started && !disposed) {
        await cleanupDraftAccount(newId, updated.revision, hadLoadedDraft);
      }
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
      if (qrFlow().status !== 'idle') {
        await cancelQrLogin();
        if (disposed) return;
      }
      const target = accounts().find((a) => a.id === account.id) ?? account;
      let generation = target.generation;
      if (!target.enabled) {
        const enabledRes = await mutateSettings<ChannelUpdated>('channelSave', {
          id: target.id,
          expectedRevision: target.revision,
          installationId: target.installationId,
          providerPackage: WECHAT_PACKAGE_ID,
          channelKind: WECHAT_CHANNEL_KIND,
          enabled: true,
          config: target.config,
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
          id: target.id,
          expectedRevision: target.revision,
        });
        if (bumped.kind !== 'applied') {
          errorKey.set(bumped.kind === 'conflict' ? 'error.conflict' : 'error.saveFailed');
          await load(true);
          return;
        }
        generation = bumped.generation;
      }
      await load(true);
      await launchQrForAccount(target.id, generation, false, target.credentialConfigured);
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
    await launchQrForAccount(acc.id, acc.generation, cur.isNewDraft, cur.hadCredentialBefore);
  };

  const cancelQrLogin = async (): Promise<void> => {
    const cur = qrFlow();
    stopQrPolling();
    stopCountdown();
    qrSecondsLeft.set(0);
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
        stopQrPolling();
        stopCountdown();
        qrSecondsLeft.set(0);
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

  const setPairingProactive = async (
    account: WechatChannelAccount,
    pairing: WechatPairingRecord,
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
    mounted = true;
    const currentMount = ++mountRun;
    if (refreshTimer === null) {
      refreshTimer = setInterval(() => {
        if (!disposed) void load(true);
      }, REFRESH_INTERVAL_MS);
    }
    void (async () => {
      if (loadedOnce) clearError();
      await load(loadedOnce);
      if (disposed || !mounted || currentMount !== mountRun) return;
      const cur = qrFlow();
      if (cur.status === 'confirmed') {
        stopCountdown();
        qrSecondsLeft.set(0);
        qrFlow.set(IDLE_QR);
        return;
      }
      if ((cur.status === 'waiting' || cur.status === 'scanned') && cur.loginId && cur.accountId) {
        const acc = accounts().find((a) => a.id === cur.accountId);
        if (!acc) {
          stopCountdown();
          qrSecondsLeft.set(0);
          qrFlow.set(IDLE_QR);
          return;
        }
        if (acc.generation !== cur.generation) {
          stopCountdown();
          qrSecondsLeft.set(0);
          qrFlow.set({ ...cur, status: 'conflict' });
          return;
        }
        if (
          (!cur.hadCredentialBefore && acc.credentialConfigured) ||
          (cur.hadCredentialBefore && acc.status === 'connected')
        ) {
          stopCountdown();
          qrSecondsLeft.set(0);
          qrFlow.set(IDLE_QR);
          if (cur.isNewDraft) {
            labelDraft.set('');
          }
          return;
        }
        if (cur.expiresAt > Date.now()) {
          startCountdown(cur.expiresAt);
          stopQrPolling();
          startQrPollLoop(cur.loginId, cur.accountId, cur.isNewDraft, qrPollRun);
        } else {
          stopCountdown();
          qrSecondsLeft.set(0);
          qrFlow.set({ ...cur, status: 'expired' });
        }
      }
    })();
  };

  const unmount = () => {
    mounted = false;
    mountRun += 1;
    if (refreshTimer !== null) {
      clearInterval(refreshTimer);
      refreshTimer = null;
    }
    stopCountdown();
    stopQrPolling();
    if (copyTimer !== null) {
      clearTimeout(copyTimer);
      copyTimer = null;
      copiedLink.set(false);
    }
    const status = qrFlow().status;
    if (status === 'loading' || status === 'confirmed') {
      qrSecondsLeft.set(0);
      qrFlow.set(IDLE_QR);
    }
  };

  const dispose = () => {
    disposed = true;
    unmount();
    const activeLogin = qrFlow().loginId;
    if (activeLogin && wechat) {
      void mutateWechat('cancelQrLogin', { loginId: activeLogin }).catch(() => {});
    }
  };

  return {
    accounts,
    installations,
    botIds,
    loading,
    busy,
    errorKey,
    labelDraft,
    confirmRemoveId,
    copiedLink,
    qrFlow,
    qrSecondsLeft,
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
    setPairingProactive,
    copyQrLink,
    mount,
    unmount,
    dispose,
  };
}

export type WechatSettingsStore = ReturnType<typeof createWechatSettingsStore>;
