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
import { contextPinFolded } from '../app/screens/chats/chatWorkspaceChrome.ts';
import { createReadingDrag, firstVisibleReplyKey } from '../app/screens/chats/readingDrag.ts';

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

test('a Baka task keeps its line count through a slow reversal across the latest boundary', () => {
  const drag = createReadingDrag();
  let folded = false;
  let distance = 80;
  drag.start();
  for (const target of [0, 65, 63, 66, 64, 20, 36, 65, 0]) {
    while (distance !== target) {
      const delta = Math.sign(distance - target);
      distance -= delta;
      folded = drag.move(folded, delta, 500 - distance, 1000, 500);
      assert.equal(contextPinFolded('baka-work', folded, 343, 1), true);
      assert.equal(contextPinFolded('baka-work', folded, 288, 1), false);
      assert.equal(contextPinFolded('baka-work', folded, 358, 1.5), false);
      assert.equal(contextPinFolded('goal', folded, 343, 1), folded);
    }
  }
});
