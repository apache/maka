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

import type { ScrollRef, TouchPoint, ViewRef } from 'nsh';

type Finger = Pick<TouchPoint, 'identifier' | 'pageX' | 'pageY' | 'pointerType'>;
type Row = { key?: string; view: Pick<ViewRef, 'measure'>; index?: number };
type Frame = { key?: string; top: number; bottom: number; index?: number };

export type StrokeViewport = {
  ref: Pick<ScrollRef, 'measure' | 'scrollTo'>;
  offset: () => number;
  insets: () => { top: number; bottom: number };
};

// Plain Scrolls mount the entire catalog. Slide a viewport-sized window with the finger.
export function nearbyRows(start: number, radius: number, row: (index: number) => Row | undefined) {
  return (center = start) => {
    const rows: Row[] = [];
    function add(index: number) {
      const item = row(index);
      if (item) rows.push({ ...item, index });
    }
    add(center);
    for (let i = 1; i <= radius; i++) {
      add(center - i);
      add(center + i);
    }
    return rows;
  };
}

export function selectionStroke(
  start: Finger[],
  width: number,
  viewport: StrokeViewport,
  rows: (at?: number) => Row[],
  enabled: () => boolean,
  select: (keys: string[]) => void,
) {
  if (
    start.length !== 2 ||
    start.some((p) => p.pointerType !== 'touch' || p.pageX < 24 || p.pageX > width - 24) ||
    Math.abs(start[0].pageY - start[1].pageY) > 48
  )
    return;
  const origin = (start[0].pageY + start[1].pageY) / 2;
  let offset = viewport.offset();
  let low = origin + offset;
  let high = low;
  let finger: number | undefined;
  let cancelled = false;
  let tick: number | undefined;
  let measuring = false;
  let frames: Frame[] = [];
  let measuredAt = offset;
  let top: number;
  let bottom: number;

  const visited = new Set<string>();

  function stop() {
    if (tick !== undefined) cancelAnimationFrame(tick);
    tick = undefined;
  }

  function cancel() {
    cancelled = true;
    stop();
  }

  function step() {
    if (finger === undefined) return 0;
    const inset = viewport.insets();
    const start = top + inset.top;
    const end = bottom - inset.bottom;
    const edge = Math.min(56, (end - start) / 4);
    if (edge <= 0) return 0;
    const depth = Math.max(0, finger - end + edge) - Math.max(0, start + edge - finger);
    return Math.sign(depth) * Math.ceil(12 * Math.min(1, Math.abs(depth) / edge));
  }

  function apply() {
    if (cancelled || measuring || !frames.length || high === low) return;
    if (!enabled()) return cancel();
    const inset = viewport.insets();
    const from = Math.max(low, top + inset.top + offset);
    const to = Math.min(high, bottom - inset.bottom + offset);
    const entering = visited.size < 2;
    const keys: string[] = [];
    for (const { key, top, bottom } of frames) {
      if (key === undefined || bottom <= from || top >= to || visited.has(key)) continue;
      visited.add(key);
      keys.push(key);
    }
    // The first row may have left the viewport before we reach a second selectable one.
    if (keys.length && visited.size >= 2) {
      select(entering ? [...visited] : keys);
      // Selection controls can resize the viewport and reflow message bodies.
      if (entering && enabled() && !cancelled) return void measure();
    }
    if (!step() || cancelled || !enabled()) return stop();
    if (tick !== undefined) return;
    // Only an actual scroll schedules the next step. Native clamping ends the loop.
    tick = requestAnimationFrame(() => {
      tick = undefined;
      const dy = step();
      if (dy && !cancelled && !measuring && enabled())
        viewport.ref.scrollTo({ y: offset + dy, animated: false });
    });
  }

  async function measure(): Promise<void> {
    if (cancelled || measuring) return;
    measuring = true;
    const y = viewport.offset();
    const focus = (finger ?? origin) + y;
    const distance = (row: Frame) => Math.max(row.top - focus, focus - row.bottom);
    const center = frames.length
      ? frames.reduce((a, b) => (distance(a) <= distance(b) ? a : b)).index
      : undefined;
    const [box, measured] = await Promise.all([
      viewport.ref.measure(),
      Promise.all(
        rows(center).map(async ({ key, view, index }) => {
          const frame = await view.measure();
          if (!frame) return;
          const top = frame.pagePosition.y + y;
          return { key, index, top, bottom: top + frame.bounds.size.height };
        }),
      ),
    ]);
    measuring = false;
    if (cancelled) return;
    if (!box) return cancel();
    if (y !== viewport.offset()) return measure();
    const initial = !frames.length;
    frames = measured.filter((frame) => !!frame);
    if (
      !frames.length ||
      (initial &&
        !frames.some(
          (row) => row.key !== undefined && row.top <= origin + y && row.bottom >= origin + y,
        ))
    )
      return cancel();
    top = box.pagePosition.y;
    bottom = top + box.bounds.size.height;
    offset = measuredAt = y;
    apply();
  }

  void measure();
  return {
    cancel,
    scroll() {
      if (cancelled || finger === undefined || offset === viewport.offset()) return;
      offset = viewport.offset();
      low = Math.min(low, finger + offset);
      high = Math.max(high, finger + offset);
      // Frames live in content coordinates. Refresh before exhausting the measured window.
      if (Math.abs(offset - measuredAt) >= Math.min(44, (bottom - top) / 4)) void measure();
      else apply();
    },
    move(points: Finger[]) {
      if (cancelled) return;
      const [a, b] = start.map((p) => points.find((q) => q.identifier === p.identifier));
      if (points.length !== 2 || !a || !b) {
        return cancel();
      }
      const da = a.pageY - start[0].pageY;
      const db = b.pageY - start[1].pageY;
      if (
        Math.abs(da - db) > 40 ||
        Math.abs(a.pageX - b.pageX - (start[0].pageX - start[1].pageX)) > 40
      ) {
        return cancel();
      }
      const dy = (da + db) / 2;
      const dx = (a.pageX + b.pageX - start[0].pageX - start[1].pageX) / 2;
      if (Math.abs(dx) > 16 && Math.abs(dx) > Math.abs(dy)) return cancel();
      finger = undefined;
      if (da * db <= 0 || Math.abs(dy) < 20 || Math.abs(dy) < 1.5 * Math.abs(dx)) return stop();
      finger = origin + dy;
      low = Math.min(low, finger + offset);
      high = Math.max(high, finger + offset);
      apply();
    },
  };
}
