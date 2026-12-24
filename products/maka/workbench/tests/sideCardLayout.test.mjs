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

const { createSidebarPreference, createStagePreference } = await import(
  '../app/sidebarPreferences.ts'
);

test('a rejected preference read finishes startup without leaking the previous account', async (t) => {
  const log = t.mock.method(console, 'error', () => {});
  const failure = new Error('storage unavailable');
  const store = {
    async getItem() {
      throw failure;
    },
    async setItem() {},
  };
  const preferences = createSidebarPreference(store);
  await preferences.set(false);
  await preferences.load('another account');
  assert.equal(preferences.expanded(), true);
  assert.ok(log.mock.calls.some(({ arguments: args }) => args.includes(failure)));
});

test('cold reload reads the last manual choice and a late read cannot undo it', async () => {
  const values = new Map();
  const store = {
    async getItem(key) {
      return values.get(key) ?? null;
    },
    async setItem(key, value) {
      values.set(key, value);
    },
  };
  const preferences = createSidebarPreference(store);
  await preferences.set(false);
  const fresh = createSidebarPreference(store);
  await fresh.load('desktop');
  assert.equal(fresh.expanded(), false);
  await fresh.load('alice');
  assert.equal(fresh.expanded(), true);
  const read = Promise.withResolvers();
  const pending = createSidebarPreference({ ...store, getItem: () => read.promise });
  const load = pending.load('alice');
  await pending.set(true);
  read.resolve('folded');
  await load;
  assert.equal(pending.expanded(), true);
  await pending.set(false);
  await fresh.load('alice');
  assert.equal(fresh.expanded(), false);
  await fresh.load('bob');
  assert.equal(fresh.expanded(), true);
});

test('an older account read cannot replace a newer one, even when switching back', async () => {
  const slow = Promise.withResolvers();
  const reads = [slow.promise, Promise.resolve(null), Promise.resolve('folded')];
  const menu = createSidebarPreference({ getItem: () => reads.shift(), async setItem() {} });
  const original = menu.load('alice');
  await menu.load('bob');
  await menu.load('alice');
  slow.resolve(null);
  await original;
  assert.equal(menu.expanded(), false);
});

test('a Stage width drag and a later close survive reload independently per account', async () => {
  const values = new Map();
  const storage = {
    async getItem(key) {
      return values.get(key) ?? null;
    },
    async setItem(key, value) {
      values.set(key, value);
    },
  };
  const first = createStagePreference(storage);
  await first.load('alice');
  await first.set({ open: true });
  await first.set({ width: 418 });
  const fresh = createStagePreference(storage);
  await fresh.load('alice');
  assert.deepEqual(fresh.value(), { open: true, width: 418 });
  await fresh.set({ open: false });
  await fresh.load('bob');
  assert.deepEqual(fresh.value(), { open: false, width: 496 });
  await first.load('alice');
  assert.deepEqual(first.value(), { open: false, width: 418 });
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
    cardHeight: 160,
    hasConversation: false,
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
  assert.deepEqual(
    layout.computeFloatingSideCardPlacement({ ...base, position: { left: -40, top: 999 } }),
    { left: 12, top: 628, bottom: 12, maxHeight: 160, custom: true },
  );

  // Once the card hosts a conversation, bottom clamping reserves SIDE_CARD_MIN_HEIGHT (280px).
  assert.deepEqual(
    layout.computeFloatingSideCardPlacement({
      ...base,
      hasConversation: true,
      position: { left: 12, top: 628 },
    }),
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
    cardHeight: 160,
    hasConversation: false,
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

test('hasSettledSideAnswer ignores inherited snapshot turns and requires an own assistant reply after the latest user turn', () => {
  const snapshotRows = [
    { role: 'user', field: 'body', position: { kind: 'snapshot' } },
    { role: 'assistant', field: 'body', position: { kind: 'snapshot' } },
  ];
  assert.equal(layout.hasSettledSideAnswer(snapshotRows), false);

  // First own user question committed before assistant run starts.
  assert.equal(
    layout.hasSettledSideAnswer([
      ...snapshotRows,
      { role: 'user', field: 'body', position: { kind: 'live' } },
    ]),
    false,
  );

  // Thinking alone is not a settled answer.
  assert.equal(
    layout.hasSettledSideAnswer([
      ...snapshotRows,
      { role: 'user', field: 'body', position: { kind: 'live' } },
      { role: 'assistant', field: 'thinking', position: { kind: 'live' } },
    ]),
    false,
  );

  // Own assistant answer completes the turn.
  const answered = [
    ...snapshotRows,
    { role: 'user', field: 'body', position: { kind: 'live' } },
    { role: 'assistant', field: 'body', position: { kind: 'live' } },
  ];
  assert.equal(layout.hasSettledSideAnswer(answered), true);

  // Follow-up user turn invalidates settled state until the new assistant answer arrives.
  assert.equal(
    layout.hasSettledSideAnswer([
      ...answered,
      { role: 'user', field: 'body', position: { kind: 'live' } },
    ]),
    false,
  );
  assert.equal(
    layout.hasSettledSideAnswer([
      ...answered,
      { role: 'user', field: 'body', position: { kind: 'live' } },
      { role: 'assistant', field: 'body', position: { kind: 'live' } },
    ]),
    true,
  );
});

test('isSideQuestionSettled stays false through opening, in-flight confirmSend, and pending handoff windows', () => {
  const settled = {
    ready: true,
    draftReady: true,
    receiptsKnown: true,
    running: false,
    stopping: false,
    continuing: false,
    sending: false,
    autoSending: false,
    opening: false,
    hasPendingAutoSend: false,
    hasActiveSends: false,
    hasPendingMessages: false,
    hasUnresolvedSends: false,
    hasQueued: false,
    freezeIdle: true,
    hasLiveRows: false,
    hasToolActivity: false,
    hasDraftContent: false,
    hasSettledAnswer: true,
  };
  assert.equal(layout.isSideQuestionSettled(settled), true);

  for (const patch of [
    { ready: false },
    { draftReady: false },
    { receiptsKnown: false },
    { running: true },
    { stopping: true },
    { continuing: true },
    { sending: true },
    { autoSending: true },
    { opening: true },
    { hasPendingAutoSend: true },
    { hasActiveSends: true },
    { hasPendingMessages: true },
    { hasUnresolvedSends: true },
    { hasQueued: true },
    { freezeIdle: false },
    { hasLiveRows: true },
    { hasToolActivity: true },
    { hasDraftContent: true },
    { hasSettledAnswer: false },
  ]) {
    assert.equal(layout.isSideQuestionSettled({ ...settled, ...patch }), false);
  }
});
