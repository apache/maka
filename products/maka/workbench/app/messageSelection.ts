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
  /** Live non-blank selection in this message, preserving original whitespace. */
  current(): string | null;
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
  bindPress(run: (passage: string | null) => void): SelectionPressHandlers;
};

type FloatingTarget = { text: string; pageBounds: Bounds };

export function createMessageSelection(
  registerCleanup: (fn: () => void) => void = cleanup,
): MessageSelection {
  const live = signal<{
    source: string;
    text: string;
    pageBounds?: Bounds;
    dragging: boolean;
  } | null>(null);
  const menuPassage = signal<string | null>(null);
  const menuOpen = signal(false);
  const floatingDismissed = signal(false);
  // Keep a floating toolbar target mounted across the mouse-down turn where
  // native selection clears before the toolbar button receives onPressDown/onPress.
  const justClearedFloating = signal<FloatingTarget | null>(null);
  const pressHeldFloating = signal<FloatingTarget | null>(null);
  let menuOpenCount = 0;
  const areas = new Map<string, ViewRef>();
  // A button mouse-down clears text selection immediately before firing
  // `onPressDown` in the same event turn. Hold that just-cleared text only
  // until the end of the turn so a real click-away clears immediately.
  let justCleared: string | null = null;
  let clearTimer: ReturnType<typeof setTimeout> | null = null;
  const dropJustCleared = () => {
    justCleared = null;
    justClearedFloating.set(null);
    if (clearTimer !== null) {
      clearTimeout(clearTimer);
      clearTimer = null;
    }
  };
  registerCleanup(() => {
    dropJustCleared();
    pressHeldFloating.set(null);
    menuOpenCount = 0;
    areas.clear();
  });

  const activeFloating = (): FloatingTarget | null => {
    if (menuOpen() || floatingDismissed()) return null;
    const current = live();
    if (current && !current.dragging && current.pageBounds) {
      return { text: current.text, pageBounds: current.pageBounds };
    }
    return pressHeldFloating() ?? justClearedFloating();
  };

  const captureForPress = () => {
    const value =
      menuPassage() ??
      live()?.text ??
      pressHeldFloating()?.text ??
      justClearedFloating()?.text ??
      justCleared;
    dropJustCleared();
    return value;
  };

  return {
    current: () => menuPassage() ?? live()?.text ?? null,
    floating: activeFloating,
    set(text: string, source: string, meta?: SelectionMeta) {
      if (text.trim()) {
        dropJustCleared();
        pressHeldFloating.set(null);
        floatingDismissed.set(false);
        live.set({
          source,
          text,
          pageBounds: meta?.pageBounds,
          dragging: meta?.dragging ?? false,
        });
        return;
      }
      const current = live();
      if (current !== null && current.source === source) {
        const prevFloating =
          !menuOpen() && !floatingDismissed() && !current.dragging && current.pageBounds
            ? { text: current.text, pageBounds: current.pageBounds }
            : null;
        live.set(null);
        justCleared = current.text;
        justClearedFloating.set(prevFloating);
        if (clearTimer !== null) clearTimeout(clearTimer);
        clearTimer = setTimeout(() => {
          clearTimer = null;
          justCleared = null;
          justClearedFloating.set(null);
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
        menuOpen.set(true);
        pressHeldFloating.set(null);
        menuPassage.set(live()?.text ?? justCleared);
        dropJustCleared();
        return;
      }
      menuOpenCount = Math.max(0, menuOpenCount - 1);
      if (menuOpenCount === 0) {
        menuOpen.set(false);
        menuPassage.set(null);
      }
    },
    dismissFloating() {
      floatingDismissed.set(true);
      justClearedFloating.set(null);
      pressHeldFloating.set(null);
    },
    clear() {
      const source = live()?.source;
      dropJustCleared();
      pressHeldFloating.set(null);
      floatingDismissed.set(false);
      menuPassage.set(null);
      live.set(null);
      if (source) areas.get(source)?.clearSelection?.();
    },
    bindPress(run) {
      let captured: string | null | undefined;
      let releaseTimer: ReturnType<typeof setTimeout> | null = null;
      const reset = () => {
        captured = undefined;
        pressHeldFloating.set(null);
        if (releaseTimer !== null) {
          clearTimeout(releaseTimer);
          releaseTimer = null;
        }
      };
      registerCleanup(reset);
      return {
        onPressDown() {
          if (releaseTimer !== null) {
            clearTimeout(releaseTimer);
            releaseTimer = null;
          }
          const held = activeFloating();
          if (held) pressHeldFloating.set(held);
          captured = captureForPress();
        },
        onPressUp() {
          if (releaseTimer !== null) clearTimeout(releaseTimer);
          releaseTimer = setTimeout(() => {
            releaseTimer = null;
            captured = undefined;
            pressHeldFloating.set(null);
          }, 0);
        },
        onPress() {
          const selected = captured !== undefined ? captured : captureForPress();
          reset();
          run(selected);
        },
      };
    },
  };
}
