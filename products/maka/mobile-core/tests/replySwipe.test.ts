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
import { createReplySwipe } from '../app/screens/chats/replySwipe.ts';

test('impact and release use the displayed pan value, including a re-grab mid-spring', async () => {
  let ticks = 0;
  let offset = -68;
  const swipe = createReplySwipe(
    () => true,
    () => ticks++,
    async () => offset,
  );
  swipe.start();
  await swipe.move();
  assert.equal(ticks, 0);
  assert.equal(swipe.end(offset, false), false);

  // Re-grabbing at -68 only needs another 12 points, not 80.
  swipe.start();
  offset -= 12;
  await swipe.move();
  assert.equal(ticks, 1);
  offset = -30;
  await swipe.move();
  offset = -100;
  await swipe.move();
  assert.equal(swipe.end(offset, false), true);
  assert.equal(ticks, 1);
  assert.equal(swipe.end(offset, false), false);
});

test('retreat and cancellation do not reply; late reads never tick the next drag', async () => {
  let ticks = 0;
  const pending = Promise.withResolvers<number>();
  const swipe = createReplySwipe(
    () => true,
    () => ticks++,
    () => pending.promise,
  );
  swipe.start();
  const move = swipe.move();
  assert.equal(swipe.end(-90, true), false);
  swipe.start();
  pending.resolve(-90);
  await move;
  assert.equal(ticks, 0);
  await swipe.move();
  assert.equal(ticks, 1);
  assert.equal(swipe.end(-25, false), false);
  swipe.start();
  assert.equal(swipe.end(-90, false), true);
  assert.equal(ticks, 2);
});

test('time-only swipes never tick or reply; release rechecks eligibility', async () => {
  let allowed = false;
  const swipe = createReplySwipe(
    () => allowed,
    () => assert.fail('unexpected impact'),
    async () => -100,
  );
  swipe.start();
  await swipe.move();
  assert.equal(swipe.end(-100, false), false);
  allowed = true;
  swipe.start();
  allowed = false;
  assert.equal(swipe.end(-90, false), false);
});
