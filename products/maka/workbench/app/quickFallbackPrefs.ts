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

import { cleanup, signal, Storage } from 'nsh';
import {
  DEFAULT_FALLBACK_PREFS,
  FALLBACK_PREFS_STORAGE_KEY,
  FALLBACK_PREFS_VERSION,
  parseFallbackPrefs,
  reorderVisibleFallbackKeys,
  resetFallbackOrder,
  resetFallbackPrefs,
  serializeFallbackPrefs,
  toggleFallbackDisabled,
  type FallbackMoveDirection,
  type FallbackPrefs,
} from './quick-fallbacks';

interface FallbackPrefsBridge {
  prefs: FallbackPrefs;
  hydrated: boolean;
  mutated: boolean;
  loading: Promise<void> | null;
  saving: Promise<void>;
  failure: unknown;
  listeners: Set<() => void>;
}

// Settings and QuickLauncher may execute in separate split:false UI bundles
// inside the same JS runtime; share state and change notifications via a global
// symbol so edits apply immediately without restarting.
const BRIDGE_KEY = Symbol.for('maka.quickLauncher.fallbackPrefs');
const globals = globalThis as Record<symbol, FallbackPrefsBridge | undefined>;

function bridge(): FallbackPrefsBridge {
  return (
    globals[BRIDGE_KEY] ??
    (globals[BRIDGE_KEY] = {
      prefs: DEFAULT_FALLBACK_PREFS,
      hydrated: false,
      mutated: false,
      loading: null,
      saving: Promise.resolve(),
      failure: null,
      listeners: new Set(),
    })
  );
}

function emit(state: FallbackPrefsBridge): void {
  for (const listener of [...state.listeners]) {
    try {
      listener();
    } catch {
      // Isolate listener errors across bundle boundaries.
    }
  }
}

export function hydrateFallbackPrefs(): Promise<void> {
  const state = bridge();
  if (state.hydrated) return Promise.resolve();
  if (state.loading) return state.loading;
  state.loading = Storage.getItem(FALLBACK_PREFS_STORAGE_KEY)
    .then((raw) => {
      state.hydrated = true;
      state.loading = null;
      if (state.mutated) return;
      const next = parseFallbackPrefs(raw);
      const changed = next !== state.prefs || state.failure !== null;
      state.prefs = next;
      state.failure = null;
      if (changed) emit(state);
    })
    .catch((reason) => {
      state.hydrated = true;
      state.loading = null;
      state.failure = reason;
      emit(state);
    });
  return state.loading;
}

function commitFallbackPrefs(next: FallbackPrefs): void {
  const state = bridge();
  state.mutated = true;
  state.hydrated = true;
  state.prefs = next;
  state.failure = null;
  emit(state);
  const serialized = serializeFallbackPrefs(next);
  state.saving = state.saving
    .then(() => Storage.setItem(FALLBACK_PREFS_STORAGE_KEY, serialized))
    .then(
      () => {
        if (state.failure !== null) {
          state.failure = null;
          emit(state);
        }
      },
      (reason) => {
        state.failure = reason;
        emit(state);
      },
    );
}

export interface FallbackPrefsHandle {
  prefs(): FallbackPrefs;
  failure(): unknown;
  toggle(key: string): void;
  setEnabled(key: string, enabled: boolean): void;
  move(
    visibleKeys: readonly string[],
    defaultKeys: readonly string[],
    key: string,
    direction: FallbackMoveDirection,
  ): void;
  resetOrder(): void;
  resetAll(): void;
}

export function useFallbackPrefs(): FallbackPrefsHandle {
  const state = bridge();
  const current = signal<FallbackPrefs>(state.prefs);
  const failure = signal<unknown>(state.failure);
  const sync = () => {
    current.set(state.prefs);
    failure.set(state.failure);
  };
  state.listeners.add(sync);
  cleanup(() => {
    state.listeners.delete(sync);
  });
  void hydrateFallbackPrefs();
  return {
    prefs: current,
    failure,
    toggle(key) {
      const base = state.prefs;
      commitFallbackPrefs({
        version: FALLBACK_PREFS_VERSION,
        order: base.order,
        disabled: toggleFallbackDisabled(base.disabled, key),
      });
    },
    setEnabled(key, enabled) {
      const base = state.prefs;
      commitFallbackPrefs({
        version: FALLBACK_PREFS_VERSION,
        order: base.order,
        disabled: toggleFallbackDisabled(base.disabled, key, enabled),
      });
    },
    move(visibleKeys, defaultKeys, key, direction) {
      const base = state.prefs;
      const nextOrder = reorderVisibleFallbackKeys(
        base.order,
        visibleKeys,
        defaultKeys,
        key,
        direction,
      );
      commitFallbackPrefs({
        version: FALLBACK_PREFS_VERSION,
        order: nextOrder,
        disabled: base.disabled,
      });
    },
    resetOrder() {
      commitFallbackPrefs(resetFallbackOrder(state.prefs));
    },
    resetAll() {
      commitFallbackPrefs(resetFallbackPrefs());
    },
  };
}
