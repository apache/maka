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
import { test, type TestContext } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { selectionStroke, nearbyRows } from '../app/screens/chats/selectionStroke.ts';

function fingers(pageY: number) {
  return [1, 2].map((identifier) => ({
    identifier,
    pageY,
    pageX: 100 + identifier * 40,
    pointerType: 'touch' as const,
  }));
}

function gesture(t: TestContext, limit = 20, virtual = false) {
  const ticks = new Map<number, () => void>();
  let id = 0;
  Object.assign(globalThis, {
    requestAnimationFrame(fn: () => void) {
      ticks.set(++id, fn);
      return id;
    },
    cancelAnimationFrame(id: number) {
      ticks.delete(id);
    },
  });
  t.after(() => {
    Reflect.deleteProperty(globalThis, 'requestAnimationFrame');
    Reflect.deleteProperty(globalThis, 'cancelAnimationFrame');
  });
  const selected: string[] = [];
  const commands: number[] = [];
  let y = 400;
  const frame = (top: number, height: number) => ({
    bounds: { origin: { x: 0, y: top }, size: { height, width: 360 } },
    pagePosition: { x: 0, y: top },
  });
  const row = (index: number) => ({
    key: index === 14 ? undefined : String(index),
    view: { measure: async () => frame(40 + 50 * index - y, 50) },
  });
  const stroke = selectionStroke(
    fingers(190),
    360,
    {
      ref: {
        measure: async () => frame(40, 300),
        scrollTo({ y: target, animated }) {
          assert.equal(animated, false);
          commands.push(target!);
        },
      },
      offset: () => y,
      insets: () => ({ top: 30, bottom: 30 }),
    },
    virtual
      ? () => Array.from({ length: 8 }, (_, i) => row(Math.floor(y / 50) + i))
      : nearbyRows(11, 7, row),
    () => selected.length < limit,
    (keys) => selected.push(...keys),
  )!;
  return {
    stroke,
    selected,
    commands,
    ticks,
    async advance(clamped = false) {
      assert.equal(ticks.size, 1);
      const [id, fn] = ticks.entries().next().value!;
      ticks.delete(id);
      fn();
      if (!clamped) y = commands.at(-1)!;
      stroke.scroll();
      await setImmediate();
    },
  };
}

test('holding the edge sweeps past the initial viewport once, skipping unavailable rows', async (t) => {
  const { stroke, selected, commands, ticks, advance } = gesture(t);
  stroke.move(fingers(306));
  await setImmediate();
  for (let i = 0; i < 10; i++) stroke.move(fingers(306));
  assert.deepEqual(selected, ['11', '12', '13']);
  for (let i = 0; i < 36; i++) await advance();
  assert.ok(commands[0] > 400);
  assert.deepEqual(selected, ['11', '12', '13', '15', '16', '17', '18', '19', '20', '21']);
  stroke.move(fingers(75));
  await advance();
  assert.ok(commands.at(-1)! < commands.at(-2)!);
  stroke.cancel();
  assert.equal(ticks.size, 0);
});

test('returning to the middle stops scrolling; losing a finger cancels the gesture', async (t) => {
  const { stroke, ticks, advance, commands } = gesture(t);
  stroke.move(fingers(78));
  await setImmediate();
  await advance();
  assert.ok(commands[0] < 400);
  stroke.move(fingers(210));
  assert.equal(ticks.size, 0);
  assert.equal(commands.length, 1);
  stroke.move(fingers(78));
  assert.equal(ticks.size, 1);
  stroke.move(fingers(78).slice(1));
  assert.equal(ticks.size, 0);
});

test('termination before layout cannot select or start scrolling', async (t) => {
  const { stroke, ticks, selected } = gesture(t);
  stroke.move(fingers(78));
  stroke.cancel();
  await setImmediate();
  assert.deepEqual(selected, []);
  assert.equal(ticks.size, 0);
});

test('dragging over the dock cannot spend slots on hidden rows or scroll past the quota', async (t) => {
  const { stroke, selected, ticks } = gesture(t, 3);
  stroke.move(fingers(480));
  await setImmediate();
  assert.deepEqual(selected, ['11', '12', '13']);
  assert.equal(ticks.size, 0);
});

test('recycled message rows keep joining the sweep until the native offset clamps', async (t) => {
  const { stroke, selected, ticks, advance } = gesture(t, 20, true);
  stroke.move(fingers(305));
  await setImmediate();
  for (let i = 0; i < 60 && !selected.includes('20'); i++) await advance();
  assert.deepEqual(selected, ['11', '12', '13', '15', '16', '17', '18', '19', '20']);
  await advance(true);
  assert.equal(ticks.size, 0);
});
