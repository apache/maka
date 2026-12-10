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

export interface SidebarHoverCore {
  /** The pointer entered or left the collapsed toggle or the floating sidebar, one shared region. */
  hover(entered: boolean): void;
  /** Whether the sidebar may float now: collapsed where it would dock, not compact, its pane visible. */
  setAvailable(available: boolean): void;
  /** While a dialog, or a menu, popover or drag the floating sidebar started, is up: leaving does
   * not close the floating sidebar and entering does not open it. */
  setHeld(held: boolean): void;
  close(): void;
  dispose(): void;
}

/** Hover-peek of the collapsed sidebar, for the desktop idiom only: touch and terminal get `null`. */
export function createSidebarHoverCore(
  idiom: string,
  setShown: (shown: boolean) => void,
): SidebarHoverCore | null {
  if (idiom !== 'desktop') return null;
  let shown = false;
  let inside = false;
  let available = false;
  let held = false;
  let disposed = false;
  // A toggle that becomes able to peek under a resting pointer (the click that collapsed the
  // sidebar, a dialog that just closed) peeks only after the pointer leaves and comes back.
  let waitForExit = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const cancel = () => {
    clearTimeout(timer);
    timer = undefined;
  };
  const show = (next: boolean) => {
    if (shown === next) return;
    shown = next;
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
      inside = entered;
      if (!entered) waitForExit = false;
      if (!available || waitForExit) return;
      if (entered) {
        cancel();
        if (!held) show(true);
      } else if (!held) closeLater();
    },
    setAvailable(next) {
      if (disposed || next === available) return;
      available = next;
      if (!next) close();
      else if (inside) waitForExit = true;
    },
    setHeld(next) {
      if (disposed || next === held) return;
      held = next;
      if (held) cancel();
      else if (shown && !inside) closeLater();
      else if (!shown && inside) waitForExit = true;
    },
    close() {
      if (!disposed) close();
    },
    dispose() {
      disposed = true;
      cancel();
    },
  };
}
