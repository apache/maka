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
import { createSidebarHoverCore, SIDEBAR_HOVER_CLOSE_DELAY_MS } from '../app/sidebarHoverCore.ts';

function desktopPeek(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const changes = [];
  const core = createSidebarHoverCore('desktop', (shown) => changes.push(shown));
  assert.ok(core);
  const shown = () => changes.at(-1) ?? false;
  return { core, changes, shown, tick: (ms) => t.mock.timers.tick(ms) };
}

test('hover-peek exists only on the desktop idiom', () => {
  for (const idiom of ['phone', 'tablet', 'terminal', 'tv', 'web', '']) {
    assert.equal(
      createSidebarHoverCore(idiom, () => assert.fail(`${idiom} must never float the sidebar`)),
      null,
      idiom,
    );
  }
});

test('the collapsed sidebar floats on enter and closes after the delay once the pointer leaves', (t) => {
  const { core, changes, shown, tick } = desktopPeek(t);
  core.hover(true);
  assert.deepEqual(changes, [], 'nothing floats while the sidebar may not');

  core.hover(false);
  core.setAvailable(true);
  core.hover(true);
  assert.equal(shown(), true);

  core.hover(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS - 1);
  assert.equal(shown(), true, 'the gap between the toggle and the sidebar keeps it open');
  core.hover(true);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 2);
  assert.equal(shown(), true, 'coming back inside cancels the pending close');

  core.hover(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS);
  assert.deepEqual(changes, [true, false]);
});

test('the toggle and the floating sidebar share one hover region', (t) => {
  const { core, changes, tick } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.hover(false);
  core.hover(true);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 3);
  assert.deepEqual(changes, [true]);
});

test('collapsing under the pointer does not spring the sidebar back until the pointer leaves', (t) => {
  const { core, changes, shown } = desktopPeek(t);
  core.hover(true);
  core.setAvailable(true);
  core.hover(true);
  assert.deepEqual(changes, [], 'the click that collapsed it keeps it collapsed');

  core.hover(false);
  core.hover(true);
  assert.equal(shown(), true, 'a fresh enter floats it');
});

test('a menu, popover or dialog holds the floating sidebar open past the pointer', (t) => {
  const { core, changes, shown, tick } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.setHeld(true);
  core.hover(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 5);
  assert.equal(shown(), true, 'a menu reaching past the sidebar does not close it');

  core.setHeld(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS - 1);
  assert.equal(shown(), true);
  tick(1);
  assert.deepEqual(
    changes,
    [true, false],
    'released with the pointer away, it closes after the delay',
  );

  core.hover(true);
  core.setHeld(true);
  core.setHeld(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 5);
  assert.equal(shown(), true, 'released with the pointer inside, it stays');
});

test('nothing floats while held, nor right after the hold ends under the pointer', (t) => {
  const { core, changes, shown } = desktopPeek(t);
  core.setAvailable(true);
  core.setHeld(true);
  core.hover(true);
  assert.deepEqual(changes, [], 'a dialog above the window keeps the sidebar collapsed');

  core.setHeld(false);
  core.hover(true);
  assert.deepEqual(changes, [], 'the dialog closing under the pointer does not pop the sidebar');
  core.hover(false);
  core.hover(true);
  assert.equal(shown(), true);
});

test('docking, compact layouts and hidden panes close the floating sidebar at once', (t) => {
  const { core, changes, tick } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.hover(false);
  core.setAvailable(false);
  assert.deepEqual(changes, [true, false], 'closed without waiting for the delay');
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 5);
  assert.deepEqual(changes, [true, false], 'the cancelled close never fires late');

  core.hover(true);
  assert.deepEqual(changes, [true, false], 'unavailable, entering does not float it');
});

test('an explicit toggle closes the floating sidebar and cancels its pending close', (t) => {
  const { core, changes, tick } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.hover(false);
  core.close();
  assert.deepEqual(changes, [true, false]);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 5);
  assert.deepEqual(changes, [true, false]);
});

test('dispose cancels the pending close and ignores every later event', (t) => {
  const { core, changes, tick } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.hover(false);
  core.dispose();
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 5);
  core.hover(true);
  core.setHeld(false);
  core.setAvailable(false);
  core.close();
  assert.deepEqual(changes, [true]);
});
