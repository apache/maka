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

export const HOLD_DICTATION_DELAY_MS = 400;
export const HOLD_DICTATION_MOVE_SLOP_PX = 6;
export const HOLD_DICTATION_MULTI_CLICK_WINDOW_MS = 500;
export const HOLD_DICTATION_MULTI_CLICK_RADIUS_PX = 8;
export const HOLD_DICTATION_SCROLLBAR_GUTTER_PX = 14;

export type HoldDictationPhase = 'idle' | 'pending' | 'recording' | 'transcribing';

/** Mirrors NSH's `Modifiers` payload (`GestureResponderEvent.modifiers`). */
export interface HoldDictationModifiers {
  control?: boolean;
  alt?: boolean;
  shift?: boolean;
  platform?: boolean;
  altGraph?: boolean;
}

export interface HoldDictationSelection {
  start: number;
  end: number;
}

export interface HoldDictationEligibility {
  enabled: boolean;
  readonly?: boolean;
  masked?: boolean;
  disabled?: boolean;
  composing?: boolean;
  hasActiveDictation?: boolean;
}

export interface HoldDictationPointerStart {
  pointerType: 'mouse' | 'touch' | 'pen';
  pageX: number;
  pageY: number;
  locationX?: number;
  locationY?: number;
  targetWidth?: number;
  scrollable?: boolean;
  modifiers?: HoldDictationModifiers;
  clickCount?: number;
  nowMs: number;
}

export interface HoldDictationPointerMove {
  pageX: number;
  pageY: number;
}

export interface HoldDictationTimerApi {
  setTimeout(callback: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export interface HoldDictationCallbacks {
  isEligible(): boolean;
  getSelection?: () => HoldDictationSelection | null;
  onStartRecording(anchor: { x: number; y: number }): void;
  onStopAndTranscribe(): void;
  onCancelRecording(): void;
}

export interface HoldDictationMachineOptions {
  delayMs?: number;
  moveSlopPx?: number;
  multiClickWindowMs?: number;
  multiClickRadiusPx?: number;
  scrollbarGutterPx?: number;
  timers?: HoldDictationTimerApi;
}

const activeSymbol = Symbol.for('maka.dictation.hold.active');
const activeGlobals = globalThis as Record<symbol, boolean | undefined>;

export function setHoldDictationActive(active: boolean): void {
  activeGlobals[activeSymbol] = active;
}

export function hasActiveHoldDictation(): boolean {
  return Boolean(activeGlobals[activeSymbol]);
}

export function isHoldTargetEligible(state: HoldDictationEligibility): boolean {
  return (
    state.enabled &&
    !state.readonly &&
    !state.masked &&
    !state.disabled &&
    !state.composing &&
    !state.hasActiveDictation
  );
}

export function hasDisqualifyingModifier(modifiers?: HoldDictationModifiers): boolean {
  if (!modifiers) return false;
  return Boolean(
    modifiers.control ||
      modifiers.alt ||
      modifiers.shift ||
      modifiers.platform ||
      modifiers.altGraph,
  );
}

export function hasSelectionExpanded(
  initial: HoldDictationSelection | null,
  current: HoldDictationSelection | null,
): boolean {
  if (!current || current.start === current.end) return false;
  if (!initial) return true;
  return current.start !== initial.start || current.end !== initial.end;
}

export function isInScrollbarGutter(
  scrollable: boolean | undefined,
  locationX: number | undefined,
  targetWidth: number | undefined,
  gutterPx = HOLD_DICTATION_SCROLLBAR_GUTTER_PX,
): boolean {
  if (!scrollable) return false;
  if (
    typeof locationX !== 'number' ||
    !Number.isFinite(locationX) ||
    typeof targetWidth !== 'number' ||
    !Number.isFinite(targetWidth) ||
    targetWidth <= gutterPx
  ) {
    return false;
  }
  return locationX >= targetWidth - gutterPx;
}

export function clampCapsulePosition(
  anchor: { x: number; y: number },
  viewport: { width: number; height: number },
  capsule: { width: number; height: number },
  margin = 12,
  offsetY = 18,
): { left: number; top: number } {
  const maxLeft = Math.max(margin, viewport.width - capsule.width - margin);
  const left = Math.min(Math.max(margin, anchor.x - capsule.width / 2), maxLeft);
  const above = anchor.y - capsule.height - offsetY;
  const below = anchor.y + offsetY;
  const maxTop = Math.max(margin, viewport.height - capsule.height - margin);
  const top = above >= margin ? above : Math.min(Math.max(margin, below), maxTop);
  return { left: Math.round(left), top: Math.round(top) };
}

export function createHoldDictationMachine(
  callbacks: HoldDictationCallbacks,
  options: HoldDictationMachineOptions = {},
) {
  const delayMs = options.delayMs ?? HOLD_DICTATION_DELAY_MS;
  const moveSlopPx = options.moveSlopPx ?? HOLD_DICTATION_MOVE_SLOP_PX;
  const multiClickWindowMs = options.multiClickWindowMs ?? HOLD_DICTATION_MULTI_CLICK_WINDOW_MS;
  const multiClickRadiusPx = options.multiClickRadiusPx ?? HOLD_DICTATION_MULTI_CLICK_RADIUS_PX;
  const scrollbarGutterPx = options.scrollbarGutterPx ?? HOLD_DICTATION_SCROLLBAR_GUTTER_PX;
  const timers: HoldDictationTimerApi = options.timers ?? {
    setTimeout: (cb, ms) => globalThis.setTimeout(cb, ms),
    clearTimeout: (handle) => globalThis.clearTimeout(handle as ReturnType<typeof setTimeout>),
  };

  let phase: HoldDictationPhase = 'idle';
  let timer: unknown | null = null;
  let startPoint: { x: number; y: number } | null = null;
  let initialSelection: HoldDictationSelection | null = null;
  let lastClick: { x: number; y: number; atMs: number } | null = null;

  const clearPendingTimer = () => {
    if (timer !== null) {
      timers.clearTimeout(timer);
      timer = null;
    }
  };

  const resetToIdle = () => {
    clearPendingTimer();
    startPoint = null;
    initialSelection = null;
    phase = 'idle';
  };

  return {
    phase: (): HoldDictationPhase => phase,

    pointerDown(event: HoldDictationPointerStart): boolean {
      const prev = lastClick;
      const isRapidRepeat =
        prev !== null &&
        event.nowMs - prev.atMs <= multiClickWindowMs &&
        Math.hypot(event.pageX - prev.x, event.pageY - prev.y) <= multiClickRadiusPx;
      lastClick = { x: event.pageX, y: event.pageY, atMs: event.nowMs };

      if (phase !== 'idle') return false;
      if (event.pointerType !== 'mouse') return false;
      if (hasDisqualifyingModifier(event.modifiers)) return false;
      if (event.clickCount !== undefined && event.clickCount !== 1) return false;
      if (isRapidRepeat) return false;
      if (
        isInScrollbarGutter(event.scrollable, event.locationX, event.targetWidth, scrollbarGutterPx)
      ) {
        return false;
      }
      if (!callbacks.isEligible()) return false;

      startPoint = { x: event.pageX, y: event.pageY };
      initialSelection = callbacks.getSelection?.() ?? null;
      phase = 'pending';
      timer = timers.setTimeout(() => {
        timer = null;
        if (phase !== 'pending') return;
        const anchor = startPoint;
        const currentSelection = callbacks.getSelection?.() ?? null;
        if (
          !anchor ||
          !callbacks.isEligible() ||
          hasSelectionExpanded(initialSelection, currentSelection)
        ) {
          resetToIdle();
          return;
        }
        phase = 'recording';
        callbacks.onStartRecording(anchor);
      }, delayMs);
      return true;
    },

    pointerMove(event: HoldDictationPointerMove): boolean {
      if (phase !== 'pending' || !startPoint) return false;
      const distance = Math.hypot(event.pageX - startPoint.x, event.pageY - startPoint.y);
      if (distance > moveSlopPx) {
        resetToIdle();
        return true;
      }
      return false;
    },

    pointerUp(): boolean {
      if (phase === 'pending') {
        resetToIdle();
        return false;
      }
      if (phase === 'recording') {
        clearPendingTimer();
        startPoint = null;
        initialSelection = null;
        phase = 'transcribing';
        callbacks.onStopAndTranscribe();
        return true;
      }
      return false;
    },

    pointerCancel(): boolean {
      if (phase === 'pending') {
        resetToIdle();
        return true;
      }
      if (phase === 'recording') {
        resetToIdle();
        callbacks.onCancelRecording();
        return true;
      }
      return false;
    },

    keyDown(key: string): boolean {
      if (phase === 'pending') {
        resetToIdle();
        return true;
      }
      if (phase === 'recording' && key.toLowerCase() === 'escape') {
        resetToIdle();
        callbacks.onCancelRecording();
        return true;
      }
      return false;
    },

    blur(): boolean {
      if (phase === 'pending') {
        resetToIdle();
        return true;
      }
      if (phase === 'recording') {
        resetToIdle();
        callbacks.onCancelRecording();
        return true;
      }
      return false;
    },

    cancel(): boolean {
      if (phase === 'pending') {
        resetToIdle();
        return true;
      }
      if (phase === 'recording' || phase === 'transcribing') {
        resetToIdle();
        callbacks.onCancelRecording();
        return true;
      }
      return false;
    },

    finishTranscription(): void {
      if (phase === 'transcribing') {
        resetToIdle();
      }
    },
  };
}
