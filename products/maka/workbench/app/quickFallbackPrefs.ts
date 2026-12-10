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
  createFallbackPrefsBridgeState,
  createFallbackPrefsController,
  type FallbackMoveDirection,
  type FallbackPrefs,
  type FallbackPrefsBridgeState,
  type FallbackPrefsController,
} from './quick-fallbacks';

// Settings and QuickLauncher may execute in separate split:false UI bundles
// inside the same JS runtime; share state and change notifications via a global
// symbol so edits apply immediately without restarting.
const BRIDGE_KEY = Symbol.for('maka.quickLauncher.fallbackPrefs');
const globals = globalThis as Record<symbol, FallbackPrefsBridgeState | undefined>;

function sharedState(): FallbackPrefsBridgeState {
  return (globals[BRIDGE_KEY] ??= createFallbackPrefsBridgeState());
}

function controller(): FallbackPrefsController {
  return createFallbackPrefsController(Storage, sharedState());
}

export function hydrateFallbackPrefs(): Promise<void> {
  return controller().hydrate();
}

export interface FallbackPrefsHandle {
  prefs(): FallbackPrefs;
  failure(): unknown;
  toggle(key: string): void;
  setEnabled(key: string, enabled: boolean): void;
  move(defaultKeys: readonly string[], key: string, direction: FallbackMoveDirection): void;
  resetOrder(): void;
  resetAll(): void;
}

export function useFallbackPrefs(): FallbackPrefsHandle {
  const ctrl = controller();
  const current = signal<FallbackPrefs>(ctrl.state.prefs);
  const failure = signal<unknown>(ctrl.state.failure);
  const unsubscribe = ctrl.subscribe(() => {
    current.set(ctrl.state.prefs);
    failure.set(ctrl.state.failure);
  });
  cleanup(unsubscribe);
  void ctrl.hydrate();
  return {
    prefs: current,
    failure,
    toggle: ctrl.toggle,
    setEnabled: ctrl.setEnabled,
    move: ctrl.move,
    resetOrder: ctrl.resetOrder,
    resetAll: ctrl.resetAll,
  };
}
