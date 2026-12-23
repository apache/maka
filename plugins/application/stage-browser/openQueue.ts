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

import type { BrowserOpenRequest, BrowserPollOutput, BrowserSnapshotOutput } from './contract.ts';
import { type UrlRejectReason, validateStrictHttpUrl } from './urlSecurity.ts';

export const MAX_OPEN_QUEUE_SIZE = 32;
export const MAX_OPEN_QUEUE_WAITERS = 16;
export const MAX_SESSION_ID_LENGTH = 256;
export const MAX_POLL_TIMEOUT_MS = 25_000;
export const DEFAULT_POLL_TIMEOUT_MS = 20_000;

interface PendingWaiter {
  readonly afterSeq: number;
  readonly resolve: (value: BrowserPollOutput) => void;
  readonly timer: ReturnType<typeof setTimeout> | null;
}

export type EnqueueOpenResult =
  | {
      readonly ok: true;
      readonly request: BrowserOpenRequest;
      readonly deliveredToActiveUi: boolean;
    }
  | { readonly ok: false; readonly reason: UrlRejectReason };

function defaultBootId(): string {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  return `boot-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

export function sanitizeSessionId(raw: unknown): string {
  if (typeof raw !== 'string') return 'unknown';
  const trimmed = raw.trim().slice(0, MAX_SESSION_ID_LENGTH);
  return trimmed.length > 0 ? trimmed : 'unknown';
}

/**
 * Bounded in-memory queue bridging Agent `BrowserOpen` tool calls to the Stage Browser UI
 * via long-poll queries with zero polling spin, bounded waiter count, and deterministic shutdown cleanup.
 */
export class BrowserOpenQueue {
  readonly bootId: string;
  private seq = 0;
  private closed = false;
  private readonly requests: BrowserOpenRequest[] = [];
  private readonly waiters = new Set<PendingWaiter>();

  constructor(options?: { readonly bootId?: string }) {
    const custom = options?.bootId?.trim();
    this.bootId = custom && custom.length > 0 ? custom.slice(0, 128) : defaultBootId();
  }

  enqueue(input: {
    readonly url: string;
    readonly title?: string;
    readonly newTab?: boolean;
    readonly sessionId: string;
    readonly nowMs?: number;
  }): EnqueueOpenResult {
    const validated = validateStrictHttpUrl(input.url);
    if (!validated.ok) {
      return { ok: false, reason: validated.reason };
    }

    const cleanTitle =
      typeof input.title === 'string' && input.title.trim().length > 0
        ? input.title.trim().slice(0, 256)
        : undefined;

    this.seq += 1;
    const request: BrowserOpenRequest = {
      seq: this.seq,
      url: validated.url,
      ...(cleanTitle ? { title: cleanTitle } : {}),
      newTab: Boolean(input.newTab),
      sessionId: sanitizeSessionId(input.sessionId),
      createdAtMs:
        typeof input.nowMs === 'number' ? Math.max(0, Math.floor(input.nowMs)) : Date.now(),
    };

    this.requests.push(request);
    if (this.requests.length > MAX_OPEN_QUEUE_SIZE) {
      this.requests.splice(0, this.requests.length - MAX_OPEN_QUEUE_SIZE);
    }

    const deliveredToActiveUi = this.notifyWaiters() > 0;
    return { ok: true, request, deliveredToActiveUi };
  }

  snapshot(): BrowserSnapshotOutput {
    return {
      bootId: this.bootId,
      seq: this.seq,
      requests: [...this.requests],
    };
  }

  get waiterCount(): number {
    return this.waiters.size;
  }

  poll(
    afterSeq: number,
    timeoutMs = DEFAULT_POLL_TIMEOUT_MS,
    clientBootId?: string,
  ): Promise<BrowserPollOutput> {
    if (
      typeof clientBootId === 'string' &&
      clientBootId.length > 0 &&
      clientBootId !== this.bootId
    ) {
      return Promise.resolve({
        bootId: this.bootId,
        seq: this.seq,
        requests: [...this.requests],
      });
    }

    const safeAfter = Number.isFinite(afterSeq) && afterSeq >= 0 ? Math.floor(afterSeq) : 0;
    // Acknowledge and drain requests already consumed by an active client on this boot epoch,
    // so reloading the workbench never replays previously delivered BrowserOpen entries.
    if (safeAfter > 0) {
      this.drainUpTo(safeAfter);
    }
    const immediate = this.requestsSince(safeAfter);
    if (immediate.length > 0 || this.closed) {
      return Promise.resolve({
        bootId: this.bootId,
        seq: this.seq,
        requests: immediate,
      });
    }

    const boundedTimeout = Math.max(
      0,
      Math.min(
        MAX_POLL_TIMEOUT_MS,
        Number.isFinite(timeoutMs) ? Math.floor(timeoutMs) : DEFAULT_POLL_TIMEOUT_MS,
      ),
    );
    if (boundedTimeout === 0) {
      return Promise.resolve({ bootId: this.bootId, seq: this.seq, requests: [] });
    }

    // Evict oldest waiter if concurrent waiters exceed MAX_OPEN_QUEUE_WAITERS.
    while (this.waiters.size >= MAX_OPEN_QUEUE_WAITERS) {
      const oldest = this.waiters.values().next().value;
      if (!oldest) break;
      this.waiters.delete(oldest);
      if (oldest.timer !== null) clearTimeout(oldest.timer);
      oldest.resolve({
        bootId: this.bootId,
        seq: this.seq,
        requests: this.requestsSince(oldest.afterSeq),
      });
    }

    return new Promise<BrowserPollOutput>((resolve) => {
      const waiter: PendingWaiter = {
        afterSeq: safeAfter,
        resolve,
        timer: setTimeout(() => {
          this.waiters.delete(waiter);
          resolve({
            bootId: this.bootId,
            seq: this.seq,
            requests: this.requestsSince(safeAfter),
          });
        }, boundedTimeout),
      };
      this.waiters.add(waiter);
    });
  }

  close(): void {
    this.closed = true;
    for (const waiter of this.waiters) {
      if (waiter.timer !== null) clearTimeout(waiter.timer);
      waiter.resolve({
        bootId: this.bootId,
        seq: this.seq,
        requests: this.requestsSince(waiter.afterSeq),
      });
    }
    this.waiters.clear();
  }

  private requestsSince(afterSeq: number): BrowserOpenRequest[] {
    return this.requests.filter((item) => item.seq > afterSeq);
  }

  private drainUpTo(seq: number): void {
    if (seq <= 0 || this.requests.length === 0) return;
    let firstRemaining = 0;
    while (firstRemaining < this.requests.length && this.requests[firstRemaining]!.seq <= seq) {
      firstRemaining += 1;
    }
    if (firstRemaining > 0) {
      this.requests.splice(0, firstRemaining);
    }
  }

  private notifyWaiters(): number {
    let notified = 0;
    let maxDeliveredSeq = 0;
    for (const waiter of [...this.waiters]) {
      const pending = this.requestsSince(waiter.afterSeq);
      if (pending.length === 0) continue;
      this.waiters.delete(waiter);
      if (waiter.timer !== null) clearTimeout(waiter.timer);
      const last = pending[pending.length - 1];
      if (last && last.seq > maxDeliveredSeq) {
        maxDeliveredSeq = last.seq;
      }
      waiter.resolve({
        bootId: this.bootId,
        seq: this.seq,
        requests: pending,
      });
      notified += 1;
    }
    if (maxDeliveredSeq > 0) {
      this.drainUpTo(maxDeliveredSeq);
    }
    return notified;
  }
}
