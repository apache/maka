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
  createHistoryEnd,
  historyScrollMovement,
} from '../../../../plugins/agent/conversations/ui/historyEnd.ts';

test('an elastic pull signals its edge without reversing direction on rebound', () => {
  const movements = (offsets) =>
    offsets.slice(1).map((y, i) => historyScrollMovement(y, y - offsets[i], 600));
  assert.deepEqual(movements([0, -16, -8, 0, 10]), [-16, 0, 0, 10]);
  assert.deepEqual(movements([600, 616, 608, 600, 590]), [16, 0, 0, -10]);
  assert.deepEqual(movements([0.5, -16, -8, 0.5, 0.75]), [-16.5, 0, 0, 0.25]);
  assert.deepEqual(movements([599.5, 616, 608, 599.5, 599.25]), [16.5, 0, 0, -0.25]);
  assert.deepEqual(movements([-8, 0.75]), [0.75]);
  assert.deepEqual(movements([608, 599.25]), [-0.75]);
  assert.deepEqual(movements([-16, 4]), [4]);
  assert.deepEqual(movements([616, 596]), [-4]);
});

function conversation() {
  return createHistoryEnd({
    signal(value) {
      return Object.assign(() => value, {
        set: (next) => {
          value = next;
        },
      });
    },
    untracked: (read) => read(),
  });
}

const size = { width: 800, height: 400 };
const scroll = { size, contentSize: { width: 800, height: 700 }, offset: { y: 100 } };

test('a taller viewport reaches the end without a scroll and streaming growth does not flash Latest', () => {
  const list = conversation();
  list.onLayout(size);
  list.onScroll(scroll);
  assert.equal(list.historyBelow(), true);
  assert.equal(list.historyAwayFromEnd(), true);
  assert.equal(list.maxOffset, 300);

  list.onLayout({ width: 800, height: 600 });
  assert.equal(list.historyBelow(), false);
  assert.equal(list.historyAwayFromEnd(), false);
  assert.equal(list.maxOffset, 100);

  list.onContentSizeChange(900);
  assert.equal(list.historyBelow(), false);
  assert.equal(list.historyAwayFromEnd(), false);
  assert.equal(list.maxOffset, 300);
});

test('content arriving before the first layout cannot settle against the placeholder viewport', () => {
  const list = conversation();
  list.onScroll(scroll);
  list.onContentSizeChange(280);
  assert.equal(list.historyBelow(), true);
  assert.equal(list.historyAwayFromEnd(), true);
  assert.equal(list.maxOffset, 300);
  list.onLayout(size);
  assert.equal(list.maxOffset, 0);
  assert.equal(list.historyAwayFromEnd(), false);
});

test('a taller, narrower viewport keeps Latest until reflow actually reaches the end', () => {
  const list = conversation();
  list.onLayout(size);
  list.onScroll(scroll);
  list.onLayout({ width: 500, height: 600 });
  assert.equal(list.historyAwayFromEnd(), true);
  assert.equal(list.historyBelow(), true);
  assert.equal(list.maxOffset, 300);
  list.onContentSizeChange(950);
  assert.equal(list.historyAwayFromEnd(), true);
  assert.equal(list.maxOffset, 350);

  list.onLayout({ width: 450, height: 900 });
  assert.equal(list.historyAwayFromEnd(), true);
  list.onContentSizeChange(1000);
  assert.equal(list.historyAwayFromEnd(), false);
  assert.equal(list.historyBelow(), false);
  assert.equal(list.maxOffset, 100);
});

test('a newly mounted conversation waits for its own content measurement', () => {
  const first = conversation();
  first.onLayout(size);
  first.onContentSizeChange(900);
  const second = conversation();
  second.onLayout(size);
  assert.equal(second.maxOffset, 0);
  second.onContentSizeChange(600);
  assert.equal(second.maxOffset, 200);
  first.onLayout({ width: 800, height: 500 });
  assert.equal(first.maxOffset, 400);
});

test('initial fill follows unread messages first and stops when the viewport can scroll', () => {
  const list = conversation();
  assert.equal(list.fillEdge(false), null);
  list.onLayout(size);
  assert.equal(list.fillEdge(true), null);
  list.onContentSizeChange(200);
  assert.equal(list.fillEdge(true), 'after');
  assert.equal(list.fillEdge(false), 'before');
  list.onContentSizeChange(401);
  assert.equal(list.fillEdge(true), null);
  assert.equal(list.fillEdge(false), null);
  list.onLayout({ width: 600, height: 500 });
  assert.equal(list.fillEdge(false), null);
});
