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

import type { BrowserOpenEvent, BrowserOpenRequest, BrowserSnapshotOutput } from './contract.ts';
import { type UrlRejectReason, validateStrictHttpUrl } from './urlSecurity.ts';

export const MAX_OPEN_QUEUE_SIZE = 32;
export const MAX_SESSION_ID_LENGTH = 256;

interface ActiveSubscriber {
  cursor: number;
  readonly wake: () => void;
  readonly onClose: () => void;
}

export interface BrowserOpenSubscription {
  readonly active: boolean;
  hasPending(): boolean;
  nextEvent(): BrowserOpenEvent;
  acknowledge(event: BrowserOpenEvent): void;
  unsubscribe(): void;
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
 * Single bounded in-memory ring buffer bridging Agent `BrowserOpen` tool calls to active
 * desktop Stage Browser UI subscribers. Subscribers track only an acknowledged seq cursor;
 * entries are drained only after successful emit acknowledgement.
 */
export class BrowserOpenQueue {
  readonly bootId: string;
  private seq = 0;
  private closed = false;
  private readonly requests: BrowserOpenRequest[] = [];
  private readonly subscribers = new Set<ActiveSubscriber>();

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

    const deliveredToActiveUi = this.subscribers.size > 0;
    for (const subscriber of [...this.subscribers]) {
      subscriber.wake();
    }

    return { ok: true, request, deliveredToActiveUi };
  }

  snapshot(): BrowserSnapshotOutput {
    return {
      bootId: this.bootId,
      seq: this.seq,
      requests: [...this.requests],
    };
  }

  get subscriberCount(): number {
    return this.subscribers.size;
  }

  subscribe(options: {
    readonly afterSeq?: number;
    readonly bootId?: string;
    readonly wake: () => void;
    readonly onClose: () => void;
  }): BrowserOpenSubscription {
    const bootMismatch =
      typeof options.bootId === 'string' &&
      options.bootId.length > 0 &&
      options.bootId !== this.bootId;
    const initialCursor =
      !bootMismatch &&
      typeof options.afterSeq === 'number' &&
      Number.isFinite(options.afterSeq) &&
      options.afterSeq >= 0
        ? Math.floor(options.afterSeq)
        : 0;

    const subscriber: ActiveSubscriber = {
      cursor: initialCursor,
      wake: options.wake,
      onClose: options.onClose,
    };

    const active = !this.closed;
    if (active) {
      this.subscribers.add(subscriber);
      this.drainConfirmed();
    }

    return {
      active,
      hasPending: () => {
        const last = this.requests[this.requests.length - 1];
        return last !== undefined && last.seq > subscriber.cursor;
      },
      nextEvent: () => ({
        bootId: this.bootId,
        seq: this.seq,
        requests: this.requestsSince(subscriber.cursor),
      }),
      acknowledge: (event) => {
        const acknowledgedSeq = Math.max(
          event.seq,
          event.requests[event.requests.length - 1]?.seq ?? 0,
        );
        if (acknowledgedSeq > subscriber.cursor) {
          subscriber.cursor = acknowledgedSeq;
        }
        this.drainConfirmed();
      },
      unsubscribe: () => {
        if (this.subscribers.delete(subscriber)) {
          this.drainConfirmed();
        }
      },
    };
  }

  close(): void {
    this.closed = true;
    const active = [...this.subscribers];
    this.subscribers.clear();
    for (const subscriber of active) {
      subscriber.onClose();
    }
  }

  private requestsSince(afterSeq: number): BrowserOpenRequest[] {
    return this.requests.filter((item) => item.seq > afterSeq);
  }

  private drainConfirmed(): void {
    if (this.subscribers.size === 0 || this.requests.length === 0) return;
    let minCursor = Number.POSITIVE_INFINITY;
    for (const subscriber of this.subscribers) {
      if (subscriber.cursor < minCursor) {
        minCursor = subscriber.cursor;
      }
    }
    if (minCursor > 0 && Number.isFinite(minCursor)) {
      this.drainUpTo(minCursor);
    }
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
}
