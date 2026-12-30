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
import type { AgentHistoryChunk } from '../../bridge';
import { compareHistoryRows } from '../../state/earlierPages.ts';
import {
  frameStep,
  strokeModel,
  type Finger,
  type Frame,
  type Insets,
} from './selectionStrokeModel.ts';

type Row = { key?: string; view: Pick<ViewRef, 'measure'>; index?: number };

export type StrokeViewport = {
  ref: Pick<ScrollRef, 'scrollTo'>;
  measure: () => Promise<{ top: number; bottom: number; offset: number } | undefined>;
  insets: () => Insets;
};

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

export function scrollViewport(
  ref: Pick<ScrollRef, 'scrollTo' | 'measure'>,
  offset: () => number,
  insets: StrokeViewport['insets'],
): StrokeViewport {
  return {
    ref,
    insets,
    async measure() {
      const box = await ref.measure();
      if (!box) return;
      const top = box.pagePosition.y;
      return { top, bottom: top + box.bounds.size.height, offset: offset() };
    },
  };
}

type HistoryStart = Pick<AgentHistoryChunk, 'order' | 'offset'>;

// List compensates a prepend by changing the offset without moving the visible messages.
export function finishOnPrepend(
  previous: HistoryStart | undefined,
  current: HistoryStart | undefined,
  stroke: { finish(): void } | undefined,
) {
  if (!stroke || !previous || !current || previous === current) return;
  const order = compareHistoryRows(current, previous);
  if (order < 0 || (order === 0 && current.offset < previous.offset)) stroke.finish();
}

// Only a stroke that starts a new selection owns its cancellation.
export type StrokeSelection = (keys: string[]) => void | (() => void);

export function scrollingSelectionStroke(
  start: Finger[],
  width: number,
  viewport: StrokeViewport,
  rows: (at?: number) => Row[],
  enabled: () => boolean,
  select: StrokeSelection,
) {
  const candidate = strokeModel(start, width);
  if (!candidate) return;
  const model = candidate;
  const { origin } = model;
  let tick: number | undefined;
  let lastFrame: number | undefined;
  let measuring = false;
  let stale = false;
  let frames: Frame[] = [];
  let discard: (() => void) | undefined;
  let measuredAt = 0;
  let measuredTop: number;
  let measuredBottom: number;
  let top: number;
  let bottom: number;

  function stop() {
    if (tick !== undefined) cancelAnimationFrame(tick);
    tick = undefined;
    lastFrame = undefined;
  }

  function finish() {
    discard = undefined;
    model.cancel();
    stop();
  }

  function cancel() {
    const undo = discard;
    finish();
    undo?.();
  }

  function advance(time: number) {
    tick = undefined;
    const speed = model.speed(top, bottom, viewport.insets());
    if (model.next(speed, enabled()) === 'stop') return stop();
    if (lastFrame === undefined) {
      lastFrame = time;
      tick = requestAnimationFrame(advance);
      return;
    }
    const dy = frameStep(speed, time - lastFrame);
    lastFrame = time;
    // Native clamping produces no offset change and therefore no next frame.
    viewport.ref.scrollTo({ y: model.offset + dy, animated: false });
  }

  function apply() {
    if (model.cancelled || measuring || !frames.length || !model.hasRange) return;
    if (!enabled()) return stop();
    const insets = viewport.insets();
    const { keys, entering } = model.select(frames, top, bottom, insets);
    if (keys.length) {
      const undo = select(keys);
      if (undo) discard = undo;
      if (measuring || model.cancelled) return;
      if ((entering || undo) && enabled()) return void measure();
    }
    if (model.next(model.speed(top, bottom, insets), enabled()) === 'stop') return stop();
    if (tick === undefined) tick = requestAnimationFrame(advance);
  }

  async function measure(): Promise<void> {
    if (model.cancelled) return;
    if (measuring) {
      stale = true;
      return;
    }
    measuring = true;
    stale = false;
    if (tick !== undefined) cancelAnimationFrame(tick);
    tick = undefined;
    const focus = (model.finger ?? origin) + model.offset;
    const distance = (row: Frame) => Math.max(row.top - focus, focus - row.bottom);
    const center = frames.length
      ? frames.reduce((a, b) => (distance(a) <= distance(b) ? a : b)).index
      : undefined;
    const [box, measured] = await Promise.all([
      viewport.measure(),
      Promise.all(
        rows(center).map(async ({ key, view, index }) => {
          const frame = await view.measure();
          if (!frame) return;
          return {
            key,
            index,
            top: frame.pagePosition.y,
            bottom: frame.pagePosition.y + frame.bounds.size.height,
          };
        }),
      ),
    ]);
    measuring = false;
    if (model.cancelled) return;
    if (stale) return measure();
    if (!box) return cancel();
    const initial = !frames.length;
    frames = measured.filter((frame) => !!frame);
    if (
      !frames.length ||
      (initial &&
        (frames.length < 2 ||
          !frames.some(
            (row) => row.key !== undefined && row.top <= origin && row.bottom >= origin,
          )))
    )
      return cancel();
    top = box.top;
    bottom = box.bottom;
    measuredAt = box.offset;
    measuredTop = Infinity;
    measuredBottom = -Infinity;
    for (const frame of frames) {
      frame.top += measuredAt;
      frame.bottom += measuredAt;
      measuredTop = Math.min(measuredTop, frame.top);
      measuredBottom = Math.max(measuredBottom, frame.bottom);
    }
    if (initial) model.initialize(measuredAt);
    else model.scroll(measuredAt);
    apply();
  }

  void measure();
  return {
    cancel,
    finish,
    get cancelled() {
      return model.cancelled;
    },
    layout: () => void measure(),
    scroll(y: number) {
      if (model.cancelled) return;
      if (measuring) {
        stale = true;
        return;
      }
      if (!model.scroll(y)) return;
      const focus = y + model.finger!;
      if (
        focus < measuredTop ||
        focus >= measuredBottom ||
        Math.abs(y - measuredAt) >= Math.min(44, (bottom - top) / 4)
      )
        void measure();
      else apply();
    },
    move(points: Finger[]) {
      if (model.cancelled) return;
      const result = model.move(points);
      if (result === 'cancel') return cancel();
      if (result !== 'move') return stop();
      apply();
    },
  };
}
