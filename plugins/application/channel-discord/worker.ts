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

import type { HostWebSocketMessage } from '../../../packages/plugin-sdk/src/index.js';
import {
  DISCORD_CHANNEL_KIND,
  DISCORD_PACKAGE_ID,
  type DiscordAccountProfile,
  type DiscordAccountProfilesOutput,
  type ReconcileNowOutput,
  type TestConnectionInput,
  type TestConnectionOutput,
} from './contract.js';
import {
  DISCORD_OP,
  DiscordProtocolError,
  buildAddReactionRequest,
  buildCreateMessageRequest,
  buildGatewayWsUrl,
  buildGetCurrentUserRequest,
  buildGetGatewayBotRequest,
  buildHeartbeatPayload,
  buildIdentifyPayload,
  buildPairingGuideMessage,
  buildRemoveOwnReactionRequest,
  buildResumePayload,
  buildTypingRequest,
  describeFatalGatewayCloseCode,
  intentsForChatScope,
  isFatalGatewayCloseCode,
  isNonResumableGatewayCloseCode,
  parseAccountConfig,
  parseCurrentUserResponse,
  parseGatewayBotResponse,
  parseGatewayPayload,
  parseHelloPayload,
  parseMessageCreate,
  parseReadyEvent,
  parseReplyTarget,
  parseRetryAfterMs,
  redactDiagnostic,
  splitDiscordText,
  validateApiBaseUrl,
  validateBotToken,
  type DiscordRequestSpec,
  type ParsedDiscordConfig,
} from './protocol.js';

export interface HttpFetchRequest {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string | null;
  timeoutMs?: number | null;
}

export interface HttpFetchResponse {
  status: number;
  ok: boolean;
  headers: Record<string, string>;
  body: string;
}

export interface HttpClient {
  fetch(request: HttpFetchRequest): Promise<HttpFetchResponse>;
}

export interface WebSocketConnectRequest {
  url: string;
  headers?: Record<string, string>;
  protocols?: string[];
}

export interface WebSocketClient {
  connect(request: WebSocketConnectRequest): Promise<{ socketId: number; protocol: string | null }>;
  send(socketId: number, data: string, binary?: boolean): Promise<void>;
  recv(socketId: number): Promise<HostWebSocketMessage>;
  close(socketId: number, code?: number | null, reason?: string | null): Promise<void>;
}

export interface WorkerAccountRecord {
  id: string;
  revision: number;
  generation: number;
  installationId: string[];
  providerPackage: string;
  channelKind: string;
  config: unknown;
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
export type OutboxItemStatus = 'pending' | 'delivered' | 'failed_terminal';

export type OutboxAckResult =
  | { kind: 'updated'; status: OutboxItemStatus; attempts: number; nextAttemptAt?: number | null }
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

export interface RuntimeTimers {
  now(): number;
  random(): number;
  randomUuid(): string;
  setTimeout(fn: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export const defaultTimers: RuntimeTimers = {
  now: () => Date.now(),
  random: () => Math.random(),
  randomUuid: () => crypto.randomUUID(),
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

export interface CoordinatorOptions {
  reconcileIntervalMs?: number;
  restTimeoutMs?: number;
  helloTimeoutMs?: number;
  outboxIdlePollMs?: number;
  outboxBusyPollMs?: number;
  backoffBaseMs?: number;
  backoffMaxMs?: number;
  reconnectDelayMs?: number;
  invalidSessionDelayMs?: number;
  typingThrottleMs?: number;
  pairingGuideThrottleMs?: number;
  maxRateLimitRetries?: number;
  minRetryAfterMs?: number;
  maxRetryAfterMs?: number;
  allowLoopbackHttp?: boolean;
  timers?: RuntimeTimers;
}

type ResolvedOptions = Required<Omit<CoordinatorOptions, 'timers'>>;

const DEFAULT_OPTIONS: ResolvedOptions = {
  reconcileIntervalMs: 5_000,
  restTimeoutMs: 15_000,
  helloTimeoutMs: 30_000,
  outboxIdlePollMs: 400,
  outboxBusyPollMs: 50,
  backoffBaseMs: 1_000,
  backoffMaxMs: 30_000,
  reconnectDelayMs: 500,
  invalidSessionDelayMs: 1_500,
  typingThrottleMs: 8_000,
  pairingGuideThrottleMs: 60_000,
  maxRateLimitRetries: 2,
  minRetryAfterMs: 200,
  maxRetryAfterMs: 60_000,
  allowLoopbackHttp: false,
};

const OUTBOX_PULL_LIMIT = 20;
const MAX_TRACKED_OUTBOX_PROGRESS = 512;
const MAX_TRACKED_THROTTLE_KEYS = 512;
const MAX_SEEN_MESSAGE_IDS = 1024;

export function computeBackoffMs(
  attempt: number,
  rng: () => number = Math.random,
  options?: { baseMs?: number; maxMs?: number },
): number {
  const baseMs = options?.baseMs ?? 1_000;
  const maxMs = options?.maxMs ?? 30_000;
  const clampedAttempt = Math.max(0, Math.min(attempt, 10));
  const raw = Math.min(maxMs, baseMs * 2 ** clampedAttempt);
  const jitterFactor = 0.75 + Math.max(0, Math.min(1, rng())) * 0.5;
  return Math.max(20, Math.round(raw * jitterFactor));
}

function isFenced(result: { kind?: string; outcome?: string }): boolean {
  return (
    result.kind === 'stale_generation' ||
    result.kind === 'revoked' ||
    result.outcome === 'stale_generation' ||
    result.outcome === 'revoked'
  );
}

class SleepRegistry {
  private readonly pending = new Set<() => void>();
  private closed = false;

  constructor(private readonly timers: RuntimeTimers) {}

  sleep(ms: number): Promise<void> {
    if (this.closed || ms <= 0) return Promise.resolve();
    return new Promise((resolve) => {
      let settled = false;
      const done = () => {
        if (settled) return;
        settled = true;
        this.pending.delete(cancel);
        resolve();
      };
      const handle = this.timers.setTimeout(done, ms);
      const cancel = () => {
        this.timers.clearTimeout(handle);
        done();
      };
      this.pending.add(cancel);
    });
  }

  wakeAll(): void {
    const callbacks = [...this.pending];
    this.pending.clear();
    for (const cancel of callbacks) {
      cancel();
    }
  }

  close(): void {
    this.closed = true;
    this.wakeAll();
  }
}

function setBoundedMap<K, V>(map: Map<K, V>, key: K, value: V, limit: number): void {
  map.delete(key);
  map.set(key, value);
  while (map.size > limit) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
}

interface GatewaySessionState {
  sessionId: string | null;
  resumeGatewayUrl: string | null;
  lastSeq: number | null;
  botUserId: string | null;
  shouldResume: boolean;
  consecutiveFailures: number;
}

interface GatewaySessionOutcome {
  kind: 'fatal' | 'stopped' | 'reconnect_requested' | 'invalid_session' | 'disconnected';
  detail: string | null;
}

function clearResumeState(state: GatewaySessionState): void {
  state.sessionId = null;
  state.resumeGatewayUrl = null;
  state.lastSeq = null;
  state.shouldResume = false;
}

export class DiscordAccountWorker {
  readonly accountId: string;
  readonly generation: number;

  private readonly rawConfig: unknown;
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly ws: WebSocketClient;
  private readonly timers: RuntimeTimers;
  private readonly options: ResolvedOptions;
  private readonly onBotProfile: (accountId: string, botId: string, username: string) => void;

  private readonly gatewaySleeps: SleepRegistry;
  private readonly outboxPollSleeps: SleepRegistry;
  private readonly outboxBackoffSleeps: SleepRegistry;
  private readonly sentChunkProgress = new Map<number, number>();
  private readonly lastTypingSentAt = new Map<string, number>();
  private readonly lastPairingGuideAt = new Map<string, number>();
  private readonly seenMessageIds = new Map<string, true>();
  private readonly ackReactions = new Map<
    number,
    {
      target: { channelId: string; guildId: string | null; messageId: string | null };
      inFlight: Promise<boolean>;
    }
  >();
  private readonly settledAckSequences = new Map<number, true>();

  private token: string | null = null;
  private parsedConfig: ParsedDiscordConfig | null = null;
  private activeSocketId: number | null = null;
  private heartbeatTimer: unknown = null;
  private helloTimer: unknown = null;

  private stopped = false;
  private fatalStopped = false;
  private awaitingToken = false;
  private lastReportedStatus: string | null = null;
  private lastReportedDetail: string | null = null;
  private runPromise: Promise<void> | null = null;

  constructor(params: {
    account: WorkerAccountRecord;
    runtime: ChannelRuntimeClient;
    http: HttpClient;
    ws: WebSocketClient;
    timers: RuntimeTimers;
    options: ResolvedOptions;
    onBotProfile: (accountId: string, botId: string, username: string) => void;
  }) {
    this.accountId = params.account.id;
    this.generation = params.account.generation;
    this.rawConfig = params.account.config;
    this.runtime = params.runtime;
    this.http = params.http;
    this.ws = params.ws;
    this.timers = params.timers;
    this.options = params.options;
    this.onBotProfile = params.onBotProfile;
    this.gatewaySleeps = new SleepRegistry(this.timers);
    this.outboxPollSleeps = new SleepRegistry(this.timers);
    this.outboxBackoffSleeps = new SleepRegistry(this.timers);
  }

  isAwaitingToken(): boolean {
    return this.awaitingToken;
  }

  start(): void {
    if (this.stopped || this.runPromise) return;
    this.runPromise = this.run().catch(() => {
      // Worker errors are reported via status_report and never left as unhandled rejections.
    });
  }

  stop(): void {
    if (this.stopped) return;
    this.stopped = true;
    this.clearHeartbeatTimer();
    this.clearHelloTimer();
    this.sentChunkProgress.clear();
    this.lastTypingSentAt.clear();
    this.lastPairingGuideAt.clear();
    this.seenMessageIds.clear();
    this.ackReactions.clear();
    this.settledAckSequences.clear();
    this.gatewaySleeps.close();
    this.outboxPollSleeps.close();
    this.outboxBackoffSleeps.close();
    const socketId = this.activeSocketId;
    this.activeSocketId = null;
    if (socketId !== null) {
      void this.ws.close(socketId, 1000, 'worker_stopped').catch(() => {});
    }
  }

  private clearHeartbeatTimer(): void {
    if (this.heartbeatTimer !== null) {
      this.timers.clearTimeout(this.heartbeatTimer);
      this.heartbeatTimer = null;
    }
  }

  private clearHelloTimer(): void {
    if (this.helloTimer !== null) {
      this.timers.clearTimeout(this.helloTimer);
      this.helloTimer = null;
    }
  }

  private sendRest(req: DiscordRequestSpec): Promise<HttpFetchResponse> {
    return this.http.fetch({
      url: req.url,
      method: req.method,
      headers: req.headers,
      body: req.body,
      timeoutMs: this.options.restTimeoutMs,
    });
  }

  private secretsForRedaction(): readonly string[] {
    return this.token ? [this.token] : [];
  }

  private async safeReportStatus(status: string, detail?: string | null): Promise<boolean> {
    if (this.stopped) return false;
    const redacted = detail ? redactDiagnostic(detail, this.secretsForRedaction()) : null;
    if (status === this.lastReportedStatus && redacted === this.lastReportedDetail) {
      return true;
    }
    try {
      const result = await this.runtime.reportStatus(
        this.accountId,
        this.generation,
        status,
        redacted,
      );
      if (this.stopped || isFenced(result)) {
        this.stop();
        return false;
      }
      this.lastReportedStatus = status;
      this.lastReportedDetail = redacted;
      return true;
    } catch {
      return !this.stopped;
    }
  }

  private async run(): Promise<void> {
    const credResult = await this.runtime.readCredential(this.accountId, this.generation);
    if (this.stopped || isFenced(credResult) || credResult.kind !== 'found') {
      this.stop();
      return;
    }

    const rawSecret = typeof credResult.secret === 'string' ? credResult.secret.trim() : '';
    if (!rawSecret) {
      this.awaitingToken = true;
      await this.safeReportStatus('awaiting_token', null);
      return;
    }

    try {
      this.token = validateBotToken(rawSecret);
      this.parsedConfig = parseAccountConfig(this.rawConfig, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
      });
    } catch (error) {
      this.fatalStopped = true;
      await this.safeReportStatus(
        'error',
        error instanceof Error ? error.message : 'invalid_discord_configuration',
      );
      return;
    }

    await Promise.all([this.gatewayLoop(), this.outboxLoop()]);
  }

  private async resolveGatewayUrl(
    state: GatewaySessionState,
  ): Promise<
    | { kind: 'ok'; wsUrl: string; usingResumeUrl: boolean }
    | { kind: 'fatal'; detail: string }
    | { kind: 'retry'; waitMs: number; detail: string }
  > {
    const token = this.token!;
    const config = this.parsedConfig!;

    if (state.shouldResume && state.sessionId && state.resumeGatewayUrl) {
      try {
        const wsUrl = buildGatewayWsUrl(state.resumeGatewayUrl, config.apiBaseUrl, {
          allowLoopbackWs: this.options.allowLoopbackHttp,
        });
        return { kind: 'ok', wsUrl, usingResumeUrl: true };
      } catch {
        // Discard untrusted or malformed resume_gateway_url and fall back to /gateway/bot.
        state.resumeGatewayUrl = null;
      }
    }

    let response: HttpFetchResponse;
    try {
      response = await this.sendRest(buildGetGatewayBotRequest(config.apiBaseUrl, token));
    } catch (error) {
      return {
        kind: 'retry',
        waitMs: 0,
        detail: error instanceof Error ? error.message : 'gateway_discovery_failed',
      };
    }

    if (response.status === 401) {
      return {
        kind: 'fatal',
        detail: 'Discord authentication failed (HTTP 401). Check your Bot Token.',
      };
    }
    if (response.status === 403) {
      return {
        kind: 'fatal',
        detail: 'Discord access forbidden (HTTP 403). Check bot permissions.',
      };
    }
    if (response.status === 429) {
      const waitMs = parseRetryAfterMs(response.headers, response.body, {
        minMs: this.options.minRetryAfterMs,
        maxMs: this.options.maxRetryAfterMs,
      });
      return { kind: 'retry', waitMs, detail: 'Discord /gateway/bot rate limited (HTTP 429).' };
    }
    if (!response.ok) {
      return {
        kind: 'retry',
        waitMs: 0,
        detail: `Discord /gateway/bot HTTP ${response.status}`,
      };
    }

    try {
      const parsed: unknown = JSON.parse(response.body);
      const { url } = parseGatewayBotResponse(parsed);
      const wsUrl = buildGatewayWsUrl(url, config.apiBaseUrl, {
        allowLoopbackWs: this.options.allowLoopbackHttp,
      });
      return { kind: 'ok', wsUrl, usingResumeUrl: false };
    } catch (error) {
      return {
        kind: 'retry',
        waitMs: 0,
        detail: error instanceof Error ? error.message : 'invalid_gateway_bot_response',
      };
    }
  }

  private async runGatewaySession(
    state: GatewaySessionState,
    socketId: number,
    attemptingResume: boolean,
  ): Promise<GatewaySessionOutcome> {
    const token = this.token!;
    const config = this.parsedConfig!;

    this.activeSocketId = socketId;
    let heartbeatAcked = true;
    let heartbeatIntervalMs = 0;
    let sessionEstablished = false;
    let serverRequestedReconnect = false;
    let invalidSessionWait = false;
    let disconnectDetail: string | null = null;
    let socketClosedRemotely = false;

    // Guard against zombie sockets that never deliver HELLO (op 10).
    this.clearHelloTimer();
    this.helloTimer = this.timers.setTimeout(() => {
      this.helloTimer = null;
      if (this.stopped || this.fatalStopped || this.activeSocketId !== socketId) return;
      disconnectDetail = 'Discord Gateway HELLO timeout';
      void this.ws.close(socketId, 4000, 'hello_timeout').catch(() => {});
    }, this.options.helloTimeoutMs);

    const sendGatewayJson = async (payload: unknown): Promise<boolean> => {
      if (this.stopped || this.fatalStopped || this.activeSocketId !== socketId) return false;
      try {
        await this.ws.send(socketId, JSON.stringify(payload), false);
        return true;
      } catch {
        return false;
      }
    };

    const scheduleNextHeartbeat = (delayMs: number) => {
      this.clearHeartbeatTimer();
      if (this.stopped || this.fatalStopped || this.activeSocketId !== socketId) return;
      this.heartbeatTimer = this.timers.setTimeout(() => {
        this.heartbeatTimer = null;
        if (this.stopped || this.fatalStopped || this.activeSocketId !== socketId) return;
        if (!heartbeatAcked) {
          disconnectDetail = 'Discord Gateway heartbeat ACK timeout';
          state.shouldResume = Boolean(state.sessionId && state.resumeGatewayUrl);
          void this.ws.close(socketId, 4000, 'heartbeat_ack_timeout').catch(() => {});
          return;
        }
        heartbeatAcked = false;
        void sendGatewayJson(buildHeartbeatPayload(state.lastSeq)).then((sent) => {
          if (!sent) {
            disconnectDetail = 'Discord Gateway heartbeat send failed';
            state.shouldResume = Boolean(state.sessionId && state.resumeGatewayUrl);
            void this.ws.close(socketId, 4000, 'heartbeat_send_failed').catch(() => {});
            return;
          }
          if (heartbeatIntervalMs > 0) {
            scheduleNextHeartbeat(heartbeatIntervalMs);
          }
        });
      }, delayMs);
    };

    try {
      while (!this.stopped && !this.fatalStopped) {
        const frame = await this.ws.recv(socketId);
        if (this.stopped || this.fatalStopped) break;

        if (frame.kind === 'closed') {
          socketClosedRemotely = true;
          this.clearHeartbeatTimer();
          this.clearHelloTimer();
          if (isFatalGatewayCloseCode(frame.code)) {
            this.fatalStopped = true;
            this.outboxPollSleeps.close();
            this.outboxBackoffSleeps.close();
            await this.safeReportStatus('error', describeFatalGatewayCloseCode(frame.code!));
            return { kind: 'fatal', detail: describeFatalGatewayCloseCode(frame.code!) };
          }
          if (
            isNonResumableGatewayCloseCode(frame.code) ||
            (attemptingResume && !sessionEstablished)
          ) {
            clearResumeState(state);
          }
          if (!disconnectDetail) {
            disconnectDetail =
              frame.code !== null
                ? `Discord Gateway closed (${frame.code})`
                : frame.reason || 'Discord Gateway closed';
          }
          break;
        }

        if (frame.kind !== 'text') continue;

        let payload;
        try {
          payload = parseGatewayPayload(frame.data);
        } catch (error) {
          disconnectDetail = error instanceof Error ? error.message : 'invalid_gateway_payload';
          break;
        }

        if (payload.s !== null) {
          state.lastSeq = payload.s;
        }

        switch (payload.op) {
          case DISCORD_OP.HELLO: {
            this.clearHelloTimer();
            const hello = parseHelloPayload(payload.d);
            heartbeatIntervalMs = hello.heartbeatIntervalMs;
            heartbeatAcked = true;
            const jitter = Math.max(0.05, Math.min(1, this.timers.random()));
            scheduleNextHeartbeat(Math.max(10, Math.round(heartbeatIntervalMs * jitter)));

            const authPayload =
              attemptingResume && state.sessionId
                ? buildResumePayload(token, state.sessionId, state.lastSeq)
                : buildIdentifyPayload(token, intentsForChatScope(config.chatScope));
            if (!(await sendGatewayJson(authPayload))) {
              disconnectDetail = 'Failed to send Gateway handshake';
              if (attemptingResume && !sessionEstablished) {
                clearResumeState(state);
              }
              return { kind: 'disconnected', detail: disconnectDetail };
            }
            break;
          }

          case DISCORD_OP.HEARTBEAT: {
            if (!(await sendGatewayJson(buildHeartbeatPayload(state.lastSeq)))) {
              disconnectDetail = 'Discord Gateway heartbeat send failed';
              return { kind: 'disconnected', detail: disconnectDetail };
            }
            break;
          }

          case DISCORD_OP.HEARTBEAT_ACK: {
            heartbeatAcked = true;
            break;
          }

          case DISCORD_OP.RECONNECT: {
            serverRequestedReconnect = true;
            state.shouldResume = Boolean(state.sessionId && state.resumeGatewayUrl);
            this.clearHeartbeatTimer();
            this.clearHelloTimer();
            await this.ws.close(socketId, 4000, 'reconnect_requested').catch(() => {});
            socketClosedRemotely = true;
            break;
          }

          case DISCORD_OP.INVALID_SESSION: {
            invalidSessionWait = true;
            const canResume =
              payload.d === true &&
              Boolean(state.sessionId) &&
              !(attemptingResume && !sessionEstablished);
            if (canResume) {
              state.shouldResume = true;
            } else {
              clearResumeState(state);
            }
            this.clearHeartbeatTimer();
            this.clearHelloTimer();
            await this.ws
              .close(socketId, canResume ? 4000 : 1000, 'invalid_session')
              .catch(() => {});
            socketClosedRemotely = true;
            break;
          }

          case DISCORD_OP.DISPATCH: {
            if (payload.t === 'READY') {
              const ready = parseReadyEvent(payload.d);
              state.botUserId = ready.botUserId;
              state.sessionId = ready.sessionId;
              state.resumeGatewayUrl = ready.resumeGatewayUrl;
              state.shouldResume = true;
              state.consecutiveFailures = 0;
              sessionEstablished = true;
              this.onBotProfile(this.accountId, ready.botUserId, ready.username);
              if (!(await this.safeReportStatus('connected', null))) {
                return { kind: 'stopped', detail: null };
              }
            } else if (payload.t === 'RESUMED') {
              state.shouldResume = true;
              state.consecutiveFailures = 0;
              sessionEstablished = true;
              if (!(await this.safeReportStatus('connected', null))) {
                return { kind: 'stopped', detail: null };
              }
            } else if (payload.t === 'MESSAGE_CREATE') {
              await this.handleMessageCreate(payload.d, state.botUserId ?? '', config);
              if (this.stopped || this.fatalStopped) break;
            }
            break;
          }

          default:
            break;
        }

        if (serverRequestedReconnect || invalidSessionWait) {
          break;
        }
      }
    } catch (error) {
      if (!this.stopped && !this.fatalStopped) {
        disconnectDetail = error instanceof Error ? error.message : 'gateway_recv_failed';
        if (attemptingResume && !sessionEstablished) {
          clearResumeState(state);
        }
      }
    } finally {
      this.clearHeartbeatTimer();
      this.clearHelloTimer();
      if (this.activeSocketId === socketId) {
        this.activeSocketId = null;
      }
      if (!socketClosedRemotely) {
        const closeCode = this.stopped || this.fatalStopped ? 1000 : 4000;
        await this.ws.close(socketId, closeCode, 'disconnect').catch(() => {});
      }
    }

    if (this.stopped) return { kind: 'stopped', detail: null };
    if (this.fatalStopped) return { kind: 'fatal', detail: disconnectDetail };
    if (serverRequestedReconnect) return { kind: 'reconnect_requested', detail: null };
    if (invalidSessionWait)
      return { kind: 'invalid_session', detail: 'Discord Gateway invalid session' };
    return { kind: 'disconnected', detail: disconnectDetail };
  }

  private async gatewayLoop(): Promise<void> {
    const state: GatewaySessionState = {
      sessionId: null,
      resumeGatewayUrl: null,
      lastSeq: null,
      botUserId: null,
      shouldResume: false,
      consecutiveFailures: 0,
    };

    while (!this.stopped && !this.fatalStopped) {
      const connectingStatus =
        state.consecutiveFailures === 0 && !state.sessionId ? 'connecting' : 'reconnecting';
      if (!(await this.safeReportStatus(connectingStatus, null))) return;

      const resolved = await this.resolveGatewayUrl(state);
      if (this.stopped || this.fatalStopped) return;

      if (resolved.kind === 'fatal') {
        this.fatalStopped = true;
        this.outboxPollSleeps.close();
        this.outboxBackoffSleeps.close();
        await this.safeReportStatus('error', resolved.detail);
        return;
      }

      if (resolved.kind === 'retry') {
        state.consecutiveFailures += 1;
        const status = state.consecutiveFailures >= 5 ? 'error' : 'reconnecting';
        if (!(await this.safeReportStatus(status, resolved.detail))) return;
        const delayMs =
          resolved.waitMs > 0
            ? resolved.waitMs
            : computeBackoffMs(state.consecutiveFailures - 1, this.timers.random, {
                baseMs: this.options.backoffBaseMs,
                maxMs: this.options.backoffMaxMs,
              });
        await this.gatewaySleeps.sleep(delayMs);
        continue;
      }

      const attemptingResume = state.shouldResume && Boolean(state.sessionId);
      let socketId: number;
      try {
        const connected = await this.ws.connect({ url: resolved.wsUrl });
        socketId = connected.socketId;
      } catch (error) {
        if (this.stopped || this.fatalStopped) return;
        if (resolved.usingResumeUrl || attemptingResume) {
          clearResumeState(state);
        }
        state.consecutiveFailures += 1;
        const status = state.consecutiveFailures >= 5 ? 'error' : 'reconnecting';
        const detail = error instanceof Error ? error.message : 'gateway_connect_failed';
        if (!(await this.safeReportStatus(status, detail))) return;
        const delayMs = computeBackoffMs(state.consecutiveFailures - 1, this.timers.random, {
          baseMs: this.options.backoffBaseMs,
          maxMs: this.options.backoffMaxMs,
        });
        await this.gatewaySleeps.sleep(delayMs);
        continue;
      }

      if (this.stopped || this.fatalStopped) {
        await this.ws.close(socketId, 1000, 'worker_stopped').catch(() => {});
        return;
      }

      const outcome = await this.runGatewaySession(state, socketId, attemptingResume);
      if (
        this.stopped ||
        this.fatalStopped ||
        outcome.kind === 'stopped' ||
        outcome.kind === 'fatal'
      ) {
        return;
      }

      if (outcome.kind === 'reconnect_requested') {
        state.consecutiveFailures = 0;
        if (!(await this.safeReportStatus('reconnecting', null))) return;
        await this.gatewaySleeps.sleep(this.options.reconnectDelayMs);
        continue;
      }

      state.consecutiveFailures += 1;
      const status = state.consecutiveFailures >= 5 ? 'error' : 'reconnecting';
      if (!(await this.safeReportStatus(status, outcome.detail))) return;
      const backoffMs = computeBackoffMs(state.consecutiveFailures - 1, this.timers.random, {
        baseMs: this.options.backoffBaseMs,
        maxMs: this.options.backoffMaxMs,
      });
      const delayMs =
        outcome.kind === 'invalid_session'
          ? Math.max(
              Math.round(
                this.options.invalidSessionDelayMs *
                  (0.75 + Math.max(0, Math.min(1, this.timers.random())) * 0.5),
              ),
              backoffMs,
            )
          : backoffMs;
      await this.gatewaySleeps.sleep(delayMs);
    }
  }

  private async handleMessageCreate(
    data: unknown,
    botUserId: string,
    config: ParsedDiscordConfig,
  ): Promise<void> {
    const parsed = parseMessageCreate(data, {
      botUserId,
      chatScope: config.chatScope,
    });
    if (parsed.kind !== 'message') return;

    const msg = parsed.message;
    if (this.seenMessageIds.has(msg.externalMessageId)) {
      return;
    }

    let admission: AdmissionResult;
    try {
      admission = await this.runtime.submitInbound({
        id: this.accountId,
        generation: this.generation,
        conversationId: msg.conversationId,
        senderId: msg.senderId,
        externalMessageId: msg.externalMessageId,
        text: msg.text,
        replyTarget: msg.replyTarget,
      });
    } catch {
      // Transient inbound admission failure must not tear down the Gateway socket or clear resume state.
      return;
    }

    if (this.stopped || isFenced(admission)) {
      this.stop();
      return;
    }

    if (admission.outcome !== 'backpressure') {
      setBoundedMap(this.seenMessageIds, msg.externalMessageId, true, MAX_SEEN_MESSAGE_IDS);
    }

    if (admission.outcome === 'accepted') {
      if (admission.feedbackStage === 'accepted') {
        this.scheduleAckReaction(admission.sequence, msg.replyTarget);
      }
      // Wake only idle/busy poll sleeps so active 429 Retry-After or error backoffs are preserved.
      this.outboxPollSleeps.wakeAll();
      return;
    }

    if (admission.outcome === 'pairing_required') {
      void this.maybeSendPairingGuide(msg.replyTarget, msg.senderId).catch(() => {});
    }
  }

  private async maybeSendPairingGuide(
    replyTarget: { channelId: string; guildId: string | null; messageId: string | null },
    senderId: string,
  ): Promise<void> {
    const token = this.token;
    const config = this.parsedConfig;
    if (!token || !config || this.stopped || this.fatalStopped) return;

    const throttleKey = `${replyTarget.channelId}:${senderId}`;
    const now = this.timers.now();
    const lastSent = this.lastPairingGuideAt.get(throttleKey) ?? 0;
    if (now - lastSent < this.options.pairingGuideThrottleMs) {
      return;
    }
    setBoundedMap(this.lastPairingGuideAt, throttleKey, now, MAX_TRACKED_THROTTLE_KEYS);

    try {
      await this.sendRest(
        buildCreateMessageRequest(
          config.apiBaseUrl,
          token,
          replyTarget,
          buildPairingGuideMessage(senderId),
          { includeReference: true },
        ),
      );
    } catch {
      // Best-effort pairing guidance; never interrupt Gateway message loop.
    }
  }

  private async outboxLoop(): Promise<void> {
    let consecutiveFailures = 0;
    while (!this.stopped && !this.fatalStopped && this.token && this.parsedConfig) {
      try {
        if (this.stopped || this.fatalStopped) return;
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

        if (pulled.feedback.length > 0) {
          let maxTerminalSeq = 0;
          for (const item of pulled.feedback) {
            if (item.stage === 'accepted') {
              const target = parseReplyTarget(item.replyTarget);
              if (target) {
                this.scheduleAckReaction(item.sequence, target);
              }
            } else if (item.stage === 'typing') {
              await this.maybeSendTyping(item.replyTarget);
            } else if (item.stage === 'completed' || item.stage === 'failed') {
              this.clearAckReaction(item.sequence);
              if (item.sequence > maxTerminalSeq) {
                maxTerminalSeq = item.sequence;
              }
            }
          }
          if (maxTerminalSeq > 0) {
            if (this.stopped || this.fatalStopped) return;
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
        }

        for (const item of pulled.items) {
          if (this.stopped || this.fatalStopped) return;
          const keepGoing = await this.deliverOutboxItem(item);
          if (!keepGoing) return;
        }

        const waitMs =
          pulled.items.length >= OUTBOX_PULL_LIMIT
            ? this.options.outboxBusyPollMs
            : this.options.outboxIdlePollMs;
        await this.outboxPollSleeps.sleep(waitMs);
      } catch {
        if (this.stopped || this.fatalStopped) return;
        consecutiveFailures += 1;
        const delayMs = computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
          baseMs: this.options.backoffBaseMs,
          maxMs: this.options.backoffMaxMs,
        });
        await this.outboxBackoffSleeps.sleep(delayMs);
      }
    }
  }

  private scheduleAckReaction(
    sequence: number,
    target: { channelId: string; guildId: string | null; messageId: string | null },
  ): void {
    const token = this.token;
    const config = this.parsedConfig;
    if (!token || !config || this.stopped || this.fatalStopped) return;
    if (
      !target.messageId ||
      this.settledAckSequences.has(sequence) ||
      this.ackReactions.has(sequence)
    ) {
      return;
    }
    const req = buildAddReactionRequest(config.apiBaseUrl, token, target);
    if (!req) return;
    const inFlight = (async (): Promise<boolean> => {
      try {
        const res = await this.sendRest(req);
        if (!res.ok) {
          this.logAckReactionFailure('add', `discord_http_${res.status}`);
          return false;
        }
        return true;
      } catch (error) {
        this.logAckReactionFailure(
          'add',
          error instanceof Error ? error.message : 'reaction_failed',
        );
        return false;
      }
    })();
    setBoundedMap(this.ackReactions, sequence, { target, inFlight }, MAX_TRACKED_THROTTLE_KEYS);
  }

  private clearAckReaction(sequence: number): void {
    setBoundedMap(this.settledAckSequences, sequence, true, MAX_TRACKED_THROTTLE_KEYS);
    const entry = this.ackReactions.get(sequence);
    if (!entry) return;
    this.ackReactions.delete(sequence);
    const token = this.token;
    const config = this.parsedConfig;
    if (!token || !config || this.stopped || this.fatalStopped) return;
    const req = buildRemoveOwnReactionRequest(config.apiBaseUrl, token, entry.target);
    if (!req) return;
    void (async () => {
      const added = await entry.inFlight;
      if (!added || this.stopped || this.fatalStopped) return;
      try {
        const res = await this.sendRest(req);
        if (!res.ok && res.status !== 404) {
          this.logAckReactionFailure('clear', `discord_http_${res.status}`);
        }
      } catch (error) {
        this.logAckReactionFailure(
          'clear',
          error instanceof Error ? error.message : 'reaction_failed',
        );
      }
    })();
  }

  private logAckReactionFailure(action: 'add' | 'clear', rawDetail: string): void {
    const detail = redactDiagnostic(rawDetail, this.secretsForRedaction());
    if (typeof globalThis.console?.debug === 'function') {
      globalThis.console.debug(`[channel-discord] ack reaction ${action} skipped: ${detail}`);
    }
  }

  private async maybeSendTyping(rawReplyTarget: unknown): Promise<void> {
    const token = this.token;
    const config = this.parsedConfig;
    if (!token || !config || this.stopped || this.fatalStopped) return;

    const target = parseReplyTarget(rawReplyTarget);
    if (!target) return;

    const now = this.timers.now();
    const lastSent = this.lastTypingSentAt.get(target.channelId) ?? 0;
    if (now - lastSent < this.options.typingThrottleMs) {
      return;
    }
    setBoundedMap(this.lastTypingSentAt, target.channelId, now, MAX_TRACKED_THROTTLE_KEYS);

    try {
      await this.sendRest(buildTypingRequest(config.apiBaseUrl, token, target.channelId));
    } catch {
      // Typing feedback is best-effort.
    }
  }

  private async sendChunkWithRateLimit(
    target: { channelId: string; guildId: string | null; messageId: string | null },
    chunk: string,
    includeReference: boolean,
  ): Promise<
    | { kind: 'ok' }
    | { kind: 'unauthorized' }
    | { kind: 'terminal'; error: string }
    | { kind: 'retryable'; error: string }
  > {
    const token = this.token!;
    const config = this.parsedConfig!;
    const req = buildCreateMessageRequest(config.apiBaseUrl, token, target, chunk, {
      includeReference,
    });

    for (let attempt = 0; attempt <= this.options.maxRateLimitRetries; attempt += 1) {
      if (this.stopped || this.fatalStopped) {
        return { kind: 'retryable', error: 'worker_stopped' };
      }

      let response: HttpFetchResponse;
      try {
        response = await this.sendRest(req);
      } catch (error) {
        return {
          kind: 'retryable',
          error: redactDiagnostic(
            error instanceof Error ? error.message : 'discord_send_failed',
            this.secretsForRedaction(),
          ),
        };
      }

      if (response.ok) {
        return { kind: 'ok' };
      }

      if (response.status === 429) {
        const retryAfterMs = parseRetryAfterMs(response.headers, response.body, {
          minMs: this.options.minRetryAfterMs,
          maxMs: this.options.maxRetryAfterMs,
        });
        await this.outboxBackoffSleeps.sleep(retryAfterMs);
        if (this.stopped || this.fatalStopped) {
          return { kind: 'retryable', error: 'worker_stopped' };
        }
        if (attempt < this.options.maxRateLimitRetries) {
          continue;
        }
        return { kind: 'retryable', error: 'discord_http_429' };
      }

      if (response.status === 401) {
        return { kind: 'unauthorized' };
      }

      if (response.status === 408 || response.status >= 500) {
        return { kind: 'retryable', error: `discord_http_${response.status}` };
      }

      return { kind: 'terminal', error: `discord_http_${response.status}` };
    }

    return { kind: 'retryable', error: 'discord_http_429' };
  }

  private async deliverOutboxItem(item: OutboxItemRecord): Promise<boolean> {
    if (!this.token || !this.parsedConfig || this.stopped || this.fatalStopped) return false;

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

    const chunks = splitDiscordText(item.text);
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

    const startChunk = Math.min(this.sentChunkProgress.get(item.id) ?? 0, chunks.length);
    for (let chunkIndex = startChunk; chunkIndex < chunks.length; chunkIndex += 1) {
      if (this.stopped || this.fatalStopped) return false;
      const chunk = chunks[chunkIndex]!;
      const includeReference = chunkIndex === 0 && item.inboxSequence != null;
      const result = await this.sendChunkWithRateLimit(target, chunk, includeReference);

      if (this.stopped) return false;

      if (result.kind === 'ok') {
        setBoundedMap(this.sentChunkProgress, item.id, chunkIndex + 1, MAX_TRACKED_OUTBOX_PROGRESS);
        continue;
      }

      if (result.kind === 'unauthorized') {
        this.sentChunkProgress.delete(item.id);
        this.fatalStopped = true;
        this.clearHeartbeatTimer();
        this.clearHelloTimer();
        this.gatewaySleeps.close();
        this.outboxPollSleeps.close();
        this.outboxBackoffSleeps.close();
        const socketId = this.activeSocketId;
        this.activeSocketId = null;
        if (socketId !== null) {
          void this.ws.close(socketId, 1000, 'unauthorized').catch(() => {});
        }
        try {
          await this.runtime.ackOutbox({
            id: this.accountId,
            generation: this.generation,
            outboxId: item.id,
            outcome: 'terminal_failure',
            error: 'discord_unauthorized',
          });
        } catch {
          // Best-effort ack before fatal status report.
        }
        await this.safeReportStatus(
          'error',
          'Discord authentication failed (HTTP 401). Check your Bot Token.',
        );
        return false;
      }

      const terminal = result.kind === 'terminal';
      if (terminal) {
        this.sentChunkProgress.delete(item.id);
      }
      const ack = await this.runtime.ackOutbox({
        id: this.accountId,
        generation: this.generation,
        outboxId: item.id,
        outcome: terminal ? 'terminal_failure' : 'retryable_failure',
        error: result.error,
      });
      if (
        ack.kind === 'not_found' ||
        (ack.kind === 'updated' && (ack.status === 'failed_terminal' || ack.status === 'delivered'))
      ) {
        this.sentChunkProgress.delete(item.id);
      }
      if (this.stopped || isFenced(ack)) {
        this.stop();
        return false;
      }
      return true;
    }

    this.sentChunkProgress.delete(item.id);
    if (this.stopped || this.fatalStopped) return false;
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

export class DiscordRuntimeCoordinator {
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly ws: WebSocketClient;
  private readonly timers: RuntimeTimers;
  private readonly options: ResolvedOptions;

  private readonly workers = new Map<string, DiscordAccountWorker>();
  private readonly profiles = new Map<string, { botId: string; username: string }>();
  private readonly reconcileSleeps: SleepRegistry;

  private closed = false;
  private started = false;
  private reconciling = false;
  private reconcileAgain = false;
  private reconcileLoopPromise: Promise<void> | null = null;

  constructor(
    runtime: ChannelRuntimeClient,
    http: HttpClient,
    ws: WebSocketClient,
    options?: CoordinatorOptions,
  ) {
    this.runtime = runtime;
    this.http = http;
    this.ws = ws;
    this.timers = options?.timers ?? defaultTimers;
    this.options = {
      ...DEFAULT_OPTIONS,
      ...(options
        ? Object.fromEntries(
            Object.entries(options).filter(
              ([key, value]) => key !== 'timers' && value !== undefined,
            ),
          )
        : {}),
    };
    this.reconcileSleeps = new SleepRegistry(this.timers);
  }

  start(): void {
    if (this.started || this.closed) return;
    this.started = true;
    this.reconcileLoopPromise = this.reconcileLoop().catch(() => {});
  }

  async cleanup(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    this.reconcileSleeps.close();
    const activeWorkers = [...this.workers.values()];
    this.workers.clear();
    this.profiles.clear();
    for (const worker of activeWorkers) {
      worker.stop();
    }
    // Host-JS enforces a 5s close() timeout; workers parked on remote HTTP/WS I/O must not block shutdown.
    if (this.reconcileLoopPromise) {
      await this.reconcileLoopPromise;
      this.reconcileLoopPromise = null;
    }
  }

  accountProfiles(): DiscordAccountProfilesOutput {
    const list: DiscordAccountProfile[] = [];
    for (const [accountId, profile] of this.profiles.entries()) {
      list.push({ accountId, botId: profile.botId, username: profile.username });
    }
    return { profiles: list };
  }

  async testConnection(
    input: TestConnectionInput,
    requestHttp: HttpClient = this.http,
  ): Promise<TestConnectionOutput> {
    const suppliedToken = typeof input.botToken === 'string' ? input.botToken.trim() : '';
    let apiBaseUrl: string;
    let rawToken = suppliedToken;

    if (suppliedToken) {
      try {
        apiBaseUrl = validateApiBaseUrl(input.apiBaseUrl, {
          allowLoopbackHttp: this.options.allowLoopbackHttp,
        });
      } catch (error) {
        return {
          ok: false,
          errorCode: 'invalid_endpoint',
          message: redactDiagnostic(
            error instanceof Error ? error.message : 'Invalid Discord API base URL.',
          ),
        };
      }
    } else {
      if (
        typeof input.accountId !== 'string' ||
        input.accountId.trim().length === 0 ||
        typeof input.generation !== 'number' ||
        !Number.isInteger(input.generation) ||
        input.generation < 1
      ) {
        return {
          ok: false,
          errorCode: 'missing_token',
          message: 'Enter a Discord Bot Token to test the connection.',
        };
      }

      // Stored Vault tokens may ONLY be sent to the account persisted apiBaseUrl.
      const accounts = await this.runtime.listWorkerAccounts(DISCORD_CHANNEL_KIND);
      const persisted = accounts.find(
        (acc) =>
          acc.id === input.accountId &&
          acc.providerPackage === DISCORD_PACKAGE_ID &&
          acc.channelKind === DISCORD_CHANNEL_KIND &&
          acc.generation === input.generation,
      );
      if (!persisted) {
        return {
          ok: false,
          errorCode: 'account_unavailable',
          message: 'Enable this bot or enter a Bot Token to test the connection.',
        };
      }

      try {
        apiBaseUrl = parseAccountConfig(persisted.config, {
          allowLoopbackHttp: this.options.allowLoopbackHttp,
        }).apiBaseUrl;
      } catch (error) {
        return {
          ok: false,
          errorCode: 'invalid_endpoint',
          message: redactDiagnostic(
            error instanceof Error ? error.message : 'Invalid Discord API base URL.',
          ),
        };
      }

      if (typeof input.apiBaseUrl === 'string' && input.apiBaseUrl.trim().length > 0) {
        let requestedUrl: string;
        try {
          requestedUrl = validateApiBaseUrl(input.apiBaseUrl, {
            allowLoopbackHttp: this.options.allowLoopbackHttp,
          });
        } catch (error) {
          return {
            ok: false,
            errorCode: 'invalid_endpoint',
            message: redactDiagnostic(
              error instanceof Error ? error.message : 'Invalid Discord API base URL.',
            ),
          };
        }
        if (requestedUrl !== apiBaseUrl) {
          return {
            ok: false,
            errorCode: 'endpoint_changed_requires_token',
            message:
              'API base URL differs from saved configuration. Re-enter the Bot Token to test the new endpoint.',
          };
        }
      }

      const read = await this.runtime.readCredential(input.accountId, input.generation);
      if (read.kind !== 'found' || !read.secret) {
        return {
          ok: false,
          errorCode: 'missing_token',
          message: 'No Bot Token is stored for this account yet.',
        };
      }
      rawToken = read.secret;
    }

    let token: string;
    try {
      token = validateBotToken(rawToken);
    } catch (error) {
      return {
        ok: false,
        errorCode: 'invalid_token',
        message: redactDiagnostic(
          error instanceof Error ? error.message : 'Invalid Discord Bot Token.',
          [rawToken],
        ),
      };
    }

    const req = buildGetCurrentUserRequest(apiBaseUrl, token);
    try {
      const response = await requestHttp.fetch({
        url: req.url,
        method: req.method,
        headers: req.headers,
        body: req.body,
        timeoutMs: this.options.restTimeoutMs,
      });

      if (response.status === 401) {
        return {
          ok: false,
          errorCode: 'unauthorized',
          message: 'Discord rejected the Bot Token (HTTP 401).',
        };
      }
      if (response.status === 403) {
        return {
          ok: false,
          errorCode: 'forbidden',
          message: 'Discord denied access (HTTP 403).',
        };
      }
      if (response.status === 429) {
        return {
          ok: false,
          errorCode: 'rate_limited',
          message: 'Discord API rate limited the request (HTTP 429). Try again shortly.',
        };
      }
      if (!response.ok) {
        return {
          ok: false,
          errorCode: 'http_error',
          message: `Discord API returned HTTP ${response.status}.`,
        };
      }

      const json: unknown = JSON.parse(response.body);
      const profile = parseCurrentUserResponse(json);
      if (
        !this.closed &&
        !suppliedToken &&
        typeof input.accountId === 'string' &&
        input.accountId.trim().length > 0
      ) {
        this.profiles.set(input.accountId, {
          botId: profile.botId,
          username: profile.username,
        });
      }
      return {
        ok: true,
        botId: profile.botId,
        username: profile.username,
        globalName: profile.globalName,
        discriminator: profile.discriminator,
      };
    } catch (error) {
      const code = error instanceof DiscordProtocolError ? error.kind : 'network_error';
      return {
        ok: false,
        errorCode: code,
        message: redactDiagnostic(
          error instanceof Error ? error.message : 'Failed to connect to Discord API.',
          [token],
        ),
      };
    }
  }

  async reconcileNow(): Promise<ReconcileNowOutput> {
    await this.reconcileOnce();
    return { activeAccounts: this.workers.size };
  }

  async reconcileOnce(): Promise<void> {
    if (this.closed) return;
    if (this.reconciling) {
      this.reconcileAgain = true;
      return;
    }
    this.reconciling = true;
    try {
      do {
        this.reconcileAgain = false;
        const accounts = await this.runtime.listWorkerAccounts(DISCORD_CHANNEL_KIND);
        if (this.closed) return;

        const ownAccounts = accounts.filter(
          (acc) =>
            acc.providerPackage === DISCORD_PACKAGE_ID && acc.channelKind === DISCORD_CHANNEL_KIND,
        );
        const activeIds = new Set<string>();

        for (const account of ownAccounts) {
          activeIds.add(account.id);
          const existing = this.workers.get(account.id);
          if (
            existing &&
            existing.generation === account.generation &&
            !existing.isAwaitingToken()
          ) {
            continue;
          }
          if (existing) {
            existing.stop();
          }
          const worker = new DiscordAccountWorker({
            account,
            runtime: this.runtime,
            http: this.http,
            ws: this.ws,
            timers: this.timers,
            options: this.options,
            onBotProfile: (accountId, botId, username) => {
              if (!this.closed) {
                this.profiles.set(accountId, { botId, username });
              }
            },
          });
          this.workers.set(account.id, worker);
          worker.start();
        }

        for (const [id, worker] of [...this.workers.entries()]) {
          if (!activeIds.has(id)) {
            this.workers.delete(id);
            worker.stop();
          }
        }

        for (const id of [...this.profiles.keys()]) {
          if (!activeIds.has(id)) {
            this.profiles.delete(id);
          }
        }
      } while (this.reconcileAgain && !this.closed);
    } catch {
      // Transient reconcile error; next periodic tick will retry.
    } finally {
      this.reconciling = false;
    }
  }

  private async reconcileLoop(): Promise<void> {
    while (!this.closed) {
      await this.reconcileOnce();
      if (this.closed) return;
      await this.reconcileSleeps.sleep(this.options.reconcileIntervalMs);
    }
  }
}
