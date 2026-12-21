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

import { cleanup, signal, type Bounds, type ViewRef } from 'nsh';

export type SelectionPressHandlers = {
  onPressDown(): void;
  onPressUp(): void;
  onPress(): void;
};

export type SelectionMeta = {
  pageBounds?: Bounds;
  dragging?: boolean;
};

/** Explicit selection state owned by a single rendered message row. */
export type MessageSelection = {
  /** Live non-empty selection in this message, preserving original whitespace. */
  current(): string | null;
  /** Current non-stale selection page bounds (including menu-held selections), if any. */
  currentPageBounds(): Bounds | undefined;
  /** Settled desktop selection with page bounds for anchoring a floating action bar. */
  floating(): { text: string; pageBounds: Bounds } | null;
  /** Record a selection update from one body source inside this message. */
  set(text: string, source: string, meta?: SelectionMeta): void;
  /** Register the selectable view so `clear()` drops its native highlight. */
  bindArea(source: string, ref: ViewRef | undefined): void;
  /** Capture the live passage, or one cleared by the same mouse-down turn. */
  captureForPress(): string | null;
  /** Keep the open-time selection steady while a context menu is open. */
  holdForMenu(open: boolean): void;
  /** Hide the floating action bar (e.g. when the transcript scrolls so pageBounds stales). */
  dismissFloating(): void;
  /** Discard any active or pending selection once a command consumes it. */
  clear(): void;
  /** Bind a button so mouse-down captures the passage and keeps the toolbar mounted until release. */
  bindPress(run: (passage: string | null, pageBounds?: Bounds) => void): SelectionPressHandlers;
};

type FloatingTarget = { text: string; pageBounds: Bounds };
type FloatingPhase = 'live' | 'justCleared' | 'pressHeld';

export function createMessageSelection(
  registerCleanup: (fn: () => void) => void = cleanup,
): MessageSelection {
  const live = signal<{
    source: string;
    text: string;
    pageBounds?: Bounds;
    dragging: boolean;
  } | null>(null);
  const menuHold = signal<{ text: string; pageBounds?: Bounds } | null>(null);
  // Single signal for floating toolbar visibility so live -> justCleared -> pressHeld
  // handovers never emit an intermediate null that would unmount the pressed button.
  const floatingTarget = signal<FloatingTarget | null>(null);
  let floatingPhase: FloatingPhase | null = null;
  let floatingDismissed = false;
  let menuOpenCount = 0;
  let pressOwner: symbol | null = null;
  const areas = new Map<string, ViewRef>();
  // A button mouse-down clears text selection immediately before firing
  // `onPressDown` in the same event turn. Hold that just-cleared selection only
  // until the end of the turn so a real click-away clears immediately.
  let justCleared: { text: string; pageBounds?: Bounds } | null = null;
  let clearTimer: ReturnType<typeof setTimeout> | null = null;

  const cancelClearTimer = () => {
    if (clearTimer !== null) {
      clearTimeout(clearTimer);
      clearTimer = null;
    }
  };
  const dropJustCleared = () => {
    justCleared = null;
    cancelClearTimer();
    if (floatingPhase === 'justCleared') {
      floatingPhase = null;
      floatingTarget.set(null);
    }
  };
  const syncFloatingFromLive = () => {
    const current = live();
    if (
      menuOpenCount === 0 &&
      !floatingDismissed &&
      current &&
      current.text.trim() &&
      !current.dragging &&
      current.pageBounds
    ) {
      floatingPhase = 'live';
      floatingTarget.set({ text: current.text, pageBounds: current.pageBounds });
      return;
    }
    floatingPhase = null;
    floatingTarget.set(null);
  };

  registerCleanup(() => {
    justCleared = null;
    cancelClearTimer();
    floatingPhase = null;
    floatingTarget.set(null);
    pressOwner = null;
    menuOpenCount = 0;
    areas.clear();
  });

  const currentPageBounds = () => menuHold()?.pageBounds ?? live()?.pageBounds;

  const captureBoundsForPress = () =>
    menuHold()?.pageBounds ??
    live()?.pageBounds ??
    floatingTarget()?.pageBounds ??
    justCleared?.pageBounds;

  const captureForPress = () => {
    const value =
      menuHold()?.text ?? live()?.text ?? floatingTarget()?.text ?? justCleared?.text ?? null;
    dropJustCleared();
    return value;
  };

  return {
    current: () => menuHold()?.text ?? live()?.text ?? null,
    currentPageBounds,
    floating: () => floatingTarget(),
    set(text: string, source: string, meta?: SelectionMeta) {
      if (text.length > 0) {
        justCleared = null;
        cancelClearTimer();
        pressOwner = null;
        floatingDismissed = false;
        const next = {
          source,
          text,
          pageBounds: meta?.pageBounds,
          dragging: meta?.dragging ?? false,
        };
        live.set(next);
        syncFloatingFromLive();
        return;
      }
      const current = live();
      if (current !== null && current.source === source) {
        live.set(null);
        justCleared = { text: current.text, pageBounds: current.pageBounds };
        // Keep floatingTarget untouched when transitioning from live to justCleared
        // so the toolbar overlay and its pressed button stay mounted atomically.
        if (floatingPhase === 'live') floatingPhase = 'justCleared';
        cancelClearTimer();
        clearTimer = setTimeout(() => {
          clearTimer = null;
          justCleared = null;
          if (floatingPhase === 'justCleared') {
            floatingPhase = null;
            floatingTarget.set(null);
          }
        }, 0);
      }
    },
    bindArea(source: string, ref: ViewRef | undefined) {
      if (ref) areas.set(source, ref);
      else areas.delete(source);
    },
    captureForPress,
    holdForMenu(open: boolean) {
      if (open) {
        menuOpenCount += 1;
        const current = live();
        menuHold.set(
          current
            ? { text: current.text, pageBounds: current.pageBounds }
            : justCleared
              ? { text: justCleared.text, pageBounds: justCleared.pageBounds }
              : null,
        );
        justCleared = null;
        cancelClearTimer();
        pressOwner = null;
        floatingPhase = null;
        floatingTarget.set(null);
        return;
      }
      menuOpenCount = Math.max(0, menuOpenCount - 1);
      if (menuOpenCount === 0) {
        menuHold.set(null);
        if (floatingPhase === null) syncFloatingFromLive();
      }
    },
    dismissFloating() {
      floatingDismissed = true;
      pressOwner = null;
      floatingPhase = null;
      floatingTarget.set(null);
      const current = live();
      if (current?.pageBounds !== undefined) {
        live.set({ ...current, pageBounds: undefined });
      }
      if (justCleared?.pageBounds !== undefined) {
        justCleared = { text: justCleared.text };
      }
      const held = menuHold();
      if (held?.pageBounds !== undefined) {
        menuHold.set({ text: held.text });
      }
    },
    clear() {
      const source = live()?.source;
      justCleared = null;
      cancelClearTimer();
      pressOwner = null;
      floatingDismissed = false;
      floatingPhase = null;
      floatingTarget.set(null);
      menuHold.set(null);
      live.set(null);
      if (source) areas.get(source)?.clearSelection?.();
    },
    bindPress(run) {
      const token = Symbol('press');
      let captured: string | null | undefined;
      let capturedBounds: Bounds | undefined;
      let releaseTimer: ReturnType<typeof setTimeout> | null = null;
      const reset = () => {
        captured = undefined;
        capturedBounds = undefined;
        if (releaseTimer !== null) {
          clearTimeout(releaseTimer);
          releaseTimer = null;
        }
        if (pressOwner === token) {
          pressOwner = null;
          if (floatingPhase === 'pressHeld') syncFloatingFromLive();
        }
      };
      registerCleanup(reset);
      return {
        onPressDown() {
          if (releaseTimer !== null) {
            clearTimeout(releaseTimer);
            releaseTimer = null;
          }
          if (floatingTarget() !== null) {
            floatingPhase = 'pressHeld';
            pressOwner = token;
          }
          capturedBounds = captureBoundsForPress();
          captured = captureForPress();
        },
        onPressUp() {
          if (releaseTimer !== null) clearTimeout(releaseTimer);
          releaseTimer = setTimeout(() => {
            releaseTimer = null;
            captured = undefined;
            capturedBounds = undefined;
            if (pressOwner === token) {
              pressOwner = null;
              if (floatingPhase === 'pressHeld') syncFloatingFromLive();
            }
          }, 0);
        },
        onPress() {
          const bounds = captured !== undefined ? capturedBounds : captureBoundsForPress();
          const selected = captured !== undefined ? captured : captureForPress();
          reset();
          run(selected, bounds);
        },
      };
    },
  };
}
