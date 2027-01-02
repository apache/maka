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
import {
  createPromptReveal,
  createReadingDrag,
  firstVisibleReplyKey,
} from '../app/screens/chats/readingDrag.ts';

test('only direct dragging folds context, with a shorter reverse stroke to restore', () => {
  const drag = createReadingDrag();
  assert.equal(drag.move(false, 100, 100, 1000, 500), false);
  drag.start();
  assert.equal(drag.move(false, 30, 130, 1000, 500), false);
  assert.equal(drag.move(false, 0, 230, 1100, 500), false);
  assert.equal(drag.move(false, 20, 250, 1100, 500), true);
  assert.equal(drag.move(true, -5, 245, 1100, 500), true);
  assert.equal(drag.move(true, -15, 230, 1100, 500), false);
  drag.end();
  assert.equal(drag.move(false, 200, 430, 1100, 500), false);
});

test('bounce does not count as reading, and reaching the start restores context', () => {
  const drag = createReadingDrag();
  drag.start();
  assert.equal(drag.move(false, 60, 60, 500, 500), false);
  assert.equal(drag.move(false, 65, 5, 1000, 500), false);
  assert.equal(drag.move(false, 60, 550, 1000, 500), false);
  drag.end();
  drag.start();
  assert.equal(drag.move(true, -50, 500, 1000, 500), true);
  assert.equal(drag.move(true, -5, 0, 1000, 500), false);
});

test('a glide, instant jump or pull into top bounce restores without starting a drag', () => {
  const drag = createReadingDrag();
  assert.equal(drag.move(true, -120, 0, 1000, 500), false);
  assert.equal(drag.move(true, 0, 1, 1000, 500), false);
  assert.equal(drag.move(false, 100, 101, 1000, 500), false);
  drag.start();
  assert.equal(drag.move(true, -30, -30, 1000, 500), false);
  assert.equal(drag.move(false, 40, 10, 1000, 500), false);
});

test('content shrink and viewport growth restore without a scroll event', () => {
  const drag = createReadingDrag();
  drag.start();
  assert.equal(drag.move(false, 48, 148, 1000, 500), true);
  drag.end();
  assert.equal(drag.contentHeight(true, 900), true);
  assert.equal(drag.contentHeight(true, 501), false);
  assert.equal(drag.canScroll(), false);
  assert.equal(drag.contentHeight(false, 1000), false);
  assert.equal(drag.canScroll(), true);
  assert.equal(drag.viewportHeight(true, 1050), false);
  assert.equal(drag.viewportHeight(false, 500), false);
  assert.equal(drag.move(true, 0, 20, 499, 500), false);
});

test('only in-drag travel counts through the release sample in either direction', () => {
  const drag = createReadingDrag();
  assert.equal(drag.move(false, 60, 60, 1000, 500), false);
  drag.start();
  assert.equal(drag.move(false, 40, 100, 1000, 500), false);
  assert.equal(drag.move(false, 8, 108, 1000, 500), true);
  drag.end();
  assert.equal(drag.move(true, -50, 58, 1000, 500), true);
  drag.start();
  assert.equal(drag.move(true, -12, 46, 1000, 500), true);
  assert.equal(drag.move(true, -6, 40, 1000, 500), false);
});

test('the first visible reply follows the current rows, even without a new range event', () => {
  const turns = [
    { key: 'A', role: 'assistant' },
    { key: 'prompt', role: 'user' },
    { key: 'C', role: 'assistant' },
    { key: 'D', role: 'assistant' },
  ] as const;
  const range = [1, 3] as const;
  assert.equal(firstVisibleReplyKey(turns, range), 'C');
  assert.equal(
    firstVisibleReplyKey([turns[0], turns[1], { key: 'new', role: 'assistant' }], range),
    'new',
  );
  assert.equal(firstVisibleReplyKey(turns.slice(0, 2), range), undefined);
  assert.equal(firstVisibleReplyKey(turns, [1, 1]), undefined);
  assert.equal(firstVisibleReplyKey(turns, [0, 3]), 'A');
  assert.equal(firstVisibleReplyKey(turns, undefined), undefined);
});

test('only sustained direct travel toward history reveals the index', () => {
  const changes: boolean[] = [];
  const rail = createPromptReveal((visible) => changes.push(visible));
  rail.move(-500, 100, 600);
  rail.start();
  rail.move(-80, -80, 0);
  rail.move(-100, 600, 600);
  rail.move(-80, -60, 600);
  rail.release();
  rail.move(-500, 100, 600);
  rail.stop();
  assert.deepEqual(changes, []);
  rail.start();
  rail.move(90, 400, 600);
  rail.move(-30, 370, 600);
  rail.move(20, 390, 600);
  rail.move(0, 700, 1200);
  rail.move(-30, 670, 1200);
  assert.deepEqual(changes, []);
  rail.move(-10, 660, 1200);
  assert.deepEqual(changes, [true]);
  rail.reset();
});

test('a reader can catch the index after momentum and scrub past its idle timeout', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const changes: boolean[] = [];
  const rail = createPromptReveal((visible) => changes.push(visible));
  rail.start();
  rail.move(-80, 420, 500);
  rail.release();
  t.mock.timers.tick(3000);
  rail.stop();
  t.mock.timers.tick(1600);
  rail.scrub(true);
  rail.stop();
  t.mock.timers.tick(5000);
  assert.deepEqual(changes, [true]);
  rail.scrub(false);
  t.mock.timers.tick(1600);
  rail.start();
  t.mock.timers.tick(1000);
  rail.release();
  rail.stop();
  t.mock.timers.tick(1600);
  assert.deepEqual(changes, [true]);
  t.mock.timers.tick(1000);
  assert.deepEqual(changes, [true, false]);
});

test('near the tail the rail stays out of the way and a return cancels its timeout', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const changes: boolean[] = [];
  const rail = createPromptReveal((visible) => changes.push(visible));
  rail.start();
  rail.move(-50, 450, 500);
  assert.deepEqual(changes, []);
  rail.move(-40, 410, 500);
  rail.release();
  rail.stop();
  rail.move(26, 436, 500);
  assert.deepEqual(changes, [true, false]);
  t.mock.timers.tick(3000);
  assert.deepEqual(changes, [true, false]);
});
