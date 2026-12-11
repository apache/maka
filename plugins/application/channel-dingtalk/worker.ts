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

import {
  DINGTALK_CHANNEL_KIND,
  type TestConnectionInput,
  type TestConnectionOutput,
} from './contract.js';
import {
  AccessTokenManager,
  BoundedDedupCache,
  DEFAULT_MAX_OUTBOUND_CODE_POINTS,
  DEFAULT_PING_WATCHDOG_MS,
  DINGTALK_BOT_CALLBACK_TOPIC,
  DingTalkProtocolError,
  MAX_INBOUND_UTF8_BYTES,
  MAX_SEEN_MESSAGE_IDS,
  PAIRING_GUIDANCE_TEXT,
  buildCallbackAckFrame,
  buildPingAckFrame,
  normalizeApiBaseUrl,
  openStreamConnection,
  parseDingTalkAccountConfig,
  parseDingTalkBotMessage,
  parseDingTalkCredential,
  parseReplyTarget,
  parseStreamFrame,
  redactDiagnostic,
  sendDingTalkTextChunk,
  splitOutboundText,
  truncateUtf8Safe,
  type DingTalkReplyTarget,
  type HttpClient,
  type ParsedDingTalkAccountConfig,
} from './protocol.js';

export interface WorkerAccountRecord {
  id: string;
  revision: number;
  generation: number;
  installationId: string[];
  providerPackage: string;
  channelKind: string;
  enabled: boolean;
  config: unknown;
  credentialConfigured: boolean;
  status: string;
  statusDetail?: string | null;
  updatedAt: number;
}

export type FenceResult = { kind: 'applied' } | { kind: 'stale_generation' } | { kind: 'revoked' };
export type CredentialReadResult =
  | { kind: 'found'; secret?: string | null; generation: number }
  | { kind: 'stale_generation' }
  | { kind: 'revoked' };
export type AdmissionResult =
  | { outcome: 'accepted'; sequence: number; feedbackStage: string }
  | { outcome: 'duplicate' }
  | { outcome: 'pairing_required' }
  | { outcome: 'denied' }
  | { outcome: 'backpressure' }
  | { outcome: 'revoked' }
  | { outcome: 'stale_generation' };

export interface OutboxItemRecord {
  id: number;
  accountId: string;
  generation: number;
  inboxSequence?: number;
  botOutboxSequence: number;
  chunkIndex: number;
  conversationId: string;
  senderId: string;
  replyTarget: unknown;
  text: string;
  attempts: number;
  lastError?: string | null;
  updatedAt: number;
}

export interface FeedbackSnapshotRecord {
  sequence: number;
  conversationId: string;
  senderId: string;
  replyTarget: unknown;
  stage: 'accepted' | 'typing' | 'completed' | 'failed';
  updatedAt: number;
}

export type OutboxPullResult =
  | { kind: 'ready'; items: OutboxItemRecord[]; feedback: FeedbackSnapshotRecord[] }
  | { kind: 'stale_generation' }
  | { kind: 'revoked' };

export type OutboxAckOutcome = 'delivered' | 'retryable_failure' | 'terminal_failure';
export type OutboxAckResult =
  | {
      kind: 'updated';
      status: 'pending' | 'delivered' | 'failed_terminal';
      attempts: number;
      nextAttemptAt?: number | null;
    }
  | { kind: 'not_found' }
  | { kind: 'stale_generation' }
  | { kind: 'revoked' };

export interface ChannelRuntimeClient {
  listWorkerAccounts(channelKind?: string): Promise<WorkerAccountRecord[]>;
  readCredential(id: string, generation: number): Promise<CredentialReadResult>;
  reportStatus(
    id: string,
    generation: number,
    status: string,
    detail?: string | null,
  ): Promise<FenceResult>;
  submitInbound(input: {
    id: string;
    generation: number;
    conversationId: string;
    senderId: string;
    externalMessageId: string;
    text: string;
    replyTarget: unknown;
  }): Promise<AdmissionResult>;
  pullOutbox(id: string, generation: number, limit?: number): Promise<OutboxPullResult>;
  ackOutbox(input: {
    id: string;
    generation: number;
    outboxId: number;
    outcome: OutboxAckOutcome;
    error?: string | null;
  }): Promise<OutboxAckResult>;
  ackFeedback(id: string, generation: number, throughSequence: number): Promise<FenceResult>;
}

export type WebSocketRecvMessage =
  | { kind: 'text'; data: string }
  | { kind: 'binary'; data: string }
  | { kind: 'closed'; code: number | null; reason: string | null };

export interface WebSocketClient {
  connect(
    url: string,
    headers?: Record<string, string>,
    protocols?: string[],
  ): Promise<{ socketId: number; protocol: string | null }>;
  send(socketId: number, data: string, binary: boolean): Promise<void>;
  recv(socketId: number): Promise<WebSocketRecvMessage>;
  close(socketId: number, code?: number | null, reason?: string | null): Promise<void>;
}

export interface RuntimeTimers {
  now(): number;
  random(): number;
  setTimeout(fn: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export const defaultTimers: RuntimeTimers = {
  now: () => Date.now(),
  random: () => Math.random(),
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

export interface CoordinatorOptions {
  reconcileIntervalMs?: number;
  httpTimeoutMs?: number;
  outboxIdlePollMs?: number;
  outboxBusyPollMs?: number;
  backoffBaseMs?: number;
  backoffMaxMs?: number;
  pingWatchdogMs?: number;
  pairingNoticeCooldownMs?: number;
  maxOutboundCodePoints?: number;
  allowLoopbackHttp?: boolean;
  onPairingNoticeError?: (accountId: string, detail: string) => void;
}

interface ResolvedCoordinatorOptions {
  reconcileIntervalMs: number;
  httpTimeoutMs: number;
  outboxIdlePollMs: number;
  outboxBusyPollMs: number;
  backoffBaseMs: number;
  backoffMaxMs: number;
  pingWatchdogMs: number;
  pairingNoticeCooldownMs: number;
  maxOutboundCodePoints: number;
  allowLoopbackHttp: boolean;
  onPairingNoticeError?: (accountId: string, detail: string) => void;
}

const DEFAULT_OPTIONS: Omit<ResolvedCoordinatorOptions, 'onPairingNoticeError'> = {
  reconcileIntervalMs: 3_000,
  httpTimeoutMs: 15_000,
  outboxIdlePollMs: 1_500,
  outboxBusyPollMs: 100,
  backoffBaseMs: 1_000,
  backoffMaxMs: 30_000,
  pingWatchdogMs: DEFAULT_PING_WATCHDOG_MS,
  pairingNoticeCooldownMs: 60_000,
  maxOutboundCodePoints: DEFAULT_MAX_OUTBOUND_CODE_POINTS,
  allowLoopbackHttp: false,
};

const OUTBOX_PULL_LIMIT = 20;
const MAX_INBOUND_QUEUE = 128;
const MAX_TRACKED_ENTRIES = 512;

export function computeBackoffMs(
  attempt: number,
  rng: () => number = Math.random,
  options?: { baseMs?: number; maxMs?: number },
): number {
  const raw = Math.min(
    options?.maxMs ?? 30_000,
    (options?.baseMs ?? 1_000) * 2 ** Math.max(0, Math.min(attempt, 10)),
  );
  const jitter = 0.75 + Math.max(0, Math.min(1, rng())) * 0.5;
  return Math.max(50, Math.round(raw * jitter));
}

const isFenced = (r: { kind?: string; outcome?: string }): boolean =>
  r.kind === 'stale_generation' ||
  r.kind === 'revoked' ||
  r.outcome === 'stale_generation' ||
  r.outcome === 'revoked';

function setBounded<K, V>(map: Map<K, V>, key: K, value: V): void {
  map.delete(key);
  map.set(key, value);
  while (map.size > MAX_TRACKED_ENTRIES) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
}

export class SleepRegistry {
  private readonly timers: RuntimeTimers;
  private readonly pending = new Set<{ handle: unknown; resolve: () => void }>();
  private closed = false;

  constructor(timers: RuntimeTimers) {
    this.timers = timers;
  }

  sleep(ms: number): Promise<void> {
    if (this.closed || ms <= 0) return Promise.resolve();
    return new Promise((resolve) => {
      if (this.closed) {
        resolve();
        return;
      }
      const entry = {
        handle: undefined as unknown,
        resolve: () => {
          if (this.pending.delete(entry)) {
            this.timers.clearTimeout(entry.handle);
            resolve();
          }
        },
      };
      entry.handle = this.timers.setTimeout(entry.resolve, ms);
      this.pending.add(entry);
    });
  }

  wakeAll(): void {
    for (const entry of [...this.pending]) entry.resolve();
  }

  close(): void {
    this.closed = true;
    this.wakeAll();
  }

  isClosed(): boolean {
    return this.closed;
  }
}

export class DingTalkAccountWorker {
  readonly accountId: string;
  readonly generation: number;
  readonly credentialConfigured: boolean;
  readonly configSignature: string;

  private readonly rawConfig: unknown;
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly ws: WebSocketClient;
  private readonly options: ResolvedCoordinatorOptions;
  private readonly timers: RuntimeTimers;

  private readonly inboundSleeps: SleepRegistry;
  private readonly outboxPollSleeps: SleepRegistry;
  private readonly outboxBackoffSleeps: SleepRegistry;
  private readonly dedup = new BoundedDedupCache(MAX_SEEN_MESSAGE_IDS);
  private readonly sentChunkProgress = new Map<number, number>();
  private readonly pairingNoticeAt = new Map<string, number>();
  private readonly inboundQueue: string[] = [];

  private stopped = false;
  private fatalError = false;
  private activeSocketId: number | null = null;
  private activeWatchdogSleeps: SleepRegistry | null = null;
  private lastStatus: string | null = null;
  private lastStatusDetail: string | null = null;
  private lastPairingNoticeError: string | null = null;
  private runPromise: Promise<void> | null = null;
  private drainingInbound = false;

  private config: ParsedDingTalkAccountConfig | null = null;
  private clientSecret: string | null = null;
  private tokenManager: AccessTokenManager | null = null;

  constructor(
    account: WorkerAccountRecord,
    runtime: ChannelRuntimeClient,
    http: HttpClient,
    ws: WebSocketClient,
    options: ResolvedCoordinatorOptions,
    timers: RuntimeTimers = defaultTimers,
  ) {
    this.accountId = account.id;
    this.generation = account.generation;
    this.credentialConfigured = account.credentialConfigured;
    this.configSignature = JSON.stringify(account.config ?? null);
    this.rawConfig = account.config;
    this.runtime = runtime;
    this.http = http;
    this.ws = ws;
    this.options = options;
    this.timers = timers;
    this.inboundSleeps = new SleepRegistry(timers);
    this.outboxPollSleeps = new SleepRegistry(timers);
    this.outboxBackoffSleeps = new SleepRegistry(timers);
  }

  isStopped(): boolean {
    return this.stopped;
  }

  isFatalStopped(): boolean {
    return this.fatalError;
  }

  getLastPairingNoticeError(): string | null {
    return this.lastPairingNoticeError;
  }

  start(): Promise<void> {
    if (this.stopped || this.runPromise) return this.runPromise ?? Promise.resolve();
    this.runPromise = this.run().catch(() => {});
    return this.runPromise;
  }

  stop(): void {
    if (this.stopped) return;
    this.stopped = true;
    this.inboundSleeps.close();
    this.outboxPollSleeps.close();
    this.outboxBackoffSleeps.close();
    this.activeWatchdogSleeps?.close();
    this.activeWatchdogSleeps = null;
    this.inboundQueue.length = 0;
    this.dedup.clear();
    this.sentChunkProgress.clear();
    this.pairingNoticeAt.clear();
    const socketId = this.activeSocketId;
    this.activeSocketId = null;
    if (socketId !== null) {
      void this.ws.close(socketId, 1000, 'worker_stopped').catch(() => {});
    }
  }

  private nudgeOutbox(): void {
    if (!this.stopped) this.outboxPollSleeps.wakeAll();
  }

  private secretsForRedaction(): string[] {
    return this.clientSecret ? [this.clientSecret] : [];
  }

  private async safeReportStatus(status: string, detail?: string | null): Promise<boolean> {
    if (this.stopped) return false;
    const redacted =
      typeof detail === 'string' && detail.trim()
        ? redactDiagnostic(detail, this.secretsForRedaction())
        : null;
    if (this.lastStatus === status && this.lastStatusDetail === redacted) return true;
    try {
      const res = await this.runtime.reportStatus(
        this.accountId,
        this.generation,
        status,
        redacted,
      );
      if (this.stopped || isFenced(res)) {
        this.stop();
        return false;
      }
      this.lastStatus = status;
      this.lastStatusDetail = redacted;
      return true;
    } catch {
      return !this.stopped;
    }
  }

  private async run(): Promise<void> {
    try {
      this.config = parseDingTalkAccountConfig(this.rawConfig, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
      });
    } catch (error) {
      this.fatalError = true;
      await this.safeReportStatus(
        'error',
        error instanceof Error ? error.message : 'Invalid DingTalk account configuration',
      );
      this.stop();
      return;
    }

    if (!this.credentialConfigured) {
      await this.safeReportStatus('awaiting_login', 'Client Secret is not configured in Vault');
      return;
    }

    const cred = await this.runtime.readCredential(this.accountId, this.generation);
    if (this.stopped) return;
    if (isFenced(cred)) {
      this.stop();
      return;
    }
    const secret = cred.kind === 'found' ? parseDingTalkCredential(cred.secret) : null;
    if (!secret) {
      await this.safeReportStatus('awaiting_login', 'Client Secret is missing in Vault');
      return;
    }

    this.clientSecret = secret;
    this.tokenManager = new AccessTokenManager(
      this.http,
      this.config.apiBaseUrl,
      this.config.clientId,
      secret,
      {
        now: () => this.timers.now(),
        timeoutMs: this.options.httpTimeoutMs,
      },
    );

    if (!(await this.safeReportStatus('connecting', null))) return;

    await Promise.all([this.wsLoop(), this.outboxLoop()]);
  }

  private async wsLoop(): Promise<void> {
    let consecutiveFailures = 0;

    while (!this.stopped && this.config && this.clientSecret) {
      let socketId: number | null = null;
      let connectionActive = true;
      const connWatchdogSleeps = new SleepRegistry(this.timers);
      this.activeWatchdogSleeps = connWatchdogSleeps;
      let watchdogPromise: Promise<void> | null = null;
      let closePromise: Promise<void> | null = null;
      let disconnectDetail: string | null = null;
      let serverRequestedDisconnect = false;

      try {
        const opened = await openStreamConnection(
          this.http,
          this.config.apiBaseUrl,
          this.config.clientId,
          this.clientSecret,
          {
            allowLoopbackHttp: this.options.allowLoopbackHttp,
            timeoutMs: this.options.httpTimeoutMs,
            now: () => this.timers.now(),
          },
        );
        if (this.stopped) return;

        const connected = await this.ws.connect(opened.wsUrl);
        socketId = connected.socketId;
        if (this.stopped) {
          await this.ws.close(socketId, 1000, 'worker_stopped').catch(() => {});
          return;
        }
        this.activeSocketId = socketId;
        consecutiveFailures = 0;

        if (!(await this.safeReportStatus('connected', null))) {
          connectionActive = false;
          return;
        }

        const currentSocketId = socketId;
        let lastActivityAt = this.timers.now();

        watchdogPromise = (async () => {
          while (!this.stopped && connectionActive) {
            const elapsed = Math.max(0, this.timers.now() - lastActivityAt);
            const remaining = this.options.pingWatchdogMs - elapsed;
            if (remaining > 0) {
              await connWatchdogSleeps.sleep(remaining);
              if (this.stopped || !connectionActive) return;
              if (this.timers.now() - lastActivityAt < this.options.pingWatchdogMs) continue;
            }
            if (!this.stopped && connectionActive) {
              connectionActive = false;
              disconnectDetail = 'ping_timeout';
              closePromise = this.ws.close(currentSocketId, 1011, 'ping_timeout').catch(() => {});
            }
            return;
          }
        })();

        while (!this.stopped && connectionActive) {
          const message = await this.ws.recv(currentSocketId);
          if (this.stopped || !connectionActive || message.kind === 'closed') break;
          if (message.kind !== 'text') continue;

          lastActivityAt = this.timers.now();
          const frame = parseStreamFrame(message.data);
          if (!frame) continue;

          if (frame.type === 'SYSTEM') {
            if (frame.headers.topic === 'ping') {
              const ack = JSON.stringify(buildPingAckFrame(frame));
              await this.ws.send(currentSocketId, ack, false);
              connWatchdogSleeps.wakeAll();
            } else if (frame.headers.topic === 'disconnect') {
              serverRequestedDisconnect = true;
              disconnectDetail = 'server_disconnect';
              connectionActive = false;
              closePromise = this.ws
                .close(currentSocketId, 1000, 'server_disconnect')
                .catch(() => {});
              break;
            }
            continue;
          }

          if (frame.type === 'CALLBACK' && frame.headers.topic === DINGTALK_BOT_CALLBACK_TOPIC) {
            const ack = JSON.stringify(buildCallbackAckFrame(frame.headers.messageId));
            await this.ws.send(currentSocketId, ack, false);
            connWatchdogSleeps.wakeAll();
            if (!this.stopped && typeof frame.data === 'string') {
              if (this.inboundQueue.length >= MAX_INBOUND_QUEUE) {
                this.inboundQueue.shift();
              }
              this.inboundQueue.push(frame.data);
              this.startInboundDrain();
            }
          }
        }
      } catch (error) {
        if (this.stopped) return;
        if (
          error instanceof DingTalkProtocolError &&
          error.kind === 'auth_error' &&
          !error.retryable
        ) {
          this.fatalError = true;
          await this.safeReportStatus('error', error.message);
          this.stop();
          return;
        }
        consecutiveFailures += 1;
        const retryAfterMs =
          error instanceof DingTalkProtocolError && error.retryAfterMs !== undefined
            ? error.retryAfterMs
            : undefined;
        const detail = error instanceof Error ? error.message : 'DingTalk Stream connection error';
        const status = consecutiveFailures >= 5 ? 'error' : 'reconnecting';
        if (!(await this.safeReportStatus(status, detail))) return;

        const delayMs =
          retryAfterMs ??
          computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
            baseMs: this.options.backoffBaseMs,
            maxMs: this.options.backoffMaxMs,
          });
        await this.inboundSleeps.sleep(delayMs);
        continue;
      } finally {
        connectionActive = false;
        connWatchdogSleeps.close();
        if (this.activeWatchdogSleeps === connWatchdogSleeps) {
          this.activeWatchdogSleeps = null;
        }
        if (this.activeSocketId === socketId) {
          this.activeSocketId = null;
        }
        if (closePromise) {
          await closePromise.catch(() => {});
        } else if (socketId !== null) {
          await this.ws.close(socketId, 1000, 'reconnect').catch(() => {});
        }
        if (watchdogPromise) {
          await watchdogPromise.catch(() => {});
        }
      }

      if (this.stopped) return;
      if (serverRequestedDisconnect) {
        if (
          !(await this.safeReportStatus('reconnecting', 'DingTalk requested graceful reconnect'))
        ) {
          return;
        }
        await this.inboundSleeps.sleep(Math.min(500, this.options.backoffBaseMs));
        continue;
      }

      consecutiveFailures += 1;
      const status = consecutiveFailures >= 5 ? 'error' : 'reconnecting';
      if (
        !(await this.safeReportStatus(
          status,
          disconnectDetail ? `Stream disconnected (${disconnectDetail})` : 'Stream disconnected',
        ))
      ) {
        return;
      }
      const delayMs = computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
        baseMs: this.options.backoffBaseMs,
        maxMs: this.options.backoffMaxMs,
      });
      await this.inboundSleeps.sleep(delayMs);
    }
  }

  private startInboundDrain(): void {
    if (this.drainingInbound || this.stopped) return;
    this.drainingInbound = true;
    void (async () => {
      try {
        while (!this.stopped && this.inboundQueue.length > 0) {
          const dataJson = this.inboundQueue.shift()!;
          try {
            await this.processInboundCallback(dataJson);
          } catch {
            // Isolate per-callback errors so one malformed message never breaks Stream drain.
          }
        }
      } finally {
        this.drainingInbound = false;
        if (!this.stopped && this.inboundQueue.length > 0) {
          this.startInboundDrain();
        }
      }
    })();
  }

  private async processInboundCallback(dataJson: string): Promise<void> {
    if (this.stopped || !this.config) return;

    const inbound = parseDingTalkBotMessage(dataJson, this.config.chatScope);
    if (!inbound) return;
    if (this.dedup.has(inbound.msgId)) return;

    const boundedText = truncateUtf8Safe(inbound.text, MAX_INBOUND_UTF8_BYTES).trim();
    if (!boundedText) return;

    const admission = await this.runtime.submitInbound({
      id: this.accountId,
      generation: this.generation,
      conversationId: inbound.conversationId,
      senderId: inbound.senderId,
      externalMessageId: inbound.msgId,
      text: boundedText,
      replyTarget: inbound.replyTarget,
    });
    if (this.stopped || isFenced(admission)) {
      this.stop();
      return;
    }
    if (admission.outcome === 'backpressure') {
      return;
    }

    this.dedup.add(inbound.msgId);

    if (admission.outcome === 'accepted') {
      this.nudgeOutbox();
      return;
    }

    if (admission.outcome === 'pairing_required' && this.tokenManager) {
      this.dispatchPairingNotice(inbound.conversationId, inbound.senderId, inbound.replyTarget);
    }
  }

  private dispatchPairingNotice(
    conversationId: string,
    senderId: string,
    replyTarget: DingTalkReplyTarget,
  ): void {
    if (this.stopped || !this.config || !this.tokenManager) return;
    const noticeKey = `${conversationId}:${senderId}`;
    const now = this.timers.now();
    const last = this.pairingNoticeAt.get(noticeKey);
    if (last !== undefined && now - last < this.options.pairingNoticeCooldownMs) return;
    setBounded(this.pairingNoticeAt, noticeKey, now);

    const apiBaseUrl = this.config.apiBaseUrl;
    const clientId = this.config.clientId;
    const tokenManager = this.tokenManager;

    void (async () => {
      if (this.stopped) return;
      try {
        await sendDingTalkTextChunk(
          this.http,
          apiBaseUrl,
          clientId,
          tokenManager,
          replyTarget,
          PAIRING_GUIDANCE_TEXT,
          {
            allowLoopbackHttp: this.options.allowLoopbackHttp,
            timeoutMs: this.options.httpTimeoutMs,
            now: () => this.timers.now(),
          },
        );
      } catch (error) {
        if (this.stopped) return;
        this.pairingNoticeAt.delete(noticeKey);
        const detail = redactDiagnostic(
          `pairing_notice_failed: ${error instanceof Error ? error.message : String(error)}`,
          this.secretsForRedaction(),
        );
        this.lastPairingNoticeError = detail;
        if (this.options.onPairingNoticeError) {
          this.options.onPairingNoticeError(this.accountId, detail);
        } else if (typeof globalThis.console?.warn === 'function') {
          globalThis.console.warn(`[channel-dingtalk] ${detail}`);
        }
      }
    })();
  }

  private async outboxLoop(): Promise<void> {
    let consecutiveFailures = 0;

    while (!this.stopped && this.config && this.tokenManager) {
      try {
        const pulled = await this.runtime.pullOutbox(
          this.accountId,
          this.generation,
          OUTBOX_PULL_LIMIT,
        );
        if (this.stopped || isFenced(pulled) || pulled.kind !== 'ready') {
          this.stop();
          return;
        }
        consecutiveFailures = 0;

        let maxTerminalSeq = 0;
        for (const fb of pulled.feedback) {
          if ((fb.stage === 'completed' || fb.stage === 'failed') && fb.sequence > maxTerminalSeq) {
            maxTerminalSeq = fb.sequence;
          }
        }
        if (maxTerminalSeq > 0) {
          const acked = await this.runtime.ackFeedback(
            this.accountId,
            this.generation,
            maxTerminalSeq,
          );
          if (this.stopped || isFenced(acked)) {
            this.stop();
            return;
          }
        }

        let backedOff = false;
        for (const item of pulled.items) {
          const outcome = await this.deliverOutboxItem(item);
          if (this.stopped || outcome === 'stop') return;
          if (outcome === 'backed_off') {
            backedOff = true;
            break;
          }
        }

        if (!backedOff) {
          await this.outboxPollSleeps.sleep(
            pulled.items.length >= OUTBOX_PULL_LIMIT
              ? this.options.outboxBusyPollMs
              : this.options.outboxIdlePollMs,
          );
        }
      } catch {
        if (this.stopped) return;
        consecutiveFailures += 1;
        await this.outboxBackoffSleeps.sleep(
          computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
            baseMs: this.options.backoffBaseMs,
            maxMs: this.options.backoffMaxMs,
          }),
        );
      }
    }
  }

  private async deliverOutboxItem(
    item: OutboxItemRecord,
  ): Promise<'continue' | 'backed_off' | 'stop'> {
    if (this.stopped || !this.config || !this.tokenManager) return 'stop';

    const replyTarget = parseReplyTarget(item.replyTarget);
    if (!replyTarget) {
      const ack = await this.runtime.ackOutbox({
        id: this.accountId,
        generation: this.generation,
        outboxId: item.id,
        outcome: 'terminal_failure',
        error: 'invalid_reply_target',
      });
      if (this.stopped || isFenced(ack)) {
        this.stop();
        return 'stop';
      }
      return 'continue';
    }

    const chunks = splitOutboundText(item.text, this.options.maxOutboundCodePoints);
    const preferOpenApi = item.inboxSequence === undefined;
    const startIdx = this.sentChunkProgress.get(item.id) ?? 0;

    try {
      for (let i = startIdx; i < chunks.length; i += 1) {
        if (this.stopped) return 'stop';
        await sendDingTalkTextChunk(
          this.http,
          this.config.apiBaseUrl,
          this.config.clientId,
          this.tokenManager,
          replyTarget,
          chunks[i]!,
          {
            allowLoopbackHttp: this.options.allowLoopbackHttp,
            preferOpenApi,
            timeoutMs: this.options.httpTimeoutMs,
            now: () => this.timers.now(),
          },
        );
        setBounded(this.sentChunkProgress, item.id, i + 1);
      }
      this.sentChunkProgress.delete(item.id);
      const ack = await this.runtime.ackOutbox({
        id: this.accountId,
        generation: this.generation,
        outboxId: item.id,
        outcome: 'delivered',
      });
      if (this.stopped || isFenced(ack)) {
        this.stop();
        return 'stop';
      }
      return 'continue';
    } catch (error) {
      if (this.stopped) return 'stop';
      const retryable = error instanceof DingTalkProtocolError ? error.retryable : true;
      const retryAfterMs =
        error instanceof DingTalkProtocolError && error.kind === 'rate_limited'
          ? error.retryAfterMs
          : undefined;
      const errText = redactDiagnostic(
        error instanceof Error ? error.message : 'DingTalk delivery failed',
        this.secretsForRedaction(),
      );
      if (!retryable) {
        this.sentChunkProgress.delete(item.id);
      }
      const ack = await this.runtime.ackOutbox({
        id: this.accountId,
        generation: this.generation,
        outboxId: item.id,
        outcome: retryable ? 'retryable_failure' : 'terminal_failure',
        error: errText,
      });
      if (this.stopped || isFenced(ack)) {
        this.stop();
        return 'stop';
      }
      if (retryAfterMs !== undefined && !this.stopped) {
        await this.outboxBackoffSleeps.sleep(retryAfterMs);
        return 'backed_off';
      }
      return 'continue';
    }
  }
}

export class DingTalkRuntimeCoordinator {
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly ws: WebSocketClient;
  private readonly options: ResolvedCoordinatorOptions;
  private readonly timers: RuntimeTimers;

  private readonly workers = new Map<string, DingTalkAccountWorker>();
  private readonly loopSleeps: SleepRegistry;

  private closed = false;
  private reconciling = false;
  private reconcilePending = false;
  private loopPromise: Promise<void> | null = null;

  constructor(
    runtime: ChannelRuntimeClient,
    http: HttpClient,
    ws: WebSocketClient,
    options?: CoordinatorOptions,
    timers: RuntimeTimers = defaultTimers,
  ) {
    this.runtime = runtime;
    this.http = http;
    this.ws = ws;
    this.options = { ...DEFAULT_OPTIONS, ...options };
    this.timers = timers;
    this.loopSleeps = new SleepRegistry(timers);
  }

  start(): void {
    if (this.closed || this.loopPromise) return;
    this.loopPromise = this.reconcileLoop().catch(() => {});
  }

  async cleanup(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    this.loopSleeps.close();
    for (const worker of this.workers.values()) {
      worker.stop();
    }
    this.workers.clear();
  }

  activeWorkerCount(): number {
    return this.workers.size;
  }

  getWorker(accountId: string): DingTalkAccountWorker | undefined {
    return this.workers.get(accountId);
  }

  async testConnection(
    input: TestConnectionInput,
    http: HttpClient = this.http,
  ): Promise<TestConnectionOutput> {
    const accountId = typeof input?.accountId === 'string' ? input.accountId.trim() : '';
    const explicitClientId = typeof input?.clientId === 'string' ? input.clientId.trim() : '';
    const explicitSecret = typeof input?.clientSecret === 'string' ? input.clientSecret.trim() : '';

    let clientId = explicitClientId;
    let clientSecret = explicitSecret;
    let apiBaseUrl = '';

    if (!explicitSecret) {
      if (!accountId) {
        return {
          ok: false,
          errorCode: 'missing_client_secret',
          message: 'Client Secret is required',
        };
      }
      const accounts = await this.runtime.listWorkerAccounts(DINGTALK_CHANNEL_KIND);
      const existing = accounts.find(
        (a) =>
          a.id === accountId && (input.generation == null || a.generation === input.generation),
      );
      if (!existing || existing.enabled === false || !existing.credentialConfigured) {
        return {
          ok: false,
          errorCode: 'account_not_ready',
          message: 'Saved account is disabled or missing Client Secret',
        };
      }

      let savedCfg: ParsedDingTalkAccountConfig;
      try {
        savedCfg = parseDingTalkAccountConfig(existing.config, {
          allowLoopbackHttp: this.options.allowLoopbackHttp,
        });
      } catch (error) {
        return {
          ok: false,
          errorCode: 'invalid_config',
          message: redactDiagnostic(
            error instanceof Error ? error.message : 'Invalid saved DingTalk configuration',
          ),
        };
      }

      // Cross-origin credential protection: never test a changed endpoint or clientId with a Vault secret.
      const clientIdChanged = Boolean(explicitClientId && explicitClientId !== savedCfg.clientId);
      let apiBaseUrlChanged = false;
      if (input.apiBaseUrl !== undefined && input.apiBaseUrl !== null) {
        try {
          const requestedBase = normalizeApiBaseUrl(input.apiBaseUrl, {
            allowLoopbackHttp: this.options.allowLoopbackHttp,
          });
          apiBaseUrlChanged = requestedBase !== savedCfg.apiBaseUrl;
        } catch {
          apiBaseUrlChanged = true;
        }
      }
      if (clientIdChanged || apiBaseUrlChanged) {
        return {
          ok: false,
          errorCode: 'secret_required_for_override',
          message: 'Re-enter Client Secret when changing Client ID or API base URL',
        };
      }

      const cred = await this.runtime.readCredential(existing.id, existing.generation);
      clientSecret = cred.kind === 'found' ? (parseDingTalkCredential(cred.secret) ?? '') : '';
      if (!clientSecret) {
        return {
          ok: false,
          errorCode: 'missing_client_secret',
          message: 'Client Secret is missing in Vault',
        };
      }
      clientId = savedCfg.clientId;
      apiBaseUrl = savedCfg.apiBaseUrl;
    } else {
      if (!clientId) {
        return {
          ok: false,
          errorCode: 'missing_client_id',
          message: 'Client ID (AppKey) is required',
        };
      }
      try {
        apiBaseUrl = normalizeApiBaseUrl(input.apiBaseUrl, {
          allowLoopbackHttp: this.options.allowLoopbackHttp,
        });
      } catch (error) {
        return {
          ok: false,
          errorCode: 'invalid_api_base_url',
          message: redactDiagnostic(
            error instanceof Error ? error.message : 'Invalid API base URL',
            [clientSecret],
          ),
        };
      }
    }

    try {
      const tokenManager = new AccessTokenManager(http, apiBaseUrl, clientId, clientSecret, {
        now: () => this.timers.now(),
        timeoutMs: this.options.httpTimeoutMs,
      });
      await tokenManager.getToken(true);

      let streamReady = false;
      try {
        await openStreamConnection(http, apiBaseUrl, clientId, clientSecret, {
          allowLoopbackHttp: this.options.allowLoopbackHttp,
          timeoutMs: this.options.httpTimeoutMs,
          now: () => this.timers.now(),
        });
        streamReady = true;
      } catch (streamError) {
        if (
          streamError instanceof DingTalkProtocolError &&
          streamError.kind === 'auth_error' &&
          !streamError.retryable
        ) {
          throw streamError;
        }
      }

      return {
        ok: true,
        apiBaseUrl,
        streamReady,
      };
    } catch (error) {
      return {
        ok: false,
        apiBaseUrl,
        errorCode:
          error instanceof DingTalkProtocolError ? (error.code ?? error.kind) : 'connection_failed',
        message: redactDiagnostic(
          error instanceof Error ? error.message : 'Connection test failed',
          [clientSecret],
        ),
      };
    }
  }

  private async reconcileOnce(): Promise<number> {
    if (this.closed) return 0;
    const accounts = await this.runtime.listWorkerAccounts(DINGTALK_CHANNEL_KIND);
    if (this.closed) return 0;

    const desired = new Map(accounts.map((a) => [a.id, a]));
    for (const [id, worker] of [...this.workers.entries()]) {
      const target = desired.get(id);
      if (
        !target ||
        worker.generation !== target.generation ||
        worker.credentialConfigured !== target.credentialConfigured ||
        worker.configSignature !== JSON.stringify(target.config ?? null) ||
        (worker.isStopped() && !worker.isFatalStopped() && target.credentialConfigured)
      ) {
        worker.stop();
        this.workers.delete(id);
      }
    }

    for (const [id, account] of desired) {
      if (this.closed) break;
      if (this.workers.has(id)) continue;
      const worker = new DingTalkAccountWorker(
        account,
        this.runtime,
        this.http,
        this.ws,
        this.options,
        this.timers,
      );
      if (this.closed) {
        worker.stop();
        break;
      }
      this.workers.set(id, worker);
      void worker.start();
    }
    return this.closed ? 0 : this.workers.size;
  }

  async reconcileNow(): Promise<number> {
    if (this.closed) return 0;
    if (this.reconciling) {
      this.reconcilePending = true;
      return this.activeWorkerCount();
    }
    this.reconciling = true;
    let lastCount = 0;
    try {
      do {
        this.reconcilePending = false;
        lastCount = await this.reconcileOnce();
      } while (this.reconcilePending && !this.closed);
      return this.closed ? 0 : lastCount;
    } finally {
      this.reconciling = false;
      if (this.reconcilePending && !this.closed) {
        this.reconcilePending = false;
        void this.reconcileNow().catch(() => {});
      }
    }
  }

  private async reconcileLoop(): Promise<void> {
    while (!this.closed) {
      try {
        await this.reconcileNow();
      } catch {
        // Retry on next reconcile interval.
      }
      if (this.closed) return;
      await this.loopSleeps.sleep(this.options.reconcileIntervalMs);
    }
  }
}
