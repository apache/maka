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
  DEFAULT_TELEGRAM_API_BASE_URL,
  TELEGRAM_CHANNEL_KIND,
  TELEGRAM_PACKAGE_ID,
  type TelegramAccountProfile,
  type TelegramAccountProfilesOutput,
  type TelegramBotProbeOutput,
  type TelegramChatScope,
  type TestConnectionInput,
  type VerifyAccountInput,
} from './contract.js';
import {
  TELEGRAM_LONG_POLL_SECONDS,
  TELEGRAM_MAX_TEXT_LENGTH,
  TelegramProtocolError,
  buildSendChatActionBody,
  buildSendMessageBody,
  buildTelegramApiRequest,
  decodeGetMeResponse,
  decodeGetUpdatesResponse,
  decodeTelegramApiResponse,
  isReplyNotFoundError,
  normalizeChatScope,
  normalizeTelegramApiBaseUrl,
  normalizeTelegramBotToken,
  parseReplyTarget,
  parseVaultCredential,
  redactDiagnostic,
  splitOutboundText,
  type TelegramBotCredentials,
  type TelegramBotIdentity,
  type TelegramInboundMessage,
  type TelegramReplyTarget,
} from './protocol.js';

export const RECONCILE_INTERVAL_MS = 5_000;
export const LONG_POLL_TIMEOUT_MS = 35_000;
export const SEND_MESSAGE_TIMEOUT_MS = 15_000;
export const PROBE_TIMEOUT_MS = 15_000;
export const OUTBOX_IDLE_POLL_MS = 750;
export const OUTBOX_BUSY_POLL_MS = 100;
export const OUTBOX_PULL_LIMIT = 20;
export const TYPING_THROTTLE_MS = 4_000;
export const PAIRING_NOTICE_COOLDOWN_MS = 60_000;
export const MAX_IN_BAND_RETRY_AFTER_MS = 30_000;
export const MAX_TRACKED_OUTBOX_PROGRESS = 256;
export const MAX_TRACKED_PROFILES = 256;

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

/**
 * Exponential backoff with +/-25% jitter, bounded between baseMs and maxMs.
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
  return Math.max(100, Math.round(raw * jitterFactor));
}

function isFenced(result: { kind?: string; outcome?: string }): boolean {
  return (
    result.kind === 'stale_generation' ||
    result.kind === 'revoked' ||
    result.outcome === 'stale_generation' ||
    result.outcome === 'revoked'
  );
}

export function buildPairingRequiredNotice(senderId: string): string {
  return (
    `Pairing required. Please approve this sender in Maka Settings → Channels → Telegram (Sender ID: ${senderId}).\n` +
    `需要配对审批：请前往 Maka 设置 → 通道 → Telegram 批准此发送者（发送者 ID：${senderId}）。`
  );
}

async function callTelegramApi(
  http: HttpClient,
  baseUrl: string,
  token: string,
  method: string,
  body: Record<string, unknown>,
  timeoutMs: number,
): Promise<unknown> {
  const spec = buildTelegramApiRequest(baseUrl, token, method, body);
  let response: HttpFetchResult;
  try {
    response = await http.fetch({
      url: spec.url,
      method: spec.method,
      headers: spec.headers,
      body: spec.body,
      timeoutMs,
    });
  } catch (error) {
    const message = error instanceof Error ? error.message : 'network_error';
    throw new TelegramProtocolError('http_error', redactDiagnostic(message), {
      retryable: true,
    });
  }
  return decodeTelegramApiResponse(response.status, response.body, response.headers);
}

export interface CoordinatorOptions {
  reconcileIntervalMs?: number;
  longPollSeconds?: number;
  longPollTimeoutMs?: number;
  sendMessageTimeoutMs?: number;
  probeTimeoutMs?: number;
  outboxIdlePollMs?: number;
  outboxBusyPollMs?: number;
  typingThrottleMs?: number;
  pairingNoticeCooldownMs?: number;
  maxInBandRetryAfterMs?: number;
  backoffBaseMs?: number;
  backoffMaxMs?: number;
  allowLoopbackHttp?: boolean;
  timers?: RuntimeTimers;
}

type ResolvedWorkerOptions = Required<
  Pick<
    CoordinatorOptions,
    | 'longPollSeconds'
    | 'longPollTimeoutMs'
    | 'sendMessageTimeoutMs'
    | 'probeTimeoutMs'
    | 'outboxIdlePollMs'
    | 'outboxBusyPollMs'
    | 'typingThrottleMs'
    | 'pairingNoticeCooldownMs'
    | 'maxInBandRetryAfterMs'
    | 'backoffBaseMs'
    | 'backoffMaxMs'
    | 'allowLoopbackHttp'
  >
>;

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

export class TelegramAccountWorker {
  readonly accountId: string;
  readonly generation: number;
  readonly credentialConfigured: boolean;

  private readonly accountConfig: Record<string, unknown>;
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly timers: RuntimeTimers;
  private readonly onBotProfile?: (accountId: string, identity: TelegramBotIdentity) => void;
  private readonly options: ResolvedWorkerOptions;

  private readonly inboundSleeps: SleepRegistry;
  private readonly outboxSleeps: SleepRegistry;
  private readonly sentChunkProgress = new Map<number, number>();
  private readonly typingSentAt = new Map<string, number>();
  private readonly pairingNoticeSentAt = new Map<string, number>();

  private stopped = false;
  private unauthorized = false;
  private offset: number | null = null;
  private skippedInboundCount = 0;
  private lastStatus: string | null = null;
  private lastStatusDetail: string | null = null;
  private apiBaseUrl: string = DEFAULT_TELEGRAM_API_BASE_URL;
  private chatScope: TelegramChatScope = 'private';
  private credentials: TelegramBotCredentials | null = null;
  private botIdentity: TelegramBotIdentity | null = null;
  private runPromise: Promise<void> | null = null;

  constructor(
    account: WorkerAccountRecord,
    runtime: ChannelRuntimeClient,
    http: HttpClient,
    options: ResolvedWorkerOptions,
    timers: RuntimeTimers,
    onBotProfile?: (accountId: string, identity: TelegramBotIdentity) => void,
  ) {
    this.accountId = account.id;
    this.generation = account.generation;
    this.credentialConfigured = account.credentialConfigured;
    this.accountConfig = account.config ?? {};
    this.runtime = runtime;
    this.http = http;
    this.options = options;
    this.timers = timers;
    this.onBotProfile = onBotProfile;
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
    this.sentChunkProgress.clear();
    this.typingSentAt.clear();
    this.pairingNoticeSentAt.clear();
    this.inboundSleeps.close();
    this.outboxSleeps.close();
  }

  done(): Promise<void> {
    return this.runPromise ?? Promise.resolve();
  }

  isStopped(): boolean {
    return this.stopped;
  }

  currentOffset(): number | null {
    return this.offset;
  }

  skippedInboundMessages(): number {
    return this.skippedInboundCount;
  }

  nudgeOutbox(): void {
    if (!this.stopped) {
      this.outboxSleeps.wakeAll();
    }
  }

  private setOutboxProgress(outboxId: number, nextChunkIndex: number): void {
    this.sentChunkProgress.delete(outboxId);
    this.sentChunkProgress.set(outboxId, nextChunkIndex);
    while (this.sentChunkProgress.size > MAX_TRACKED_OUTBOX_PROGRESS) {
      const oldest = this.sentChunkProgress.keys().next().value;
      if (oldest === undefined) break;
      this.sentChunkProgress.delete(oldest);
    }
  }

  private trimBoundedMap(map: Map<string, number>, maxSize: number): void {
    while (map.size > maxSize) {
      const oldest = map.keys().next().value;
      if (oldest === undefined) break;
      map.delete(oldest);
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

  private async handleUnauthorized(): Promise<void> {
    if (this.stopped) return;
    this.unauthorized = true;
    await this.safeReportStatus('session_expired', 'telegram_unauthorized');
    this.stop();
  }

  private async run(): Promise<void> {
    if (this.stopped) return;

    const rawBaseUrl =
      typeof this.accountConfig.apiBaseUrl === 'string' ? this.accountConfig.apiBaseUrl : null;
    try {
      this.apiBaseUrl = normalizeTelegramApiBaseUrl(rawBaseUrl, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
      });
    } catch {
      await this.safeReportStatus('error', 'invalid_endpoint');
      return;
    }
    this.chatScope = normalizeChatScope(this.accountConfig.chatScope);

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

    const parsed = parseVaultCredential(credResult.secret);
    if (!parsed) {
      if (this.stopped) return;
      await this.safeReportStatus('awaiting_token', null);
      return;
    }
    this.credentials = parsed;
    if (this.stopped || !(await this.safeReportStatus('connecting', null))) return;

    const bootstrapped = await this.bootstrapBotIdentity();
    if (!bootstrapped || this.stopped || this.unauthorized) return;

    await Promise.all([this.inboundLoop(), this.outboxLoop()]);
  }

  private async bootstrapBotIdentity(): Promise<boolean> {
    let failures = 0;
    while (!this.stopped && !this.unauthorized && this.credentials) {
      try {
        const result = await callTelegramApi(
          this.http,
          this.apiBaseUrl,
          this.credentials.token,
          'getMe',
          {},
          this.options.probeTimeoutMs,
        );
        if (this.stopped || this.unauthorized) return false;
        const identity = decodeGetMeResponse(result);
        this.botIdentity = identity;
        this.onBotProfile?.(this.accountId, identity);
        return true;
      } catch (error) {
        if (this.stopped) return false;
        if (error instanceof TelegramProtocolError && error.kind === 'unauthorized') {
          await this.handleUnauthorized();
          return false;
        }
        failures += 1;
        const status = failures >= 5 ? 'error' : 'reconnecting';
        const detail = error instanceof Error ? error.message : 'get_me_failed';
        if (!(await this.safeReportStatus(status, detail))) return false;

        let delayMs = computeBackoffMs(failures - 1, this.timers.random, {
          baseMs: this.options.backoffBaseMs,
          maxMs: this.options.backoffMaxMs,
        });
        if (
          error instanceof TelegramProtocolError &&
          error.kind === 'rate_limited' &&
          error.retryAfterSeconds !== null
        ) {
          delayMs = Math.max(delayMs, error.retryAfterSeconds * 1000);
        }
        const slept = await this.inboundSleeps.sleep(delayMs);
        if (!slept || this.stopped) return false;
      }
    }
    return false;
  }

  private async maybeSendPairingNotice(msg: TelegramInboundMessage): Promise<void> {
    if (this.stopped || this.unauthorized || !this.credentials) return;
    const key = `${msg.conversationId}:${msg.senderId}`;
    const now = this.timers.now();
    const lastSent = this.pairingNoticeSentAt.get(key);
    if (lastSent !== undefined && now - lastSent < this.options.pairingNoticeCooldownMs) {
      return;
    }
    this.pairingNoticeSentAt.delete(key);
    this.pairingNoticeSentAt.set(key, now);
    this.trimBoundedMap(this.pairingNoticeSentAt, MAX_TRACKED_OUTBOX_PROGRESS);

    try {
      await this.sendChunkWithFallback(msg.replyTarget, buildPairingRequiredNotice(msg.senderId));
    } catch {
      // Best-effort notice; never block or fail inbound polling.
    }
  }

  private async inboundLoop(): Promise<void> {
    let consecutiveFailures = 0;
    while (!this.stopped && !this.unauthorized && this.credentials) {
      const creds = this.credentials;
      try {
        const body: Record<string, unknown> = {
          timeout: this.options.longPollSeconds,
          limit: 100,
          allowed_updates: ['message'],
        };
        if (this.offset !== null) {
          body.offset = this.offset;
        }
        const result = await callTelegramApi(
          this.http,
          this.apiBaseUrl,
          creds.token,
          'getUpdates',
          body,
          this.options.longPollTimeoutMs,
        );
        if (this.stopped || this.unauthorized) return;

        const batch = decodeGetUpdatesResponse(result, {
          chatScope: this.chatScope,
          botId: this.botIdentity?.botId,
          botUsername: this.botIdentity?.username,
          previousOffset: this.offset,
        });
        if (batch.skippedCount > 0) {
          this.skippedInboundCount += batch.skippedCount;
        }
        if (!(await this.safeReportStatus('connected', null))) return;

        let backpressured = false;
        let lastAdmittedUpdateId: number | null = null;
        for (const msg of batch.messages) {
          if (this.stopped || this.unauthorized) return;
          const admission = await this.runtime.submitInbound({
            id: this.accountId,
            generation: this.generation,
            conversationId: msg.conversationId,
            senderId: msg.senderId,
            externalMessageId: msg.externalMessageId,
            text: msg.text,
            replyTarget: msg.replyTarget,
          });
          if (this.stopped || isFenced(admission)) {
            this.stop();
            return;
          }
          if (admission.outcome === 'backpressure') {
            backpressured = true;
            break;
          }
          lastAdmittedUpdateId = msg.updateId;
          if (admission.outcome === 'accepted') {
            this.nudgeOutbox();
          } else if (admission.outcome === 'pairing_required') {
            await this.maybeSendPairingNotice(msg);
          }
        }

        if (backpressured) {
          if (lastAdmittedUpdateId !== null) {
            this.offset = lastAdmittedUpdateId + 1;
          }
          consecutiveFailures += 1;
          const delayMs = computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
            baseMs: this.options.backoffBaseMs,
            maxMs: this.options.backoffMaxMs,
          });
          await this.inboundSleeps.sleep(delayMs);
          continue;
        }

        this.offset = batch.nextOffset;
        consecutiveFailures = 0;
      } catch (error) {
        if (this.stopped) return;
        if (error instanceof TelegramProtocolError && error.kind === 'unauthorized') {
          await this.handleUnauthorized();
          return;
        }
        consecutiveFailures += 1;
        const isConflict = error instanceof TelegramProtocolError && error.kind === 'conflict';
        const status =
          isConflict && consecutiveFailures >= 3
            ? 'error'
            : consecutiveFailures >= 5
              ? 'error'
              : 'reconnecting';
        const detail = isConflict
          ? 'telegram_poll_conflict'
          : error instanceof Error
            ? error.message
            : 'poll_failed';
        if (!(await this.safeReportStatus(status, detail))) return;

        let delayMs = computeBackoffMs(consecutiveFailures - 1, this.timers.random, {
          baseMs: this.options.backoffBaseMs,
          maxMs: this.options.backoffMaxMs,
        });
        if (
          error instanceof TelegramProtocolError &&
          error.kind === 'rate_limited' &&
          error.retryAfterSeconds !== null
        ) {
          delayMs = Math.max(delayMs, error.retryAfterSeconds * 1000);
        }
        await this.inboundSleeps.sleep(delayMs);
      }
    }
  }

  private async handleFeedback(feedback: FeedbackSnapshotRecord[]): Promise<boolean> {
    if (feedback.length === 0) return true;
    let maxTerminalSeq = 0;
    const now = this.timers.now();

    for (const item of feedback) {
      if (this.stopped || this.unauthorized) return false;
      if (item.stage === 'typing') {
        const target = parseReplyTarget(item.replyTarget);
        if (target && this.credentials) {
          const lastTyping = this.typingSentAt.get(item.conversationId);
          if (lastTyping === undefined || now - lastTyping >= this.options.typingThrottleMs) {
            this.typingSentAt.delete(item.conversationId);
            this.typingSentAt.set(item.conversationId, now);
            this.trimBoundedMap(this.typingSentAt, MAX_TRACKED_OUTBOX_PROGRESS);
            try {
              await callTelegramApi(
                this.http,
                this.apiBaseUrl,
                this.credentials.token,
                'sendChatAction',
                buildSendChatActionBody(target),
                this.options.sendMessageTimeoutMs,
              );
            } catch (error) {
              if (error instanceof TelegramProtocolError && error.kind === 'unauthorized') {
                await this.handleUnauthorized();
                return false;
              }
              // Non-fatal: typing indicator failure must never block message delivery.
            }
          }
        }
      } else if (item.stage === 'completed' || item.stage === 'failed') {
        this.typingSentAt.delete(item.conversationId);
        if (item.sequence > maxTerminalSeq) {
          maxTerminalSeq = item.sequence;
        }
      }
    }

    if (maxTerminalSeq > 0) {
      if (this.stopped || this.unauthorized) return false;
      const acked = await this.runtime.ackFeedback(this.accountId, this.generation, maxTerminalSeq);
      if (this.stopped || isFenced(acked)) {
        this.stop();
        return false;
      }
    }
    return true;
  }

  private async outboxLoop(): Promise<void> {
    let consecutiveFailures = 0;
    while (!this.stopped && !this.unauthorized && this.credentials) {
      try {
        if (this.stopped || this.unauthorized) return;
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

        if (!(await this.handleFeedback(pulled.feedback))) return;

        for (const item of pulled.items) {
          if (this.stopped || this.unauthorized) return;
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

  private async sendChunkWithFallback(
    target: TelegramReplyTarget,
    text: string,
    options?: { omitReplyTo?: boolean },
  ): Promise<void> {
    const creds = this.credentials;
    if (!creds) {
      throw new TelegramProtocolError('invalid_token', 'missing Telegram bot credentials');
    }
    try {
      await callTelegramApi(
        this.http,
        this.apiBaseUrl,
        creds.token,
        'sendMessage',
        buildSendMessageBody(target, text, options),
        this.options.sendMessageTimeoutMs,
      );
    } catch (error) {
      if (
        !options?.omitReplyTo &&
        target.replyToMessageId !== undefined &&
        isReplyNotFoundError(error)
      ) {
        // Original replied message was deleted; resend cleanly to the same chat/topic.
        await callTelegramApi(
          this.http,
          this.apiBaseUrl,
          creds.token,
          'sendMessage',
          buildSendMessageBody(target, text, { omitReplyTo: true }),
          this.options.sendMessageTimeoutMs,
        );
        return;
      }
      throw error;
    }
  }

  private async deliverOutboxItem(item: OutboxItemRecord): Promise<boolean> {
    const creds = this.credentials;
    if (!creds || this.stopped || this.unauthorized) return false;

    const target = parseReplyTarget(item.replyTarget);
    if (!target) {
      this.sentChunkProgress.delete(item.id);
      if (this.stopped) return false;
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

    const chunks = splitOutboundText(item.text, TELEGRAM_MAX_TEXT_LENGTH);
    if (chunks.length === 0) {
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

    const allowReplyQuote = item.inboxSequence != null && item.chunkIndex === 0;
    const startChunk = Math.min(this.sentChunkProgress.get(item.id) ?? 0, chunks.length);
    for (let idx = startChunk; idx < chunks.length; idx += 1) {
      if (this.stopped || this.unauthorized) return false;
      const chunk = chunks[idx]!;
      let retriedRateLimit = false;
      while (true) {
        try {
          await this.sendChunkWithFallback(target, chunk, {
            omitReplyTo: !allowReplyQuote || idx > 0,
          });
          this.setOutboxProgress(item.id, idx + 1);
          break;
        } catch (error) {
          if (this.stopped) return false;
          if (error instanceof TelegramProtocolError && error.kind === 'unauthorized') {
            await this.handleUnauthorized();
            return false;
          }
          if (
            error instanceof TelegramProtocolError &&
            error.kind === 'rate_limited' &&
            !retriedRateLimit
          ) {
            const waitMs = (error.retryAfterSeconds ?? 1) * 1000;
            if (waitMs <= this.options.maxInBandRetryAfterMs) {
              retriedRateLimit = true;
              const completed = await this.outboxSleeps.sleep(waitMs);
              if (!completed || this.stopped || this.unauthorized) return false;
              continue;
            }
          }

          const terminal = error instanceof TelegramProtocolError && !error.retryable;
          if (this.stopped || this.unauthorized) return false;
          const errorDetail =
            error instanceof TelegramProtocolError &&
            error.kind === 'rate_limited' &&
            error.retryAfterSeconds !== null
              ? `telegram_rate_limited:retry_after=${error.retryAfterSeconds}`
              : redactDiagnostic(error instanceof Error ? error.message : 'send_failed');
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
          return true;
        }
      }
    }

    this.sentChunkProgress.delete(item.id);
    if (this.stopped || this.unauthorized) return false;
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

function probeErrorCode(error: unknown): string {
  if (error instanceof TelegramProtocolError) {
    switch (error.kind) {
      case 'invalid_token':
        return 'invalid_token';
      case 'invalid_endpoint':
        return 'invalid_endpoint';
      case 'unauthorized':
        return 'unauthorized';
      case 'rate_limited':
        return 'rate_limited';
      default:
        return 'connection_failed';
    }
  }
  return 'connection_failed';
}

export class TelegramRuntimeCoordinator {
  private readonly runtime: ChannelRuntimeClient;
  private readonly http: HttpClient;
  private readonly timers: RuntimeTimers;
  private readonly options: ResolvedWorkerOptions & { reconcileIntervalMs: number };

  private readonly workers = new Map<string, TelegramAccountWorker>();
  private readonly profiles = new Map<string, TelegramAccountProfile>();
  private readonly reconcileSleeps: SleepRegistry;

  private closed = false;
  private started = false;
  private reconciling = false;
  private reconcilePending = false;
  private loopPromise: Promise<void> | null = null;

  constructor(runtime: ChannelRuntimeClient, http: HttpClient, options?: CoordinatorOptions) {
    this.runtime = runtime;
    this.http = http;
    this.timers = options?.timers ?? defaultTimers;
    this.options = {
      reconcileIntervalMs: options?.reconcileIntervalMs ?? RECONCILE_INTERVAL_MS,
      longPollSeconds: options?.longPollSeconds ?? TELEGRAM_LONG_POLL_SECONDS,
      longPollTimeoutMs: options?.longPollTimeoutMs ?? LONG_POLL_TIMEOUT_MS,
      sendMessageTimeoutMs: options?.sendMessageTimeoutMs ?? SEND_MESSAGE_TIMEOUT_MS,
      probeTimeoutMs: options?.probeTimeoutMs ?? PROBE_TIMEOUT_MS,
      outboxIdlePollMs: options?.outboxIdlePollMs ?? OUTBOX_IDLE_POLL_MS,
      outboxBusyPollMs: options?.outboxBusyPollMs ?? OUTBOX_BUSY_POLL_MS,
      typingThrottleMs: options?.typingThrottleMs ?? TYPING_THROTTLE_MS,
      pairingNoticeCooldownMs: options?.pairingNoticeCooldownMs ?? PAIRING_NOTICE_COOLDOWN_MS,
      maxInBandRetryAfterMs: options?.maxInBandRetryAfterMs ?? MAX_IN_BAND_RETRY_AFTER_MS,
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

  accountProfiles(): TelegramAccountProfilesOutput {
    return {
      profiles: [...this.profiles.values()],
    };
  }

  private recordProfile(accountId: string, identity: TelegramBotIdentity): void {
    const entry: TelegramAccountProfile = {
      accountId,
      botId: identity.botId,
    };
    if (identity.username) entry.username = identity.username;
    if (identity.firstName) entry.firstName = identity.firstName;
    this.profiles.delete(accountId);
    this.profiles.set(accountId, entry);
    while (this.profiles.size > MAX_TRACKED_PROFILES) {
      const oldest = this.profiles.keys().next().value;
      if (oldest === undefined) break;
      this.profiles.delete(oldest);
    }
  }

  async testConnection(
    input: TestConnectionInput,
    httpOverride?: HttpClient,
  ): Promise<TelegramBotProbeOutput> {
    let token: string;
    let baseUrl: string;
    try {
      token = normalizeTelegramBotToken(input.botToken);
      baseUrl = normalizeTelegramApiBaseUrl(input.apiBaseUrl, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
      });
    } catch (error) {
      return { ok: false, errorCode: probeErrorCode(error) };
    }
    try {
      const result = await callTelegramApi(
        httpOverride ?? this.http,
        baseUrl,
        token,
        'getMe',
        {},
        this.options.probeTimeoutMs,
      );
      const identity = decodeGetMeResponse(result);
      const out: TelegramBotProbeOutput = {
        ok: true,
        botId: identity.botId,
        firstName: identity.firstName,
      };
      if (identity.username) out.username = identity.username;
      return out;
    } catch (error) {
      return { ok: false, errorCode: probeErrorCode(error) };
    }
  }

  async verifyAccount(
    input: VerifyAccountInput,
    httpOverride?: HttpClient,
  ): Promise<TelegramBotProbeOutput> {
    let accounts: WorkerAccountRecord[];
    try {
      accounts = await this.runtime.listWorkerAccounts(TELEGRAM_CHANNEL_KIND);
    } catch {
      return { ok: false, errorCode: 'connection_failed' };
    }
    const account = accounts.find(
      (entry) =>
        entry.id === input.accountId &&
        entry.generation === input.generation &&
        entry.providerPackage === TELEGRAM_PACKAGE_ID,
    );
    if (!account) {
      return { ok: false, errorCode: 'conflict' };
    }
    const persistedBaseUrl =
      typeof account.config?.apiBaseUrl === 'string' ? account.config.apiBaseUrl : null;
    let baseUrl: string;
    try {
      baseUrl = normalizeTelegramApiBaseUrl(persistedBaseUrl, {
        allowLoopbackHttp: this.options.allowLoopbackHttp,
      });
    } catch (error) {
      return { ok: false, errorCode: probeErrorCode(error) };
    }
    let credResult: CredentialReadResult;
    try {
      credResult = await this.runtime.readCredential(input.accountId, input.generation);
    } catch {
      return { ok: false, errorCode: 'connection_failed' };
    }
    if (credResult.kind === 'stale_generation' || credResult.kind === 'revoked') {
      return { ok: false, errorCode: 'conflict' };
    }
    const creds = parseVaultCredential(credResult.secret);
    if (!creds) {
      return { ok: false, errorCode: 'missing_token' };
    }
    try {
      const result = await callTelegramApi(
        httpOverride ?? this.http,
        baseUrl,
        creds.token,
        'getMe',
        {},
        this.options.probeTimeoutMs,
      );
      const identity = decodeGetMeResponse(result);
      this.recordProfile(input.accountId, identity);
      const out: TelegramBotProbeOutput = {
        ok: true,
        botId: identity.botId,
        firstName: identity.firstName,
      };
      if (identity.username) out.username = identity.username;
      return out;
    } catch (error) {
      return { ok: false, errorCode: probeErrorCode(error) };
    }
  }

  private async reconcileOnce(): Promise<number> {
    const accounts = await this.runtime.listWorkerAccounts(TELEGRAM_CHANNEL_KIND);
    if (this.closed) return 0;

    const desired = new Map<string, WorkerAccountRecord>();
    for (const account of accounts) {
      if (account.providerPackage !== TELEGRAM_PACKAGE_ID) continue;
      desired.set(account.id, account);
    }

    for (const [id, worker] of [...this.workers.entries()]) {
      const target = desired.get(id);
      const needsReplacement =
        !target ||
        worker.generation !== target.generation ||
        worker.credentialConfigured !== target.credentialConfigured ||
        (worker.isStopped() && target.status !== 'session_expired' && target.credentialConfigured);
      if (needsReplacement) {
        worker.stop();
        this.workers.delete(id);
      }
    }

    for (const id of [...this.profiles.keys()]) {
      if (!desired.has(id)) {
        this.profiles.delete(id);
      }
    }

    for (const [id, account] of desired) {
      if (this.closed) break;
      if (this.workers.has(id)) continue;
      if (account.status === 'session_expired') continue;
      const worker = new TelegramAccountWorker(
        account,
        this.runtime,
        this.http,
        this.options,
        this.timers,
        (accountId, identity) => this.recordProfile(accountId, identity),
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
        // Retry next interval if settings store is temporarily unavailable.
      }
      if (this.closed) break;
      await this.reconcileSleeps.sleep(this.options.reconcileIntervalMs);
    }
  }

  async cleanup(): Promise<void> {
    this.closed = true;
    this.reconcileSleeps.close();
    const pendingWorkers: Promise<void>[] = [];
    for (const worker of this.workers.values()) {
      worker.stop();
      pendingWorkers.push(worker.done());
    }
    this.workers.clear();
    this.profiles.clear();
    if (this.loopPromise) {
      await this.loopPromise;
      this.loopPromise = null;
    }
    if (pendingWorkers.length > 0) {
      await Promise.allSettled(pendingWorkers);
    }
  }
}
