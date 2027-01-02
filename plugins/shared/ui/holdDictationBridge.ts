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
  cleanup,
  context,
  effect,
  signal,
  untracked,
  type Context,
  type GestureResponderEvent,
  type KeyEvent,
} from 'nsh';
import {
  resolveHoldDictationBridgeRegistry,
  resolveSharedHoldDictationWindowContext,
} from '../holdDictationBridgeCore.ts';

export interface HoldDictationTargetSelection {
  start: number;
  end: number;
}

export interface HoldDictationTargetLike {
  readonly?: () => boolean;
  masked?: () => boolean;
  disabled?: () => boolean;
  composing?: () => boolean;
  scrollable?: () => boolean;
  selection?: () => HoldDictationTargetSelection | null;
  captureSnapshot(): unknown;
  insertText(text: string, snapshot: unknown): boolean | Promise<boolean>;
}

export interface HoldDictationBinding {
  onLayout(event: { bounds: { size: { width: number } } }): void;
  onTouchStartCapture(event: GestureResponderEvent): void;
  onTouchMoveCapture(event: GestureResponderEvent): void;
  onTouchEndCapture(): void;
  onTouchCancelCapture(): void;
  shortcut(): string | null;
  onKeyDown(event: KeyEvent): void;
  onKeyUp(event: KeyEvent): void;
  onBlur(): void;
  onKeyPress(key: string): void;
}

export interface HoldDictationBridge {
  isHoldDictationListeningEnabled(): boolean;
  bindHoldDictationTarget(
    target: HoldDictationTargetLike,
    enabled?: () => boolean,
  ): HoldDictationBinding;
}

function getGlobals(): Record<symbol, unknown> {
  return globalThis as unknown as Record<symbol, unknown>;
}

/**
 * Isolate-shared NSH Context identifying the active window for hold-to-dictate targeting
 * (e.g. `'main'` vs `'quick-launcher'`). Shared across independently bundled plugins via
 * `Symbol.for('maka.workbench.holdDictationWindowContext')`.
 */
export const holdDictationWindowContext: Context<string> = resolveSharedHoldDictationWindowContext(
  getGlobals(),
  context,
  () => context<string>('main'),
);

function getRegistry() {
  return resolveHoldDictationBridgeRegistry<typeof context, HoldDictationBridge>(
    getGlobals(),
    context,
  );
}

/**
 * Registers the authoritative host-root hold-dictation bridge. Returns an idempotent disposer.
 * Host registrations take strict precedence over fallback registrations from secondary bundles.
 */
export function registerHostHoldDictationBridge(bridge: HoldDictationBridge): () => void {
  return getRegistry().registerHost(bridge);
}

/**
 * Registers a fallback bridge only when no fallback has been installed yet (for standalone
 * fixtures that do not mount the main Workbench Bootstrap). Never overwrites an active host bridge.
 */
export function registerFallbackHoldDictationBridge(bridge: HoldDictationBridge): boolean {
  return getRegistry().registerFallback(bridge);
}

export function isHoldDictationListeningEnabled(): boolean {
  const bridge = getRegistry().current();
  return bridge ? bridge.isHoldDictationListeningEnabled() : false;
}

export function bindHoldDictationTarget(
  target: HoldDictationTargetLike,
  enabled?: () => boolean,
): HoldDictationBinding {
  const registry = getRegistry();
  const revision = signal(0);
  cleanup(
    registry.subscribe(() => {
      revision.set(untracked(revision) + 1);
    }),
  );

  let lastLayout: { bounds: { size: { width: number } } } | null = null;
  let activeBinding: HoldDictationBinding | null = null;

  effect(() => {
    revision();
    const bridge = registry.current();
    activeBinding = bridge ? bridge.bindHoldDictationTarget(target, enabled) : null;
    if (activeBinding && lastLayout) {
      activeBinding.onLayout(lastLayout);
    }
  });

  return {
    onLayout(event) {
      lastLayout = event;
      activeBinding?.onLayout(event);
    },
    onTouchStartCapture(event) {
      activeBinding?.onTouchStartCapture(event);
    },
    onTouchMoveCapture(event) {
      activeBinding?.onTouchMoveCapture(event);
    },
    onTouchEndCapture() {
      activeBinding?.onTouchEndCapture();
    },
    onTouchCancelCapture() {
      activeBinding?.onTouchCancelCapture();
    },
    shortcut() {
      revision();
      return activeBinding ? activeBinding.shortcut() : null;
    },
    onKeyDown(event) {
      activeBinding?.onKeyDown(event);
    },
    onKeyUp(event) {
      activeBinding?.onKeyUp(event);
    },
    onBlur() {
      activeBinding?.onBlur();
    },
    onKeyPress(key) {
      activeBinding?.onKeyPress(key);
    },
  };
}
