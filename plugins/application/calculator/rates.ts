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

import type { ExchangeRatesSnapshot } from './currency.ts';

export const EXCHANGE_RATES_STORAGE_KEY = 'maka.calculator.exchange-rates.v1';
export const EXCHANGE_RATES_TTL_MS = 6 * 60 * 60 * 1000;
export const EXCHANGE_RATES_FAILURE_COOLDOWN_MS = 60 * 1000;

const ISO_DATE_PATTERN = /^\d{4}-\d{2}-\d{2}$/;
const CURRENCY_CODE_PATTERN = /^[A-Z]{3}$/;

export interface ExchangeRatesStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export type ExchangeRatesStatus = 'idle' | 'loading' | 'ready' | 'error';

export interface ExchangeRatesState {
  readonly status: ExchangeRatesStatus;
  readonly snapshot: ExchangeRatesSnapshot | null;
  readonly error: string | null;
}

export interface ExchangeRatesStoreOptions {
  readonly storage: ExchangeRatesStorage;
  readonly fetcher: () => Promise<unknown>;
  readonly now?: () => number;
  readonly ttlMs?: number;
  readonly failureCooldownMs?: number;
  readonly warn?: (message: string, detail?: unknown) => void;
}

export interface ExchangeRatesStore {
  getState(): ExchangeRatesState;
  subscribe(listener: (state: ExchangeRatesState) => void): () => void;
  ensureLoaded(): Promise<ExchangeRatesSnapshot | null>;
  retry(): Promise<ExchangeRatesSnapshot | null>;
}

/** Validates and normalizes an exchange-rates object from storage or the native host binding. */
function normalizeExchangeRatesSnapshot(raw: unknown): ExchangeRatesSnapshot | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const candidate = raw as Record<string, unknown>;
  if (candidate.base !== 'USD') return null;
  if (typeof candidate.date !== 'string' || !ISO_DATE_PATTERN.test(candidate.date)) return null;
  if (
    typeof candidate.fetchedAt !== 'number' ||
    !Number.isFinite(candidate.fetchedAt) ||
    candidate.fetchedAt < 0
  ) {
    return null;
  }
  const rawRates = candidate.rates;
  if (!rawRates || typeof rawRates !== 'object' || Array.isArray(rawRates)) return null;

  const cleanRates: Record<string, number> = Object.create(null);
  let count = 0;
  for (const [code, value] of Object.entries(rawRates as Record<string, unknown>)) {
    const normalized = code.trim().toUpperCase();
    if (!CURRENCY_CODE_PATTERN.test(normalized)) continue;
    if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) continue;
    cleanRates[normalized] = value;
    count++;
  }
  cleanRates.USD = 1;
  // Require at least one non-USD currency rate so an empty/broken snapshot is rejected.
  const nonUsdCount = Object.keys(cleanRates).length - 1;
  if (count === 0 || nonUsdCount < 1) return null;

  return {
    base: 'USD',
    date: candidate.date,
    fetchedAt: Math.trunc(candidate.fetchedAt),
    rates: cleanRates,
  };
}

/** Parses persisted JSON from storage, logging a warning and returning null when corrupted. */
export function parseStoredExchangeRates(
  raw: string | null,
  warn: (message: string, detail?: unknown) => void = (msg, detail) => console.warn(msg, detail),
): ExchangeRatesSnapshot | null {
  if (raw === null || raw.trim() === '') return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    const snapshot = normalizeExchangeRatesSnapshot(parsed);
    if (!snapshot) {
      warn('calculator: ignoring invalid cached exchange rates payload');
      return null;
    }
    return snapshot;
  } catch (error) {
    warn('calculator: ignoring corrupted cached exchange rates JSON', error);
    return null;
  }
}

function errorMessage(reason: unknown): string {
  if (reason instanceof Error && reason.message) return reason.message;
  if (typeof reason === 'string' && reason.trim() !== '') return reason;
  return 'Failed to fetch exchange rates';
}

/**
 * Lazy, deduplicated exchange-rates store backed by persistent storage with TTL and stale-while-revalidate.
 * Creating the store performs zero storage reads and zero network requests until `ensureLoaded()` is called.
 */
export function createExchangeRatesStore(options: ExchangeRatesStoreOptions): ExchangeRatesStore {
  const {
    storage,
    fetcher,
    now = () => Date.now(),
    ttlMs = EXCHANGE_RATES_TTL_MS,
    failureCooldownMs = EXCHANGE_RATES_FAILURE_COOLDOWN_MS,
    warn = (msg, detail) => console.warn(msg, detail),
  } = options;

  let state: ExchangeRatesState = { status: 'idle', snapshot: null, error: null };
  let hydrated = false;
  let hydrating: Promise<ExchangeRatesSnapshot | null> | null = null;
  let refreshing: Promise<ExchangeRatesSnapshot | null> | null = null;
  let lastFailureAt: number | null = null;
  const listeners = new Set<(next: ExchangeRatesState) => void>();

  const setState = (next: ExchangeRatesState) => {
    state = next;
    for (const listener of listeners) {
      listener(state);
    }
  };

  const isFresh = (snapshot: ExchangeRatesSnapshot): boolean => {
    const age = now() - snapshot.fetchedAt;
    return age >= 0 && age < ttlMs;
  };

  const isCoolingDown = (): boolean => {
    if (lastFailureAt === null) return false;
    const elapsed = now() - lastFailureAt;
    return elapsed >= 0 && elapsed < failureCooldownMs;
  };

  const hydrate = (): Promise<ExchangeRatesSnapshot | null> => {
    if (hydrated) return Promise.resolve(state.snapshot);
    if (hydrating) return hydrating;
    if (state.snapshot === null && state.status !== 'loading') {
      setState({ status: 'loading', snapshot: null, error: null });
    }
    let settled = false;
    let task: Promise<ExchangeRatesSnapshot | null> | null = null;
    const clearHydrating = () => {
      settled = true;
      if (task !== null && hydrating === task) {
        hydrating = null;
      }
    };
    task = (async () => {
      try {
        const raw = await storage.getItem(EXCHANGE_RATES_STORAGE_KEY);
        const cached = parseStoredExchangeRates(raw, warn);
        hydrated = true;
        clearHydrating();
        if (cached && state.snapshot === null) {
          setState({ status: 'ready', snapshot: cached, error: null });
        }
        return state.snapshot;
      } catch (error) {
        warn('calculator: failed to read cached exchange rates from storage', error);
        hydrated = true;
        clearHydrating();
        return state.snapshot;
      }
    })();
    if (!settled) {
      hydrating = task;
    }
    return task;
  };

  const refresh = (background: boolean): Promise<ExchangeRatesSnapshot | null> => {
    if (refreshing) return refreshing;
    if (!background && state.snapshot === null) {
      setState({ status: 'loading', snapshot: null, error: null });
    }
    let settled = false;
    let task: Promise<ExchangeRatesSnapshot | null> | null = null;
    const clearRefreshing = () => {
      settled = true;
      if (task !== null && refreshing === task) {
        refreshing = null;
      }
    };
    task = (async () => {
      try {
        const raw = await fetcher();
        const fresh = normalizeExchangeRatesSnapshot(raw);
        if (!fresh) {
          throw new Error('Invalid exchange rates payload returned by host');
        }
        lastFailureAt = null;
        // Clear in-flight handle before notifying listeners so synchronous retries start fresh.
        clearRefreshing();
        setState({ status: 'ready', snapshot: fresh, error: null });
        void storage
          .setItem(EXCHANGE_RATES_STORAGE_KEY, JSON.stringify(fresh))
          .catch((error) => warn('calculator: failed to persist exchange rates cache', error));
        return fresh;
      } catch (reason) {
        lastFailureAt = now();
        const message = errorMessage(reason);
        clearRefreshing();
        // Never discard a valid cached snapshot when a background refresh fails.
        if (state.snapshot !== null) {
          setState({ status: 'ready', snapshot: state.snapshot, error: message });
          return state.snapshot;
        }
        setState({ status: 'error', snapshot: null, error: message });
        return null;
      }
    })();
    if (!settled) {
      refreshing = task;
    }
    return task;
  };

  const ensureLoaded = async (): Promise<ExchangeRatesSnapshot | null> => {
    if (!hydrated) {
      await hydrate();
    }
    if (state.snapshot !== null) {
      if (isFresh(state.snapshot)) {
        return state.snapshot;
      }
      if (!isCoolingDown()) {
        // Stale-while-revalidate: keep showing cached rates immediately while refreshing silently.
        void refresh(true);
      }
      return state.snapshot;
    }
    if (isCoolingDown()) {
      if (state.status !== 'error') {
        setState({ status: 'error', snapshot: null, error: state.error });
      }
      return null;
    }
    return refresh(false);
  };

  const retry = (): Promise<ExchangeRatesSnapshot | null> => {
    lastFailureAt = null;
    return ensureLoaded();
  };

  return {
    getState: () => state,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    ensureLoaded,
    retry,
  };
}
