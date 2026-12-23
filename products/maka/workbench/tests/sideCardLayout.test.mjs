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
import { drainCleanups } from './settingsTestHost.mjs';

const layout = await import('../app/sideCardLayout.ts');
const { createMessageSelection } = await import('../app/messageSelection.ts');

test('computeFloatingSideCardFrame defaults to top/bottom edge inset when unanchored', () => {
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({ containerHeight: 800, containerTop: 40 }),
    { top: 12, bottom: 12, maxHeight: 776 },
  );
  assert.deepEqual(layout.computeFloatingSideCardFrame({ containerHeight: 800, anchorTop: null }), {
    top: 12,
    bottom: 12,
    maxHeight: 776,
  });
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({ containerHeight: 800, anchorTop: Number.NaN }),
    { top: 12, bottom: 12, maxHeight: 776 },
  );
});

test('computeFloatingSideCardFrame converts page anchorTop to container coordinates and clamps', () => {
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 800,
      containerTop: 40,
      anchorTop: 300,
    }),
    { top: 260, bottom: 12, maxHeight: 528 },
  );

  const bottomClamped = layout.computeFloatingSideCardFrame({
    containerHeight: 800,
    containerTop: 40,
    anchorTop: 760,
  });
  assert.deepEqual(bottomClamped, { top: 508, bottom: 12, maxHeight: 280 });
  assert.equal(bottomClamped.top + bottomClamped.maxHeight + bottomClamped.bottom, 800);

  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 800,
      containerTop: 40,
      anchorTop: 10,
    }),
    { top: 12, bottom: 12, maxHeight: 776 },
  );
});

test('computeFloatingSideCardFrame degrades safely on short or unmeasured containers', () => {
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 200,
      containerTop: 0,
      anchorTop: 150,
    }),
    { top: 12, bottom: 12, maxHeight: 176 },
  );
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 0,
      containerTop: 40,
      anchorTop: 300,
    }),
    { top: 12, bottom: 12, maxHeight: 0 },
  );
});

test('computeFloatingSideCardFrame respects minTop to stay clear of the 48px title bar', () => {
  const minTop = 48 + layout.SIDE_CARD_EDGE_INSET;

  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 800,
      containerTop: 40,
      minTop,
    }),
    { top: 60, bottom: 12, maxHeight: 728 },
  );

  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 800,
      containerTop: 40,
      anchorTop: 65,
      minTop,
    }),
    { top: 60, bottom: 12, maxHeight: 728 },
  );

  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 800,
      containerTop: 40,
      anchorTop: 300,
      minTop,
    }),
    { top: 260, bottom: 12, maxHeight: 528 },
  );

  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 0,
      minTop,
    }),
    { top: 60, bottom: 12, maxHeight: 0 },
  );
});

test('computeFloatingSideCardWidth clamps narrow panes such as CENTER_MIN=384 to preserve insets', () => {
  assert.equal(layout.computeFloatingSideCardWidth(layout.SIDE_CARD_WIDTH, 384), 360);
  assert.equal(
    layout.computeFloatingSideCardWidth(layout.SIDE_CARD_WIDTH, 1200),
    layout.SIDE_CARD_WIDTH,
  );
  assert.equal(
    layout.computeFloatingSideCardWidth(layout.SIDE_CARD_WIDTH, 0),
    layout.SIDE_CARD_WIDTH,
  );
});

test('dock width calculations claim zero horizontal budget for the floating side card', () => {
  const sidebarThreshold = layout.CENTER_DOCK_WIDTH + layout.BROWSER_MIN;
  assert.equal(layout.canDockBrowserWidth(sidebarThreshold, false), true);
  assert.equal(layout.canDockBrowserWidth(sidebarThreshold - 1, false), false);

  const previewThreshold = layout.CENTER_DOCK_WIDTH + layout.PREVIEW_MIN;
  assert.equal(layout.canDockPreviewWidth(previewThreshold), true);
  assert.equal(layout.canDockPreviewWidth(previewThreshold - 1), false);

  const bothThreshold = layout.CENTER_DOCK_WIDTH + layout.BROWSER_MIN + layout.PREVIEW_MIN;
  assert.equal(layout.canDockBrowserWidth(bothThreshold, true), true);
  assert.equal(layout.canDockPreviewWidth(bothThreshold), true);

  const twoPaneWidth = layout.BROWSER_MIN + layout.PREVIEW_MIN + layout.CENTER_MIN * 2;
  assert.equal(layout.sidePaneRoomWidth(twoPaneWidth, true, true), 1);
});

test('messageSelection.dismissFloating invalidates stale pageBounds after scrolling', () => {
  const selection = createMessageSelection();
  const bounds = { origin: { x: 100, y: 260 }, size: { width: 120, height: 20 } };
  selection.set('selected passage', 'body', { pageBounds: bounds });
  assert.deepEqual(selection.currentPageBounds(), bounds);

  selection.dismissFloating();
  assert.equal(selection.floating(), null);
  assert.equal(selection.current(), 'selected passage');
  assert.equal(selection.currentPageBounds(), undefined);

  let received = null;
  const press = selection.bindPress((passage, pageBounds) => {
    received = { passage, pageBounds };
  });
  press.onPressDown();
  press.onPress();
  assert.deepEqual(received, { passage: 'selected passage', pageBounds: undefined });
  drainCleanups();
});

test('messageSelection.holdForMenu preserves pageBounds for context-menu askBeside', () => {
  const selection = createMessageSelection();
  const bounds = { origin: { x: 80, y: 340 }, size: { width: 150, height: 22 } };
  selection.set('quoted text', 'body', { pageBounds: bounds });

  selection.holdForMenu(true);
  assert.equal(selection.floating(), null);
  assert.equal(selection.current(), 'quoted text');
  assert.deepEqual(selection.currentPageBounds(), bounds);

  // Even if native selection clears while the context menu is open, held bounds stay intact.
  selection.set('', 'body');
  assert.equal(selection.current(), 'quoted text');
  assert.deepEqual(selection.currentPageBounds(), bounds);

  selection.holdForMenu(false);
  assert.equal(selection.current(), null);
  assert.equal(selection.currentPageBounds(), undefined);

  // Also preserves bounds when selection cleared right before holdForMenu(true) (justCleared path).
  const bounds2 = { origin: { x: 90, y: 410 }, size: { width: 140, height: 20 } };
  selection.set('second quote', 'body', { pageBounds: bounds2 });
  selection.set('', 'body');
  selection.holdForMenu(true);
  assert.equal(selection.current(), 'second quote');
  assert.deepEqual(selection.currentPageBounds(), bounds2);
  selection.holdForMenu(false);
  drainCleanups();
});

test('a cold workbench restores the active account without persisting a narrow layout', async () => {
  const { createSidebarPreference } = await import('../app/sidebarPreferences.ts');
  const values = new Map();
  const storage = {
    async getItem(key) {
      return values.get(key) ?? null;
    },
    async setItem(key, value) {
      values.set(key, value);
    },
  };
  const first = createSidebarPreference(storage);
  await first.load('alice');
  assert.equal(first.expanded(), true);
  await first.set(false);

  const restored = createSidebarPreference(storage);
  await restored.load('alice');
  assert.equal(restored.expanded(), false);
  await restored.load('bob');
  assert.equal(restored.expanded(), true);
  const visible = (width, sides = 0, stage = false) =>
    restored.expanded() && layout.insetLayout(width, 240, sides, stage).canDock;
  assert.equal(visible(1440), true);
  assert.equal(visible(390), false);
  assert.equal(visible(1024), true);
  assert.equal(visible(1024, 1), false);
  assert.equal(visible(1024), true);
  assert.equal(visible(1024, 0, true), false);
  assert.equal(visible(1024), true);
  await restored.load('alice');
  assert.equal(visible(1024, 1), false);
  assert.equal(visible(1440), false);
  await restored.set(true);
  await first.load('alice');
  assert.equal(first.expanded(), true);
});

test('inset panes keep 560 points for the primary and overlay below the exact threshold', () => {
  assert.equal(layout.DEFAULT_SIDEBAR_WIDTH, 240);
  assert.equal(layout.insetLayout(768, 240, 0, false).navigationWidth, 200);
  assert.equal(layout.insetLayout(767, 240, 0, false).canDock, false);
  assert.equal(layout.insetLayout(1024, 240, 0, true).navigationWidth, 240);
  assert.equal(layout.insetLayout(1440, 240, 1, true).canDock, true);
  assert.equal(layout.insetLayout(1440, 320, 1, true).canDock, false);
  assert.equal(layout.insetLayout(1024, 240, 1, false).sideOverlay, false);
  assert.equal(layout.insetLayout(1024, 240, 0, true).previewDocked, true);
  assert.equal(layout.insetLayout(1024, 240, 1, true).previewDocked, false);
  assert.equal(layout.insetLayout(1024, 240, 1, true).slots, 1);
  for (const stage of [false, true]) {
    const at = (width) => layout.insetLayout(width, 240, stage ? 0 : 1, stage);
    assert.equal(at(1104).canDock, true);
    assert.equal(at(1103).canDock, false);
    assert.equal(at(872).previewDocked, stage);
    assert.equal(at(872).sideOverlay, false);
    for (const width of [871, 768, 390]) {
      assert.equal(at(width).canDock, false);
      assert.equal(at(width).previewDocked, false);
      assert.equal(at(width).sideOverlay, !stage);
    }
  }
});

test('window, page, and controls share a corner center with a four point floor', () => {
  assert.equal(layout.CARD_GAP, 8);
  assert.equal(layout.PAGE_RADIUS, 20);
  assert.equal(layout.CONTROL_RADIUS, 12);
  assert.equal(layout.innerRadius(10, 8), 4);
});
