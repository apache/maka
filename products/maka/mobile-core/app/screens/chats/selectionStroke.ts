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

export function selectionStroke(start: Finger[], width: number) {
  const model = strokeModel(start, width);
  if (!model) return;
  let frames: Frame[] = [];
  return {
    get cancelled() {
      return model.cancelled;
    },
    layout(rows: Frame[]) {
      if (
        rows.length < 2 ||
        !rows.some((row) => row.top <= model.origin && row.bottom >= model.origin)
      )
        model.cancel();
      frames = rows;
    },
    move(points: Finger[]) {
      const result = model.move(points);
      return frames.length > 0 && (result === 'claim' || result === 'move');
    },
    crossed() {
      return model.select(frames, -Infinity, Infinity, { top: 0, bottom: 0 }).keys;
    },
  };
}

export function scrollingStroke(
  start: Finger[],
  width: number,
  viewport: StrokeViewport,
  rows: (at?: number) => Row[],
  enabled: () => boolean,
  editing: () => boolean,
  select: (keys: string[]) => void,
) {
  const candidate = strokeModel(start, width);
  if (!candidate) return;
  const model = candidate;
  model.initialize(viewport.offset());
  const { origin } = model;
  let granted = false;
  let tick: number | undefined;
  let measuring = false;
  let frames: Frame[] = [];
  let measuredAt = model.offset;
  let measuredTop: number;
  let measuredBottom: number;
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
    if (!granted || model.cancelled || measuring || !frames.length || !model.hasRange) return;
    if (!enabled()) return cancel();
    const { keys } = model.select(frames, top, bottom, viewport.insets());
    if (keys.length && editing()) select(keys);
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
        (frames.length < 2 ||
          !frames.some(
            (row) => row.key !== undefined && row.top <= origin + y && row.bottom >= origin + y,
          )))
    )
      return cancel();
    top = box.pagePosition.y;
    bottom = top + box.bounds.size.height;
    model.measured(y);
    measuredAt = y;
    measuredTop = Math.min(...frames.map((row) => row.top));
    measuredBottom = Math.max(...frames.map((row) => row.bottom));
    apply();
  }

  void measure();
  return {
    cancel,
    get cancelled() {
      return model.cancelled;
    },
    grant() {
      granted = true;
      apply();
      return true;
    },
    finish() {
      // Entering selection changes row widths and the dock. Commit the sweep on lift.
      if (granted && !editing() && enabled()) {
        const keys = model.selected();
        if (keys.length) select(keys);
      }
      cancel();
    },
    scroll() {
      if (model.cancelled || model.finger === undefined || !model.scroll(viewport.offset())) return;
      const y = model.offset + model.finger;
      if (
        y < measuredTop ||
        y >= measuredBottom ||
        Math.abs(model.offset - measuredAt) >= Math.min(44, (bottom - top) / 4)
      )
        void measure();
      else apply();
    },
    move(points: Finger[]) {
      if (model.cancelled) return;
      const result = model.move(points);
      if (result === 'cancel') return cancel();
      if (result !== 'move') stop();
      else apply();
      return frames.length > 0 && result !== 'stop';
    },
  };
}
