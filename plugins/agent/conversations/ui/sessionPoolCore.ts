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

export const REVEAL_GRACE_MS = 100;

export function hotSessionPoolLimit(idiom: string, compact: boolean): number {
  if (compact || idiom === 'terminal') return 1;
  if (idiom === 'phone' || idiom === 'tablet') return 2;
  return 4;
}

export type HotSessionPool = {
  /** Stable mount order so keyed list children do not reorder on LRU touch. */
  readonly mounted: readonly string[];
  /** Least-recently-used to most-recently-used session ids. */
  readonly recency: readonly string[];
};

export const EMPTY_HOT_POOL: HotSessionPool = { mounted: [], recency: [] };

export function touchHotSession(
  pool: HotSessionPool,
  id: string | null,
  limit: number,
  protectedIds?: ReadonlySet<string>,
  pinnedIds?: ReadonlySet<string>,
): { pool: HotSessionPool; evicted: readonly string[] } {
  const max = Math.max(1, limit);
  const hardPinned = new Set<string>(pinnedIds);
  if (id !== null) hardPinned.add(id);
  if (id === null) {
    if (pool.mounted.length <= max) return { pool, evicted: [] };
    return pruneHotPool(pool, max, hardPinned, protectedIds);
  }
  const has = pool.mounted.includes(id);
  const mounted = has ? pool.mounted : [...pool.mounted, id];
  const recency = [...pool.recency.filter((item) => item !== id), id];
  return pruneHotPool({ mounted, recency }, max, hardPinned, protectedIds);
}

export function evictHotSession(pool: HotSessionPool, id: string): HotSessionPool {
  if (!pool.mounted.includes(id)) return pool;
  return {
    mounted: pool.mounted.filter((item) => item !== id),
    recency: pool.recency.filter((item) => item !== id),
  };
}

function pruneHotPool(
  pool: HotSessionPool,
  max: number,
  hardPinned: ReadonlySet<string>,
  protectedIds?: ReadonlySet<string>,
): { pool: HotSessionPool; evicted: readonly string[] } {
  if (pool.mounted.length <= max) return { pool, evicted: [] };
  const recency = [...pool.recency];
  const evicted: string[] = [];
  while (recency.length > max) {
    let victimIndex = recency.findIndex(
      (item) => !hardPinned.has(item) && !protectedIds?.has(item),
    );
    if (victimIndex < 0) {
      victimIndex = recency.findIndex((item) => !hardPinned.has(item));
    }
    if (victimIndex < 0) break;
    const [victim] = recency.splice(victimIndex, 1);
    if (victim !== undefined) evicted.push(victim);
  }
  if (evicted.length === 0) return { pool, evicted };
  const drop = new Set(evicted);
  return {
    pool: {
      mounted: pool.mounted.filter((item) => !drop.has(item)),
      recency,
    },
    evicted,
  };
}

export type SessionRevealState = {
  readonly selected: string | null;
  readonly presented: string | null;
  readonly fallbackToSelected: boolean;
};

export const INITIAL_REVEAL_STATE: SessionRevealState = {
  selected: null,
  presented: null,
  fallbackToSelected: false,
};

export type SessionSlotPresentation = 'visible' | 'staging' | 'hidden';

export function selectRevealSession(
  state: SessionRevealState,
  nextId: string | null,
  nextReady: boolean,
  canHoldPrevious: boolean,
): SessionRevealState {
  if (nextId === null) {
    return { selected: null, presented: null, fallbackToSelected: false };
  }
  if (nextReady || !canHoldPrevious || state.presented === null || state.presented === nextId) {
    return { selected: nextId, presented: nextId, fallbackToSelected: false };
  }
  return { selected: nextId, presented: state.presented, fallbackToSelected: false };
}

export function markRevealReady(state: SessionRevealState, readyId: string): SessionRevealState {
  if (state.selected !== readyId || state.presented === readyId) return state;
  return { selected: readyId, presented: readyId, fallbackToSelected: false };
}

export function expireRevealGrace(state: SessionRevealState, targetId: string): SessionRevealState {
  if (state.selected !== targetId || state.presented === targetId) return state;
  return { selected: targetId, presented: targetId, fallbackToSelected: true };
}

export function evictRevealSession(state: SessionRevealState, id: string): SessionRevealState {
  if (state.presented !== id && state.selected !== id) return state;
  const nextSelected = state.selected === id ? null : state.selected;
  const nextPresented = state.presented === id ? nextSelected : state.presented;
  return { selected: nextSelected, presented: nextPresented, fallbackToSelected: false };
}

export function sessionSlotPresentation(
  state: SessionRevealState,
  id: string,
): SessionSlotPresentation {
  if (state.presented === id) return 'visible';
  if (state.selected === id) return 'staging';
  return 'hidden';
}

export function heldPreviousSession(
  reveal: SessionRevealState,
  selectedId: string | null,
  poolLimit: number,
): string | null {
  return poolLimit > 1 && reveal.presented !== null && reveal.presented !== selectedId
    ? reveal.presented
    : null;
}

export function resolvePresentedHandle<THandle>(
  reveal: SessionRevealState,
  selectedId: string | null,
  poolLimit: number,
  handles: ReadonlyMap<string, THandle>,
): THandle | null {
  const heldId = heldPreviousSession(reveal, selectedId, poolLimit);
  if (heldId !== null) {
    const held = handles.get(heldId);
    if (held !== undefined) return held;
  }
  return selectedId === null ? null : (handles.get(selectedId) ?? null);
}

export function createStableProjectionCache<THandle extends object, TProjected extends object>(
  project: (handle: THandle) => TProjected,
): (handle: THandle | null | undefined) => TProjected | null {
  const cache = new WeakMap<THandle, TProjected>();
  return (handle) => {
    if (!handle) return null;
    const existing = cache.get(handle);
    if (existing !== undefined) return existing;
    const projected = project(handle);
    cache.set(handle, projected);
    return projected;
  };
}

export type SessionHistoryCacheOptions = {
  readonly maxEntries?: number;
  readonly maxTotalChars?: number;
  readonly ttlMs?: number;
  readonly now?: () => number;
};

type CacheRecord<TPage> = {
  readonly sessionId: string;
  readonly view: string;
  readonly page: TPage;
  readonly sizeChars: number;
  readonly storedAt: number;
};

export type SessionHistoryCache<TPage> = {
  get(sessionId: string, view: string): TPage | null;
  set(sessionId: string, view: string, page: TPage, sizeChars: number): void;
  setIfGeneration(
    sessionId: string,
    view: string,
    page: TPage,
    sizeChars: number,
    expectedGeneration: number,
  ): boolean;
  generation(sessionId: string): number;
  invalidate(sessionId: string): void;
  clear(): void;
  readTail(
    sessionId: string,
    view: string,
    load: () => Promise<TPage | null>,
  ): Promise<TPage | null>;
  prefetch(
    sessionId: string,
    view: string,
    load: () => Promise<TPage | null>,
    sizeOf: (page: TPage) => number,
  ): Promise<TPage | null>;
  size(): number;
};

const ENTRY_OVERHEAD_CHARS = 256;
const KEY_SEP = '\u0000';

export function createSessionHistoryCache<TPage>(
  options: SessionHistoryCacheOptions = {},
): SessionHistoryCache<TPage> {
  const maxEntries = options.maxEntries ?? 24;
  const maxTotalChars = options.maxTotalChars ?? 1_500_000;
  const ttlMs = options.ttlMs ?? 5 * 60_000;
  const now = options.now ?? (() => Date.now());
  const entries = new Map<string, CacheRecord<TPage>>();
  const inFlight = new Map<string, Promise<TPage | null>>();
  const generations = new Map<string, number>();
  let totalChars = 0;

  let clearEpoch = 0;
  let nextGeneration = 0;
  const keyOf = (sessionId: string, view: string) => sessionId + KEY_SEP + view;
  const generation = (sessionId: string): number => generations.get(sessionId) ?? clearEpoch;

  const removeKey = (key: string) => {
    const existing = entries.get(key);
    if (!existing) return;
    entries.delete(key);
    totalChars -= existing.sizeChars + ENTRY_OVERHEAD_CHARS;
  };

  const get = (sessionId: string, view: string): TPage | null => {
    const key = keyOf(sessionId, view);
    const existing = entries.get(key);
    if (!existing) return null;
    if (now() - existing.storedAt > ttlMs) {
      removeKey(key);
      return null;
    }
    entries.delete(key);
    entries.set(key, existing);
    return existing.page;
  };

  const set = (sessionId: string, view: string, page: TPage, sizeChars: number): void => {
    const weight = Math.max(0, sizeChars) + ENTRY_OVERHEAD_CHARS;
    if (weight > maxTotalChars / 4) return;
    const key = keyOf(sessionId, view);
    removeKey(key);
    entries.set(key, {
      sessionId,
      view,
      page,
      sizeChars: Math.max(0, sizeChars),
      storedAt: now(),
    });
    totalChars += weight;
    for (const oldest of entries.keys()) {
      if (entries.size <= maxEntries && totalChars <= maxTotalChars) break;
      removeKey(oldest);
    }
  };

  const maxGenerations = Math.max(64, maxEntries * 8);
  const invalidate = (sessionId: string): void => {
    if (generations.size >= maxGenerations && !generations.has(sessionId)) {
      clearEpoch = ++nextGeneration;
      generations.clear();
    } else {
      generations.set(sessionId, ++nextGeneration);
    }
    for (const [key, record] of entries) {
      if (record.sessionId === sessionId) removeKey(key);
    }
    const prefix = sessionId + KEY_SEP;
    for (const key of inFlight.keys()) {
      if (key.startsWith(prefix)) inFlight.delete(key);
    }
  };

  const clear = (): void => {
    clearEpoch = ++nextGeneration;
    entries.clear();
    inFlight.clear();
    generations.clear();
    totalChars = 0;
  };

  const readTail = (
    sessionId: string,
    view: string,
    load: () => Promise<TPage | null>,
  ): Promise<TPage | null> => {
    const key = keyOf(sessionId, view);
    const running = inFlight.get(key);
    if (running) return running;
    const task = load().finally(() => {
      if (inFlight.get(key) === task) inFlight.delete(key);
    });
    inFlight.set(key, task);
    return task;
  };

  const prefetch: SessionHistoryCache<TPage>['prefetch'] = (sessionId, view, load, sizeOf) => {
    const cached = get(sessionId, view);
    if (cached !== null) return Promise.resolve(cached);
    return readTail(sessionId, view, async () => {
      const expectedGeneration = generation(sessionId);
      const page = await load();
      if (generation(sessionId) !== expectedGeneration) return null;
      if (page !== null) set(sessionId, view, page, sizeOf(page));
      return page;
    });
  };

  return {
    get,
    set,
    setIfGeneration: (sessionId, view, page, sizeChars, expected) => {
      if (generation(sessionId) !== expected) return false;
      set(sessionId, view, page, sizeChars);
      return true;
    },
    generation,
    invalidate,
    clear,
    readTail,
    prefetch,
    size: () => entries.size,
  };
}

export type TranscriptState<TError = string> =
  | { readonly kind: 'loading' }
  | { readonly kind: 'live' }
  | { readonly kind: 'closing' }
  | { readonly kind: 'failed'; readonly message: TError };

export type TranscriptRetryBudget = 'immediate' | 'delayed' | 'manual';

export function transcriptErrorMessage<TError>(state: TranscriptState<TError>): TError | null {
  return state.kind === 'failed' ? state.message : null;
}

export function nextTranscriptRetryAfterWatchPage(
  current: TranscriptRetryBudget,
  pageKind: string,
  advanced: boolean,
  needsHistoryFollow: boolean,
): TranscriptRetryBudget {
  if (
    (pageKind === 'events' ||
      pageKind === 'queue' ||
      pageKind === 'interactions' ||
      pageKind === 'preview') &&
    advanced &&
    !needsHistoryFollow
  ) {
    return 'immediate';
  }
  return current;
}

export type WatchStreamProgressTracker = {
  noteQueue(revision: number): boolean;
  noteInteractions(revision: number): boolean;
  notePreview(key: string | null): boolean;
};

export function createWatchStreamProgressTracker(): WatchStreamProgressTracker {
  let baselineQueue: number | null = null;
  let baselineInteractions: number | null = null;
  let seenPreview = false;
  let baselinePreview: string | null = null;
  return {
    noteQueue(revision: number): boolean {
      if (baselineQueue === null) {
        baselineQueue = revision;
        return false;
      }
      if (revision > baselineQueue) {
        baselineQueue = revision;
        return true;
      }
      return false;
    },
    noteInteractions(revision: number): boolean {
      if (baselineInteractions === null) {
        baselineInteractions = revision;
        return false;
      }
      if (revision > baselineInteractions) {
        baselineInteractions = revision;
        return true;
      }
      return false;
    },
    notePreview(key: string | null): boolean {
      if (!seenPreview) {
        seenPreview = true;
        baselinePreview = key;
        return false;
      }
      const advanced = key !== null && baselinePreview !== null && key !== baselinePreview;
      baselinePreview = key;
      return advanced;
    },
  };
}

export function nextRunBackendOnOpened<TBackend>(input: {
  currentRunId: string | null;
  currentRunBackend: TBackend | null;
  openedRunId: string;
  openedBackend?: TBackend | null;
}): TBackend | null {
  if (input.openedBackend != null) {
    return input.openedBackend;
  }
  if (input.currentRunId === input.openedRunId && input.currentRunBackend !== null) {
    return input.currentRunBackend;
  }
  return null;
}

export function nextRunBackendOnExecution<TBackend>(input: {
  currentRunId: string | null;
  currentRunBackend: TBackend | null;
  executionRunId: string;
}): TBackend | null {
  if (input.currentRunId === input.executionRunId && input.currentRunBackend !== null) {
    return input.currentRunBackend;
  }
  return null;
}

export function shouldObserveForRunBackend(input: {
  runId: string;
  runBackend: unknown;
  pendingObserve: boolean;
  settledNoBackendRunId: string | null;
}): boolean {
  if (input.runBackend !== null || input.pendingObserve) return false;
  return input.settledNoBackendRunId !== input.runId;
}

export type HistoryFollowProgress = {
  readonly previousThrough: number | null;
  readonly nextThrough: number | null;
  readonly metadataChanged: boolean;
};

export function nextTranscriptRetryAfterHistoryFollow(
  current: TranscriptRetryBudget,
  progress: HistoryFollowProgress,
): TranscriptRetryBudget {
  const advancedThrough =
    progress.previousThrough !== null &&
    progress.nextThrough !== null &&
    progress.nextThrough > progress.previousThrough;
  if (advancedThrough || progress.metadataChanged) return 'immediate';
  return current;
}

export type TranscriptRecoveryRun = {
  retryBudget(): TranscriptRetryBudget;
  noteWatchPage(pageKind: string, advancedEvents: boolean, needsHistoryFollow: boolean): void;
  noteHistoryFollow(progress: HistoryFollowProgress): void;
};

export type TranscriptRecovery = {
  start(): void;
  retry(): void;
  dispose(): void;
  noteHistoryFollow(progress: HistoryFollowProgress): void;
};

export function createTranscriptRecovery<TError = string>(options: {
  open: (run: TranscriptRecoveryRun) => Promise<void>;
  onStatus: (state: TranscriptState<TError>) => void;
  onDisconnect: () => void;
  onStart?: () => void;
  onFailure?: (message: TError) => void;
  isCancelled: (reason: unknown) => boolean;
  formatError: (reason: unknown) => TError;
  endedMessage: () => TError;
  delayMs?: number;
  transientGraceMs?: number;
  scheduleDelay?: (ms: number, onDone: () => void) => () => void;
}): TranscriptRecovery {
  let alive = true;
  let state: TranscriptState<TError> = { kind: 'loading' };
  let task: Promise<void> | null = null;
  let wakeReconnect: (() => void) | null = null;
  let retryBudget: TranscriptRetryBudget = 'immediate';

  const setStatus = (next: TranscriptState<TError>) => {
    state = next;
    options.onStatus(next);
  };

  const delayMs = options.delayMs ?? 2000;
  const transientGraceMs = options.transientGraceMs ?? 0;
  const scheduleDelay =
    options.scheduleDelay ??
    ((ms, onDone) => {
      const timer = setTimeout(onDone, ms);
      return () => clearTimeout(timer);
    });
  const waitDelay = (ms: number) =>
    new Promise<void>((resolve) => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        wakeReconnect = null;
        resolve();
      };
      const cancel = scheduleDelay(ms, finish);
      wakeReconnect = () => {
        cancel();
        finish();
      };
    });

  const noteHistoryFollow = (progress: HistoryFollowProgress) => {
    retryBudget = nextTranscriptRetryAfterHistoryFollow(retryBudget, progress);
  };

  const run: TranscriptRecoveryRun = {
    retryBudget: () => retryBudget,
    noteWatchPage: (pageKind, advancedEvents, needsHistoryFollow) => {
      retryBudget = nextTranscriptRetryAfterWatchPage(
        retryBudget,
        pageKind,
        advancedEvents,
        needsHistoryFollow,
      );
    },
    noteHistoryFollow,
  };

  const start = () => {
    if (!alive || task !== null) return;
    retryBudget = 'immediate';
    options.onStart?.();
    const current: Promise<void> = (async () => {
      for (;;) {
        if (!alive) return;
        setStatus({ kind: 'loading' });
        try {
          await options.open(run);
          return;
        } catch (reason) {
          if (!alive) return;
          options.onDisconnect();
          if (retryBudget === 'immediate' && options.isCancelled(reason)) {
            retryBudget = 'delayed';
            continue;
          }
          if (retryBudget === 'immediate' && transientGraceMs > 0) {
            retryBudget = 'delayed';
            await waitDelay(transientGraceMs);
            if (!alive) return;
            continue;
          }
          const message = options.formatError(reason);
          options.onFailure?.(message);
          setStatus({ kind: 'failed', message });
          if (retryBudget === 'manual') return;
          retryBudget = 'manual';
          await waitDelay(delayMs);
          if (!alive) return;
        }
      }
    })().finally(() => {
      if (task !== current) return;
      task = null;
      if (alive && state.kind !== 'failed') {
        setStatus({ kind: 'failed', message: options.endedMessage() });
      }
    });
    task = current;
  };

  const retry = () => {
    if (!alive || state.kind !== 'failed') return;
    if (wakeReconnect) wakeReconnect();
    else if (task === null) start();
  };

  const dispose = () => {
    alive = false;
    wakeReconnect?.();
  };

  return {
    start,
    retry,
    dispose,
    noteHistoryFollow,
  };
}
