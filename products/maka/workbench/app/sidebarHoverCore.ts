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
export const SIDEBAR_HOVER_CLOSE_DELAY_MS = 180;

/** Hover-peek runs only on native desktops that own their title bar (inline or top chrome bar);
 * Desktop Web, touch idioms and terminals have no dedicated pin toggle clear of the floating panel. */
export function supportsSidebarHoverPeek(idiom: string, ownTitleBar: boolean): boolean {
  return idiom === 'desktop' && ownTitleBar;
}

export interface SidebarHoverCore {
  /** The pointer entered or left the sidebar toggle trigger. */
  hover(entered: boolean): void;
  /** The pointer entered or left the floating sidebar overlay itself. */
  hoverOverlay(entered: boolean): void;
  /** The hovered toggle unmounted (NSH skips `onMouseLeave` on removed nodes). */
  triggerUnmounted(): void;
  /** The pointer moved or left over the workbench; clears `waitForExit` once off the toggle. */
  notePointerOutside(): void;
  /** Whether the sidebar may float now: collapsed where it would dock, not compact, its pane visible. */
  setAvailable(available: boolean): void;
  /** While a dialog, or a menu, popover or drag the floating sidebar started, is up: leaving does
   * not close the floating sidebar and entering does not open it. */
  setHeld(held: boolean): void;
  close(): void;
  dispose(): void;
}

export interface HoldRegistry {
  acquire(onCleanup?: (release: () => void) => void): () => void;
  size(): number;
  clear(): void;
}

/** Token-scoped hold set: idempotent release, bounded at zero, and rolls back if `onChange` throws. */
export function createHoldRegistry(onChange: (count: number) => void): HoldRegistry {
  const tokens = new Set<symbol>();
  return {
    acquire(onCleanup) {
      const token = Symbol();
      let released = false;
      const release = () => {
        if (released) return;
        released = true;
        if (tokens.delete(token)) onChange(tokens.size);
      };
      onCleanup?.(release);
      tokens.add(token);
      try {
        onChange(tokens.size);
      } catch (error) {
        released = true;
        if (tokens.delete(token)) {
          try {
            onChange(tokens.size);
          } catch {
            // Preserve the original error after rolling back the token.
          }
        }
        throw error;
      }
      return release;
    },
    size: () => tokens.size,
    clear() {
      if (tokens.size === 0) return;
      tokens.clear();
      onChange(0);
    },
  };
}

/** Hover-peek of the collapsed sidebar, for native desktops only; Web, touch and terminal get `null`. */
export function createSidebarHoverCore(
  target: { idiom: string; ownTitleBar: boolean },
  setShown: (shown: boolean) => void,
  setWaitingForExit?: (waiting: boolean) => void,
): SidebarHoverCore | null {
  if (!supportsSidebarHoverPeek(target.idiom, target.ownTitleBar)) return null;
  let shown = false;
  let triggerInside = false;
  let overlayInside = false;
  let available = false;
  let held = false;
  let disposed = false;
  let waitForExit = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const inside = () => triggerInside || overlayInside;
  const setWaitForExit = (next: boolean) => {
    if (waitForExit === next) return;
    waitForExit = next;
    setWaitingForExit?.(next);
  };
  const cancel = () => {
    clearTimeout(timer);
    timer = undefined;
  };
  const show = (next: boolean) => {
    if (shown === next) return;
    shown = next;
    // NSH does not emit onMouseLeave for removed nodes, so unmounting the overlay clears its hover.
    if (!next) overlayInside = false;
    setShown(next);
  };
  const close = () => {
    cancel();
    show(false);
  };
  const closeLater = () => {
    cancel();
    timer = setTimeout(close, SIDEBAR_HOVER_CLOSE_DELAY_MS);
  };
  return {
    hover(entered) {
      if (disposed) return;
      triggerInside = entered;
      if (!entered) setWaitForExit(false);
      if (!available || waitForExit) return;
      if (entered) {
        cancel();
        if (!held) show(true);
      } else if (!held && !overlayInside) closeLater();
    },
    hoverOverlay(entered) {
      if (disposed) return;
      overlayInside = entered;
      if (!available) return;
      if (entered) cancel();
      else if (!held && !triggerInside) closeLater();
    },
    triggerUnmounted() {
      if (disposed || !triggerInside) return;
      triggerInside = false;
      setWaitForExit(true);
    },
    notePointerOutside() {
      if (disposed || !waitForExit || inside()) return;
      setWaitForExit(false);
    },
    setAvailable(next) {
      if (disposed || next === available) return;
      available = next;
      if (!next) {
        close();
        setWaitForExit(false);
      } else if (triggerInside) setWaitForExit(true);
    },
    setHeld(next) {
      if (disposed || next === held) return;
      held = next;
      if (held) cancel();
      else if (shown && !inside()) closeLater();
      else if (!shown && triggerInside) setWaitForExit(true);
    },
    close() {
      if (!disposed) close();
    },
    dispose() {
      disposed = true;
      cancel();
      setWaitForExit(false);
    },
  };
}
