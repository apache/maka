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
  DEFAULT_ILINK_BASE_URL,
  WECHAT_CHANNEL_KIND,
  type CancelQrLoginOutput,
  type PollQrLoginOutput,
  type StartQrLoginInput,
  type StartQrLoginOutput,
} from './contract.js';
import {
  IlinkProtocolError,
  buildBotCallRequest,
  buildGetQrCodeUrl,
  buildPollQrStatusHeaders,
  buildPollQrStatusUrl,
  buildSendMessageBody,
  checkIlinkResponseCode,
  decodeGetUpdatesResponse,
  decodeQrCodeResponse,
  decodeQrStatusResponse,
  normalizeIlinkBaseUrl,
  parseReplyTarget,
  parseVaultCredential,
  randomWechatUin,
  redactDiagnostic,
  serializeVaultCredential,
  splitOutboundText,
  type IlinkSessionCredentials,
} from './protocol.js';

export const RECONCILE_INTERVAL_MS = 5_000;
export const LONG_POLL_TIMEOUT_MS = 35_000;
export const SEND_MESSAGE_TIMEOUT_MS = 15_000;
export const QR_START_TIMEOUT_MS = 15_000;
export const QR_POLL_TIMEOUT_MS = 28_000;
export const OUTBOX_IDLE_POLL_MS = 750;
export const OUTBOX_BUSY_POLL_MS = 100;
export const OUTBOX_PULL_LIMIT = 20;
export const QR_SESSION_TTL_MS = 5 * 60_000;
export const MAX_ACTIVE_QR_SESSIONS = 8;

export interface HttpFetchRequest {
  url: string;
  method?: 'GET' | 'POST';
  headers?: Record<string, string>;
  body?: string | null;
  timeoutMs: number;
}

export interface HttpFetchResult {
  status: number;
  ok: boolean;
  headers: Record<string, string>;
  body: string;
}

export interface HttpClient {
  fetch(request: HttpFetchRequest): Promise<HttpFetchResult>;
}

export interface WorkerAccountRecord {
  id: string;
  revision: number;
  generation: number;
  installationId: string[];
  providerPackage: string;
  channelKind: string;
  config: Record<string, unknown>;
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
  inboxSequence: number;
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
  | { kind: 'updated'; status: string; attempts: number; nextAttemptAt?: number | null }
  | { kind: 'not_found' }
  | { kind: 'stale_generation' }
  | { kind: 'revoked' };

export interface ChannelRuntimeClient {
  listWorkerAccounts(channelKind?: string): Promise<WorkerAccountRecord[]>;
  readCredential(id: string, generation: number): Promise<CredentialReadResult>;
  writeCredential(id: string, generation: number, secret: string): Promise<FenceResult>;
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

/**
 * Exponential backoff with +/-25% jitter, bounded between 1s and 30s.
 */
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
  return Math.max(250, Math.round(raw * jitterFactor));
}

function isFenced(result: { kind?: string; outcome?: string }): boolean {
  return (
    result.kind === 'stale_generation' ||
    result.kind === 'revoked' ||
    result.outcome === 'stale_generation' ||
    result.outcome === 'revoked'
  );
}

async function fetchJson(http: HttpClient, request: HttpFetchRequest): Promise<unknown> {
  const response = await http.fetch(request);
  if (!response.ok) {
    const retryable = response.status === 408 || response.status === 429 || response.status >= 500;
    throw new IlinkProtocolError('http_error', `iLink HTTP ${response.status}`, {
      code: response.status,
      retryable,
    });
  }
  try {
    return JSON.parse(response.body);
  } catch {
    throw new IlinkProtocolError('protocol', 'iLink returned invalid JSON', { retryable: true });
  }
}

export interface CoordinatorOptions {
  reconcileIntervalMs?: number;
  longPollTimeoutMs?: number;
  sendMessageTimeoutMs?: number;
  qrStartTimeoutMs?: number;
  qrPollTimeoutMs?: number;
  outboxIdlePollMs?: number;
  outboxBusyPollMs?: number;
  backoffBaseMs?: number;
  backoffMaxMs?: number;
  allowLoopbackHttp?: boolean;
  timers?: RuntimeTimers;
}

class SleepRegistry {
  private readonly timers: RuntimeTimers;
  private readonly pending = new Map<
    number,
    { handle: unknown; resolve: (completed: boolean) => void }
  >();
  private nextId = 1;
  private closed = false;

  constructor(timers: RuntimeTimers) {
    this.timers = timers;
  }

  sleep(ms: number): Promise<boolean> {
    if (this.closed) return Promise.resolve(false);
    if (ms <= 0) return Promise.resolve(true);
    const id = this.nextId++;
    return new Promise<boolean>((resolve) => {
      const handle = this.timers.setTimeout(() => {
        this.pending.delete(id);
        resolve(true);
      }, ms);
      this.pending.set(id, { handle, resolve });
    });
  }

  wakeAll(): void {
    for (const [id, entry] of this.pending) {
      this.timers.clearTimeout(entry.handle);
      this.pending.delete(id);
      entry.resolve(false);
    }
  }

  close(): void {
    this.closed = true;
    this.wakeAll();
  }
}

interface QrLoginSession {
  loginId: string;
  accountId: string;
  generation: number;
  baseUrl: string;
  qrToken: string;
  expiresAt: number;
  inFlight: boolean;
}

export class WechatAccountWorker {
  readonly accountId: string;
  readonly generation: number;
  readonly credentialConfigured: boolean;

  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly timers: RuntimeTimers;
  private readonly options: Required<
    Pick<
      CoordinatorOptions,
      | 'longPollTimeoutMs'
      | 'sendMessageTimeoutMs'
      | 'outboxIdlePollMs'
      | 'outboxBusyPollMs'
      | 'backoffBaseMs'
      | 'backoffMaxMs'
      | 'allowLoopbackHttp'
    >
  >;

  private readonly inboundSleeps: SleepRegistry;
  private readonly outboxSleeps: SleepRegistry;

  private stopped = false;
  private sessionExpired = false;
  private cursor = '';
  private lastStatus: string | null = null;
  private lastStatusDetail: string | null = null;
  private credentials: IlinkSessionCredentials | null = null;
  private runPromise: Promise<void> | null = null;

  constructor(
    account: WorkerAccountRecord,
    runtime: ChannelRuntimeClient,
    http: HttpClient,
    options: Required<
      Pick<
        CoordinatorOptions,
        | 'longPollTimeoutMs'
        | 'sendMessageTimeoutMs'
        | 'outboxIdlePollMs'
        | 'outboxBusyPollMs'
        | 'backoffBaseMs'
        | 'backoffMaxMs'
        | 'allowLoopbackHttp'
      >
    >,
    timers: RuntimeTimers,
  ) {
    this.accountId = account.id;
    this.generation = account.generation;
    this.credentialConfigured = account.credentialConfigured;
    this.runtime = runtime;
    this.http = http;
    this.options = options;
    this.timers = timers;
    this.inboundSleeps = new SleepRegistry(timers);
    this.outboxSleeps = new SleepRegistry(timers);
  }

  start(): Promise<void> {
    if (!this.runPromise) {
      this.runPromise = this.run().catch(() => {
        // Worker lifecycle errors are reported via channelStatusReport; never reject unhandled.
      });
    }
    return this.runPromise;
  }

  stop(): void {
    if (this.stopped) return;
    this.stopped = true;
    this.inboundSleeps.close();
    this.outboxSleeps.close();
  }

  isStopped(): boolean {
    return this.stopped;
  }

  nudgeOutbox(): void {
    if (!this.stopped) {
      this.outboxSleeps.wakeAll();
    }
  }

  private async safeReportStatus(status: string, detail: string | null = null): Promise<boolean> {
    if (this.stopped) return false;
    const cleanDetail = detail ? redactDiagnostic(detail) : null;
    if (this.lastStatus === status && this.lastStatusDetail === cleanDetail) {
      return true;
    }
    try {
      const res = await this.runtime.reportStatus(
        this.accountId,
        this.generation,
        status,
        cleanDetail,
      );
      if (isFenced(res)) {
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
    let credResult: CredentialReadResult;
    try {
      credResult = await this.runtime.readCredential(this.accountId, this.generation);
    } catch (error) {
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

    const parsed = parseVaultCredential(credResult.secret, {
      allowLoopbackHttp: this.options.allowLoopbackHttp,
    });
    if (!parsed) {
      await this.safeReportStatus('awaiting_login', null);
      return;
    }
    this.credentials = parsed;
    if (!(await this.safeReportStatus('connecting', null))) return;

    await Promise.all([this.inboundLoop(), this.outboxLoop()]);
  }

  private async handleSessionExpired(): Promise<void> {
    this.sessionExpired = true;
    await this.safeReportStatus('session_expired', 'ilink_session_expired');
    this.stop();
  }

  private async inboundLoop(): Promise<void> {
    let consecutiveFailures = 0;
    while (!this.stopped && !this.sessionExpired && this.credentials) {
      const creds = this.credentials;
      try {
        const req = buildBotCallRequest(
          creds.baseUrl,
          creds.token,
          'getupdates',
          { get_updates_buf: this.cursor },
          randomWechatUin(this.timers.random),
        );
        const json = await fetchJson(this.http, {
          url: req.url,
          method: req.method,
          headers: req.headers,
          body: req.body,
          timeoutMs: this.options.longPollTimeoutMs,
        });
        if (this.stopped) return;

        const batch = decodeGetUpdatesResponse(json, this.cursor);
        this.cursor = batch.nextCursor;
        consecutiveFailures = 0;

        if (!(await this.safeReportStatus('connected', null))) return;

        for (const msg of batch.messages) {
          if (this.stopped) return;
          const admission = await this.runtime.submitInbound({
            id: this.accountId,
            generation: this.generation,
            conversationId: msg.conversationId,
            senderId: msg.senderId,
            externalMessageId: msg.externalMessageId,
            text: msg.text,
            replyTarget: msg.replyTarget,
          });
          if (isFenced(admission)) {
            this.stop();
            return;
          }
          if (admission.outcome === 'accepted') {
            this.nudgeOutbox();
          }
        }
      } catch (error) {
        if (this.stopped) return;
        if (error instanceof IlinkProtocolError && error.kind === 'session_expired') {
          await this.handleSessionExpired();
          return;
        }
        consecutiveFailures += 1;
        const status = consecutiveFailures >= 5 ? 'error' : 'reconnecting';
        const detail = error instanceof Error ? error.message : 'poll_failed';
        if (!(await this.safeReportStatus(status, detail))) return;

        const delayMs = computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
          baseMs: this.options.backoffBaseMs,
          maxMs: this.options.backoffMaxMs,
        });
        await this.inboundSleeps.sleep(delayMs);
      }
    }
  }

  private async outboxLoop(): Promise<void> {
    let consecutiveFailures = 0;
    while (!this.stopped && !this.sessionExpired && this.credentials) {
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

        if (pulled.feedback.length > 0) {
          const maxSeq = pulled.feedback.reduce((acc, item) => Math.max(acc, item.sequence), 0);
          if (maxSeq > 0) {
            // WeChat iLink Bot API has no separate typing endpoint; cleanly ack observed feedback.
            const acked = await this.runtime.ackFeedback(this.accountId, this.generation, maxSeq);
            if (isFenced(acked)) {
              this.stop();
              return;
            }
          }
        }

        for (const item of pulled.items) {
          if (this.stopped || this.sessionExpired) return;
          const keepGoing = await this.deliverOutboxItem(item);
          if (!keepGoing) return;
        }

        const waitMs =
          pulled.items.length >= OUTBOX_PULL_LIMIT
            ? this.options.outboxBusyPollMs
            : this.options.outboxIdlePollMs;
        await this.outboxSleeps.sleep(waitMs);
      } catch {
        if (this.stopped) return;
        consecutiveFailures += 1;
        const delayMs = computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
          baseMs: this.options.backoffBaseMs,
          maxMs: this.options.backoffMaxMs,
        });
        await this.outboxSleeps.sleep(delayMs);
      }
    }
  }

  private async deliverOutboxItem(item: OutboxItemRecord): Promise<boolean> {
    const creds = this.credentials;
    if (!creds || this.stopped) return false;

    const target = parseReplyTarget(item.replyTarget);
    if (!target) {
      const ack = await this.runtime.ackOutbox({
        id: this.accountId,
        generation: this.generation,
        outboxId: item.id,
        outcome: 'terminal_failure',
        error: 'invalid_reply_target',
      });
      if (isFenced(ack)) {
        this.stop();
        return false;
      }
      return true;
    }

    const chunks = splitOutboundText(item.text);
    if (chunks.length === 0) {
      const ack = await this.runtime.ackOutbox({
        id: this.accountId,
        generation: this.generation,
        outboxId: item.id,
        outcome: 'delivered',
      });
      if (isFenced(ack)) {
        this.stop();
        return false;
      }
      return true;
    }

    for (const chunk of chunks) {
      if (this.stopped || this.sessionExpired) return false;
      try {
        const body = buildSendMessageBody(target, chunk, this.timers.randomUuid());
        const req = buildBotCallRequest(
          creds.baseUrl,
          creds.token,
          'sendmessage',
          body,
          randomWechatUin(this.timers.random),
        );
        const json = await fetchJson(this.http, {
          url: req.url,
          method: req.method,
          headers: req.headers,
          body: req.body,
          timeoutMs: this.options.sendMessageTimeoutMs,
        });
        checkIlinkResponseCode(json);
      } catch (error) {
        if (this.stopped) return false;
        if (error instanceof IlinkProtocolError && error.kind === 'session_expired') {
          await this.runtime.ackOutbox({
            id: this.accountId,
            generation: this.generation,
            outboxId: item.id,
            outcome: 'terminal_failure',
            error: 'ilink_session_expired',
          });
          await this.handleSessionExpired();
          return false;
        }
        const terminal = error instanceof IlinkProtocolError && !error.retryable;
        const ack = await this.runtime.ackOutbox({
          id: this.accountId,
          generation: this.generation,
          outboxId: item.id,
          outcome: terminal ? 'terminal_failure' : 'retryable_failure',
          error: redactDiagnostic(error instanceof Error ? error.message : 'send_failed'),
        });
        if (isFenced(ack)) {
          this.stop();
          return false;
        }
        return true;
      }
    }

    const ack = await this.runtime.ackOutbox({
      id: this.accountId,
      generation: this.generation,
      outboxId: item.id,
      outcome: 'delivered',
    });
    if (isFenced(ack)) {
      this.stop();
      return false;
    }
    return true;
  }
}

export class WechatRuntimeCoordinator {
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly timers: RuntimeTimers;
  private readonly options: Required<
    Pick<
      CoordinatorOptions,
      | 'reconcileIntervalMs'
      | 'longPollTimeoutMs'
      | 'sendMessageTimeoutMs'
      | 'qrStartTimeoutMs'
      | 'qrPollTimeoutMs'
      | 'outboxIdlePollMs'
      | 'outboxBusyPollMs'
      | 'backoffBaseMs'
      | 'backoffMaxMs'
      | 'allowLoopbackHttp'
    >
  >;

  private readonly workers = new Map<string, WechatAccountWorker>();
  private readonly qrSessions = new Map<string, QrLoginSession>();
  private readonly reconcileSleeps: SleepRegistry;

  private closed = false;
  private started = false;
  private reconciling = false;
  private loopPromise: Promise<void> | null = null;

  constructor(runtime: ChannelRuntimeClient, http: HttpClient, options?: CoordinatorOptions) {
    this.runtime = runtime;
    this.http = http;
    this.timers = options?.timers ?? defaultTimers;
    this.options = {
      reconcileIntervalMs: options?.reconcileIntervalMs ?? RECONCILE_INTERVAL_MS,
      longPollTimeoutMs: options?.longPollTimeoutMs ?? LONG_POLL_TIMEOUT_MS,
      sendMessageTimeoutMs: options?.sendMessageTimeoutMs ?? SEND_MESSAGE_TIMEOUT_MS,
      qrStartTimeoutMs: options?.qrStartTimeoutMs ?? QR_START_TIMEOUT_MS,
      qrPollTimeoutMs: options?.qrPollTimeoutMs ?? QR_POLL_TIMEOUT_MS,
      outboxIdlePollMs: options?.outboxIdlePollMs ?? OUTBOX_IDLE_POLL_MS,
      outboxBusyPollMs: options?.outboxBusyPollMs ?? OUTBOX_BUSY_POLL_MS,
      backoffBaseMs: options?.backoffBaseMs ?? 1_000,
      backoffMaxMs: options?.backoffMaxMs ?? 30_000,
      allowLoopbackHttp: options?.allowLoopbackHttp ?? false,
    };
    this.reconcileSleeps = new SleepRegistry(this.timers);
  }

  start(): void {
    if (this.closed || this.started) return;
    this.started = true;
    this.loopPromise = this.reconcileLoop().catch(() => {});
  }

  activeWorkerCount(): number {
    let count = 0;
    for (const worker of this.workers.values()) {
      if (!worker.isStopped()) count += 1;
    }
    return count;
  }

  activeQrSessionCount(): number {
    return this.qrSessions.size;
  }

  private pruneExpiredQrSessions(): void {
    const now = this.timers.now();
    for (const [loginId, session] of this.qrSessions) {
      if (session.expiresAt <= now) {
        this.qrSessions.delete(loginId);
      }
    }
  }

  async reconcileNow(): Promise<number> {
    if (this.closed) return 0;
    if (this.reconciling) {
      return this.activeWorkerCount();
    }
    this.reconciling = true;
    try {
      this.pruneExpiredQrSessions();
      const accounts = await this.runtime.listWorkerAccounts(WECHAT_CHANNEL_KIND);
      if (this.closed) return 0;

      const desired = new Map<string, WorkerAccountRecord>();
      for (const account of accounts) {
        desired.set(account.id, account);
      }

      // Stop workers for removed/disabled accounts or stale generations before spawning replacements.
      for (const [id, worker] of [...this.workers.entries()]) {
        const target = desired.get(id);
        const needsReplacement =
          !target ||
          worker.generation !== target.generation ||
          worker.credentialConfigured !== target.credentialConfigured ||
          (worker.isStopped() &&
            target.status !== 'session_expired' &&
            target.credentialConfigured);
        if (needsReplacement) {
          worker.stop();
          this.workers.delete(id);
        }
      }

      for (const [id, account] of desired) {
        if (this.closed) break;
        if (this.workers.has(id)) continue;
        if (account.status === 'session_expired') continue;
        const worker = new WechatAccountWorker(
          account,
          this.runtime,
          this.http,
          this.options,
          this.timers,
        );
        this.workers.set(id, worker);
        void worker.start();
      }

      return this.workers.size;
    } finally {
      this.reconciling = false;
    }
  }

  private async reconcileLoop(): Promise<void> {
    while (!this.closed) {
      try {
        await this.reconcileNow();
      } catch {
        // Retry next interval if settings store is temporarily unavailable.
      }
      if (this.closed) break;
      await this.reconcileSleeps.sleep(this.options.reconcileIntervalMs);
    }
  }

  async startQrLogin(input: StartQrLoginInput): Promise<StartQrLoginOutput> {
    if (this.closed) {
      throw new Error('wechat_plugin_closing');
    }
    this.pruneExpiredQrSessions();
    // Replace any existing QR session for the same account so stale QR tokens are discarded.
    for (const [existingId, existing] of [...this.qrSessions.entries()]) {
      if (existing.accountId === input.accountId) {
        this.qrSessions.delete(existingId);
      }
    }
    if (this.qrSessions.size >= MAX_ACTIVE_QR_SESSIONS) {
      const oldest = this.qrSessions.keys().next().value;
      if (oldest) this.qrSessions.delete(oldest);
    }

    const baseUrl = normalizeIlinkBaseUrl(input.baseUrl ?? DEFAULT_ILINK_BASE_URL, {
      allowLoopbackHttp: this.options.allowLoopbackHttp,
    });
    const json = await fetchJson(this.http, {
      url: buildGetQrCodeUrl(baseUrl),
      method: 'GET',
      timeoutMs: this.options.qrStartTimeoutMs,
    });
    if (this.closed) {
      throw new Error('wechat_plugin_closing');
    }

    const decoded = decodeQrCodeResponse(json);
    const loginId = this.timers.randomUuid();
    const expiresAt = this.timers.now() + QR_SESSION_TTL_MS;
    this.qrSessions.set(loginId, {
      loginId,
      accountId: input.accountId,
      generation: input.generation,
      baseUrl,
      qrToken: decoded.qrToken,
      expiresAt,
      inFlight: false,
    });
    return {
      loginId,
      qrContent: decoded.qrContent,
      expiresAt,
    };
  }

  async pollQrLogin(loginId: string): Promise<PollQrLoginOutput> {
    if (this.closed) {
      return { status: 'not_found' };
    }
    this.pruneExpiredQrSessions();
    const session = this.qrSessions.get(loginId);
    if (!session) {
      return { status: 'not_found' };
    }
    if (session.inFlight) {
      return { status: 'waiting', expiresAt: session.expiresAt };
    }
    session.inFlight = true;
    try {
      let json: unknown;
      try {
        json = await fetchJson(this.http, {
          url: buildPollQrStatusUrl(session.baseUrl, session.qrToken),
          method: 'GET',
          headers: buildPollQrStatusHeaders(),
          timeoutMs: this.options.qrPollTimeoutMs,
        });
      } catch (error) {
        if (this.closed || !this.qrSessions.has(loginId)) {
          return { status: 'not_found' };
        }
        const msg = error instanceof Error ? error.message.toLowerCase() : '';
        if (
          (msg.includes('timed out') || msg.includes('timeout')) &&
          this.timers.now() < session.expiresAt
        ) {
          return { status: 'waiting', expiresAt: session.expiresAt };
        }
        throw error;
      }
      if (this.closed || !this.qrSessions.has(loginId)) {
        return { status: 'not_found' };
      }

      const polled = decodeQrStatusResponse(json, session.baseUrl, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
      });
      if (polled.status === 'waiting') {
        return { status: 'waiting', expiresAt: session.expiresAt };
      }
      if (polled.status === 'scanned') {
        return { status: 'scanned', expiresAt: session.expiresAt };
      }
      if (polled.status === 'expired') {
        this.qrSessions.delete(loginId);
        return { status: 'expired' };
      }

      // Confirmed: persist Vault credential strictly inside Host (never return token to UI).
      const serialized = serializeVaultCredential(polled.session);
      const writeResult = await this.runtime.writeCredential(
        session.accountId,
        session.generation,
        serialized,
      );
      this.qrSessions.delete(loginId);

      if (writeResult.kind === 'stale_generation') {
        return { status: 'stale_generation' };
      }
      if (writeResult.kind === 'revoked') {
        return { status: 'revoked' };
      }

      await this.runtime.reportStatus(session.accountId, session.generation, 'connecting', null);
      // Immediately wake reconciler so the worker boots with the fresh Vault credential.
      const existing = this.workers.get(session.accountId);
      if (existing) {
        existing.stop();
        this.workers.delete(session.accountId);
      }
      this.reconcileSleeps.wakeAll();
      void this.reconcileNow().catch(() => {});

      return {
        status: 'confirmed',
        accountId: session.accountId,
        generation: session.generation,
        botId: polled.session.botId,
        userId: polled.session.userId,
        baseUrl: polled.session.baseUrl,
      };
    } finally {
      session.inFlight = false;
    }
  }

  cancelQrLogin(loginId: string): CancelQrLoginOutput {
    return { cancelled: this.qrSessions.delete(loginId) };
  }

  async cleanup(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    this.qrSessions.clear();
    this.reconcileSleeps.close();
    const workers = [...this.workers.values()];
    this.workers.clear();
    for (const worker of workers) {
      worker.stop();
    }
    if (this.loopPromise) {
      await this.loopPromise;
      this.loopPromise = null;
    }
  }
}
