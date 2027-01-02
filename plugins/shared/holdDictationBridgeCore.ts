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

export const HOLD_DICTATION_WINDOW_CONTEXT_KEY = Symbol.for(
  'maka.workbench.holdDictationWindowContext',
);

export const HOLD_DICTATION_BRIDGE_KEY = Symbol.for('maka.workbench.holdDictationBridge');

export interface HoldDictationBridgeRegistry<Bridge> {
  registerHost(bridge: Bridge): () => void;
  registerFallback(bridge: Bridge): boolean;
  current(): Bridge | null;
  subscribe(listener: () => void): () => void;
}

/**
 * Resolves a single isolate-shared window context keyed by the runtime's `context` factory.
 * Separate bundles inside the same NSH isolate share the same `context` function and therefore
 * see the exact same `holdDictationWindowContext` (for example, `quick-launcher`), while
 * distinct test/HMR runtimes with separate `context` factories stay isolated.
 */
export function resolveSharedHoldDictationWindowContext<Factory extends object, WindowContext>(
  globals: Record<symbol, unknown>,
  contextFactory: Factory,
  create: () => WindowContext,
): WindowContext {
  let map = globals[HOLD_DICTATION_WINDOW_CONTEXT_KEY] as
    | WeakMap<Factory, WindowContext>
    | undefined;
  if (!(map instanceof WeakMap)) {
    map = new WeakMap<Factory, WindowContext>();
    globals[HOLD_DICTATION_WINDOW_CONTEXT_KEY] = map;
  }
  const existing = map.get(contextFactory);
  if (existing !== undefined) return existing;
  const created = create();
  map.set(contextFactory, created);
  return created;
}

/**
 * Isolate-shared registry coordinating hold-dictation bridges across bundles.
 * Host-root registrations take strict precedence over fallback registrations so loading a
 * secondary plugin bundle (such as Settings) can never overwrite the active host bridge.
 */
export function resolveHoldDictationBridgeRegistry<Factory extends object, Bridge>(
  globals: Record<symbol, unknown>,
  contextFactory: Factory,
): HoldDictationBridgeRegistry<Bridge> {
  let map = globals[HOLD_DICTATION_BRIDGE_KEY] as
    | WeakMap<Factory, HoldDictationBridgeRegistry<Bridge>>
    | undefined;
  if (!(map instanceof WeakMap)) {
    map = new WeakMap<Factory, HoldDictationBridgeRegistry<Bridge>>();
    globals[HOLD_DICTATION_BRIDGE_KEY] = map;
  }
  const existing = map.get(contextFactory);
  if (existing !== undefined) return existing;

  const hostStack: Array<{ readonly token: symbol; readonly bridge: Bridge }> = [];
  let fallback: Bridge | null = null;
  const listeners = new Set<() => void>();
  const notify = () => {
    for (const listener of [...listeners]) listener();
  };

  const registry: HoldDictationBridgeRegistry<Bridge> = {
    registerHost(bridge: Bridge) {
      const token = Symbol('hold-dictation-host');
      hostStack.push({ token, bridge });
      notify();
      let disposed = false;
      return () => {
        if (disposed) return;
        disposed = true;
        const idx = hostStack.findIndex((entry) => entry.token === token);
        if (idx >= 0) {
          hostStack.splice(idx, 1);
          notify();
        }
      };
    },
    registerFallback(bridge: Bridge) {
      if (fallback !== null) return false;
      fallback = bridge;
      if (hostStack.length === 0) notify();
      return true;
    },
    current() {
      const activeHost = hostStack[hostStack.length - 1];
      return activeHost ? activeHost.bridge : fallback;
    },
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };

  map.set(contextFactory, registry);
  return registry;
}
