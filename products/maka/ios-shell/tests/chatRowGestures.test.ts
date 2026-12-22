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
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { selectionStroke } from '../app/screens/chats/selectionStroke.ts';
import { actionWidth, revealOffset, rowReveal } from '../app/screens/chats/chatRowGestures.ts';

const pair = (y: number, x = 80) =>
  [0, 1].map((identifier) => ({
    identifier,
    pointerType: 'touch' as const,
    pageX: x + 60 * identifier,
    pageY: y,
  }));
const rows = [
  { key: 'a', top: 0, bottom: 70 },
  { key: 'b', top: 70, bottom: 152 },
  { key: 'c', top: 190, bottom: 260 },
  { key: 'd', top: 260, bottom: 330 },
];

function capture(points: ReturnType<typeof pair>) {
  const box = (top: number, height: number) => ({
    bounds: { origin: { x: 0, y: top }, size: { height, width: 390 } },
    pagePosition: { x: 0, y: top },
  });
  const batches: string[][] = [];
  const stroke = selectionStroke(
    points,
    390,
    {
      ref: { measure: async () => box(-60, 520), scrollTo: () => assert.fail('not at an edge') },
      offset: () => 0,
      insets: () => ({ top: 0, bottom: 0 }),
    },
    () =>
      rows.map(({ key, top, bottom }) => ({
        key,
        view: { measure: async () => box(top, bottom - top) },
      })),
    () => true,
    (keys) => batches.push(keys),
  );
  return { stroke, batches };
}

test('vertical sweep waits for another row, covers skipped rows and never toggles on reversal', async () => {
  const { stroke, batches } = capture(pair(104));
  assert.ok(stroke);
  await setImmediate();
  stroke.move(pair(136));
  assert.deepEqual(batches, []);
  stroke.move(pair(310).reverse());
  await setImmediate();
  assert.deepEqual(batches, [['b', 'c', 'd']]);
  stroke.move(pair(20));
  assert.deepEqual(batches, [['b', 'c', 'd'], ['a']]);
  stroke.move(pair(300));
  assert.equal(batches.length, 2);
});

test('one finger, edge gestures, horizontal movement, pinch and third touches do not select', async () => {
  assert.equal(capture(pair(40).slice(1)).stroke, undefined);
  assert.equal(capture(pair(40, 12)).stroke, undefined);
  for (const points of [pair(45, 180), [pair(40)[0], pair(180)[1]], [...pair(120), pair(140)[0]]]) {
    const { stroke, batches } = capture(pair(40));
    assert.ok(stroke);
    await setImmediate();
    stroke.move(points);
    stroke.move(pair(220));
    assert.deepEqual(batches, []);
  }
});

test('a short drag closes, full swipes stop at the available buttons', () => {
  assert.equal(revealOffset(-15, false), 0);
  assert.equal(revealOffset(-390, false), -2 * actionWidth);
  assert.equal(revealOffset(390, false), actionWidth);
  assert.equal(revealOffset(390, true), 0);
});

test('a tap dismisses once, and removing a closing row cannot dismiss its successor', () => {
  const list = rowReveal();
  const closed: string[] = [];
  const first = () => closed.push('first');
  const second = () => closed.push('second');
  list.reveal(first);
  list.reveal(first);
  list.reveal(second);
  assert.deepEqual(closed, ['first']);
  list.forget(first);
  assert.equal(list.dismiss(), true);
  assert.equal(list.dismiss(), false);
  assert.deepEqual(closed, ['first', 'second']);
});
