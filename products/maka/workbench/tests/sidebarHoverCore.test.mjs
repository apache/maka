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
  createHoldRegistry,
  createSidebarHoverCore,
  SIDEBAR_HOVER_CLOSE_DELAY_MS,
  supportsSidebarHoverPeek,
} from '../app/sidebarHoverCore.ts';

function desktopPeek(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const changes = [];
  const waitingChanges = [];
  const core = createSidebarHoverCore(
    { idiom: 'desktop', ownTitleBar: true },
    (shown) => changes.push(shown),
    (waiting) => waitingChanges.push(waiting),
  );
  assert.ok(core);
  const shown = () => changes.at(-1) ?? false;
  const waitingForExit = () => waitingChanges.at(-1) ?? false;
  return { core, changes, shown, waitingForExit, tick: (ms) => t.mock.timers.tick(ms) };
}

test('hover-peek exists only on native desktops that own their title bar', () => {
  assert.equal(supportsSidebarHoverPeek('desktop', true), true);
  assert.equal(supportsSidebarHoverPeek('desktop', false), false);
  assert.equal(
    createSidebarHoverCore({ idiom: 'desktop', ownTitleBar: false }, () =>
      assert.fail('desktop web must never float the sidebar'),
    ),
    null,
  );
  for (const idiom of ['phone', 'tablet', 'pad', 'terminal', 'tv', 'web', '']) {
    for (const ownTitleBar of [false, true]) {
      assert.equal(
        createSidebarHoverCore({ idiom, ownTitleBar }, () =>
          assert.fail(`${idiom} must never float the sidebar`),
        ),
        null,
        `${idiom}/ownTitleBar=${ownTitleBar}`,
      );
    }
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
  core.hoverOverlay(true);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 2);
  assert.equal(shown(), true, 'entering the floating overlay cancels the pending close');

  core.hoverOverlay(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS);
  assert.deepEqual(changes, [true, false]);
});

test('the toggle and the floating sidebar share one hover region', (t) => {
  const { core, changes, tick } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.hoverOverlay(true);
  core.hover(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 3);
  assert.deepEqual(changes, [true]);

  core.hover(true);
  core.hoverOverlay(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 3);
  assert.deepEqual(changes, [true]);

  core.hover(false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS);
  assert.deepEqual(changes, [true, false]);
});

test('collapsing under the pointer does not spring the sidebar back until the pointer leaves', (t) => {
  const { core, changes, shown, waitingForExit } = desktopPeek(t);
  core.hover(true);
  core.setAvailable(true);
  assert.equal(waitingForExit(), true);
  core.hover(true);
  assert.deepEqual(changes, [], 'the click that collapsed it keeps it collapsed');

  core.hover(false);
  assert.equal(waitingForExit(), false);
  core.hover(true);
  assert.equal(shown(), true, 'a fresh enter floats it');
});

test('unmounting the floating overlay while hovered does not poison the next hover', (t) => {
  const { core, changes, shown, waitingForExit } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.hoverOverlay(true);
  core.hover(false);
  assert.equal(shown(), true);

  // Clicking Settings or switching workspaces unmounts the overlay without onMouseLeave.
  core.setAvailable(false);
  assert.deepEqual(changes, [true, false]);

  // Returning to the pane with the pointer away must not arm waitForExit.
  core.setAvailable(true);
  assert.equal(waitingForExit(), false);
  core.hover(true);
  assert.deepEqual(changes, [true, false, true], 'the very next hover floats immediately');
});

test('inline title-bar collapse handoff clears waitForExit once the pointer moves outside', (t) => {
  const { core, changes, shown, waitingForExit } = desktopPeek(t);
  // Docked toggle hovered, clicked to collapse: unmount (renderEffect) runs before setAvailable (effect).
  core.hover(true);
  core.triggerUnmounted();
  core.setAvailable(true);
  assert.equal(waitingForExit(), true);

  // Case 1: pointer stays on the newly-mounted Header toggle -> stays suppressed.
  core.hover(true);
  core.notePointerOutside();
  assert.equal(waitingForExit(), true);
  assert.deepEqual(changes, [], 'hovering the replacement toggle stays collapsed');

  core.hover(false);
  assert.equal(waitingForExit(), false);
  core.hover(true);
  assert.equal(shown(), true);

  // Case 2: dock again, collapse under pointer, then flick straight away without touching Header toggle.
  core.setAvailable(false);
  core.hover(true);
  core.setAvailable(true);
  core.triggerUnmounted();
  assert.equal(waitingForExit(), true);

  core.notePointerOutside();
  assert.equal(waitingForExit(), false);
  core.hover(true);
  assert.deepEqual(changes, [true, false, true], 'returning to the toggle floats on first hover');
});

test('a menu, popover or dialog holds the floating sidebar open past the pointer', (t) => {
  const { core, changes, shown, tick } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.hoverOverlay(true);
  core.hover(false);
  core.setHeld(true);
  core.hoverOverlay(false);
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
  const { core, changes, tick, waitingForExit } = desktopPeek(t);
  core.setAvailable(true);
  core.hover(true);
  core.hover(false);
  core.dispose();
  assert.equal(waitingForExit(), false);
  tick(SIDEBAR_HOVER_CLOSE_DELAY_MS * 5);
  core.hover(true);
  core.hoverOverlay(true);
  core.setHeld(false);
  core.setAvailable(false);
  core.close();
  assert.deepEqual(changes, [true]);
});

test('hold registry releases idempotently, never underflows, and rolls back on exception', () => {
  const counts = [];
  const registry = createHoldRegistry((count) => counts.push(count));
  const cleanups = [];
  const releaseA = registry.acquire((fn) => cleanups.push(fn));
  const releaseB = registry.acquire((fn) => cleanups.push(fn));
  assert.equal(registry.size(), 2);
  assert.deepEqual(counts, [1, 2]);

  releaseA();
  releaseA();
  assert.equal(registry.size(), 1, 'duplicate release never decrements another hold');
  assert.deepEqual(counts, [1, 2, 1]);

  cleanups[1]();
  releaseB();
  assert.equal(registry.size(), 0);
  assert.deepEqual(counts, [1, 2, 1, 0]);

  let failOnce = true;
  const throwingCounts = [];
  const throwingRegistry = createHoldRegistry((count) => {
    throwingCounts.push(count);
    if (failOnce && count === 1) {
      failOnce = false;
      throw new Error('downstream effect failure');
    }
  });
  let registeredCleanup;
  assert.throws(
    () =>
      throwingRegistry.acquire((fn) => {
        registeredCleanup = fn;
      }),
    /downstream effect failure/,
  );
  assert.equal(typeof registeredCleanup, 'function', 'cleanup is registered before mutation');
  assert.equal(throwingRegistry.size(), 0, 'failed acquire never leaks a hold');
  assert.deepEqual(throwingCounts, [1, 0]);
  registeredCleanup();
  assert.equal(throwingRegistry.size(), 0);

  const releaseC = throwingRegistry.acquire();
  assert.equal(throwingRegistry.size(), 1);
  throwingRegistry.clear();
  assert.equal(throwingRegistry.size(), 0);
  releaseC();
  assert.equal(throwingRegistry.size(), 0);
});
