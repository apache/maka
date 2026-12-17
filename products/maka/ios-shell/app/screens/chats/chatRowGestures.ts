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

export const actionWidth = 72;

export function revealOffset(x: number, archived: boolean) {
  if (x <= -actionWidth * 0.6) return -2 * actionWidth;
  if (!archived && x >= actionWidth * 0.5) return actionWidth;
  return 0;
}

type Finger = Pick<TouchPoint, 'identifier' | 'pageX' | 'pageY' | 'pointerType'>;
type Frame = { key: string; top: number; bottom: number };

export function selectionStroke(start: Finger[], width: number) {
  if (
    start.length !== 2 ||
    start.some((p) => p.pointerType !== 'touch' || p.pageX < 24 || p.pageX > width - 24) ||
    Math.abs(start[0].pageY - start[1].pageY) > 48
  )
    return;
  const origin = (start[0].pageY + start[1].pageY) / 2;
  let low = origin;
  let high = origin;
  let frames: Frame[] = [];
  let cancelled = false;
  const visited = new Set<string>();
  return {
    layout(rows: Frame[]) {
      if (!rows.some((row) => row.top <= origin && row.bottom >= origin)) cancelled = true;
      frames = rows;
    },
    move(points: Finger[]) {
      if (cancelled) return;
      const [a, b] = start.map((p) => points.find((q) => q.identifier === p.identifier));
      if (points.length !== 2 || !a || !b) {
        cancelled = true;
        return;
      }
      const da = a.pageY - start[0].pageY;
      const db = b.pageY - start[1].pageY;
      if (
        Math.abs(da - db) > 40 ||
        Math.abs(a.pageX - b.pageX - (start[0].pageX - start[1].pageX)) > 40
      ) {
        cancelled = true;
        return;
      }
      const dy = (da + db) / 2;
      const dx = (a.pageX + b.pageX - start[0].pageX - start[1].pageX) / 2;
      if (Math.abs(dx) > 16 && Math.abs(dx) > Math.abs(dy)) cancelled = true;
      if (cancelled || da * db <= 0 || Math.abs(dy) < 20 || Math.abs(dy) < 1.5 * Math.abs(dx))
        return;
      low = Math.min(low, origin + dy);
      high = Math.max(high, origin + dy);
    },
    crossed() {
      if (cancelled) return [];
      const hits = frames.filter((row) => row.bottom > low && row.top < high);
      if (hits.length < 2) return [];
      const keys = hits.map((row) => row.key).filter((key) => !visited.has(key));
      for (const key of keys) visited.add(key);
      return keys;
    },
  };
}
