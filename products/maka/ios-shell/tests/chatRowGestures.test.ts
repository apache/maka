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

test('vertical sweep waits for another row, covers skipped rows and never toggles on reversal', () => {
  const stroke = selectionStroke(pair(104), 390)!;
  stroke.layout(rows);
  stroke.move(pair(136));
  assert.deepEqual(stroke.crossed(), []);
  stroke.move(pair(310).reverse());
  assert.deepEqual(stroke.crossed(), ['b', 'c', 'd']);
  stroke.move(pair(20));
  assert.deepEqual(stroke.crossed(), ['a']);
  stroke.move(pair(300));
  assert.deepEqual(stroke.crossed(), []);
});

test('one finger, edge gestures, horizontal movement, pinch and third touches do not select', () => {
  assert.equal(selectionStroke(pair(40).slice(1), 390), undefined);
  assert.equal(selectionStroke(pair(40, 12), 390), undefined);
  for (const points of [pair(45, 180), [pair(40)[0], pair(180)[1]], [...pair(120), pair(140)[0]]]) {
    const stroke = selectionStroke(pair(40), 390)!;
    stroke.layout(rows);
    stroke.move(points);
    assert.equal(stroke.cancelled, true);
    stroke.move(pair(220));
    assert.deepEqual(stroke.crossed(), []);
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

test('defer responder capture until two measured rows and parallel vertical movement', () => {
  const stroke = selectionStroke(pair(40), 390)!;
  assert.equal(stroke.move(pair(45)), false);
  stroke.layout(rows);
  assert.equal(stroke.move(pair(48, 94)), false);
  assert.equal(stroke.move(pair(50)), true);
  assert.deepEqual(stroke.crossed(), []);
  stroke.move(pair(140));
  assert.deepEqual(stroke.crossed(), ['a', 'b']);
});

test('a missing starting row or lone measured row cannot own a stroke', () => {
  for (const frames of [[], rows.slice(0, 1), rows.slice(1)]) {
    const stroke = selectionStroke(pair(40), 390)!;
    stroke.layout(frames);
    assert.equal(stroke.cancelled, true);
    stroke.move(pair(300));
    assert.deepEqual(stroke.crossed(), []);
  }
});

test('releasing a starting stroke selects its entire path even after reversing', () => {
  const stroke = selectionStroke(pair(104), 390)!;
  stroke.layout(rows);
  stroke.move(pair(310));
  stroke.move(pair(20));
  assert.deepEqual(stroke.crossed(), ['a', 'b', 'c', 'd']);
});
