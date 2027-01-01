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
  SLACK_CHANNEL_KIND,
  type AccountProfilesOutput,
  type SlackAccountProfile,
  type TestConnectionInput,
  type TestConnectionOutput,
} from './contract.js';
import {
  BoundedDedupCache,
  SLACK_MAX_OUTBOUND_CODE_POINTS,
  SLACK_MAX_SEEN_EVENT_IDS,
  SLACK_PAIRING_GUIDANCE_TEXT,
  SlackProtocolError,
  buildSocketModeAck,
  callAppsConnectionsOpen,
  callAuthTest,
  callChatPostMessage,
  callReactionsAdd,
  callReactionsRemove,
  decodeSocketModeEnvelope,
  isChannelMessageNeedingBotUserId,
  normalizeSlackApiBaseUrl,
  normalizeSlackToken,
  parseReplyTarget,
  parseSlackAccountConfig,
  parseSlackCredentials,
  parseSlackEventsApiPayload,
  redactDiagnostic,
  splitOutboundText,
  type HttpClient,
  type ParsedSlackAccountConfig,
  type ParsedSlackInboundMessage,
  type SlackCredentials,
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
  inboxSequence?: number | null;
  bakaOutboxSequence: number;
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
  ): Promise<{ socketId: number }>;
  send(socketId: number, data: string, binary: boolean): Promise<void>;
  recv(socketId: number): Promise<WebSocketRecvMessage>;
  close(socketId: number, code?: number | null, reason?: string | null): Promise<void>;
}

export interface RuntimeTimers {
  now(): number;
  random(): number;
  setTimeout(callback: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export interface SlackDiagnosticEvent {
  scope: 'pairing_guidance' | 'bot_identity' | 'socket_mode' | 'ack_reaction';
  accountId: string;
  message: string;
}

export interface CoordinatorOptions {
  allowLoopbackHttp?: boolean;
  reconcileIntervalMs?: number;
  outboxIdlePollMs?: number;
  outboxBusyPollMs?: number;
  backoffBaseMs?: number;
  backoffMaxMs?: number;
  maxInBandRetryAfterMs?: number;
  helloTimeoutMs?: number;
  connectionWatchdogMs?: number;
  pairingNoticeCooldownMs?: number;
  botIdentityRetryCooldownMs?: number;
  httpTimeoutMs?: number;
  maxOutboundCodePoints?: number;
  onDiagnostic?: (event: SlackDiagnosticEvent) => void;
}

const DEFAULT_OPTIONS: Omit<Required<CoordinatorOptions>, 'onDiagnostic'> = {
  allowLoopbackHttp: false,
  reconcileIntervalMs: 5_000,
  outboxIdlePollMs: 1_500,
  outboxBusyPollMs: 120,
  backoffBaseMs: 1_000,
  backoffMaxMs: 60_000,
  maxInBandRetryAfterMs: 30_000,
  helloTimeoutMs: 30_000,
  connectionWatchdogMs: 3_600_000,
  pairingNoticeCooldownMs: 300_000,
  botIdentityRetryCooldownMs: 60_000,
  httpTimeoutMs: 15_000,
  maxOutboundCodePoints: SLACK_MAX_OUTBOUND_CODE_POINTS,
};

const OUTBOX_PULL_LIMIT = 10;
const MAX_INBOUND_QUEUE = 256;
const MAX_TRACKED_MAP_ENTRIES = 1_024;
const MAX_CONNECTION_WATCHDOG_MS = 21_600_000;
const CONNECTION_WATCHDOG_GRACE_MS = 15_000;

const defaultTimers: RuntimeTimers = {
  now: () => Date.now(),
  random: () => Math.random(),
  setTimeout: (cb, ms) => globalThis.setTimeout(cb, ms),
  clearTimeout: (handle) => globalThis.clearTimeout(handle as ReturnType<typeof setTimeout>),
};

const isFenced = (r: { kind?: string; outcome?: string }): boolean =>
  r.kind === 'stale_generation' ||
  r.kind === 'revoked' ||
  r.outcome === 'stale_generation' ||
  r.outcome === 'revoked';

export function computeBackoffMs(
  attempt: number,
  random: () => number,
  options?: { baseMs?: number; maxMs?: number },
): number {
  const baseMs = options?.baseMs ?? DEFAULT_OPTIONS.backoffBaseMs;
  const maxMs = options?.maxMs ?? DEFAULT_OPTIONS.backoffMaxMs;
  const exp = Math.min(maxMs, baseMs * 2 ** Math.min(Math.max(0, attempt), 10));
  const jitter = 0.75 + Math.min(1, Math.max(0, random())) * 0.5;
  return Math.max(50, Math.round(exp * jitter));
}

function setBounded<K, V>(
  map: Map<K, V>,
  key: K,
  value: V,
  maxSize = MAX_TRACKED_MAP_ENTRIES,
): void {
  if (map.has(key)) map.delete(key);
  map.set(key, value);
  while (map.size > maxSize) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
}

export class SleepRegistry {
  private readonly timers: RuntimeTimers;
  private readonly pending = new Set<{ finish: (completed: boolean) => void }>();
  private closed = false;

  constructor(timers: RuntimeTimers = defaultTimers) {
    this.timers = timers;
  }

  sleep(ms: number): Promise<boolean> {
    if (this.closed) return Promise.resolve(false);
    if (ms <= 0) return Promise.resolve(true);
    return new Promise<boolean>((resolve) => {
      if (this.closed) {
        resolve(false);
        return;
      }
      let settled = false;
      let handle: unknown = null;
      const entry = {
        finish: (completed: boolean) => {
          if (settled) return;
          settled = true;
          this.pending.delete(entry);
          if (handle !== null) this.timers.clearTimeout(handle);
          resolve(completed);
        },
      };
      this.pending.add(entry);
      handle = this.timers.setTimeout(() => entry.finish(true), ms);
    });
  }

  wakeAll(): void {
    for (const entry of [...this.pending]) entry.finish(true);
  }

  close(): void {
    this.closed = true;
    for (const entry of [...this.pending]) entry.finish(false);
  }

  isClosed(): boolean {
    return this.closed;
  }
}

type ResolvedCoordinatorOptions = Omit<Required<CoordinatorOptions>, 'onDiagnostic'> & {
  onDiagnostic?: (event: SlackDiagnosticEvent) => void;
};

export class SlackAccountWorker {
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
  private readonly onProfile?: (accountId: string, profile: SlackAccountProfile) => void;

  private readonly inboundSleeps: SleepRegistry;
  // Separate poll sleeps from rate-limit/error backoff sleeps so inbound nudges
  // never cut short an HTTP 429 Retry-After or exponential error backoff.
  private readonly outboxPollSleeps: SleepRegistry;
  private readonly outboxBackoffSleeps: SleepRegistry;
  private readonly dedup = new BoundedDedupCache(SLACK_MAX_SEEN_EVENT_IDS);
  private readonly sentChunkProgress = new Map<number, number>();
  private readonly pairingNoticeAt = new Map<string, number>();
  private readonly ackReactions = new Map<
    number,
    { channel: string; timestamp: string; inFlight: Promise<boolean> }
  >();
  private readonly settledAckSequences = new Map<number, true>();
  private readonly inboundQueue: unknown[] = [];

  private stopped = false;
  private terminalStopped = false;
  private activeSocketId: number | null = null;
  private activeConnSleeps: SleepRegistry | null = null;
  private lastStatus: string | null = null;
  private lastStatusDetail: string | null = null;
  private config: ParsedSlackAccountConfig | null = null;
  private credentials: SlackCredentials | null = null;
  private botUserId: string | null = null;
  private lastBotIdentityAttemptAt = 0;
  private botIdentityInFlight: Promise<void> | null = null;
  private drainingInbound = false;
  private runPromise: Promise<void> | null = null;

  constructor(
    account: WorkerAccountRecord,
    runtime: ChannelRuntimeClient,
    http: HttpClient,
    ws: WebSocketClient,
    options: ResolvedCoordinatorOptions,
    timers: RuntimeTimers,
    onProfile?: (accountId: string, profile: SlackAccountProfile) => void,
  ) {
    this.accountId = account.id;
    this.generation = account.generation;
    this.credentialConfigured = account.credentialConfigured;
    this.rawConfig = account.config;
    this.configSignature = JSON.stringify(account.config ?? null);
    this.runtime = runtime;
    this.http = http;
    this.ws = ws;
    this.options = options;
    this.timers = timers;
    this.onProfile = onProfile;
    this.inboundSleeps = new SleepRegistry(timers);
    this.outboxPollSleeps = new SleepRegistry(timers);
    this.outboxBackoffSleeps = new SleepRegistry(timers);
  }

  start(): Promise<void> {
    if (this.stopped || this.runPromise) {
      return this.runPromise ?? Promise.resolve();
    }
    this.runPromise = this.run().catch(() => {});
    return this.runPromise;
  }

  stop(): void {
    if (this.stopped) return;
    this.stopped = true;
    this.inboundQueue.length = 0;
    this.sentChunkProgress.clear();
    this.pairingNoticeAt.clear();
    this.ackReactions.clear();
    this.settledAckSequences.clear();
    this.dedup.clear();
    this.inboundSleeps.close();
    this.outboxPollSleeps.close();
    this.outboxBackoffSleeps.close();
    if (this.activeConnSleeps) {
      this.activeConnSleeps.close();
      this.activeConnSleeps = null;
    }
    const socketId = this.activeSocketId;
    this.activeSocketId = null;
    if (socketId !== null) {
      void this.ws.close(socketId, 1000, 'worker_stopped').catch(() => {});
    }
  }

  isStopped(): boolean {
    return this.stopped;
  }

  isTerminalStopped(): boolean {
    return this.terminalStopped;
  }

  nudgeOutbox(): void {
    if (!this.stopped) {
      this.outboxPollSleeps.wakeAll();
    }
  }

  private secretsList(): ReadonlyArray<string | undefined> {
    return [this.credentials?.botToken, this.credentials?.appToken];
  }

  private emitDiagnostic(scope: SlackDiagnosticEvent['scope'], rawMessage: string): void {
    if (!this.options.onDiagnostic) return;
    this.options.onDiagnostic({
      scope,
      accountId: this.accountId,
      message: redactDiagnostic(rawMessage, this.secretsList()),
    });
  }

  private async safeReportStatus(status: string, detail: string | null = null): Promise<boolean> {
    if (this.stopped) return false;
    const cleanDetail = detail ? redactDiagnostic(detail, this.secretsList()) : null;
    if (this.lastStatus === status && this.lastStatusDetail === cleanDetail) return true;
    try {
      const res = await this.runtime.reportStatus(
        this.accountId,
        this.generation,
        status,
        cleanDetail,
      );
      if (this.stopped || isFenced(res)) {
        this.stop();
        return false;
      }
      this.lastStatus = status;
      this.lastStatusDetail = cleanDetail;
      return true;
    } catch {
      return !this.stopped;
    }
  }

  private async handleFatalError(detail: string): Promise<void> {
    if (this.stopped) return;
    this.terminalStopped = true;
    await this.safeReportStatus('error', detail);
    this.stop();
  }

  private async run(): Promise<void> {
    if (this.stopped) return;
    const parsedConfig = parseSlackAccountConfig(this.rawConfig, {
      allowLoopbackHttp: this.options.allowLoopbackHttp,
    });
    if (!parsedConfig) {
      await this.handleFatalError('invalid_slack_account_config');
      return;
    }

    let credResult: CredentialReadResult;
    try {
      credResult = await this.runtime.readCredential(this.accountId, this.generation);
    } catch (error) {
      if (this.stopped) return;
      await this.safeReportStatus(
        'error',
        error instanceof Error ? error.message : 'credential_read_failed',
      );
      this.stop();
      return;
    }
    if (this.stopped || isFenced(credResult) || credResult.kind !== 'found') {
      this.stop();
      return;
    }

    const credentials = parseSlackCredentials(credResult.secret);
    if (!credentials) {
      this.terminalStopped = true;
      await this.safeReportStatus('awaiting_login', null);
      this.stop();
      return;
    }

    this.config = parsedConfig;
    this.credentials = credentials;

    if (this.stopped || !(await this.safeReportStatus('connecting', null))) return;

    const ok = await this.refreshBotIdentity(true);
    if (!ok || this.stopped) return;

    await Promise.all([this.wsLoop(), this.outboxLoop()]);
  }

  private async refreshBotIdentity(force = false): Promise<boolean> {
    if (this.stopped || !this.config || !this.credentials) return false;
    if (this.botIdentityInFlight) {
      await this.botIdentityInFlight;
      return !this.stopped;
    }
    const now = this.timers.now();
    if (!force && now - this.lastBotIdentityAttemptAt < this.options.botIdentityRetryCooldownMs) {
      return true;
    }
    this.lastBotIdentityAttemptAt = now;

    let fatal = false;
    const promise = (async () => {
      try {
        const identity = await callAuthTest(
          this.http,
          this.config!.apiBaseUrl,
          this.credentials!.botToken,
          { timeoutMs: this.options.httpTimeoutMs },
        );
        if (this.stopped) return;
        this.botUserId = identity.botUserId;
        this.onProfile?.(this.accountId, {
          accountId: this.accountId,
          botUserId: identity.botUserId,
          botName: identity.botName,
          ...(identity.teamName ? { teamName: identity.teamName } : {}),
          ...(identity.teamId ? { teamId: identity.teamId } : {}),
        });
      } catch (error) {
        if (this.stopped) return;
        if (error instanceof SlackProtocolError && error.kind === 'auth_error') {
          fatal = true;
          await this.handleFatalError(error.message);
          return;
        }
        this.emitDiagnostic(
          'bot_identity',
          error instanceof Error ? error.message : 'auth_test_failed',
        );
      }
    })();

    this.botIdentityInFlight = promise;
    try {
      await promise;
    } finally {
      if (this.botIdentityInFlight === promise) this.botIdentityInFlight = null;
    }
    return !fatal && !this.stopped;
  }

  private async wsLoop(): Promise<void> {
    let consecutiveFailures = 0;

    while (!this.stopped && this.config && this.credentials) {
      let socketId: number | null = null;
      let connectionActive = true;
      let receivedHello = false;
      let immediateReconnect = false;
      let caughtError = false;
      let disconnectDetail: string | null = null;
      let watchdogLifetimeMs = this.options.connectionWatchdogMs;
      const connWatchdogSleeps = new SleepRegistry(this.timers);
      this.activeConnSleeps = connWatchdogSleeps;
      let watchdogPromise: Promise<void> | null = null;
      let closePromise: Promise<void> | null = null;

      try {
        const { url } = await callAppsConnectionsOpen(
          this.http,
          this.config.apiBaseUrl,
          this.credentials.appToken,
          {
            allowLoopbackHttp: this.options.allowLoopbackHttp,
            timeoutMs: this.options.httpTimeoutMs,
          },
        );
        if (this.stopped) return;

        const connected = await this.ws.connect(url);
        socketId = connected.socketId;
        if (this.stopped) {
          closePromise = this.ws.close(socketId, 1000, 'worker_stopped').catch(() => {});
          return;
        }
        this.activeSocketId = socketId;
        const currentSocketId = socketId;

        watchdogPromise = (async () => {
          const helloCompleted = await connWatchdogSleeps.sleep(this.options.helloTimeoutMs);
          if (this.stopped || !connectionActive) return;
          if (!receivedHello) {
            if (helloCompleted) {
              connectionActive = false;
              disconnectDetail = 'hello_timeout';
              closePromise = this.ws.close(currentSocketId, 1011, 'hello_timeout').catch(() => {});
            }
            return;
          }
          // After HELLO, arm the connection lifetime watchdog to recover from silently half-open sockets.
          while (!this.stopped && connectionActive) {
            const waitMs = Math.max(50, watchdogLifetimeMs);
            const completed = await connWatchdogSleeps.sleep(waitMs);
            if (!completed || this.stopped || !connectionActive) return;
            connectionActive = false;
            disconnectDetail = 'connection_timeout';
            closePromise = this.ws
              .close(currentSocketId, 1011, 'connection_timeout')
              .catch(() => {});
            return;
          }
        })();

        while (!this.stopped && connectionActive) {
          const msg = await this.ws.recv(currentSocketId);
          if (this.stopped || !connectionActive) break;
          if (msg.kind === 'closed') {
            if (!disconnectDetail && msg.reason) {
              disconnectDetail = `ws_closed:${msg.code ?? 0}:${msg.reason}`;
            }
            break;
          }
          if (msg.kind !== 'text') continue;

          const envelope = decodeSocketModeEnvelope(msg.data);
          if (!envelope) continue;

          if (envelope.kind === 'hello') {
            receivedHello = true;
            consecutiveFailures = 0;
            if (envelope.approximateConnectionTimeSeconds !== undefined) {
              const approxMs =
                envelope.approximateConnectionTimeSeconds * 1_000 + CONNECTION_WATCHDOG_GRACE_MS;
              watchdogLifetimeMs = Math.min(MAX_CONNECTION_WATCHDOG_MS, approxMs);
            }
            connWatchdogSleeps.wakeAll();
            if (!(await this.safeReportStatus('connected', null))) {
              connectionActive = false;
              return;
            }
            if (!this.botUserId) void this.refreshBotIdentity(true);
            continue;
          }

          if (envelope.kind === 'disconnect') {
            if (envelope.reason === 'link_disabled') {
              connectionActive = false;
              await this.handleFatalError('slack_socket_mode_disabled');
              return;
            }
            connectionActive = false;
            if (envelope.reason === 'refresh_requested' || envelope.reason === 'warning') {
              immediateReconnect = true;
              disconnectDetail = null;
              closePromise = this.ws
                .close(currentSocketId, 1000, 'slack_disconnect_refresh')
                .catch(() => {});
            } else {
              disconnectDetail = `slack_disconnect:${envelope.reason}`;
              closePromise = this.ws
                .close(currentSocketId, 1000, 'slack_disconnect')
                .catch(() => {});
            }
            break;
          }

          // Slack requires Socket Mode envelopes to be acknowledged within 3 seconds.
          if (envelope.envelopeId) {
            await this.ws.send(currentSocketId, buildSocketModeAck(envelope.envelopeId), false);
          }

          if (envelope.kind === 'events_api' && !this.stopped) {
            if (this.inboundQueue.length >= MAX_INBOUND_QUEUE) {
              this.inboundQueue.shift();
            }
            this.inboundQueue.push(envelope.payload);
            this.startInboundDrain();
          }
        }
      } catch (error) {
        if (this.stopped) return;
        if (error instanceof SlackProtocolError && error.kind === 'auth_error') {
          await this.handleFatalError(error.message);
          return;
        }
        caughtError = true;
        consecutiveFailures += 1;
        const status = consecutiveFailures >= 5 ? 'error' : 'reconnecting';
        const detail = error instanceof Error ? error.message : 'ws_connection_failed';
        if (!(await this.safeReportStatus(status, detail))) return;
        if (error instanceof SlackProtocolError && error.kind === 'rate_limited') {
          const retryMs = Math.max(1, error.retryAfterSeconds ?? 1) * 1_000;
          await this.inboundSleeps.sleep(Math.min(this.options.backoffMaxMs, retryMs));
          continue;
        }
      } finally {
        connectionActive = false;
        connWatchdogSleeps.close();
        if (this.activeConnSleeps === connWatchdogSleeps) {
          this.activeConnSleeps = null;
        }
        if (socketId !== null) {
          if (this.activeSocketId === socketId) this.activeSocketId = null;
          if (closePromise) {
            await closePromise;
          } else {
            await this.ws.close(socketId, 1000, 'reconnecting').catch(() => {});
          }
        }
        if (watchdogPromise) await watchdogPromise.catch(() => {});
      }

      if (this.stopped) return;
      if (immediateReconnect) {
        if (!(await this.safeReportStatus('reconnecting', null))) return;
        continue;
      }
      if (!caughtError) {
        consecutiveFailures += 1;
        const status = consecutiveFailures >= 5 ? 'error' : 'reconnecting';
        if (!(await this.safeReportStatus(status, disconnectDetail))) return;
      }
      await this.inboundSleeps.sleep(
        computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
          baseMs: this.options.backoffBaseMs,
          maxMs: this.options.backoffMaxMs,
        }),
      );
    }
  }

  private startInboundDrain(): void {
    if (this.drainingInbound || this.stopped) return;
    this.drainingInbound = true;
    void (async () => {
      try {
        while (!this.stopped && this.inboundQueue.length > 0) {
          const payload = this.inboundQueue.shift();
          try {
            await this.processInboundPayload(payload);
          } catch (error) {
            this.emitDiagnostic(
              'socket_mode',
              error instanceof Error ? error.message : 'inbound_processing_failed',
            );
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

  private async processInboundPayload(payload: unknown): Promise<void> {
    if (this.stopped || !this.config) return;
    if (
      !this.botUserId &&
      this.config.chatScope === 'dm_and_mentions' &&
      isChannelMessageNeedingBotUserId(payload)
    ) {
      const ok = await this.refreshBotIdentity(false);
      if (!ok || this.stopped || !this.config) return;
    }

    const inbound = parseSlackEventsApiPayload(payload, this.config.chatScope, this.botUserId);
    if (!inbound) return;

    const eventKey = inbound.eventId ? `ev:${inbound.eventId}` : null;
    const msgKey = `msg:${inbound.channel}:${inbound.ts}`;
    if ((eventKey && this.dedup.has(eventKey)) || this.dedup.has(msgKey)) {
      return;
    }

    const admission = await this.runtime.submitInbound({
      id: this.accountId,
      generation: this.generation,
      conversationId: inbound.conversationId,
      senderId: inbound.senderId,
      externalMessageId: inbound.externalMessageId,
      text: inbound.text,
      replyTarget: inbound.replyTarget,
    });
    if (this.stopped || isFenced(admission)) {
      this.stop();
      return;
    }

    // Only record dedup keys after submission succeeds without backpressure so retried deliveries can be admitted.
    if (admission.outcome === 'backpressure') {
      return;
    }
    if (eventKey) this.dedup.add(eventKey);
    this.dedup.add(msgKey);

    if (admission.outcome === 'accepted') {
      if (admission.feedbackStage === 'accepted') {
        this.scheduleAckReaction(
          admission.sequence,
          inbound.replyTarget.channel,
          inbound.replyTarget.messageTs ?? inbound.ts,
        );
      }
      this.nudgeOutbox();
      return;
    }

    if (admission.outcome === 'pairing_required') {
      this.schedulePairingGuidance(inbound);
    }
  }

  private scheduleAckReaction(sequence: number, channel: string, timestamp: string): void {
    if (this.stopped || !this.config || !this.credentials) return;
    if (
      !channel ||
      !timestamp ||
      this.settledAckSequences.has(sequence) ||
      this.ackReactions.has(sequence)
    ) {
      return;
    }
    const apiBaseUrl = this.config.apiBaseUrl;
    const botToken = this.credentials.botToken;
    const timeoutMs = this.options.httpTimeoutMs;
    const inFlight = (async (): Promise<boolean> => {
      try {
        await callReactionsAdd(
          this.http,
          apiBaseUrl,
          botToken,
          { channel, timestamp },
          { timeoutMs },
        );
        return true;
      } catch (error) {
        if (!this.stopped) {
          this.emitDiagnostic(
            'ack_reaction',
            error instanceof Error ? error.message : 'ack_reaction_add_failed',
          );
        }
        return false;
      }
    })();
    setBounded(this.ackReactions, sequence, { channel, timestamp, inFlight });
  }

  private clearAckReaction(sequence: number): void {
    setBounded(this.settledAckSequences, sequence, true);
    const entry = this.ackReactions.get(sequence);
    if (!entry) return;
    this.ackReactions.delete(sequence);
    if (this.stopped || !this.config || !this.credentials) return;
    const apiBaseUrl = this.config.apiBaseUrl;
    const botToken = this.credentials.botToken;
    const timeoutMs = this.options.httpTimeoutMs;
    void (async () => {
      const added = await entry.inFlight;
      if (!added || this.stopped) return;
      try {
        await callReactionsRemove(
          this.http,
          apiBaseUrl,
          botToken,
          { channel: entry.channel, timestamp: entry.timestamp },
          { timeoutMs },
        );
      } catch (error) {
        if (!this.stopped) {
          this.emitDiagnostic(
            'ack_reaction',
            error instanceof Error ? error.message : 'ack_reaction_remove_failed',
          );
        }
      }
    })();
  }

  private schedulePairingGuidance(inbound: ParsedSlackInboundMessage): void {
    if (this.stopped || !this.config || !this.credentials) return;
    const noticeKey = `${inbound.channel}:${inbound.senderId}`;
    const now = this.timers.now();
    const last = this.pairingNoticeAt.get(noticeKey);
    if (last !== undefined && now - last < this.options.pairingNoticeCooldownMs) return;
    setBounded(this.pairingNoticeAt, noticeKey, now);

    const apiBaseUrl = this.config.apiBaseUrl;
    const botToken = this.credentials.botToken;
    const threadTs =
      inbound.replyTarget.threadTs ??
      (inbound.replyTarget.channelType !== 'im' ? inbound.replyTarget.messageTs : undefined);

    void (async () => {
      if (this.stopped) return;
      try {
        await callChatPostMessage(
          this.http,
          apiBaseUrl,
          botToken,
          {
            channel: inbound.replyTarget.channel,
            text: SLACK_PAIRING_GUIDANCE_TEXT,
            ...(threadTs ? { threadTs } : {}),
          },
          { timeoutMs: this.options.httpTimeoutMs },
        );
      } catch (error) {
        if (this.stopped) return;
        this.pairingNoticeAt.delete(noticeKey);
        if (error instanceof SlackProtocolError && error.kind === 'auth_error') {
          await this.handleFatalError(error.message);
          return;
        }
        this.emitDiagnostic(
          'pairing_guidance',
          error instanceof Error ? error.message : 'pairing_guidance_send_failed',
        );
      }
    })();
  }

  private async outboxLoop(): Promise<void> {
    let consecutiveFailures = 0;
    while (!this.stopped && this.config && this.credentials) {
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
          if (fb.stage === 'accepted') {
            const target = parseReplyTarget(fb.replyTarget);
            if (target?.messageTs) {
              this.scheduleAckReaction(fb.sequence, target.channel, target.messageTs);
            }
          } else if (fb.stage === 'completed' || fb.stage === 'failed') {
            this.clearAckReaction(fb.sequence);
            if (fb.sequence > maxTerminalSeq) {
              maxTerminalSeq = fb.sequence;
            }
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

        for (const item of pulled.items) {
          if (this.stopped || !(await this.deliverOutboxItem(item))) return;
        }

        await this.outboxPollSleeps.sleep(
          pulled.items.length >= OUTBOX_PULL_LIMIT
            ? this.options.outboxBusyPollMs
            : this.options.outboxIdlePollMs,
        );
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

  private async deliverOutboxItem(item: OutboxItemRecord): Promise<boolean> {
    if (!this.config || !this.credentials || this.stopped) return false;
    const target = parseReplyTarget(item.replyTarget);
    if (!target) {
      this.sentChunkProgress.delete(item.id);
      const ack = await this.runtime.ackOutbox({
        id: this.accountId,
        generation: this.generation,
        outboxId: item.id,
        outcome: 'terminal_failure',
        error: 'invalid_reply_target',
      });
      if (this.stopped || isFenced(ack)) {
        this.stop();
        return false;
      }
      return true;
    }

    const chunks = splitOutboundText(item.text, this.options.maxOutboundCodePoints);
    if (chunks.length === 0) {
      this.sentChunkProgress.delete(item.id);
      const ack = await this.runtime.ackOutbox({
        id: this.accountId,
        generation: this.generation,
        outboxId: item.id,
        outcome: 'delivered',
      });
      if (this.stopped || isFenced(ack)) {
        this.stop();
        return false;
      }
      return true;
    }

    const threadTs =
      item.inboxSequence != null
        ? (target.threadTs ?? (target.channelType !== 'im' ? target.messageTs : undefined))
        : undefined;

    const startChunk = Math.min(this.sentChunkProgress.get(item.id) ?? 0, chunks.length);
    for (let idx = startChunk; idx < chunks.length; idx += 1) {
      if (this.stopped) return false;
      const chunk = chunks[idx]!;
      let retriedRateLimit = false;
      while (true) {
        try {
          await callChatPostMessage(
            this.http,
            this.config.apiBaseUrl,
            this.credentials.botToken,
            {
              channel: target.channel,
              text: chunk,
              ...(threadTs ? { threadTs } : {}),
            },
            { timeoutMs: this.options.httpTimeoutMs },
          );
          if (this.stopped) return false;
          setBounded(this.sentChunkProgress, item.id, idx + 1);
          break;
        } catch (error) {
          if (this.stopped) return false;
          if (error instanceof SlackProtocolError && error.kind === 'auth_error') {
            await this.handleFatalError(error.message);
            return false;
          }
          if (
            error instanceof SlackProtocolError &&
            error.kind === 'rate_limited' &&
            !retriedRateLimit
          ) {
            const waitMs = Math.max(1, error.retryAfterSeconds ?? 1) * 1_000;
            if (waitMs <= this.options.maxInBandRetryAfterMs) {
              retriedRateLimit = true;
              const completed = await this.outboxBackoffSleeps.sleep(waitMs);
              if (!completed || this.stopped) return false;
              continue;
            }
          }

          const terminal = error instanceof SlackProtocolError && !error.retryable;
          if (terminal) this.sentChunkProgress.delete(item.id);
          const errorDetail =
            error instanceof SlackProtocolError &&
            error.kind === 'rate_limited' &&
            error.retryAfterSeconds !== null
              ? `slack_rate_limited:retry_after=${error.retryAfterSeconds}`
              : redactDiagnostic(
                  error instanceof Error ? error.message : 'send_failed',
                  this.secretsList(),
                );
          const ack = await this.runtime.ackOutbox({
            id: this.accountId,
            generation: this.generation,
            outboxId: item.id,
            outcome: terminal ? 'terminal_failure' : 'retryable_failure',
            error: errorDetail,
          });
          if (
            ack.kind === 'not_found' ||
            (ack.kind === 'updated' &&
              (ack.status === 'failed_terminal' || ack.status === 'delivered'))
          ) {
            this.sentChunkProgress.delete(item.id);
          }
          if (this.stopped || isFenced(ack)) {
            this.stop();
            return false;
          }
          if (error instanceof SlackProtocolError && error.kind === 'rate_limited') {
            const waitMs = Math.min(
              this.options.backoffMaxMs,
              Math.max(1, error.retryAfterSeconds ?? 1) * 1_000,
            );
            const completed = await this.outboxBackoffSleeps.sleep(waitMs);
            if (!completed || this.stopped) return false;
          }
          return true;
        }
      }
    }

    this.sentChunkProgress.delete(item.id);
    if (this.stopped) return false;
    const ack = await this.runtime.ackOutbox({
      id: this.accountId,
      generation: this.generation,
      outboxId: item.id,
      outcome: 'delivered',
    });
    if (this.stopped || isFenced(ack)) {
      this.stop();
      return false;
    }
    return true;
  }
}

export class SlackRuntimeCoordinator {
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly ws: WebSocketClient;
  private readonly options: ResolvedCoordinatorOptions;
  private readonly timers: RuntimeTimers;

  private readonly workers = new Map<string, SlackAccountWorker>();
  private readonly profiles = new Map<string, SlackAccountProfile>();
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
    for (const worker of this.workers.values()) worker.stop();
    this.workers.clear();
    this.profiles.clear();
    if (this.loopPromise) {
      await this.loopPromise.catch(() => {});
      this.loopPromise = null;
    }
  }

  activeWorkerCount(): number {
    return this.workers.size;
  }

  accountProfiles(): AccountProfilesOutput {
    return { profiles: [...this.profiles.values()].map((p) => ({ ...p })) };
  }

  private recordProfile(accountId: string, profile: SlackAccountProfile): void {
    if (!this.closed) this.profiles.set(accountId, { ...profile, accountId });
  }

  async testConnection(
    input: TestConnectionInput,
    requestHttp?: HttpClient,
  ): Promise<TestConnectionOutput> {
    const http = requestHttp ?? this.http;
    const rawBotToken = typeof input.botToken === 'string' ? input.botToken.trim() : '';
    const rawAppToken = typeof input.appToken === 'string' ? input.appToken.trim() : '';
    const accountId = typeof input.accountId === 'string' ? input.accountId.trim() : '';

    if (Boolean(rawBotToken) !== Boolean(rawAppToken)) {
      return {
        ok: false,
        errorCode: 'both_tokens_required',
        message: 'Enter both Bot Token and App-Level Token together',
      };
    }

    const usingDraftTokens = Boolean(rawBotToken && rawAppToken);
    let botToken: string;
    let appToken: string;
    let apiBaseUrl: string;

    if (!usingDraftTokens) {
      if (!accountId) {
        return {
          ok: false,
          errorCode: 'missing_tokens',
          message: 'Bot Token and App-Level Token are required',
        };
      }
      const accounts = await this.runtime.listWorkerAccounts(SLACK_CHANNEL_KIND);
      const existing = accounts.find(
        (acc) =>
          acc.id === accountId && (input.generation == null || acc.generation === input.generation),
      );
      if (!existing) {
        return {
          ok: false,
          errorCode: 'account_unavailable',
          message:
            'Account must be enabled to test with Vault tokens, or enter both tokens directly',
        };
      }
      const savedCfg = parseSlackAccountConfig(existing.config, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
      });
      if (!savedCfg) {
        return {
          ok: false,
          errorCode: 'invalid_config',
          message: 'Saved account config is invalid',
        };
      }
      // Prevent cross-origin Vault credential exfiltration when apiBaseUrl is overridden.
      if (input.apiBaseUrl !== undefined && input.apiBaseUrl !== null) {
        let requestedBaseUrl: string;
        try {
          requestedBaseUrl = normalizeSlackApiBaseUrl(input.apiBaseUrl, {
            allowLoopbackHttp: this.options.allowLoopbackHttp,
          });
        } catch {
          return {
            ok: false,
            errorCode: 'invalid_base_url',
            message: 'Invalid Slack API base URL',
          };
        }
        if (requestedBaseUrl !== savedCfg.apiBaseUrl) {
          return {
            ok: false,
            errorCode: 'tokens_required_for_override',
            message: 'Re-enter Bot Token and App-Level Token when changing API base URL',
          };
        }
      }
      const cred = await this.runtime.readCredential(existing.id, existing.generation);
      const parsedCred = cred.kind === 'found' ? parseSlackCredentials(cred.secret) : null;
      if (!parsedCred) {
        return {
          ok: false,
          errorCode: 'missing_tokens',
          message: 'Slack tokens are missing in Vault',
        };
      }
      botToken = parsedCred.botToken;
      appToken = parsedCred.appToken;
      apiBaseUrl = savedCfg.apiBaseUrl;
    } else {
      const normalizedBot = normalizeSlackToken(rawBotToken);
      const normalizedApp = normalizeSlackToken(rawAppToken);
      if (!normalizedBot || !normalizedApp) {
        return {
          ok: false,
          errorCode: 'invalid_tokens',
          message: 'Invalid Bot Token or App-Level Token format',
        };
      }
      botToken = normalizedBot;
      appToken = normalizedApp;
      try {
        apiBaseUrl = normalizeSlackApiBaseUrl(input.apiBaseUrl, {
          allowLoopbackHttp: this.options.allowLoopbackHttp,
        });
      } catch (error) {
        return {
          ok: false,
          errorCode: 'invalid_base_url',
          message: redactDiagnostic(
            error instanceof Error ? error.message : 'Invalid Slack API base URL',
            [botToken, appToken],
          ),
        };
      }
    }

    try {
      const identity = await callAuthTest(http, apiBaseUrl, botToken, {
        timeoutMs: this.options.httpTimeoutMs,
      });
      await callAppsConnectionsOpen(http, apiBaseUrl, appToken, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
        timeoutMs: this.options.httpTimeoutMs,
      });
      if (!usingDraftTokens && accountId) {
        this.recordProfile(accountId, {
          accountId,
          botUserId: identity.botUserId,
          botName: identity.botName,
          ...(identity.teamName ? { teamName: identity.teamName } : {}),
          ...(identity.teamId ? { teamId: identity.teamId } : {}),
        });
        const existingWorker = this.workers.get(accountId);
        if (!this.closed && existingWorker?.isStopped()) {
          existingWorker.stop();
          this.workers.delete(accountId);
          await this.reconcileNow().catch(() => {});
        }
      }
      return {
        ok: true,
        apiBaseUrl,
        botUserId: identity.botUserId,
        botName: identity.botName,
        ...(identity.teamName ? { teamName: identity.teamName } : {}),
        ...(identity.teamId ? { teamId: identity.teamId } : {}),
      };
    } catch (error) {
      return {
        ok: false,
        apiBaseUrl,
        errorCode:
          error instanceof SlackProtocolError
            ? (error.slackError ?? error.kind)
            : 'connection_failed',
        message: redactDiagnostic(
          error instanceof Error ? error.message : 'Connection test failed',
          [botToken, appToken],
        ),
      };
    }
  }

  private async reconcileOnce(): Promise<number> {
    const accounts = await this.runtime.listWorkerAccounts(SLACK_CHANNEL_KIND);
    if (this.closed) return 0;

    const desired = new Map(accounts.map((a) => [a.id, a]));
    for (const [id, worker] of [...this.workers.entries()]) {
      const target = desired.get(id);
      if (
        !target ||
        worker.generation !== target.generation ||
        worker.credentialConfigured !== target.credentialConfigured ||
        worker.configSignature !== JSON.stringify(target.config ?? null) ||
        (worker.isStopped() && !worker.isTerminalStopped() && target.credentialConfigured)
      ) {
        worker.stop();
        this.workers.delete(id);
      }
    }
    for (const id of [...this.profiles.keys()]) {
      if (!desired.has(id)) this.profiles.delete(id);
    }

    for (const [id, account] of desired) {
      if (this.closed) break;
      if (this.workers.has(id)) continue;
      const worker = new SlackAccountWorker(
        account,
        this.runtime,
        this.http,
        this.ws,
        this.options,
        this.timers,
        (accountId, profile) => this.recordProfile(accountId, profile),
      );
      this.workers.set(id, worker);
      void worker.start();
    }
    return this.workers.size;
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
        // Retry next interval.
      }
      if (this.closed) return;
      await this.loopSleeps.sleep(this.options.reconcileIntervalMs);
    }
  }
}
