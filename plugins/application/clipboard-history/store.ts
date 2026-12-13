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
  DEFAULT_PINNED_BUDGET,
  deleteEntry,
  isPinned,
  LIMITS,
  mergePinnedEntries,
  parsePinnedEntries,
  PINNED_STORAGE_KEY,
  remember,
  rollbackPin,
  serializePinnedEntries,
  togglePin,
  touchesPinnedEntry,
  trimHistory,
  type HistoryEntry,
  type Limit,
  type PinBudgetError,
  type PinnedBudget,
} from './history.ts';

const LIMIT_STORAGE_KEY = 'maka.clipboard-history.limit';

export type PinnedLoadState = 'loading' | 'ready' | 'failed';

export interface ClipboardStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export interface ClipboardStoreOptions {
  readonly storage: ClipboardStorage;
  readonly now?: () => number;
  readonly budget?: PinnedBudget;
  readonly onEntriesChange?: (entries: readonly HistoryEntry[]) => void;
  readonly onLimitChange?: (limit: Limit) => void;
  readonly onFailureChange?: (failure: unknown) => void;
  readonly onBudgetExceeded?: (reason: PinBudgetError, budget: PinnedBudget) => unknown;
  readonly onLimitSaved?: () => void;
}

export interface ClipboardStore {
  entries(): readonly HistoryEntry[];
  limit(): Limit;
  failure(): unknown;
  pinnedState(): PinnedLoadState;
  setFailure(reason: unknown): void;
  applyExternalLimit(limit: Limit): void;
  rememberEntry(entry: HistoryEntry): void;
  setLimit(limit: Limit): void;
  togglePin(id: string): boolean;
  remove(id: string): void;
  clear(): void;
  ready(): Promise<void>;
  flush(): Promise<void>;
}

function defaultBudgetError(reason: PinBudgetError, budget: PinnedBudget): Error {
  if (reason === 'count') {
    return new Error(`You can pin up to ${budget.maxEntries} clipboard items.`);
  }
  if (reason === 'entry_too_large') {
    return new Error('This clipboard item is too large to pin.');
  }
  return new Error('Pinned clipboard storage is full. Unpin an item first.');
}

/**
 * Pure state & persistence controller for clipboard history:
 * - Unpinned entries stay in memory only; pinned entries persist under `PINNED_STORAGE_KEY`.
 * - Enforces explicit pinned count/entry/total budgets and rolls back on `Storage.setItem` failure.
 * - Uses 3-state hydrate (`'loading' | 'ready' | 'failed'`) so damaged/unreadable storage is never
 *   silently overwritten by later edits.
 */
export function createClipboardStore(options: ClipboardStoreOptions): ClipboardStore {
  const { storage } = options;
  const now = options.now ?? Date.now;
  const budget = options.budget ?? DEFAULT_PINNED_BUDGET;
  const makeBudgetError = options.onBudgetExceeded ?? defaultBudgetError;

  let currentEntries: readonly HistoryEntry[] = [];
  let currentLimit: Limit = DEFAULT_LIMIT;
  let currentFailure: unknown = null;
  let limitChosen = false;
  let loadState: PinnedLoadState = 'loading';
  let dirtyBeforeLoad = false;
  const tombstonedIds = new Set<string>();
  const tombstonedEntries: HistoryEntry[] = [];
  let saving: Promise<void> = Promise.resolve();

  const setEntries = (next: readonly HistoryEntry[]) => {
    currentEntries = next;
    options.onEntriesChange?.(next);
  };
  const setLimitValue = (next: Limit) => {
    currentLimit = next;
    options.onLimitChange?.(next);
  };
  const setFailure = (reason: unknown) => {
    currentFailure = reason;
    options.onFailureChange?.(reason);
  };

  let budgetFailure: unknown = null;

  const clearBudgetFailure = () => {
    if (budgetFailure !== null && currentFailure === budgetFailure) {
      setFailure(null);
    }
    budgetFailure = null;
  };

  const persistPinned = (rollback?: { readonly id: string; readonly pinnedAt: number }) => {
    if (loadState === 'loading') {
      dirtyBeforeLoad = true;
      return;
    }
    if (loadState === 'failed') return;
    saving = saving
      .then(() => {
        if (loadState !== 'ready') return;
        return storage.setItem(PINNED_STORAGE_KEY, serializePinnedEntries(currentEntries));
      })
      .catch((reason) => {
        if (rollback) {
          setEntries(
            rollbackPin(
              currentEntries,
              rollback.id,
              rollback.pinnedAt,
              currentLimit,
              undefined,
              budget,
            ),
          );
        }
        setFailure(reason);
      });
  };

  const limitLoad = storage.getItem(LIMIT_STORAGE_KEY).then(
    (stored) => {
      const value = Number(stored);
      if (!limitChosen && LIMITS.includes(value as Limit)) {
        setLimitValue(value as Limit);
        setEntries(trimHistory(currentEntries, value as Limit, undefined, budget));
      }
    },
    (reason) => setFailure(reason),
  );

  const pinnedLoad = storage.getItem(PINNED_STORAGE_KEY).then(
    (stored) => {
      let loaded: HistoryEntry[];
      try {
        loaded = parsePinnedEntries(stored);
      } catch (reason) {
        loadState = 'failed';
        setFailure(reason);
        return;
      }
      loadState = 'ready';
      if (loaded.length > 0) {
        setEntries(
          mergePinnedEntries(
            currentEntries,
            loaded,
            currentLimit,
            { ids: tombstonedIds, entries: tombstonedEntries },
            undefined,
            budget,
          ),
        );
      }
      if (dirtyBeforeLoad) {
        dirtyBeforeLoad = false;
        persistPinned();
      }
    },
    (reason) => {
      loadState = 'failed';
      setFailure(reason);
    },
  );

  const initialLoad = Promise.all([limitLoad, pinnedLoad]).then(() => undefined);

  return {
    entries: () => currentEntries,
    limit: () => currentLimit,
    failure: () => currentFailure,
    pinnedState: () => loadState,
    setFailure,
    applyExternalLimit(next) {
      limitChosen = true;
      setLimitValue(next);
      setEntries(trimHistory(currentEntries, next, undefined, budget));
    },
    rememberEntry(entry) {
      const refreshedPinned = touchesPinnedEntry(currentEntries, entry);
      const next = remember(currentEntries, entry, currentLimit, undefined, budget);
      setEntries(next);
      if (refreshedPinned) persistPinned();
    },
    setLimit(next) {
      limitChosen = true;
      setLimitValue(next);
      setEntries(trimHistory(currentEntries, next, undefined, budget));
      const value = String(next);
      saving = saving
        .then(async () => {
          await storage.setItem(LIMIT_STORAGE_KEY, value);
          options.onLimitSaved?.();
        })
        .catch((reason) => setFailure(reason));
    },
    togglePin(id) {
      const target = currentEntries.find((item) => item.id === id);
      if (!target) return false;
      const pinning = !isPinned(target);
      const timestamp = now();
      if (pinning) {
        const candidate = currentEntries.map((item) =>
          item.id === id ? { ...item, pinnedAt: timestamp } : item,
        );
        const check = checkPinnedBudget(candidate, id, budget);
        if (!check.ok) {
          budgetFailure = makeBudgetError(check.reason, budget);
          setFailure(budgetFailure);
          return false;
        }
      } else if (loadState === 'loading') {
        tombstonedIds.add(id);
        tombstonedEntries.push(target);
      }
      clearBudgetFailure();
      const next = togglePin(currentEntries, id, timestamp, currentLimit, undefined, budget);
      setEntries(next);
      persistPinned(pinning ? { id, pinnedAt: timestamp } : undefined);
      return true;
    },
    remove(id) {
      const target = currentEntries.find((item) => item.id === id);
      if (!target) return;
      if (loadState === 'loading') {
        tombstonedIds.add(id);
        tombstonedEntries.push(target);
      }
      const next = deleteEntry(currentEntries, id);
      setEntries(next);
      if (isPinned(target)) persistPinned();
    },
    clear() {
      // Preserve user-pinned entries; only clear transient in-memory history.
      setEntries(clearUnpinned(currentEntries));
    },
    ready: () => initialLoad,
    flush: async () => {
      await initialLoad;
      await saving;
    },
  };
}
