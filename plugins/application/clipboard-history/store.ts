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
  checkPinnedBudget,
  clearUnpinned,
  DEFAULT_LIMIT,
  deleteEntry,
  fitPinnedBudget,
  isPinned,
  LIMITS,
  MAX_PINNED_STORAGE_BYTES,
  mergePinnedEntries,
  parsePinnedEntries,
  PINNED_STORAGE_KEY,
  remember,
  rollbackPin,
  sameEntry,
  serializePinnedEntries,
  togglePin,
  touchesPinnedEntry,
  trimHistory,
  type HistoryEntry,
  type Limit,
} from './history.ts';

const LIMIT_STORAGE_KEY = 'maka.clipboard-history.limit';

export interface ClipboardStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
  removeItem(key: string): Promise<void>;
}

export interface ClipboardStoreOptions {
  readonly storage: ClipboardStorage;
  readonly now?: () => number;
  readonly maxPinnedBytes?: number;
  readonly onEntriesChange?: (entries: readonly HistoryEntry[]) => void;
  readonly onLimitChange?: (limit: Limit) => void;
  readonly onFailureChange?: (failure: unknown) => void;
  readonly onBudgetExceeded?: () => unknown;
  readonly onLimitSaved?: () => void;
}

export interface ClipboardStore {
  entries(): readonly HistoryEntry[];
  limit(): Limit;
  failure(): unknown;
  setWatcherFailure(reason: unknown): void;
  applyExternalLimit(limit: Limit): void;
  rememberEntry(entry: HistoryEntry): void;
  setLimit(limit: Limit): void;
  togglePin(id: string, onError?: (reason: unknown) => void): boolean;
  remove(id: string): void;
  clear(): void;
  ready(): Promise<void>;
  flush(): Promise<void>;
}

function defaultBudgetError(): Error {
  return new Error('Pinned clipboard storage is full. Unpin an item first.');
}

/**
 * Clipboard history store with serialized post-hydrate persistence:
 * - Unpinned history stays strictly in memory; pinned entries persist under `PINNED_STORAGE_KEY`
 *   within a dedicated 1 MiB UTF-8 total budget.
 * - All persistent mutations serialize after initial storage hydrate so pre-load deletes persist
 *   to disk, pre-load pins validate against hydrated data, and unreadable/corrupt storage is never
 *   silently overwritten or masked by fake success.
 * - Storage failures and clipboard-watcher failures are tracked independently so clearing one
 *   never wipes the other.
 */
export function createClipboardStore(options: ClipboardStoreOptions): ClipboardStore {
  const { storage } = options;
  const now = options.now ?? Date.now;
  const maxPinnedBytes = options.maxPinnedBytes ?? MAX_PINNED_STORAGE_BYTES;
  const makeBudgetError = options.onBudgetExceeded ?? defaultBudgetError;

  let currentEntries: readonly HistoryEntry[] = [];
  let currentLimit: Limit = DEFAULT_LIMIT;
  let storageFailure: unknown = null;
  let watcherFailure: unknown = null;
  let limitChosen = false;
  let hydrated = false;
  let hydrateError: unknown = null;

  const notifyFailure = () => options.onFailureChange?.(storageFailure ?? watcherFailure);
  const setEntries = (next: readonly HistoryEntry[]) => {
    currentEntries = next;
    options.onEntriesChange?.(next);
  };
  const setLimitValue = (next: Limit) => {
    currentLimit = next;
    options.onLimitChange?.(next);
  };
  const setStorageFailure = (reason: unknown) => {
    storageFailure = reason;
    notifyFailure();
  };
  const setWatcherFailure = (reason: unknown) => {
    watcherFailure = reason;
    notifyFailure();
  };

  const limitLoad = storage.getItem(LIMIT_STORAGE_KEY).then(
    (stored) => {
      const value = Number(stored);
      if (!limitChosen && LIMITS.includes(value as Limit)) {
        setLimitValue(value as Limit);
        setEntries(trimHistory(currentEntries, value as Limit));
      }
    },
    (reason) => setStorageFailure(reason),
  );

  const pinnedLoad = storage.getItem(PINNED_STORAGE_KEY).then(
    (stored) => {
      let loaded: HistoryEntry[];
      try {
        loaded = fitPinnedBudget(parsePinnedEntries(stored), maxPinnedBytes);
      } catch (reason) {
        hydrateError = reason;
        hydrated = true;
        setStorageFailure(reason);
        return;
      }
      hydrated = true;
      if (loaded.length > 0) {
        setEntries(mergePinnedEntries(currentEntries, loaded, currentLimit));
      }
    },
    (reason) => {
      hydrateError = reason;
      hydrated = true;
      setStorageFailure(reason);
    },
  );

  const initialLoad = Promise.all([limitLoad, pinnedLoad]).then(() => undefined);
  let queue: Promise<void> = initialLoad;

  type PinIntent = { readonly id: string; readonly pinnedAt: number };
  const pendingPins = new Map<string, PinIntent>();

  const writeSnapshot = async (pin?: PinIntent) => {
    // An earlier queued save must not persist a later optimistic pin before its own turn.
    if (pin && pendingPins.get(pin.id) === pin) pendingPins.delete(pin.id);
    const value = serializePinnedEntries(
      pendingPins.size
        ? currentEntries.filter((entry) => !pendingPins.has(entry.id))
        : currentEntries,
    );
    const before = pin ? await storage.getItem(PINNED_STORAGE_KEY) : undefined;
    try {
      await storage.setItem(PINNED_STORAGE_KEY, value);
    } catch (reason) {
      // A failed native flush can leave the rejected pin in memory for the next save.
      if (before !== undefined && before !== value) {
        try {
          if ((await storage.getItem(PINNED_STORAGE_KEY)) === value) {
            if (before === null) await storage.removeItem(PINNED_STORAGE_KEY);
            else await storage.setItem(PINNED_STORAGE_KEY, before);
          }
        } catch (recovery) {
          throw new AggregateError([reason, recovery], 'Clipboard pin write and rollback failed');
        }
      }
      throw reason;
    }
  };

  const persistSnapshot = (rollback?: PinIntent, onError?: (reason: unknown) => void) => {
    if (rollback) pendingPins.set(rollback.id, rollback);
    queue = queue.then(async () => {
      if (hydrateError !== null) return;
      try {
        await writeSnapshot(rollback);
      } catch (reason) {
        if (rollback && !pendingPins.has(rollback.id)) {
          setEntries(rollbackPin(currentEntries, rollback.id, rollback.pinnedAt, currentLimit));
        }
        setStorageFailure(reason);
        onError?.(reason);
      }
    });
  };

  const applyPinIntent = (
    target: HistoryEntry,
    wantPinned: boolean,
    timestamp: number,
    onError?: (reason: unknown) => void,
  ): boolean => {
    if (hydrateError !== null) {
      setStorageFailure(hydrateError);
      onError?.(hydrateError);
      return false;
    }
    const live =
      currentEntries.find((item) => item.id === target.id) ??
      currentEntries.find((item) => sameEntry(item, target));
    if (!live) return false;
    if (isPinned(live) === wantPinned) return true;
    const next = togglePin(currentEntries, live.id, timestamp, currentLimit);
    if (wantPinned && !checkPinnedBudget(next, maxPinnedBytes).ok) {
      const error = makeBudgetError();
      setStorageFailure(error);
      onError?.(error);
      return false;
    }
    setStorageFailure(null);
    setEntries(next);
    persistSnapshot(wantPinned ? { id: live.id, pinnedAt: timestamp } : undefined, onError);
    return true;
  };

  return {
    entries: () => currentEntries,
    limit: () => currentLimit,
    failure: () => storageFailure ?? watcherFailure,
    setWatcherFailure,
    applyExternalLimit(next) {
      limitChosen = true;
      setLimitValue(next);
      setEntries(trimHistory(currentEntries, next));
    },
    rememberEntry(entry) {
      const refreshedPinned = touchesPinnedEntry(currentEntries, entry);
      const next = remember(currentEntries, entry, currentLimit, undefined, maxPinnedBytes);
      setEntries(next);
      if (refreshedPinned) persistSnapshot();
    },
    setLimit(next) {
      limitChosen = true;
      setLimitValue(next);
      setEntries(trimHistory(currentEntries, next));
      const value = String(next);
      queue = queue.then(async () => {
        try {
          await storage.setItem(LIMIT_STORAGE_KEY, value);
          options.onLimitSaved?.();
        } catch (reason) {
          setStorageFailure(reason);
        }
      });
    },
    togglePin(id, onError) {
      const target = currentEntries.find((item) => item.id === id);
      if (!target) return false;
      const wantPinned = !isPinned(target);
      const timestamp = now();
      if (hydrated) return applyPinIntent(target, wantPinned, timestamp, onError);
      queue = queue.then(() => {
        applyPinIntent(target, wantPinned, timestamp, onError);
      });
      return true;
    },
    remove(id) {
      const target = currentEntries.find((item) => item.id === id);
      if (!target) return;
      setEntries(deleteEntry(currentEntries, id));
      if (hydrated) {
        if (isPinned(target)) persistSnapshot();
        return;
      }
      // After hydrate finishes, remove any disk-pinned match by id or content and persist.
      queue = queue.then(async () => {
        const match =
          currentEntries.find((item) => item.id === target.id) ??
          currentEntries.find((item) => sameEntry(item, target));
        if (match) {
          setEntries(deleteEntry(currentEntries, match.id));
        }
        if (hydrateError !== null) return;
        if (isPinned(target) || (match !== undefined && isPinned(match))) {
          try {
            await writeSnapshot();
          } catch (reason) {
            setStorageFailure(reason);
          }
        }
      });
    },
    clear() {
      // Preserve user-pinned entries; only clear transient in-memory history.
      setEntries(clearUnpinned(currentEntries));
    },
    ready: () => initialLoad,
    flush: async () => {
      await initialLoad;
      // Drain nested follow-up writes queued during pre-load mutations (e.g. pre-load togglePin).
      let settled = queue;
      while (true) {
        await settled;
        if (queue === settled) break;
        settled = queue;
      }
    },
  };
}
