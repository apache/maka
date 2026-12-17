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

test('the threshold ticks once, but only the release commits a reply', () => {
  let ticks = 0;
  const swipe = createReplySwipe(
    () => true,
    () => ticks++,
  );
  swipe.start(250, -12);
  swipe.move(200);
  assert.equal(ticks, 0);
  swipe.move(170);
  assert.equal(ticks, 1);
  swipe.move(220);
  swipe.move(150);
  assert.equal(swipe.end(-100, false), true);
  assert.equal(ticks, 1);
  assert.equal(swipe.end(-100, false), false);
});

test('time peeks, retreat and cancellation do not reply', () => {
  let ticks = 0;
  const swipe = createReplySwipe(
    () => true,
    () => ticks++,
  );
  swipe.start(250, -14);
  assert.equal(swipe.end(-54, false), false);
  assert.equal(ticks, 0);
  swipe.start(250, -12);
  swipe.move(120);
  assert.equal(swipe.end(-25, false), false);
  swipe.start(250, -90);
  assert.equal(swipe.end(-90, true), false);
  assert.equal(ticks, 2);
});

test('time-only swipes never tick or reply; release rechecks eligibility', () => {
  let allowed = false;
  const swipe = createReplySwipe(
    () => allowed,
    () => assert.fail('unexpected impact'),
  );
  swipe.start(200, -15);
  swipe.move(100);
  assert.equal(swipe.end(-100, false), false);
  allowed = true;
  swipe.start(200, -15);
  allowed = false;
  assert.equal(swipe.end(-90, false), false);
});
