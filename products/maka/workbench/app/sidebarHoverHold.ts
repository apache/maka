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

import { cleanup, context, effect, platform } from 'nsh';
import { ownTitleBar } from './chrome';
import { supportsSidebarHoverPeek } from './sidebarHoverCore';

export type SidebarHoverAcquireHold = (onCleanup: (release: () => void) => void) => void;
type SidebarHoverHoldContext = ReturnType<typeof context<SidebarHoverAcquireHold | null>>;
const SIDEBAR_HOVER_HOLD_CONTEXTS_KEY = Symbol.for('maka.workbench.sidebarHoverHoldContexts');
type GlobalWithSidebarHoverHoldContexts = typeof globalThis & {
  [SIDEBAR_HOVER_HOLD_CONTEXTS_KEY]?: WeakMap<typeof context, SidebarHoverHoldContext>;
};

// Plugin views can bundle their own copy of this module in the same NSH runtime, while separate
// app instances/HMR create distinct `context` functions; keying by `context` shares one provider
// across bundles without reusing a disposed instance's reactive graph.
export const sidebarHoverHoldContext = (): SidebarHoverHoldContext => {
  const host = globalThis as GlobalWithSidebarHoverHoldContexts;
  const contexts = (host[SIDEBAR_HOVER_HOLD_CONTEXTS_KEY] ??= new WeakMap());
  let current = contexts.get(context);
  if (!current) {
    current = context<SidebarHoverAcquireHold | null>(null);
    contexts.set(context, current);
  }
  return current;
};

export const sidebarHoverSupported = supportsSidebarHoverPeek(platform.idiom, ownTitleBar);

/** Converts a `SidebarHoverAcquireHold` callback into an idempotent imperative disposer. */
export function createSidebarHoverHoldDisposer(
  acquire: SidebarHoverAcquireHold | null | undefined,
): () => void {
  if (!sidebarHoverSupported || !acquire) return () => {};
  let released = false;
  let releaseImpl: (() => void) | null = null;
  acquire((fn) => {
    releaseImpl = fn;
  });
  return () => {
    if (released) return;
    released = true;
    releaseImpl?.();
  };
}

/** Acquires a hover-peek sidebar hold imperatively and returns an idempotent disposer. */
export function acquireSidebarHoverHold(): () => void {
  return createSidebarHoverHoldDisposer(sidebarHoverHoldContext()());
}

/** Keeps the floating sidebar open while `active`: e.g. a drag or native folder picker it started. */
export function holdSidebarHover(active: () => boolean) {
  if (!sidebarHoverSupported) return;
  const acquire = sidebarHoverHoldContext()();
  if (!acquire) return;
  effect(() => {
    if (!active()) return;
    acquire(cleanup);
  });
}
