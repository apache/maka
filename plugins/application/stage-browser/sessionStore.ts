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
import {
  type BrowserState,
  createInitialBrowserState,
  openUrlForExternalRequest,
  selectTab,
} from './tabState.ts';

export const MAX_BROWSER_SCOPES = 32;
export const MAX_CONSUMED_KEYS_PER_SCOPE = 128;

export interface StageRouteTarget {
  path: string[];
  id: string;
}

export interface StageContributionLike {
  readonly id: string;
  readonly instance: {
    readonly instance: readonly string[];
    readonly path: readonly string[];
    readonly package: { readonly id: string };
  };
}

export interface BrowserStageRouteParamsLike {
  readonly url?: string;
  readonly title?: string;
  readonly newTab?: boolean;
  readonly tabId?: string;
  readonly requestSeq?: number;
}

/**
 * Normalizes a Stage/session identity into an isolated browser scope key.
 * Distinct sessions never share browser tabs or published webpage context.
 */
export function browserScopeKey(sessionId: string | null | undefined): string {
  const trimmed = typeof sessionId === 'string' ? sessionId.trim() : '';
  return trimmed.length > 0 && trimmed !== 'unknown' ? `session:${trimmed}` : 'global';
}

export function buildStageParamKey(params: BrowserStageRouteParamsLike): string {
  return JSON.stringify([
    params.requestSeq ?? null,
    params.tabId ?? null,
    params.url ?? null,
    params.title ?? null,
    params.newTab ?? false,
  ]);
}

/**
 * Resolves the deployment path (`instance.path`) required by `resources.ts` Stage route matching,
 * instead of the instance UUID (`context.instance`).
 */
export function resolveStageTarget(
  stages: readonly StageContributionLike[],
  instanceId: readonly string[],
  packageId: string,
  stageId: string,
): StageRouteTarget {
  const byInstance = stages.find(
    (item) =>
      item.id === stageId &&
      item.instance.instance.length === instanceId.length &&
      item.instance.instance.every((seg, idx) => seg === instanceId[idx]),
  );
  if (byInstance) {
    return { path: [...byInstance.instance.path], id: stageId };
  }
  const byPackage = stages.find(
    (item) => item.id === stageId && item.instance.package.id === packageId,
  );
  if (byPackage) {
    return { path: [...byPackage.instance.path], id: stageId };
  }
  return { path: [...instanceId], id: stageId };
}

export interface BrowserScopeEntry {
  state: BrowserState;
  readonly consumedParamKeys: Set<string>;
  readonly consumedOpenKeys: Set<string>;
  lastTouchedAt: number;
}

function addBoundedKey(set: Set<string>, key: string, maxSize: number): void {
  if (set.has(key)) return;
  set.add(key);
  while (set.size > maxSize) {
    const oldest = set.values().next().value;
    if (oldest === undefined) break;
    set.delete(oldest);
  }
}

export interface AppliedOpenBatchResult {
  /** Distinct session IDs whose Stage Browser should be activated (preserving request order). */
  readonly sessionsToOpen: readonly (string | null)[];
  /** Total newly applied BrowserOpen requests (excluding duplicates). */
  readonly appliedCount: number;
  /** Whether any request hit MAX_BROWSER_TABS and evicted an inactive LRU tab. */
  readonly limitReachedSessions: readonly (string | null)[];
}

/**
 * Pure session-scoped browser state store.
 * - Isolates tabs and active context per session scope (eliminating cross-session leaks).
 * - Keeps consumed route param keys & BrowserOpen seq keys on the scope lifecycle so
 *   unmounting/remounting BrowserStageView when switching Stage tabs never replays old params.
 * - Applies batches of BrowserOpen requests sequentially without overwriting Stage route params.
 */
export class ScopedBrowserStore {
  private touchSeq = 0;
  private readonly scopes = new Map<string, BrowserScopeEntry>();
  private readonly onScopeChange?: (scopeKey: string, state: BrowserState) => void;
  private readonly onScopeEvict?: (scopeKey: string) => void;

  constructor(options?: {
    readonly onScopeChange?: (scopeKey: string, state: BrowserState) => void;
    readonly onScopeEvict?: (scopeKey: string) => void;
  }) {
    this.onScopeChange = options?.onScopeChange;
    this.onScopeEvict = options?.onScopeEvict;
  }

  private getOrCreate(scopeKey: string): BrowserScopeEntry {
    const existing = this.scopes.get(scopeKey);
    this.touchSeq += 1;
    if (existing) {
      existing.lastTouchedAt = this.touchSeq;
      return existing;
    }
    const created: BrowserScopeEntry = {
      state: createInitialBrowserState(),
      consumedParamKeys: new Set(),
      consumedOpenKeys: new Set(),
      lastTouchedAt: this.touchSeq,
    };
    this.scopes.set(scopeKey, created);
    this.evictIfNeeded(scopeKey);
    return created;
  }

  private evictIfNeeded(keepKey: string): void {
    while (this.scopes.size > MAX_BROWSER_SCOPES) {
      let oldestKey: string | null = null;
      let oldestTouch = Number.POSITIVE_INFINITY;
      for (const [key, entry] of this.scopes) {
        if (key === keepKey) continue;
        if (entry.lastTouchedAt < oldestTouch) {
          oldestTouch = entry.lastTouchedAt;
          oldestKey = key;
        }
      }
      if (!oldestKey) break;
      this.scopes.delete(oldestKey);
      this.onScopeEvict?.(oldestKey);
    }
  }

  getState(sessionId: string | null | undefined): BrowserState {
    const key = browserScopeKey(sessionId);
    return this.getOrCreate(key).state;
  }

  peekState(sessionId: string | null | undefined): BrowserState | null {
    const key = browserScopeKey(sessionId);
    return this.scopes.get(key)?.state ?? null;
  }

  setState(sessionId: string | null | undefined, next: BrowserState): void {
    const key = browserScopeKey(sessionId);
    const entry = this.getOrCreate(key);
    entry.state = next;
    this.onScopeChange?.(key, next);
  }

  hasConsumedParam(sessionId: string | null | undefined, paramKey: string): boolean {
    const key = browserScopeKey(sessionId);
    return this.scopes.get(key)?.consumedParamKeys.has(paramKey) ?? false;
  }

  consumeRouteParams(
    sessionId: string | null | undefined,
    params: BrowserStageRouteParamsLike | null | undefined,
  ): {
    readonly applied: boolean;
    readonly ok: boolean;
    readonly reason?: string;
    readonly limitReached?: boolean;
  } {
    if (!params || typeof params !== 'object') {
      return { applied: false, ok: true };
    }
    if (!params.tabId && !params.url) {
      return { applied: false, ok: true };
    }
    const scopeKey = browserScopeKey(sessionId);
    const entry = this.getOrCreate(scopeKey);
    const paramKey = buildStageParamKey(params);
    if (entry.consumedParamKeys.has(paramKey)) {
      return { applied: false, ok: true };
    }
    addBoundedKey(entry.consumedParamKeys, paramKey, MAX_CONSUMED_KEYS_PER_SCOPE);

    if (params.tabId) {
      const next = selectTab(entry.state, params.tabId);
      entry.state = next;
      this.onScopeChange?.(scopeKey, next);
      return { applied: true, ok: true };
    }

    if (params.url) {
      const result = openUrlForExternalRequest(entry.state, {
        url: params.url,
        title: params.title,
        newTab: params.newTab,
      });
      if (result.ok) {
        entry.state = result.state;
        this.onScopeChange?.(scopeKey, result.state);
        return { applied: true, ok: true, limitReached: result.limitReached };
      }
      return { applied: true, ok: false, reason: result.reason };
    }

    return { applied: false, ok: true };
  }

  /**
   * Sequentially applies a batch of host BrowserOpen requests directly into their target session's
   * isolated BrowserState, deduplicating by `${bootId}:${req.seq}` so neither initial snapshot
   * sync nor host restart recovery ever spawns duplicate tabs or drops earlier items in a batch.
   */
  applyHostOpenBatch(
    bootId: string,
    requests: readonly BrowserOpenRequest[],
  ): AppliedOpenBatchResult {
    const sessionsSeen = new Set<string>();
    const sessionsToOpen: (string | null)[] = [];
    const limitReachedSet = new Set<string>();
    const limitReachedSessions: (string | null)[] = [];
    let appliedCount = 0;

    for (const req of requests) {
      const rawSession = req.sessionId && req.sessionId !== 'unknown' ? req.sessionId : null;
      const scopeKey = browserScopeKey(rawSession);
      const entry = this.getOrCreate(scopeKey);
      const dedupeKey = `${bootId}:${req.seq}`;
      if (entry.consumedOpenKeys.has(dedupeKey)) {
        continue;
      }
      addBoundedKey(entry.consumedOpenKeys, dedupeKey, MAX_CONSUMED_KEYS_PER_SCOPE);

      const result = openUrlForExternalRequest(entry.state, {
        url: req.url,
        title: req.title,
        newTab: req.newTab,
      });
      if (!result.ok) continue;

      entry.state = result.state;
      this.onScopeChange?.(scopeKey, result.state);
      appliedCount += 1;

      if (!sessionsSeen.has(scopeKey)) {
        sessionsSeen.add(scopeKey);
        sessionsToOpen.push(rawSession);
      }
      if (result.limitReached && !limitReachedSet.has(scopeKey)) {
        limitReachedSet.add(scopeKey);
        limitReachedSessions.push(rawSession);
      }
    }

    return {
      sessionsToOpen,
      appliedCount,
      limitReachedSessions,
    };
  }
}

export interface BrowserControlClientLike {
  query(method: 'snapshot', input: Record<string, never>): Promise<BrowserSnapshotOutput | null>;
  query(
    method: 'pollOpenRequests',
    input: { readonly afterSeq: number; readonly bootId?: string; readonly timeoutMs?: number },
  ): Promise<BrowserPollOutput | null>;
}

/**
 * Stateful long-poll synchronizer for host BrowserOpen requests.
 * - Delivers pending requests queued prior to UI activation on initial sync.
 * - Detects host restarts via `bootId` mismatch (including when post-restart `seq === cursor`)
 *   as well as `seq < cursor` fallback.
 */
export class BrowserOpenSyncState {
  bootId: string | null = null;
  cursor = 0;

  async syncInitial(
    control: BrowserControlClientLike,
    onBatch: (bootId: string, requests: readonly BrowserOpenRequest[]) => void,
  ): Promise<void> {
    const snap = await control.query('snapshot', {});
    if (!snap) return;
    this.consumePayload(snap, onBatch);
  }

  async pollOnce(
    control: BrowserControlClientLike,
    timeoutMs: number,
    onBatch: (bootId: string, requests: readonly BrowserOpenRequest[]) => void,
  ): Promise<{ readonly receivedCount: number; readonly restarted: boolean }> {
    const reply = await control.query('pollOpenRequests', {
      afterSeq: this.cursor,
      ...(this.bootId ? { bootId: this.bootId } : {}),
      timeoutMs,
    });
    if (!reply) {
      return { receivedCount: 0, restarted: false };
    }

    const replyBoot =
      typeof reply.bootId === 'string' && reply.bootId.length > 0 ? reply.bootId : this.bootId;
    const bootChanged = this.bootId !== null && replyBoot !== null && replyBoot !== this.bootId;
    const seqReset = typeof reply.seq === 'number' && reply.seq < this.cursor;

    if (bootChanged || seqReset) {
      this.bootId = replyBoot;
      this.cursor = 0;
      if (Array.isArray(reply.requests) && reply.requests.length > 0) {
        this.consumePayload(reply, onBatch);
        return { receivedCount: reply.requests.length, restarted: true };
      }
      const snap = await control.query('snapshot', {});
      if (snap) {
        const count = Array.isArray(snap.requests) ? snap.requests.length : 0;
        this.consumePayload(snap, onBatch);
        return { receivedCount: count, restarted: true };
      }
      return { receivedCount: 0, restarted: true };
    }

    const receivedCount = Array.isArray(reply.requests) ? reply.requests.length : 0;
    this.consumePayload(reply, onBatch);
    return { receivedCount, restarted: false };
  }

  private consumePayload(
    payload: BrowserSnapshotOutput | BrowserPollOutput,
    onBatch: (bootId: string, requests: readonly BrowserOpenRequest[]) => void,
  ): void {
    const effectiveBootId =
      typeof payload.bootId === 'string' && payload.bootId.length > 0
        ? payload.bootId
        : (this.bootId ?? 'default');
    this.bootId = effectiveBootId;
    const requests = Array.isArray(payload.requests) ? payload.requests : [];
    if (requests.length > 0) {
      onBatch(effectiveBootId, requests);
      for (const req of requests) {
        if (req.seq > this.cursor) this.cursor = req.seq;
      }
    }
    if (
      typeof payload.seq === 'number' &&
      Number.isFinite(payload.seq) &&
      payload.seq > this.cursor
    ) {
      this.cursor = Math.floor(payload.seq);
    }
  }
}

export type WebViewAvailabilityState = 'checking' | 'available' | 'unavailable';

export async function probeWebViewAvailability(
  isTerminal: boolean,
  checkAvailable: () => Promise<boolean>,
): Promise<'available' | 'unavailable'> {
  if (isTerminal) return 'unavailable';
  try {
    return (await checkAvailable()) ? 'available' : 'unavailable';
  } catch {
    return 'unavailable';
  }
}
