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
import * as layout from '../app/sideCardLayout.ts';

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

test('at 1024 either panel can open first and Stage stays docked when both are open', () => {
  const show = (sides, stage) => layout.insetLayout(1024, 240, sides, stage);
  assert.equal(show(0, false).canDock, true);
  const stageOnly = show(0, true);
  assert.equal(stageOnly.previewDocked, true);
  assert.equal(stageOnly.slots, 0);
  assert.equal(stageOnly.sideLimit, 1);
  const sideOnly = show(1, false);
  assert.equal(sideOnly.slots, 1);
  assert.equal(sideOnly.sideOverlay, false);
  for (const state of [stageOnly, sideOnly]) assert.equal(state.canDock, false);
  const both = show(1, true);
  assert.equal(both.previewDocked, true);
  assert.equal(both.slots, 0);
  assert.equal(both.sideOverlay, true);
  assert.equal(both.sideLimit, 1);
});

test('compact windows keep existing panes without offering new splits', () => {
  for (const preview of [true, false]) {
    for (const sides of [0, 1]) {
      const view = layout.insetLayout(390, 240, sides, preview);
      assert.equal(view.slots, 0);
      assert.equal(view.sideLimit, 0);
      assert.equal(view.sideOverlay, sides === 1);
      assert.equal(view.previewDocked, false);
      assert.equal(view.canDock, false);
    }
  }
  assert.equal(layout.insetLayout(767, 240, 0, false).sideLimit, 0);
  assert.equal(layout.insetLayout(768, 240, 0, false).sideLimit, 1);
});

test('panes overlay only below the width that leaves 560 points after insets and gaps', () => {
  for (const stage of [false, true]) {
    const at = (width) => layout.insetLayout(width, 240, stage ? 0 : 1, stage);
    assert.equal(at(1104).canDock, true);
    assert.equal(at(1103).canDock, false);
    assert.equal(at(872).previewDocked, stage);
    assert.equal(at(872).sideOverlay, false);
    assert.equal(at(871).previewDocked, false);
    assert.equal(at(871).sideOverlay, !stage);
  }
  assert.equal(layout.insetLayout(1167, 240, 1, true).sideOverlay, true);
  assert.equal(layout.insetLayout(1168, 240, 1, true).sideOverlay, false);
  assert.equal(layout.insetLayout(1440, 240, 1, true).canDock, true);
  assert.equal(layout.insetLayout(1440, 320, 1, true).canDock, false);
});

test('terminal split actions follow the space left by navigation and Stage', () => {
  for (const [columns, stage, capacity] of [
    [100, false, 0],
    [128, false, 1],
    [128, true, 0],
    [168, true, 1],
    [216, true, 2],
  ]) {
    const view = layout.terminalWorkbenchLayout(columns * layout.WORKBENCH_CELL, 256, stage);
    assert.equal(view.sideLimit, capacity);
    assert.equal(view.slots, capacity);
    assert.equal(view.sideOverlay, false);
  }
});

test('computeFloatingSideCardPlacement defaults to conversation right edge and allows free dragging across panel', () => {
  const minTop = 48 + layout.SIDE_CARD_EDGE_INSET;
  const base = {
    containerWidth: 1200,
    defaultAnchorWidth: 700,
    containerHeight: 800,
    containerTop: 40,
    anchorTop: 300,
    minTop,
    cardWidth: 376,
  };

  assert.deepEqual(layout.computeFloatingSideCardPlacement(base), {
    left: 312,
    top: 260,
    bottom: 12,
    maxHeight: 528,
    custom: false,
  });

  // RTL defaults to the end (left) edge of the primary pane on the right side of the container.
  assert.deepEqual(layout.computeFloatingSideCardPlacement({ ...base, rtl: true }), {
    left: 512,
    top: 260,
    bottom: 12,
    maxHeight: 528,
    custom: false,
  });

  // Dragging freely across the full 1200px panel (including over preview pane) and clamping edges.
  assert.deepEqual(
    layout.computeFloatingSideCardPlacement({ ...base, position: { left: 780, top: 100 } }),
    { left: 780, top: 100, bottom: 12, maxHeight: 688, custom: true },
  );
  assert.deepEqual(
    layout.computeFloatingSideCardPlacement({ ...base, position: { left: 9999, top: -50 } }),
    { left: 812, top: 60, bottom: 12, maxHeight: 728, custom: true },
  );
  // Bottom clamping uniformly reserves SIDE_CARD_MIN_HEIGHT (280px) so short ask cards can grow without clipping.
  assert.deepEqual(
    layout.computeFloatingSideCardPlacement({ ...base, position: { left: -40, top: 999 } }),
    { left: 12, top: 508, bottom: 12, maxHeight: 280, custom: true },
  );

  // Unmeasured container degrades safely without NaN.
  assert.deepEqual(
    layout.computeFloatingSideCardPlacement({
      containerWidth: 0,
      containerHeight: 0,
      minTop,
      cardWidth: 376,
      position: { left: Number.NaN, top: Number.NaN },
    }),
    { left: null, top: 60, bottom: 12, maxHeight: 0, custom: false },
  );
});

test('createSideCardDragController handles slop, clamping, resize re-drag, cancel, and double-click reset', () => {
  const minTop = 48 + layout.SIDE_CARD_EDGE_INSET;
  let containerWidth = 1000;
  let containerHeight = 800;
  let customPosition = null;
  let dragging = false;
  let clock = 1000;

  const getBounds = () => ({
    containerWidth,
    defaultAnchorWidth: 1000,
    containerHeight,
    containerTop: 0,
    anchorTop: 240,
    minTop,
    cardWidth: 376,
  });
  const getPlacement = () =>
    layout.computeFloatingSideCardPlacement({ ...getBounds(), position: customPosition });

  const controller = layout.createSideCardDragController({
    canDrag: () => true,
    getPlacement,
    getBounds,
    getCustomPosition: () => customPosition,
    setCustomPosition: (next) => {
      customPosition = next;
    },
    setDragging: (active) => {
      dragging = active;
    },
    now: () => clock,
  });

  assert.deepEqual(getPlacement(), {
    left: 612,
    top: 240,
    bottom: 12,
    maxHeight: 548,
    custom: false,
  });

  // Stationary click within slop stays anchored.
  assert.equal(controller.start({ pageX: 700, pageY: 260 }), true);
  assert.equal(dragging, true);
  controller.move({ pageX: 702, pageY: 261 });
  assert.equal(customPosition, null);
  controller.release({ pageX: 702, pageY: 261 });
  assert.equal(dragging, false);
  assert.equal(customPosition, null);

  // Dragging moves freely and clamps within bounds.
  controller.start({ pageX: 700, pageY: 260 });
  controller.move({ pageX: 300, pageY: 160 });
  assert.deepEqual(customPosition, { left: 212, top: 140 });
  controller.release({ pageX: 250, pageY: 120 });
  assert.equal(dragging, false);
  assert.deepEqual(customPosition, { left: 162, top: 100 });

  // Escape mid-drag cancels and restores the pre-drag custom position, ignoring later moves.
  controller.start({ pageX: 200, pageY: 120 });
  controller.move({ pageX: 500, pageY: 400 });
  assert.deepEqual(customPosition, { left: 462, top: 380 });
  controller.cancel();
  assert.equal(dragging, false);
  assert.deepEqual(customPosition, { left: 162, top: 100 });
  controller.move({ pageX: 600, pageY: 450 });
  assert.deepEqual(customPosition, { left: 162, top: 100 });

  // Re-dragging after container shrinks starts from the clamped visual box.
  customPosition = { left: 580, top: 200 };
  containerWidth = 700;
  assert.equal(getPlacement().left, 312);
  controller.start({ pageX: 350, pageY: 220 });
  controller.move({ pageX: 300, pageY: 220 });
  assert.deepEqual(customPosition, { left: 262, top: 200 });
  controller.release({ pageX: 300, pageY: 220 });

  // Double-clicking the header resets back to the default anchor.
  clock = 2000;
  controller.start({ pageX: 300, pageY: 220 });
  controller.release({ pageX: 300, pageY: 220 });
  assert.notEqual(customPosition, null);
  clock = 2200;
  controller.start({ pageX: 301, pageY: 221 });
  controller.release({ pageX: 301, pageY: 221 });
  assert.equal(customPosition, null);
  assert.equal(getPlacement().custom, false);
});

test('promoteSidePane brings a hidden side pane into a visible slot without dropping siblings', () => {
  // Two side panes open; narrowing to 1 slot hides pane B at index 1.
  assert.equal(layout.sidePaneVisible(0, 1, -1), true);
  assert.equal(layout.sidePaneVisible(1, 1, -1), false);
  assert.deepEqual(layout.promoteSidePane(['A', 'B'], 1, 1, -1), ['B', 'A']);

  // Already-visible pane does not churn ordering.
  assert.equal(layout.promoteSidePane(['A', 'B'], 0, 1, -1), null);
  assert.equal(layout.promoteSidePane(['A', 'B'], 1, 2, -1), null);

  // Out-of-bounds or zero-slot layouts return null.
  assert.equal(layout.promoteSidePane(['A', 'B'], -1, 1, -1), null);
  assert.equal(layout.promoteSidePane(['A', 'B'], 2, 1, -1), null);
  assert.equal(layout.promoteSidePane(['A', 'B'], 1, 0, -1), null);

  // When 2 slots are visible and preferred pins index 1 (B), promoting hidden index 2 (C)
  // keeps both C (at 0) and preferred B (now at 2) visible.
  assert.equal(layout.sidePaneVisible(2, 2, 1), false);
  const promotedWithPreferred = layout.promoteSidePane(['A', 'B', 'C'], 2, 2, 1);
  assert.deepEqual(promotedWithPreferred, ['C', 'A', 'B']);
  assert.equal(layout.sidePaneVisible(0, 2, 2), true);
  assert.equal(layout.sidePaneVisible(2, 2, 2), true);

  // When only 1 slot is visible and docked preview pins index 0 (A), promoting B would
  // still leave index 0 hidden because preferred shifts to index 1.
  assert.equal(layout.promoteSidePane(['A', 'B'], 1, 1, 0), null);
});

test('planExistingSideReveal accounts for previewFullscreen, previewOverlay, and preferredSide', () => {
  // Normal narrow promotion (no fullscreen, no preview overlay).
  assert.deepEqual(
    layout.planExistingSideReveal(['A', 'B'], 1, {
      visibleSlots: 1,
      preferred: -1,
      previewFullscreen: false,
      previewOverlay: false,
    }),
    { kind: 'reveal', promoted: ['B', 'A'], exitPreviewFullscreen: false },
  );

  // When previewFullscreen is true and post-exit layout can show B via promotion, exit fullscreen and promote.
  assert.deepEqual(
    layout.planExistingSideReveal(['A', 'B'], 1, {
      visibleSlots: 1,
      preferred: -1,
      previewFullscreen: true,
      previewOverlay: false,
    }),
    { kind: 'reveal', promoted: ['B', 'A'], exitPreviewFullscreen: true },
  );

  // When previewFullscreen is true and post-exit layout already shows A without promotion, still exit fullscreen.
  assert.deepEqual(
    layout.planExistingSideReveal(['A', 'B'], 0, {
      visibleSlots: 1,
      preferred: -1,
      previewFullscreen: true,
      previewOverlay: false,
    }),
    { kind: 'reveal', promoted: null, exitPreviewFullscreen: true },
  );

  // When previewOverlay covers side panes, reveal is blocked and does not exit fullscreen or reorder.
  assert.deepEqual(
    layout.planExistingSideReveal(['A', 'B'], 0, {
      visibleSlots: 1,
      preferred: -1,
      previewFullscreen: false,
      previewOverlay: true,
    }),
    { kind: 'blocked' },
  );

  // When docked preview pins index 0 (A) in a single slot, revealing B is blocked even from fullscreen.
  assert.deepEqual(
    layout.planExistingSideReveal(['A', 'B'], 1, {
      visibleSlots: 1,
      preferred: 0,
      previewFullscreen: true,
      previewOverlay: false,
    }),
    { kind: 'blocked' },
  );
});

test('replacing all side panes with the board waits for draft saves and honors veto and navigation', async () => {
  let saved = '';
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const owner = {
    async leave(current) {
      await gate;
      if (!current()) return false;
      saved = 'unsent side draft';
      return true;
    },
  };
  const pane = { handle: () => owner };
  let slot = [pane];
  const openBoard = async () => {
    const previous = slot;
    if (await layout.leaveSidePanes(previous, () => slot === previous)) slot = 'board';
  };
  const pending = openBoard();
  assert.deepEqual(slot, [pane]);
  release();
  await pending;
  assert.equal(slot, 'board');
  assert.equal(saved, 'unsent side draft');
  const refusing = { leave: async () => false };
  slot = [pane, { handle: () => refusing }];
  await openBoard();
  assert.equal(slot.length, 2);
  slot = [pane];
  const superseded = openBoard();
  slot = [];
  await superseded;
  assert.deepEqual(slot, []);
});

test('temporary undock opens and dismisses the drawer without overwriting the sidebar preference', () => {
  const control = (open) => ({
    shown: () => open,
    set: (value) => {
      open = value;
    },
  });
  for (const expanded of [true, false]) {
    const preference = control(expanded);
    const drawer = control(false);
    const sidebar = (sides) =>
      layout.selectSidebarControl(
        layout.insetLayout(1024, 240, sides, false).canDock,
        preference,
        drawer,
      );
    assert.equal(sidebar(0).shown(), expanded);
    sidebar(1).set(!sidebar(1).shown());
    assert.equal(drawer.shown(), true);
    sidebar(1).set(false);
    assert.equal(sidebar(0).shown(), expanded);
  }
});
