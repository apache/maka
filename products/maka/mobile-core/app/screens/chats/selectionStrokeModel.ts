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

import type { TouchPoint } from 'nsh';

export type Finger = Pick<TouchPoint, 'identifier' | 'pageX' | 'pageY' | 'pointerType'>;
export type Frame = { key?: string; top: number; bottom: number; index?: number };
type Insets = { top: number; bottom: number };

export function strokeModel(start: Finger[], width: number) {
  if (
    start.length !== 2 ||
    start.some((p) => p.pointerType !== 'touch' || p.pageX < 24 || p.pageX > width - 24) ||
    Math.abs(start[0].pageY - start[1].pageY) > 48
  )
    return;
  const origin = (start[0].pageY + start[1].pageY) / 2;
  let offset = 0;
  let low = origin + offset;
  let high = low;
  let finger: number | undefined;
  let cancelled = false;
  const visited = new Set<string>();

  function extend() {
    if (finger === undefined) return;
    low = Math.min(low, finger + offset);
    high = Math.max(high, finger + offset);
  }

  return {
    origin,
    get finger() {
      return finger;
    },
    get offset() {
      return offset;
    },
    get cancelled() {
      return cancelled;
    },
    get hasRange() {
      return high !== low;
    },
    cancel() {
      cancelled = true;
    },
    initialize(y: number) {
      offset = y;
      low = high = origin + y;
    },
    measured(y: number) {
      offset = y;
    },
    move(points: Finger[]): 'cancel' | 'stop' | 'claim' | 'move' {
      if (cancelled) return 'cancel';
      const [a, b] = start.map((p) => points.find((q) => q.identifier === p.identifier));
      if (points.length !== 2 || !a || !b) {
        cancelled = true;
        return 'cancel';
      }
      const da = a.pageY - start[0].pageY;
      const db = b.pageY - start[1].pageY;
      if (
        Math.abs(da - db) > 40 ||
        Math.abs(a.pageX - b.pageX - (start[0].pageX - start[1].pageX)) > 40
      ) {
        cancelled = true;
        return 'cancel';
      }
      const dy = (da + db) / 2;
      const dx = (a.pageX + b.pageX - start[0].pageX - start[1].pageX) / 2;
      if (Math.abs(dx) > 16 && Math.abs(dx) > Math.abs(dy)) {
        cancelled = true;
        return 'cancel';
      }
      finger = undefined;
      if (da * db <= 0 || Math.abs(dy) < 1.5 * Math.abs(dx)) return 'stop';
      if (Math.abs(dy) < 20) return 'claim';
      finger = origin + dy;
      extend();
      return 'move';
    },
    scroll(y: number) {
      if (cancelled || finger === undefined || offset === y) return false;
      offset = y;
      extend();
      return true;
    },
    select(frames: Frame[], top: number, bottom: number, inset: Insets) {
      const from = Math.max(low, top + inset.top + offset);
      const to = Math.min(high, bottom - inset.bottom + offset);
      const entering = visited.size < 2;
      const keys: string[] = [];
      if (!cancelled && high !== low)
        for (const frame of frames) {
          if (
            frame.key === undefined ||
            frame.bottom <= from ||
            frame.top >= to ||
            visited.has(frame.key)
          )
            continue;
          visited.add(frame.key);
          keys.push(frame.key);
        }
      return {
        keys: keys.length && visited.size >= 2 ? (entering ? [...visited] : keys) : [],
        entering,
      };
    },
    selected() {
      return !cancelled && visited.size >= 2 ? [...visited] : [];
    },
    next(step: number, enabled: boolean): 'stop' | 'scroll' {
      return step && enabled && !cancelled ? 'scroll' : 'stop';
    },
    step(top: number, bottom: number, inset: Insets) {
      if (finger === undefined) return 0;
      const start = top + inset.top;
      const end = bottom - inset.bottom;
      const edge = Math.min(56, (end - start) / 4);
      if (edge <= 0) return 0;
      const depth = Math.max(0, finger - end + edge) - Math.max(0, start + edge - finger);
      return Math.sign(depth) * Math.ceil(12 * Math.min(1, Math.abs(depth) / edge));
    },
  };
}
