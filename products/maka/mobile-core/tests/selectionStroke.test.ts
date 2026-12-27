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

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileQuote } from '../app/draftQuotes.ts';
import { selectFiles } from '../app/state/fileQuotes.ts';
import { scrollingSelectionStroke, scrollViewport } from '../app/screens/chats/selectionStroke.ts';
import {
  catalogInsets,
  catalogKeyWindow,
  frameStep,
  scrollOffset,
  strokeModel,
  type Frame,
} from '../app/screens/chats/selectionStrokeModel.ts';

const pair = (y: number, x = 100) =>
  [1, 2].map((identifier) => ({
    identifier,
    pageY: y,
    pageX: x + identifier * 40,
    pointerType: 'touch' as const,
  }));
const inset = { top: 30, bottom: 30 };
const row = (index: number): Frame => ({
  key: index === 14 ? undefined : String(index),
  top: 40 + 50 * index,
  bottom: 90 + 50 * index,
});
const catalog = Array.from({ length: 35 }, (_, i) => row(i));

function sweep(y = 190, offset = 400) {
  const model = strokeModel(pair(y), 360)!;
  model.initialize(offset);
  return model;
}

test('edge sweep accumulates visible rows once, skips unavailable entries, and reverses direction', () => {
  const model = sweep();
  assert.equal(model.move(pair(306)), 'move');
  assert.deepEqual(model.select(catalog, 40, 340, inset).keys, ['11', '12', '13']);
  const selected = ['11', '12', '13'];
  for (let i = 0; i < 36; i++) {
    const dy = frameStep(model.speed(40, 340, inset), 1000 / 60);
    assert.ok(dy > 0);
    assert.equal(model.scroll(model.offset + dy), true);
    selected.push(...model.select(catalog, 40, 340, inset).keys);
  }
  assert.deepEqual(selected, ['11', '12', '13', '15', '16', '17', '18', '19', '20', '21']);
  assert.equal(model.move(pair(75)), 'move');
  assert.ok(model.speed(40, 340, inset) < 0);
  assert.deepEqual(model.select(catalog, 40, 340, inset).keys, []);
  model.cancel();
  assert.equal(model.scroll(model.offset - 12), false);
  assert.deepEqual(model.select(catalog, 40, 340, inset).keys, []);
});

test('center movement stops, an edge reverses, and losing a finger cancels', () => {
  const model = sweep();
  assert.equal(model.move(pair(78)), 'move');
  assert.ok(model.speed(40, 340, inset) < 0);
  assert.equal(
    model.scroll(model.offset + frameStep(model.speed(40, 340, inset), 1000 / 60)),
    true,
  );
  assert.equal(model.move(pair(210)), 'move');
  assert.equal(model.speed(40, 340, inset), 0);
  assert.equal(model.next(model.speed(40, 340, inset), true), 'stop');
  assert.equal(model.move(pair(78)), 'move');
  assert.notEqual(model.speed(40, 340, inset), 0);
  assert.equal(model.move(pair(78).slice(1)), 'cancel');
  assert.equal(model.move(pair(300)), 'cancel');
  assert.equal(model.scroll(model.offset + 12), false);
});

test('termination before measured frames cannot select or advance', () => {
  const model = sweep();
  assert.equal(model.move(pair(78)), 'move');
  model.cancel();
  assert.equal(model.next(model.speed(40, 340, inset), true), 'stop');
  assert.deepEqual(model.select(catalog, 40, 340, inset).keys, []);
  assert.equal(model.scroll(model.offset - 12), false);
});

test('dragging beyond the dock only covers visible rows and the quota can stop further work', () => {
  const model = sweep();
  assert.equal(model.move(pair(480)), 'move');
  const selected = model.select(catalog, 40, 340, inset).keys;
  assert.deepEqual(selected, ['11', '12', '13']);
  assert.equal(selected.length, 3);
  const speed = model.speed(40, 340, inset);
  assert.ok(speed > 0);
  assert.equal(model.next(speed, selected.length < 3), 'stop');
  assert.equal(model.next(speed, true), 'scroll');
});

test('recycled frames continue the sweep until the native offset clamps', () => {
  const model = sweep();
  const selected: string[] = [];
  assert.equal(model.move(pair(305)), 'move');
  for (let i = 0; i < 60 && !selected.includes('20'); i++) {
    const start = Math.floor(model.offset / 50);
    const frames = Array.from({ length: 8 }, (_, index) => row(start + index));
    selected.push(...model.select(frames, 40, 340, inset).keys);
    assert.ok(model.speed(40, 340, inset) > 0);
    assert.equal(
      model.scroll(model.offset + frameStep(model.speed(40, 340, inset), 1000 / 60)),
      true,
    );
  }
  assert.deepEqual(selected, ['11', '12', '13', '15', '16', '17', '18', '19', '20']);
  assert.equal(model.scroll(model.offset), false);
});

test('vertical sweep waits for another row, covers skipped rows and never toggles on reversal', () => {
  const rows = [
    { key: 'a', top: 0, bottom: 70 },
    { key: 'b', top: 70, bottom: 152 },
    { key: 'c', top: 190, bottom: 260 },
    { key: 'd', top: 260, bottom: 330 },
  ];
  const model = sweep(104, 0);
  const none = { top: 0, bottom: 0 };
  assert.equal(model.move(pair(136)), 'move');
  assert.deepEqual(model.select(rows, -60, 460, none).keys, []);
  assert.equal(model.move(pair(310).reverse()), 'move');
  assert.deepEqual(model.select(rows, -60, 460, none).keys, ['b', 'c', 'd']);
  assert.equal(model.move(pair(20)), 'move');
  assert.deepEqual(model.select(rows, -60, 460, none).keys, ['a']);
  assert.equal(model.move(pair(300)), 'move');
  assert.deepEqual(model.select(rows, -60, 460, none).keys, []);
});

test('one finger, edge gestures, horizontal movement, pinch and third touches do not select', () => {
  assert.equal(strokeModel(pair(40).slice(1), 360), undefined);
  assert.equal(strokeModel(pair(40, -28), 360), undefined);
  for (const points of [pair(45, 200), [pair(40)[0], pair(180)[1]], [...pair(120), pair(140)[0]]]) {
    const model = sweep(40, 0);
    assert.equal(model.move(points), 'cancel');
    assert.equal(model.move(pair(220)), 'cancel');
    assert.deepEqual(model.select(catalog, 40, 340, inset).keys, []);
  }
});

test('an edge hold travels equally far at 60 and 120 Hz and never catches up an entire stall', () => {
  const model = sweep();
  model.move(pair(310));
  const speed = model.speed(40, 340, inset);
  const travel = (hz: number) => hz * frameStep(speed, 1000 / hz);
  assert.equal(travel(60), 720);
  assert.equal(travel(120), travel(60));
  assert.equal(frameStep(speed, 500), travel(60) / 30);
  model.move(pair(70));
  assert.equal(frameStep(model.speed(40, 340, inset), 1000 / 120), -6);
});

test('a stroke before the first scroll event uses the measured content position and live occlusion', () => {
  const offset = scrollOffset(20, { bounds: { origin: { y: 800 } }, pagePosition: { y: 940 } });
  assert.equal(offset, -120);
  const model = strokeModel(pair(250), 360)!;
  model.move(pair(490));
  model.initialize(offset);
  const rows = [
    { key: 'start', top: 100, bottom: 160 },
    { key: 'next', top: 160, bottom: 220 },
    { key: 'under bar', top: 300, bottom: 360 },
  ];
  const occluded = catalogInsets({ top: 112, bottom: 100 }, 48, 16);
  assert.deepEqual(model.select(rows, 20, 520, occluded).keys, ['start', 'next']);
  model.move(pair(402));
  assert.ok(model.speed(20, 520, occluded) > 0);
  const expanded = catalogInsets({ top: 42, bottom: 20 }, 48, 16);
  assert.equal(model.speed(20, 520, expanded), 0);
  const dock = catalogInsets({ top: 42, bottom: 20 }, 48, 120);
  assert.ok(model.speed(20, 520, dock) > 0);
  assert.deepEqual(model.select(rows, 20, 520, expanded).keys, ['under bar']);
  model.move(pair(150));
  assert.ok(model.speed(20, 520, occluded) < 0);
  assert.deepEqual(
    model.select([{ key: 'behind title', top: -20, bottom: 60 }], 20, 520, occluded).keys,
    [],
  );
});

const view = (y: number, height: number) => ({
  measure: async () => ({
    pagePosition: { x: 0, y },
    bounds: { origin: { x: 0, y: 0 }, size: { width: 360, height } },
  }),
});

test('a sweep checks rows while dragging; cancellation discards only a selection it started', async () => {
  for (const mode of ['start', 'extend', 'cancel', 'cancel-extend']) {
    const previous = mode.endsWith('extend') ? ['earlier'] : [];
    const selected = [...previous];
    const stroke = scrollingSelectionStroke(
      pair(100),
      360,
      scrollViewport(
        { ...view(0, 500), scrollTo: () => assert.fail('away from the edge') },
        () => 0,
        () => inset,
      ),
      () => ['a', 'b', 'c'].map((key, i) => ({ key, view: view(60 + i * 60, 60) })),
      () => true,
      (keys) => {
        const starting = !selected.length;
        selected.push(...keys);
        if (starting)
          return () => {
            selected.length = 0;
          };
      },
    )!;
    stroke.move(pair(105));
    assert.deepEqual(selected, previous);
    await new Promise((resolve) => setImmediate(resolve));
    stroke.move(pair(110));
    assert.deepEqual(selected, previous);
    stroke.move(pair(160));
    assert.deepEqual(selected, [...previous, 'a', 'b']);
    await new Promise((resolve) => setImmediate(resolve));
    stroke.move(pair(210));
    assert.deepEqual(selected, [...previous, 'a', 'b', 'c']);
    if (mode.startsWith('cancel')) stroke.cancel();
    stroke.finish();
    assert.deepEqual(selected, mode === 'cancel' ? [] : [...previous, 'a', 'b', 'c']);
  }
});

for (const when of ['during', 'after']) {
  test(`lift includes the newly mounted edge row when scrolling ${when} selection layout`, async () => {
    let offset = 0;
    const selected: string[] = [];
    const stroke = scrollingSelectionStroke(
      pair(60),
      360,
      scrollViewport(
        { ...view(0, 300), scrollTo: () => assert.fail('manual scroll') },
        () => offset,
        () => ({ top: 0, bottom: 0 }),
      ),
      () =>
        Array.from({ length: 7 }, (_, i) => {
          const key = Math.floor(offset / 40) + i;
          return { key: String(key), view: view(key * 40 - offset, 40) };
        }),
      () => true,
      (keys) => {
        selected.push(...keys);
      },
    )!;
    const flush = () => new Promise((resolve) => setImmediate(resolve));
    await flush();
    stroke.move(pair(243));
    assert.deepEqual(selected, ['1', '2', '3', '4', '5', '6']);
    if (when === 'after') await flush();
    offset = 40;
    stroke.scroll(offset);
    await flush();
    assert.deepEqual(selected, ['1', '2', '3', '4', '5', '6', '7']);
    stroke.finish();
    assert.deepEqual(selected, ['1', '2', '3', '4', '5', '6', '7']);
  });
}

test('the first drag stops at the remaining file slots before release', async () => {
  const quotes = [fileQuote('already.ts')];
  let selected: string[] = [];
  const stroke = scrollingSelectionStroke(
    pair(60),
    360,
    scrollViewport(
      { ...view(0, 300), scrollTo: () => assert.fail('file quota exhausted') },
      () => 0,
      () => ({ top: 0, bottom: 0 }),
    ),
    () =>
      ['a.ts', undefined, 'already.ts', 'b.ts', 'c.ts'].map((key, i) => ({
        key,
        view: view(40 + i * 50, 50),
      })),
    () => selected.length + quotes.length < 3,
    (paths) => {
      selected = selectFiles(selected, paths, quotes, 3);
    },
  )!;
  await new Promise((resolve) => setImmediate(resolve));
  stroke.move(pair(310));
  assert.deepEqual(selected, ['a.ts', 'b.ts']);
  stroke.finish();
  assert.deepEqual(selected, ['a.ts', 'b.ts']);
});

test('a continuous edge sweep selects the next catalog page without retoggling', () => {
  let keys = Array.from({ length: 10 }, (_, i) => String(i));
  const window = catalogKeyWindow(1, () => keys);
  const model = sweep(60, 0);
  const selected: string[] = [];
  model.move(pair(190));
  for (let offset = 0; offset <= 560; offset += 10) {
    if (offset === 60) keys = Array.from({ length: 20 }, (_, i) => String(i));
    model.scroll(offset);
    const center = window.center(Math.floor((190 + offset) / 40));
    const frames: Frame[] = [];
    for (let i = center - 6; i <= center + 6; i++) {
      const key = window.key(i);
      if (key !== undefined) frames.push({ key, top: i * 40, bottom: (i + 1) * 40 });
    }
    selected.push(...model.select(frames, 0, 200, { top: 0, bottom: 0 }).keys);
  }
  assert.deepEqual(
    selected,
    Array.from({ length: 18 }, (_, i) => String(i + 1)),
  );
  model.move(pair(60));
  model.scroll(0);
  const firstPage = keys.slice(0, 10).map((key, i) => ({
    key,
    top: i * 40,
    bottom: (i + 1) * 40,
  }));
  assert.deepEqual(model.select(firstPage, 0, 200, { top: 0, bottom: 0 }).keys, []);
});

test('a catalog update keeps the focused key when rows are inserted ahead of it', () => {
  let keys = ['a', 'b', 'c'];
  const window = catalogKeyWindow(1, () => keys);
  assert.equal(window.key(window.center()), 'b');
  keys = ['x', 'a', 'b', 'c', 'd'];
  const focus = window.center(1);
  assert.equal(focus, 2);
  assert.deepEqual(
    [window.key(focus - 1), window.key(focus), window.key(focus + 1)],
    ['a', 'b', 'c'],
  );
  assert.equal(window.key(window.center(focus)), 'b');
});
