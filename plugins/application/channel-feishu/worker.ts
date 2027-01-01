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
  FEISHU_CHANNEL_KIND,
  type AccountProfilesOutput,
  type FeishuAccountProfile,
  type TestConnectionInput,
  type TestConnectionOutput,
} from './contract.js';
import {
  FRAME_METHOD_CONTROL,
  FRAME_METHOD_DATA,
  base64ToBytes,
  bytesToBase64,
  decodeFrame,
  encodeFrame,
  getHeaderValue,
  withHeaderValue,
  type Pbbp2Frame,
} from './pbbp2.js';
import {
  BoundedDedupCache,
  DEFAULT_MAX_OUTBOUND_CODE_POINTS,
  FEISHU_MAX_MEDIA_BYTES,
  FeishuProtocolError,
  FrameReassembler,
  MAX_INBOUND_UTF8_BYTES,
  PAIRING_GUIDANCE_TEXT,
  TenantTokenManager,
  addFeishuMessageReaction,
  deleteFeishuMessageReaction,
  downloadFeishuMessageResource,
  fetchBotInfo,
  fetchWsEndpoint,
  parseClientConfig,
  parseFeishuAccountConfig,
  parseFeishuCredential,
  parseFeishuInboundEvent,
  parseReplyTarget,
  redactDiagnostic,
  resolveFeishuBaseUrl,
  sendFeishuMediaMessage,
  sendFeishuTextMessage,
  splitOutboundText,
  truncateUtf8Safe,
  type FeishuClientConfig,
  type FeishuMediaKind,
  type HttpClient,
  type ParsedFeishuAccountConfig,
  type ParsedFeishuInboundMessage,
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

export interface ChannelAttachmentRef {
  mediaId: string;
  name: string;
  mimeType: string;
  bytes: number;
  kind: FeishuMediaKind;
}

export type MediaPutResult =
  | { kind: 'stored'; attachment: ChannelAttachmentRef }
  | { kind: 'stale_generation' }
  | { kind: 'revoked' };

export type MediaGetResult =
  | { kind: 'ready'; attachment: ChannelAttachmentRef; dataBase64: string }
  | { kind: 'not_found' }
  | { kind: 'stale_generation' }
  | { kind: 'revoked' };

export interface OutboxItemRecord {
  id: number;
  accountId: string;
  generation: number;
  inboxSequence?: number;
  bakaOutboxSequence: number;
  chunkIndex: number;
  conversationId: string;
  senderId: string;
  replyTarget: unknown;
  text: string;
  attachments?: ChannelAttachmentRef[];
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
    attachments?: ChannelAttachmentRef[];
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
  putMedia?(input: {
    id: string;
    generation: number;
    name: string;
    mimeType: string;
    dataBase64: string;
  }): Promise<MediaPutResult>;
  getMedia?(id: string, generation: number, mediaId: string): Promise<MediaGetResult>;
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
  minPingIntervalMs?: number;
  pairingNoticeCooldownMs?: number;
  botInfoRetryCooldownMs?: number;
  maxOutboundCodePoints?: number;
  allowLoopbackHttp?: boolean;
}

const DEFAULT_OPTIONS: Required<CoordinatorOptions> = {
  reconcileIntervalMs: 3_000,
  httpTimeoutMs: 15_000,
  outboxIdlePollMs: 1_500,
  outboxBusyPollMs: 100,
  backoffBaseMs: 1_000,
  backoffMaxMs: 30_000,
  minPingIntervalMs: 5_000,
  pairingNoticeCooldownMs: 60_000,
  botInfoRetryCooldownMs: 30_000,
  maxOutboundCodePoints: DEFAULT_MAX_OUTBOUND_CODE_POINTS,
  allowLoopbackHttp: false,
};

const OUTBOX_PULL_LIMIT = 20;
const MAX_INBOUND_QUEUE = 128;
const MAX_TRACKED_ENTRIES = 512;

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder('utf-8', { fatal: false });

function isGroupMessageEvent(payload: Uint8Array): boolean {
  try {
    const raw: unknown = JSON.parse(textDecoder.decode(payload));
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return false;
    const obj = raw as Record<string, unknown>;
    const header = obj.header as Record<string, unknown> | undefined;
    const event = obj.event as Record<string, unknown> | undefined;
    const message = event?.message as Record<string, unknown> | undefined;
    return header?.event_type === 'im.message.receive_v1' && message?.chat_type === 'group';
  } catch {
    return false;
  }
}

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

class SleepRegistry {
  private readonly timers: RuntimeTimers;
  private readonly pending = new Set<{ handle: unknown; resolve: () => void }>();
  private closed = false;

  constructor(timers: RuntimeTimers) {
    this.timers = timers;
  }

  sleep(ms: number): Promise<void> {
    if (this.closed || ms <= 0) return Promise.resolve();
    return new Promise((resolve) => {
      if (this.closed) return resolve();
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
}

export class FeishuAccountWorker {
  readonly accountId: string;
  readonly generation: number;
  readonly credentialConfigured: boolean;
  readonly configSignature: string;

  private readonly rawConfig: unknown;
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly ws: WebSocketClient;
  private readonly options: Required<CoordinatorOptions>;
  private readonly timers: RuntimeTimers;
  private readonly onProfile?: (accountId: string, profile: FeishuAccountProfile) => void;

  private readonly inboundSleeps: SleepRegistry;
  private readonly outboxSleeps: SleepRegistry;
  private readonly reassembler: FrameReassembler;
  private readonly dedup = new BoundedDedupCache(1024);
  private readonly sentChunkProgress = new Map<number, number>();
  private readonly pairingNoticeAt = new Map<string, number>();
  private readonly ackReactions = new Map<
    number,
    { messageId: string; inFlight: Promise<string | null> }
  >();
  private readonly settledAckSequences = new Map<number, true>();
  private readonly inboundQueue: Uint8Array[] = [];

  private stopped = false;
  private activeSocketId: number | null = null;
  private seqCounter = 0n;
  private lastStatus: string | null = null;
  private lastStatusDetail: string | null = null;
  private config: ParsedFeishuAccountConfig | null = null;
  private appSecret: string | null = null;
  private tokenManager: TenantTokenManager | null = null;
  private botOpenId: string | null = null;
  private lastBotInfoAttemptAt = 0;
  private botInfoInFlight: Promise<void> | null = null;
  private drainingInbound = false;
  private runPromise: Promise<void> | null = null;

  constructor(
    account: WorkerAccountRecord,
    runtime: ChannelRuntimeClient,
    http: HttpClient,
    ws: WebSocketClient,
    options: Required<CoordinatorOptions>,
    timers: RuntimeTimers,
    onProfile?: (accountId: string, profile: FeishuAccountProfile) => void,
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
    this.outboxSleeps = new SleepRegistry(timers);
    this.reassembler = new FrameReassembler({ now: () => timers.now() });
  }

  start(): Promise<void> {
    if (!this.runPromise) {
      this.runPromise = this.run().catch(() => {});
    }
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
    this.reassembler.clear();
    this.dedup.clear();
    this.inboundSleeps.close();
    this.outboxSleeps.close();
    const socketId = this.activeSocketId;
    this.activeSocketId = null;
    if (socketId !== null) {
      void this.ws.close(socketId, 1000, 'worker_stopped').catch(() => {});
    }
  }

  isStopped(): boolean {
    return this.stopped;
  }

  nudgeOutbox(): void {
    if (!this.stopped) this.outboxSleeps.wakeAll();
  }

  private async safeReportStatus(status: string, detail: string | null = null): Promise<boolean> {
    if (this.stopped) return false;
    const cleanDetail = detail ? redactDiagnostic(detail, [this.appSecret ?? undefined]) : null;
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

  private async run(): Promise<void> {
    if (this.stopped) return;
    const parsedConfig = parseFeishuAccountConfig(this.rawConfig, {
      allowLoopbackHttp: this.options.allowLoopbackHttp,
    });
    if (!parsedConfig) {
      await this.safeReportStatus('error', 'invalid_feishu_account_config');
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

    const appSecret = parseFeishuCredential(credResult.secret);
    if (!appSecret) {
      await this.safeReportStatus('awaiting_login', null);
      return;
    }

    this.config = parsedConfig;
    this.appSecret = appSecret;
    this.tokenManager = new TenantTokenManager(
      this.http,
      parsedConfig.baseUrl,
      parsedConfig.appId,
      appSecret,
      { now: () => this.timers.now(), timeoutMs: this.options.httpTimeoutMs },
    );

    if (this.stopped || !(await this.safeReportStatus('connecting', null))) return;
    await this.refreshBotInfoBestEffort(true);
    if (this.stopped) return;

    await Promise.all([this.wsLoop(), this.outboxLoop()]);
  }

  private async refreshBotInfoBestEffort(force = false): Promise<void> {
    if (this.stopped || !this.config || !this.tokenManager) return;
    if (this.botInfoInFlight) return await this.botInfoInFlight;
    const now = this.timers.now();
    if (!force && now - this.lastBotInfoAttemptAt < this.options.botInfoRetryCooldownMs) return;
    this.lastBotInfoAttemptAt = now;

    const promise = (async () => {
      try {
        const info = await fetchBotInfo(this.http, this.config!.baseUrl, this.tokenManager!, {
          timeoutMs: this.options.httpTimeoutMs,
        });
        if (this.stopped) return;
        if (info.botOpenId) this.botOpenId = info.botOpenId;
        if (info.botName || info.botOpenId) {
          this.onProfile?.(this.accountId, {
            accountId: this.accountId,
            ...(info.botName ? { botName: info.botName } : {}),
            ...(info.botOpenId ? { botOpenId: info.botOpenId } : {}),
          });
        }
      } catch {
        // Non-fatal; group @mentions remain fail-closed until botOpenId is resolved.
      }
    })();
    this.botInfoInFlight = promise;
    try {
      await promise;
    } finally {
      if (this.botInfoInFlight === promise) this.botInfoInFlight = null;
    }
  }

  private async wsLoop(): Promise<void> {
    let consecutiveFailures = 0;
    while (!this.stopped && this.config && this.appSecret) {
      let socketId: number | null = null;
      let connectionActive = true;
      const connPingSleeps = new SleepRegistry(this.timers);
      let pingPromise: Promise<void> | null = null;
      let closePromise: Promise<void> | null = null;
      let disconnectDetail: string | null = null;

      try {
        const endpoint = await fetchWsEndpoint(
          this.http,
          this.config.baseUrl,
          this.config.appId,
          this.appSecret,
          {
            allowLoopbackHttp: this.options.allowLoopbackHttp,
            domain: this.config.domain,
            timeoutMs: this.options.httpTimeoutMs,
          },
        );
        if (this.stopped) return;

        let clientConfig: FeishuClientConfig = endpoint.clientConfig;
        const connected = await this.ws.connect(endpoint.url);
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
        if (!this.botOpenId) void this.refreshBotInfoBestEffort(false);

        const currentSocketId = socketId;
        const serviceId = endpoint.serviceId;
        let lastPingAt = this.timers.now();
        let awaitingPong = false;

        pingPromise = (async () => {
          while (!this.stopped && connectionActive) {
            const intervalMs = () =>
              Math.max(
                this.options.minPingIntervalMs,
                Math.round(clientConfig.pingIntervalSeconds * 1_000),
              );
            const waitMs = Math.max(0, intervalMs() - Math.max(0, this.timers.now() - lastPingAt));
            if (waitMs > 0) {
              await connPingSleeps.sleep(waitMs);
              if (this.stopped || !connectionActive) return;
              if (this.timers.now() - lastPingAt < intervalMs()) continue;
            }
            if (awaitingPong) {
              if (!this.stopped && connectionActive) {
                connectionActive = false;
                disconnectDetail = 'pong_timeout';
                closePromise = this.ws.close(currentSocketId, 1011, 'pong_timeout').catch(() => {});
              }
              return;
            }
            const pingFrame: Pbbp2Frame = {
              seqId: ++this.seqCounter,
              logId: 0n,
              service: serviceId,
              method: FRAME_METHOD_CONTROL,
              headers: [{ key: 'type', value: 'ping' }],
            };
            try {
              awaitingPong = true;
              await this.ws.send(currentSocketId, bytesToBase64(encodeFrame(pingFrame)), true);
              lastPingAt = this.timers.now();
            } catch {
              if (!this.stopped && connectionActive) {
                connectionActive = false;
                disconnectDetail = 'ping_failed';
                closePromise = this.ws.close(currentSocketId, 1011, 'ping_failed').catch(() => {});
              }
              return;
            }
          }
        })();

        while (!this.stopped && connectionActive) {
          const message = await this.ws.recv(currentSocketId);
          if (this.stopped || !connectionActive || message.kind === 'closed') break;
          if (message.kind !== 'binary') continue;

          let frame: Pbbp2Frame;
          try {
            frame = decodeFrame(base64ToBytes(message.data));
          } catch {
            continue;
          }

          if (frame.method === FRAME_METHOD_CONTROL) {
            if (getHeaderValue(frame.headers, 'type') === 'pong') {
              awaitingPong = false;
              if (frame.payload && frame.payload.byteLength > 0) {
                try {
                  clientConfig = parseClientConfig(
                    JSON.parse(textDecoder.decode(frame.payload)),
                    clientConfig,
                  );
                  connPingSleeps.wakeAll();
                } catch {
                  // Ignore malformed pong payload.
                }
              }
            }
            continue;
          }

          if (frame.method === FRAME_METHOD_DATA) {
            await this.handleDataFrame(currentSocketId, frame);
          }
        }
      } catch (error) {
        if (this.stopped) return;
        consecutiveFailures += 1;
        const isAuthErr = error instanceof FeishuProtocolError && error.kind === 'auth_error';
        const status = isAuthErr || consecutiveFailures >= 5 ? 'error' : 'reconnecting';
        const detail = error instanceof Error ? error.message : 'ws_connection_failed';
        if (!(await this.safeReportStatus(status, detail))) return;
      } finally {
        connectionActive = false;
        connPingSleeps.close();
        if (socketId !== null) {
          if (this.activeSocketId === socketId) this.activeSocketId = null;
          if (closePromise) {
            await closePromise;
          } else {
            await this.ws.close(socketId, 1000, 'reconnecting').catch(() => {});
          }
        }
        if (pingPromise) await pingPromise.catch(() => {});
        this.reassembler.clear();
      }

      if (this.stopped) return;
      if (consecutiveFailures === 0) {
        consecutiveFailures = 1;
        if (!(await this.safeReportStatus('reconnecting', disconnectDetail))) return;
      }
      await this.inboundSleeps.sleep(
        computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
          baseMs: this.options.backoffBaseMs,
          maxMs: this.options.backoffMaxMs,
        }),
      );
    }
  }

  private async handleDataFrame(socketId: number, frame: Pbbp2Frame): Promise<void> {
    if (this.stopped || !this.config) return;
    const receivedAt = this.timers.now();
    const frameType = getHeaderValue(frame.headers, 'type') ?? '';
    const messageId = getHeaderValue(frame.headers, 'message_id') ?? '';
    const sum = Number.parseInt(getHeaderValue(frame.headers, 'sum') ?? '1', 10);
    const seq = Number.parseInt(getHeaderValue(frame.headers, 'seq') ?? '0', 10);

    const rawPayload = frame.payload ?? new Uint8Array(0);
    const fullPayload =
      sum > 1 ? this.reassembler.push(messageId, sum, seq, rawPayload) : rawPayload;
    if (!fullPayload) return;

    // Send 200 ACK immediately before background dispatch so slow downstream I/O never hits the 3s timeout.
    const ackFrame: Pbbp2Frame = {
      seqId: frame.seqId,
      logId: frame.logId,
      service: frame.service,
      method: FRAME_METHOD_DATA,
      headers: withHeaderValue(
        frame.headers,
        'biz_rt',
        String(Math.max(0, this.timers.now() - receivedAt)),
      ),
      payload: textEncoder.encode(JSON.stringify({ code: 200 })),
      ...(frame.logIdNew ? { logIdNew: frame.logIdNew } : {}),
    };
    await this.ws.send(socketId, bytesToBase64(encodeFrame(ackFrame)), true);

    if (this.stopped || frameType !== 'event') return;
    if (this.inboundQueue.length >= MAX_INBOUND_QUEUE) {
      this.inboundQueue.shift();
    }
    this.inboundQueue.push(fullPayload);
    this.startInboundDrain();
  }

  private startInboundDrain(): void {
    if (this.drainingInbound || this.stopped) return;
    this.drainingInbound = true;
    void (async () => {
      try {
        while (!this.stopped && this.inboundQueue.length > 0) {
          const payload = this.inboundQueue.shift()!;
          try {
            await this.processInboundPayload(payload);
          } catch {
            // Isolate per-event failures so they never tear down the WS connection.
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

  private async processInboundPayload(payload: Uint8Array): Promise<void> {
    if (this.stopped || !this.config) return;
    if (
      !this.botOpenId &&
      this.config.chatScope === 'p2p_and_group_mentions' &&
      isGroupMessageEvent(payload)
    ) {
      await this.refreshBotInfoBestEffort(false);
      if (this.stopped || !this.config) return;
    }

    const inbound = parseFeishuInboundEvent(payload, this.config.chatScope, this.botOpenId);
    if (!inbound) return;
    const messageKey = `msg:${inbound.messageId}`;
    if (this.dedup.has(inbound.eventId) || this.dedup.has(messageKey)) {
      return;
    }

    const staged = await this.stageInboundMedia(inbound);
    if (this.stopped || staged === null) return;
    const boundedText = truncateUtf8Safe(staged.text, MAX_INBOUND_UTF8_BYTES).trim();
    if (!boundedText && staged.attachments.length === 0) return;

    const admission = await this.runtime.submitInbound({
      id: this.accountId,
      generation: this.generation,
      conversationId: inbound.chatId,
      senderId: inbound.senderId,
      externalMessageId: inbound.messageId,
      text: boundedText,
      ...(staged.attachments.length > 0 ? { attachments: staged.attachments } : {}),
      replyTarget: inbound.replyTarget,
    });
    if (this.stopped || isFenced(admission)) {
      this.stop();
      return;
    }
    if (admission.outcome === 'backpressure') return;

    // The inbound drain is serial. Only remember completed admissions so retries can proceed.
    this.dedup.add(inbound.eventId);
    this.dedup.add(messageKey);
    if (admission.outcome === 'accepted') {
      if (admission.feedbackStage === 'accepted') {
        this.scheduleAckReaction(admission.sequence, inbound.messageId);
      }
      this.nudgeOutbox();
      return;
    }
    if (admission.outcome === 'pairing_required' && this.tokenManager) {
      const noticeKey = `${inbound.chatId}:${inbound.senderId}`;
      const now = this.timers.now();
      const last = this.pairingNoticeAt.get(noticeKey);
      if (last !== undefined && now - last < this.options.pairingNoticeCooldownMs) return;
      setBounded(this.pairingNoticeAt, noticeKey, now);
      const baseUrl = this.config.baseUrl;
      const tokenManager = this.tokenManager;
      void (async () => {
        if (this.stopped) return;
        try {
          await sendFeishuTextMessage(
            this.http,
            baseUrl,
            tokenManager,
            inbound.replyTarget,
            PAIRING_GUIDANCE_TEXT,
            {
              replyToMessageId: inbound.messageId,
              uuid: `pair-${inbound.messageId.slice(0, 40)}`,
              timeoutMs: this.options.httpTimeoutMs,
            },
          );
        } catch {
          // Best-effort pairing notice; never block or fail inbound drain.
        }
      })();
    }
  }

  private scheduleAckReaction(sequence: number, messageId: string): void {
    if (this.stopped || !this.config || !this.tokenManager) return;
    if (!messageId || this.settledAckSequences.has(sequence) || this.ackReactions.has(sequence)) {
      return;
    }
    const baseUrl = this.config.baseUrl;
    const tokenManager = this.tokenManager;
    const timeoutMs = this.options.httpTimeoutMs;
    const inFlight = (async (): Promise<string | null> => {
      try {
        return await addFeishuMessageReaction(
          this.http,
          baseUrl,
          tokenManager,
          messageId,
          undefined,
          { timeoutMs },
        );
      } catch (error) {
        this.logAckReactionFailure('add', error);
        return null;
      }
    })();
    setBounded(this.ackReactions, sequence, { messageId, inFlight });
  }

  private clearAckReaction(sequence: number): void {
    setBounded(this.settledAckSequences, sequence, true);
    const entry = this.ackReactions.get(sequence);
    if (!entry) return;
    this.ackReactions.delete(sequence);
    if (this.stopped || !this.config || !this.tokenManager) return;
    const baseUrl = this.config.baseUrl;
    const tokenManager = this.tokenManager;
    const timeoutMs = this.options.httpTimeoutMs;
    void (async () => {
      const reactionId = await entry.inFlight;
      if (!reactionId || this.stopped) return;
      try {
        await deleteFeishuMessageReaction(
          this.http,
          baseUrl,
          tokenManager,
          entry.messageId,
          reactionId,
          { timeoutMs },
        );
      } catch (error) {
        this.logAckReactionFailure('clear', error);
      }
    })();
  }

  private logAckReactionFailure(action: 'add' | 'clear', error: unknown): void {
    const detail = redactDiagnostic(error instanceof Error ? error.message : 'reaction_failed', [
      this.appSecret ?? undefined,
    ]);
    if (typeof globalThis.console?.debug === 'function') {
      globalThis.console.debug(`[channel-feishu] ack reaction ${action} skipped: ${detail}`);
    }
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
          if (fb.stage === 'accepted') {
            const target = parseReplyTarget(fb.replyTarget);
            if (target?.messageId) {
              this.scheduleAckReaction(fb.sequence, target.messageId);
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

        await this.outboxSleeps.sleep(
          pulled.items.length >= OUTBOX_PULL_LIMIT
            ? this.options.outboxBusyPollMs
            : this.options.outboxIdlePollMs,
        );
      } catch {
        if (this.stopped) return;
        consecutiveFailures += 1;
        await this.outboxSleeps.sleep(
          computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
            baseMs: this.options.backoffBaseMs,
            maxMs: this.options.backoffMaxMs,
          }),
        );
      }
    }
  }

  private async stageInboundMedia(
    inbound: ParsedFeishuInboundMessage,
  ): Promise<{ text: string; attachments: ChannelAttachmentRef[] } | null> {
    if (!inbound.media || inbound.media.length === 0) {
      return { text: inbound.text, attachments: [] };
    }
    if (!this.runtime.putMedia || !this.config || !this.tokenManager) {
      const text =
        inbound.text.trim().length > 0
          ? inbound.text
          : inbound.media.map((m) => `[Attachment: ${m.name}]`).join('\n');
      return { text, attachments: [] };
    }
    const attachments: ChannelAttachmentRef[] = [];
    const fallbackNotes: string[] = [];
    for (const media of inbound.media) {
      if (this.stopped) return null;
      try {
        const downloaded = await downloadFeishuMessageResource(
          this.http,
          this.config.baseUrl,
          this.tokenManager,
          inbound.messageId,
          media,
          {
            maxBytes: FEISHU_MAX_MEDIA_BYTES,
            timeoutMs: Math.max(this.options.httpTimeoutMs, 30_000),
          },
        );
        if (this.stopped) return null;
        const stored = await this.runtime.putMedia({
          id: this.accountId,
          generation: this.generation,
          name: media.name,
          mimeType: downloaded.mimeType,
          dataBase64: downloaded.dataBase64,
        });
        if (this.stopped || isFenced(stored)) {
          this.stop();
          return null;
        }
        if (stored.kind === 'stored') {
          attachments.push(stored.attachment);
        }
      } catch {
        fallbackNotes.push(`[Attachment unavailable: ${media.name}]`);
      }
    }
    let text = inbound.text;
    if (fallbackNotes.length > 0) {
      const joined = fallbackNotes.join('\n');
      text = text.trim().length > 0 ? `${text}\n\n${joined}` : joined;
    }
    return { text, attachments };
  }

  private async deliverOutboxItem(item: OutboxItemRecord): Promise<boolean> {
    if (!this.config || !this.tokenManager || this.stopped) return false;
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

    type DeliveryStep =
      | { kind: 'text'; text: string }
      | { kind: 'media'; attachment: ChannelAttachmentRef };
    const steps: DeliveryStep[] = splitOutboundText(
      item.text,
      this.options.maxOutboundCodePoints,
    ).map((text) => ({ kind: 'text', text }));
    for (const attachment of Array.isArray(item.attachments) ? item.attachments : []) {
      steps.push({ kind: 'media', attachment });
    }
    const startStep = Math.min(this.sentChunkProgress.get(item.id) ?? 0, steps.length);
    for (let idx = startStep; idx < steps.length; idx += 1) {
      if (this.stopped) return false;
      const step = steps[idx]!;
      try {
        const useReply =
          idx === 0 &&
          item.inboxSequence != null &&
          target.chatType === 'group' &&
          Boolean(target.messageId);
        const replyOpts = {
          ...(useReply && target.messageId ? { replyToMessageId: target.messageId } : {}),
          uuid: `maka-${item.id}-${idx}`,
          timeoutMs: this.options.httpTimeoutMs,
        };
        if (step.kind === 'text') {
          await sendFeishuTextMessage(
            this.http,
            this.config.baseUrl,
            this.tokenManager,
            target,
            step.text,
            replyOpts,
          );
        } else if (!this.runtime.getMedia) {
          await sendFeishuTextMessage(
            this.http,
            this.config.baseUrl,
            this.tokenManager,
            target,
            `[Attachment: ${step.attachment.name}]`,
            replyOpts,
          );
        } else {
          const fetched = await this.runtime.getMedia(
            this.accountId,
            this.generation,
            step.attachment.mediaId,
          );
          if (this.stopped || isFenced(fetched)) {
            this.stop();
            return false;
          }
          if (fetched.kind === 'ready') {
            await sendFeishuMediaMessage(
              this.http,
              this.config.baseUrl,
              this.tokenManager,
              target,
              {
                name: fetched.attachment.name,
                mimeType: fetched.attachment.mimeType,
                kind: fetched.attachment.kind,
                bytes: base64ToBytes(fetched.dataBase64),
              },
              replyOpts,
            );
          } else {
            await sendFeishuTextMessage(
              this.http,
              this.config.baseUrl,
              this.tokenManager,
              target,
              `[Attachment unavailable: ${step.attachment.name}]`,
              replyOpts,
            );
          }
        }
        if (this.stopped) return false;
        setBounded(this.sentChunkProgress, item.id, idx + 1);
      } catch (error) {
        if (this.stopped) return false;
        const terminal = error instanceof FeishuProtocolError && !error.retryable;
        if (terminal) this.sentChunkProgress.delete(item.id);
        const ack = await this.runtime.ackOutbox({
          id: this.accountId,
          generation: this.generation,
          outboxId: item.id,
          outcome: terminal ? 'terminal_failure' : 'retryable_failure',
          error: redactDiagnostic(error instanceof Error ? error.message : 'send_failed', [
            this.appSecret ?? undefined,
          ]),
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
        return true;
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

export class FeishuRuntimeCoordinator {
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly ws: WebSocketClient;
  private readonly options: Required<CoordinatorOptions>;
  private readonly timers: RuntimeTimers;

  private readonly workers = new Map<string, FeishuAccountWorker>();
  private readonly profiles = new Map<string, FeishuAccountProfile>();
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

  private recordProfile(accountId: string, profile: FeishuAccountProfile): void {
    if (!this.closed) this.profiles.set(accountId, { ...profile, accountId });
  }

  async testConnection(
    input: TestConnectionInput,
    requestHttp?: HttpClient,
  ): Promise<TestConnectionOutput> {
    const http = requestHttp ?? this.http;
    const explicitSecret = typeof input.appSecret === 'string' ? input.appSecret.trim() : '';
    const accountId = typeof input.accountId === 'string' ? input.accountId.trim() : '';

    let appId = typeof input.appId === 'string' ? input.appId.trim() : '';
    let appSecret = explicitSecret;
    let baseUrl: string;

    if (!explicitSecret) {
      if (!accountId) {
        return { ok: false, errorCode: 'missing_app_secret', message: 'App Secret is required' };
      }
      const accounts = await this.runtime.listWorkerAccounts(FEISHU_CHANNEL_KIND);
      const existing = accounts.find(
        (acc) =>
          acc.id === accountId && (input.generation == null || acc.generation === input.generation),
      );
      if (!existing) {
        return {
          ok: false,
          errorCode: 'account_unavailable',
          message:
            'Account must be enabled to test with Vault secret, or enter App Secret directly',
        };
      }
      const savedCfg = parseFeishuAccountConfig(existing.config, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
      });
      if (!savedCfg) {
        return {
          ok: false,
          errorCode: 'invalid_config',
          message: 'Saved account config is invalid',
        };
      }
      // Prevent cross-host Vault exfiltration: never send Vault secret to an overridden endpoint or appId.
      const domainChanged = Boolean(input.domain && input.domain !== savedCfg.domain);
      const appIdChanged = Boolean(appId && appId !== savedCfg.appId);
      let baseUrlChanged = false;
      if (typeof input.baseUrl === 'string' && input.baseUrl.trim()) {
        try {
          const requestedBase = resolveFeishuBaseUrl(
            input.domain ?? savedCfg.domain,
            input.baseUrl,
            { allowLoopbackHttp: this.options.allowLoopbackHttp },
          );
          baseUrlChanged = requestedBase !== savedCfg.baseUrl;
        } catch {
          baseUrlChanged = true;
        }
      }
      if (domainChanged || baseUrlChanged || appIdChanged) {
        return {
          ok: false,
          errorCode: 'secret_required_for_override',
          message: 'Re-enter App Secret when changing App ID or endpoint',
        };
      }
      const cred = await this.runtime.readCredential(existing.id, existing.generation);
      appSecret = cred.kind === 'found' ? (parseFeishuCredential(cred.secret) ?? '') : '';
      if (!appSecret) {
        return {
          ok: false,
          errorCode: 'missing_app_secret',
          message: 'App Secret is missing in Vault',
        };
      }
      appId = savedCfg.appId;
      baseUrl = savedCfg.baseUrl;
    } else {
      if (!appId) return { ok: false, errorCode: 'missing_app_id', message: 'App ID is required' };
      try {
        baseUrl = resolveFeishuBaseUrl(input.domain ?? 'feishu', input.baseUrl, {
          allowLoopbackHttp: this.options.allowLoopbackHttp,
        });
      } catch (error) {
        return {
          ok: false,
          errorCode: 'invalid_base_url',
          message: redactDiagnostic(
            error instanceof Error ? error.message : 'Invalid custom base URL',
            [appSecret],
          ),
        };
      }
    }

    try {
      const tokenManager = new TenantTokenManager(http, baseUrl, appId, appSecret, {
        now: () => this.timers.now(),
        timeoutMs: this.options.httpTimeoutMs,
      });
      await tokenManager.getToken(true);
      let botName = '';
      let botOpenId = '';
      try {
        const info = await fetchBotInfo(http, baseUrl, tokenManager, {
          timeoutMs: this.options.httpTimeoutMs,
        });
        botName = info.botName;
        botOpenId = info.botOpenId;
      } catch {
        // Token exchange succeeded even if bot info scope is not granted yet.
      }
      if (!explicitSecret && accountId && (botName || botOpenId)) {
        this.recordProfile(accountId, {
          accountId,
          ...(botName ? { botName } : {}),
          ...(botOpenId ? { botOpenId } : {}),
        });
      }
      return {
        ok: true,
        baseUrl,
        ...(botName ? { botName } : {}),
        ...(botOpenId ? { botOpenId } : {}),
      };
    } catch (error) {
      return {
        ok: false,
        baseUrl,
        errorCode:
          error instanceof FeishuProtocolError
            ? error.code !== undefined
              ? String(error.code)
              : error.kind
            : 'connection_failed',
        message: redactDiagnostic(
          error instanceof Error ? error.message : 'Connection test failed',
          [appSecret],
        ),
      };
    }
  }

  private async reconcileOnce(): Promise<number> {
    const accounts = await this.runtime.listWorkerAccounts(FEISHU_CHANNEL_KIND);
    if (this.closed) return 0;

    const desired = new Map(accounts.map((a) => [a.id, a]));
    for (const [id, worker] of [...this.workers.entries()]) {
      const target = desired.get(id);
      if (
        !target ||
        worker.generation !== target.generation ||
        worker.credentialConfigured !== target.credentialConfigured ||
        worker.configSignature !== JSON.stringify(target.config ?? null) ||
        (worker.isStopped() && target.credentialConfigured)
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
      const worker = new FeishuAccountWorker(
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
