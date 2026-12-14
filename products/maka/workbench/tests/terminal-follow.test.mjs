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
import { createTerminalFollow } from '../app/terminalFollow.ts';

const LINE = 19;
const ROWS = 24;
const end = (totalRows) => Math.max(0, totalRows - ROWS);
const wheel = (follow, totalRows, ...ys) => {
  follow.intent(totalRows, ROWS);
  for (const y of ys) follow.scrolled(y * LINE, totalRows, ROWS);
  follow.scrollEnd(ys.at(-1) * LINE, totalRows, ROWS);
};

test('idle and delayed programmatic reports never disturb following or reading', () => {
  const follow = createTerminalFollow(LINE);
  follow.scrolled((end(40) - 5) * LINE, 40, ROWS);
  assert.equal(follow.state.atBottom, true);

  // Return to the bottom after scrolling up; a stale scrollToEnd report for
  // an earlier batch arriving after the grid grew must not stop following.
  wheel(follow, 40, end(40) - 6);
  wheel(follow, 40, end(40) - 2, end(40));
  assert.equal(follow.state.atBottom, true);
  assert.equal(follow.active(), false);
  follow.scrolled(end(30) * LINE, 40, ROWS);
  assert.equal(follow.state.atBottom, true);
  assert.equal(follow.displayOffset(40, ROWS), 0);

  // While reading, programmatic reports must not move the anchored top row.
  wheel(follow, 40, end(40) - 10);
  follow.scrolled(end(40) * LINE, 50, ROWS);
  assert.equal(follow.state.atBottom, false);
  assert.equal(follow.displayOffset(50, ROWS), 20);
});

test('reading history stays top-anchored across growth, shrink, and fractional offsets', () => {
  const follow = createTerminalFollow(LINE);
  const y = 6 * LINE + 15;
  follow.intent(40, ROWS);
  follow.scrolled(y, 40, ROWS);
  follow.scrollEnd(y, 40, ROWS);
  assert.equal(follow.state.atBottom, false);
  assert.equal(follow.displayOffset(40, ROWS), 10);
  assert.equal(follow.displayOffset(60, ROWS), 30);
  assert.equal(follow.clampViewport(y, 60, ROWS), null);

  // Shrinking clamps the viewport only once the grid is shorter than y.
  assert.equal(follow.displayOffset(34, ROWS), 4);
  assert.equal(follow.clampViewport(y, 20, ROWS), 0);
  assert.equal(follow.displayOffset(20, ROWS), 0);
  assert.equal(follow.state.atBottom, false);
});

test('streaming wheel resumes at the gesture-start bottom but keeps reading one row above', () => {
  const follow = createTerminalFollow(LINE);
  wheel(follow, 40, end(40) - 10);
  // Glide clamped to batch 40 while output grew to 46.
  follow.intent(40, ROWS);
  follow.scrolled(end(40) * LINE, 46, ROWS);
  follow.scrollEnd(end(40) * LINE, 46, ROWS);
  assert.equal(follow.state.atBottom, true);
  assert.equal(follow.displayOffset(46, ROWS), 0);
  // A report restating the rest after ScrollEnd is ignored.
  follow.scrolled(end(40) * LINE, 46, ROWS);
  assert.equal(follow.state.atBottom, true);

  // Wheeling one row up from the bottom stays reading even while output grows.
  follow.intent(100, ROWS);
  follow.scrolled((end(100) - 1) * LINE, 200, ROWS);
  follow.scrollEnd((end(100) - 1) * LINE, 200, ROWS);
  assert.equal(follow.state.atBottom, false);
  assert.equal(follow.displayOffset(200, ROWS), end(200) - (end(100) - 1));
});

test('streaming drag settles against the current bottom, not the gesture-start bottom', () => {
  const follow = createTerminalFollow(LINE);
  follow.restore(false, 50 * LINE);
  follow.dragStart();
  assert.equal(follow.active(), true);
  // Output grows to 200 rows; releasing mid-track past the old bottom keeps reading.
  follow.scrolled(80 * LINE, 200, ROWS);
  follow.scrollEnd(80 * LINE, 200, ROWS);
  assert.equal(follow.active(), false);
  assert.equal(follow.state.atBottom, false);
  assert.equal(follow.displayOffset(200, ROWS), end(200) - 80);

  // Dragging to the actual current bottom resumes following.
  follow.dragStart();
  follow.scrolled(end(200) * LINE, 200, ROWS);
  follow.scrollEnd(end(200) * LINE, 200, ROWS);
  assert.equal(follow.state.atBottom, true);
});

test('edge wheel abandonment and late ScrollEnd preserve state', () => {
  const follow = createTerminalFollow(LINE);
  // Pure edge wheel at bottom never moves; abandoning keeps following.
  follow.intent(40, ROWS);
  follow.abandon(end(40) * LINE, 46, ROWS);
  assert.equal(follow.active(), false);
  assert.equal(follow.state.atBottom, true);

  // Moved wheel closed by quiet timeout before a late ScrollEnd arrives.
  wheel(follow, 40, end(40) - 10);
  follow.intent(40, ROWS);
  follow.scrolled(end(40) * LINE, 46, ROWS);
  follow.abandon(end(40) * LINE, 46, ROWS);
  assert.equal(follow.state.atBottom, true);
  follow.scrollEnd(end(40) * LINE, 46, ROWS);
  assert.equal(follow.state.atBottom, true);
  assert.equal(follow.displayOffset(46, ROWS), 0);
});

test('shift+pageup and shift+pagedown navigate directly and ignore late ScrollEnd', () => {
  const follow = createTerminalFollow(LINE);
  follow.pageUp(60, ROWS);
  const reading = follow.physicalY(60, ROWS);
  assert.equal(follow.state.atBottom, false);
  assert.equal(reading, (end(60) - ROWS) * LINE);
  follow.scrolled(end(60) * LINE, 60, ROWS);
  follow.scrollEnd(end(60) * LINE, 60, ROWS);
  assert.equal(follow.state.atBottom, false);
  assert.equal(follow.physicalY(60, ROWS), reading);

  follow.pageDown(60, ROWS);
  assert.equal(follow.state.atBottom, true);
  assert.equal(follow.displayOffset(60, ROWS), 0);

  // A pane shorter than its viewport keeps following on PageUp.
  follow.pageUp(5, ROWS);
  assert.equal(follow.state.atBottom, true);
});

test('remount preserves reading on short panes and reset returns to following', () => {
  const follow = createTerminalFollow(LINE);
  follow.restore(false, 15 * LINE);
  assert.equal(follow.state.atBottom, false);
  assert.equal(follow.displayOffset(40, 24), 1);
  assert.equal(follow.displayOffset(40, 15), 10);
  assert.equal(follow.physicalY(40, 15), 15 * LINE);

  follow.reset();
  assert.equal(follow.state.atBottom, true);
  assert.equal(follow.displayOffset(5, ROWS), 0);
});
