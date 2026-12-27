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

import { errorMessage, isObservationCancelled } from './text-value.ts';

export const STREAM_RETRY_INITIAL_MS = 250;
export const STREAM_RETRY_MAX_MS = 10_000;
export const STREAM_STABLE_MS = 1000;
export const MAX_CLEAN_STREAM_ENDS = 5;

const RETRYABLE_HTTP_STATUSES = new Set([408, 425, 429, 500, 502, 503, 504]);
const REMOTE_REJECTION_PREFIX = 'Host rejected call or control request: ';

const TRANSIENT_FAILURES = new Set([
  'Application channel ended before a complete frame',
  'Application connection owner disappeared',
  'Application peer disappeared',
  'Application peer ended or pipelined before reply flush',
  'Application transport is closing',
  'Host Web stream capacity reached',
  'Host Web stream queue is full',
  'Host WebSocket closed during upgrade',
  'Host WebSocket upgrade timed out',
  'Host admission is closed',
  'Host admission is paused',
  'Host data stream closed',
  'Host deployment is closed',
  'Host deployment is closing',
  'Host endpoint is unavailable',
  'Host handshake timed out',
  'Host is closing',
  'Host session is closing',
  'Host session is unavailable',
  'Host subscription is closed',
  'Host subscription reader is closed',
  'Host subscription was cancelled',
  'Host web control stream closed',
  'Host web data stream ended',
  'Maka Server API connection closed',
  'Maka Server control stream closed',
  'Selected Host disconnected',
  'WebSocket tunnel closed',
  'application bindings are closing',
  'client query cancelled',
  'client read opening cancelled',
  'client scope is closing',
  'client subscription cancelled',
  'co-located peer link closed',
  'original Host registration is no longer available',
]);

const TRANSIENT_PREFIXES = [
  'transport I/O error:',
  'remote transport failed:',
  'Host protocol violation: Host closed channel mid-frame',
  'Host session handshake failed:',
];

function retryableStatus(reason: unknown): boolean {
  if (!(reason instanceof Error)) return false;
  if (reason.name === 'HostOfflineError') {
    const code = (reason as Error & { code?: unknown }).code;
    return code === 'host_offline' || code === 'stream_closed' || code === 'disconnected';
  }
  if (reason.name === 'HostBindingRetiredError' || reason.name === 'HostEndpointUnavailableError')
    return true;
  const status = (reason as Error & { status?: unknown }).status;
  return typeof status === 'number' && RETRYABLE_HTTP_STATUSES.has(status);
}

export function isRetryableStreamFailure(reason: unknown): boolean {
  if (retryableStatus(reason)) return true;
  const raw = errorMessage(reason);
  const message = raw.startsWith(REMOTE_REJECTION_PREFIX)
    ? raw.slice(REMOTE_REJECTION_PREFIX.length)
    : raw;
  if (message === 'binding_retired') return true;
  if (isObservationCancelled(message)) return true;
  if (TRANSIENT_FAILURES.has(message)) return true;
  if (TRANSIENT_PREFIXES.some((prefix) => message.startsWith(prefix))) return true;
  if (/^Host endpoint "[^"]+" is unavailable\.$/.test(message)) return true;
  if (/^Root '[^']+' is disconnected$/.test(message)) return true;
  if (/^Co-located Root .+ (?:is disconnected|disconnected|link closed)$/.test(message))
    return true;
  return false;
}

export type RetryClock = () => number;

export const monotonicNow: RetryClock = () =>
  typeof performance === 'object' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();

export class StreamRetry {
  private delayMs = STREAM_RETRY_INITIAL_MS;
  private openedAt: number | null = null;
  private madeProgress = false;
  private cleanEnds = 0;
  private readonly now: RetryClock;

  constructor(now: RetryClock = monotonicNow) {
    this.now = now;
  }

  beginAttempt() {
    this.openedAt = null;
    this.madeProgress = false;
  }

  opened() {
    this.openedAt = this.now();
    this.madeProgress = false;
  }

  progress() {
    this.madeProgress = true;
    this.cleanEnds = 0;
  }

  cleanEnd(): boolean {
    if (this.cleanEnds >= MAX_CLEAN_STREAM_ENDS) return false;
    this.cleanEnds += 1;
    return true;
  }

  nextDelay(): number {
    const stable =
      this.madeProgress && this.openedAt !== null && this.now() - this.openedAt >= STREAM_STABLE_MS;
    if (stable) this.delayMs = STREAM_RETRY_INITIAL_MS;
    const delay = this.delayMs;
    this.delayMs = Math.min(delay * 2, STREAM_RETRY_MAX_MS);
    return delay;
  }
}

export class RetryTimer {
  private handle: ReturnType<typeof setTimeout> | undefined;
  private readonly scheduleTimer: typeof setTimeout;
  private readonly cancelTimer: typeof clearTimeout;

  constructor(
    scheduleTimer: typeof setTimeout = setTimeout,
    cancelTimer: typeof clearTimeout = clearTimeout,
  ) {
    this.scheduleTimer = scheduleTimer.bind(globalThis);
    this.cancelTimer = cancelTimer.bind(globalThis);
  }

  schedule(delayMs: number, task: () => void) {
    this.cancel();
    this.handle = this.scheduleTimer(() => {
      this.handle = undefined;
      task();
    }, delayMs);
  }

  cancel() {
    if (this.handle === undefined) return;
    this.cancelTimer(this.handle);
    this.handle = undefined;
  }
}
