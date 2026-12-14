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
import { createReadingDrag } from '../app/screens/chats/readingDrag.ts';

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

test('reply follows the unobscured reading baseline, not the raw viewable range', async () => {
  const { readingReply } = await import('../app/screens/chats/readingReply.ts');
  const items = [{ key: 'A' }, { key: 'prompt' }, { key: 'C' }];
  const frames = [
    { index: 0, key: 'A', top: -200, bottom: 30 },
    { index: 2, key: 'C', top: 100, bottom: 600 },
  ];
  assert.equal(readingReply(items, frames, 140, 700), 'C');
  assert.equal(readingReply(items, frames, 80, 700), 'C');
  assert.equal(readingReply(items, frames, 0, 700), 'A');
  assert.equal(readingReply(items, frames, 700, 900), undefined);
  items[2] = { key: 'new' };
  assert.equal(readingReply(items, frames, 140, 700), undefined);
  frames[1].key = 'new';
  assert.equal(readingReply(items, frames, 140, 700), 'new');
});
