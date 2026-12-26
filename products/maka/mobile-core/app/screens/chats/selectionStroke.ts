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

import type { ScrollRef, ViewRef } from 'nsh';
import { strokeModel, type Finger, type Frame } from './selectionStrokeModel.ts';
type Row = { key?: string; view: Pick<ViewRef, 'measure'>; index?: number };

export type StrokeViewport = {
  ref: Pick<ScrollRef, 'measure' | 'scrollTo'>;
  offset: () => number;
  insets: () => { top: number; bottom: number };
};

type StaticFrame = { key: string; top: number; bottom: number };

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
  let frames: StaticFrame[] = [];
  let cancelled = false;
  const visited = new Set<string>();
  return {
    get cancelled() {
      return cancelled;
    },
    layout(rows: StaticFrame[]) {
      if (rows.length < 2 || !rows.some((row) => row.top <= origin && row.bottom >= origin))
        cancelled = true;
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
      if (cancelled || da * db <= 0 || Math.abs(dy) < 1.5 * Math.abs(dx)) return false;
      if (Math.abs(dy) >= 20) {
        low = Math.min(low, origin + dy);
        high = Math.max(high, origin + dy);
      }
      // Claim a measured, parallel stroke before the scroll pan starts.
      return frames.length > 0;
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

export function scrollingSelectionStroke(
  start: Finger[],
  width: number,
  viewport: StrokeViewport,
  rows: (at?: number) => Row[],
  enabled: () => boolean,
  select: (keys: string[]) => void,
) {
  const candidate = strokeModel(start, width);
  if (!candidate) return;
  const model = candidate;
  model.initialize(viewport.offset());
  const { origin } = model;
  let tick: number | undefined;
  let measuring = false;
  let frames: Frame[] = [];
  let measuredAt = model.offset;
  let top: number;
  let bottom: number;

  function stop() {
    if (tick !== undefined) cancelAnimationFrame(tick);
    tick = undefined;
  }

  function cancel() {
    model.cancel();
    stop();
  }

  function step() {
    if (model.finger === undefined) return 0;
    return model.step(top, bottom, viewport.insets());
  }

  function apply() {
    if (model.cancelled || measuring || !frames.length || !model.hasRange) return;
    if (!enabled()) return cancel();
    const { keys, entering } = model.select(frames, top, bottom, viewport.insets());
    if (keys.length) {
      select(keys);
      if (entering && enabled() && !model.cancelled) return void measure();
    }
    const dy = step();
    if (!dy || model.cancelled || model.next(dy, enabled()) === 'stop') return stop();
    if (tick !== undefined) return;
    // Only an actual scroll schedules the next step. Native clamping ends the loop.
    tick = requestAnimationFrame(() => {
      tick = undefined;
      const dy = step();
      if (dy && !model.cancelled && !measuring && enabled())
        viewport.ref.scrollTo({ y: model.offset + dy, animated: false });
    });
  }

  async function measure(): Promise<void> {
    if (model.cancelled || measuring) return;
    measuring = true;
    const y = viewport.offset();
    const focus = (model.finger ?? origin) + y;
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
    if (model.cancelled) return;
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
    model.measured(y);
    measuredAt = y;
    apply();
  }

  void measure();
  return {
    cancel,
    scroll() {
      if (model.cancelled || model.finger === undefined || !model.scroll(viewport.offset())) return;
      if (Math.abs(model.offset - measuredAt) >= Math.min(44, (bottom - top) / 4)) void measure();
      else apply();
    },
    move(points: Finger[]) {
      if (model.cancelled) return;
      const result = model.move(points);
      if (result === 'cancel') return cancel();
      if (result === 'stop') return stop();
      apply();
    },
  };
}
