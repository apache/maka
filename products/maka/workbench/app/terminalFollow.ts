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

// A plain NSH Scroll reports app-issued scrollTo/scrollToEnd as well, and
// coalesces reports without snapshotting the geometry they were produced
// against. Only reports inside a user gesture may move the reading state.
// Wheel glides clamp to the content at notch time, so a pending gesture
// remembers that bottom; drags clamp on every move. An edge wheel emits no
// ScrollEnd, so pending closes when quiet. Grid scrollback eviction is not
// observable here, so a reader at the cap drifts with the output.

export type FollowState = {
  atBottom: boolean;
};

type ScrollInput = 'idle' | 'pending' | 'dragging';

export function createTerminalFollow(line: number) {
  const state: FollowState = { atBottom: true };
  let scrollInput: ScrollInput = 'idle';
  let anchor: number | null = null;
  let gestureBottom: number | null = null;
  let moved = false;

  const end = (totalRows: number, rows: number) => Math.max(0, totalRows - rows);

  const settle = (y: number, totalRows: number, rows: number, wheel: boolean) => {
    const bottom = end(totalRows, rows);
    const top = Math.max(0, Math.min(Math.floor(y / line), bottom));
    state.atBottom = bottom - top <= 1 || (wheel && gestureBottom !== null && top >= gestureBottom);
    anchor = state.atBottom ? null : top;
  };

  return {
    state,
    intent(totalRows: number, rows: number) {
      if (scrollInput === 'dragging') return;
      if (scrollInput === 'idle') moved = false;
      scrollInput = 'pending';
      gestureBottom = end(totalRows, rows);
    },
    dragStart() {
      scrollInput = 'dragging';
      gestureBottom = null;
    },
    scrolled(y: number, totalRows: number, rows: number): FollowState {
      if (scrollInput === 'idle') return state;
      moved = true;
      settle(y, totalRows, rows, false);
      return state;
    },
    scrollEnd(y: number, totalRows: number, rows: number): FollowState {
      if (scrollInput === 'idle') return state;
      settle(y, totalRows, rows, scrollInput === 'pending');
      scrollInput = 'idle';
      gestureBottom = null;
      return state;
    },
    abandon(y: number, totalRows: number, rows: number): FollowState {
      if (scrollInput !== 'pending') return state;
      scrollInput = 'idle';
      if (moved) settle(y, totalRows, rows, true);
      gestureBottom = null;
      return state;
    },
    active(): boolean {
      return scrollInput !== 'idle';
    },
    pending(): boolean {
      return scrollInput === 'pending';
    },
    displayOffset(totalRows: number, rows: number): number {
      if (state.atBottom || anchor === null) return 0;
      return Math.max(0, end(totalRows, rows) - anchor);
    },
    pageUp(totalRows: number, rows: number) {
      const bottom = end(totalRows, rows);
      scrollInput = 'idle';
      gestureBottom = null;
      if (bottom <= 0) {
        anchor = null;
        state.atBottom = true;
        return;
      }
      const top = Math.min(anchor ?? bottom, bottom);
      anchor = Math.max(0, top - rows);
      state.atBottom = bottom - anchor <= 1;
    },
    pageDown(totalRows: number, rows: number) {
      const bottom = end(totalRows, rows);
      const top = Math.min(anchor ?? bottom, bottom);
      const next = Math.min(bottom, top + rows);
      state.atBottom = bottom - next <= 1;
      anchor = state.atBottom ? null : next;
      scrollInput = 'idle';
      gestureBottom = null;
    },
    restore(atBottom: boolean, y: number): FollowState {
      scrollInput = 'idle';
      gestureBottom = null;
      if (atBottom) {
        anchor = null;
        state.atBottom = true;
      } else {
        anchor = Math.max(0, Math.floor(y / line));
        state.atBottom = false;
      }
      return state;
    },
    clampViewport(y: number, totalRows: number, rows: number): number | null {
      if (state.atBottom) return null;
      const bottom = end(totalRows, rows);
      if (y <= bottom * line) return null;
      anchor = Math.min(anchor ?? bottom, bottom);
      return bottom * line;
    },
    physicalY(totalRows: number, rows: number): number {
      const bottom = end(totalRows, rows);
      return Math.min(anchor ?? bottom, bottom) * line;
    },
    reset() {
      scrollInput = 'idle';
      gestureBottom = null;
      moved = false;
      anchor = null;
      state.atBottom = true;
    },
  };
}
