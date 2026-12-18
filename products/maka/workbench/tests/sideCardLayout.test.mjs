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

const layout = await import('../app/sideCardLayout.ts');

test('computeFloatingSideCardFrame defaults to top/bottom edge inset when unanchored', () => {
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({ containerHeight: 800, containerTop: 40 }),
    { top: 12, bottom: 12, maxHeight: 776 },
  );
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({ containerHeight: 800, anchorTop: null }),
    { top: 12, bottom: 12, maxHeight: 776 },
  );
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({ containerHeight: 800, anchorTop: Number.NaN }),
    { top: 12, bottom: 12, maxHeight: 776 },
  );
});

test('computeFloatingSideCardFrame converts page anchorTop to container coordinates and clamps', () => {
  // Mid-viewport selection: 300 - 40 = 260, well within [12, 800 - 12 - 280 = 508]
  assert.deepEqual(
    layout.computeFloatingSideCardFrame({
      containerHeight: 800,
      containerTop: 40,
      anchorTop: 300,
    }),
    { top: 260, bottom: 12, maxHeight: 528 },
  );

  // Near-bottom selection: clamped so card reserves minHeight (280) and never overflows bottom
  const bottomClamped = layout.computeFloatingSideCardFrame({
    containerHeight: 800,
    containerTop: 40,
    anchorTop: 760,
  });
  assert.deepEqual(bottomClamped, { top: 508, bottom: 12, maxHeight: 280 });
  assert.equal(bottomClamped.top + bottomClamped.maxHeight + bottomClamped.bottom, 800);

  // Above-container selection: clamped to top inset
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
  const minTop = 48 + layout.SIDE_CARD_EDGE_INSET; // 60px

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

test('computeFloatingSideCardContentPaddingRight avoids reading-column overlap on laptops while staying zero-squeeze on wide screens', () => {
  const cardWidth = layout.SIDE_CARD_WIDTH;
  const footprint = cardWidth + layout.SIDE_CARD_EDGE_INSET;
  const wideThreshold = layout.CONVERSATION_READING_COLUMN_WIDTH + footprint * 2;
  assert.equal(wideThreshold, 1576);

  assert.equal(
    layout.computeFloatingSideCardContentPaddingRight({
      active: true,
      compact: false,
      paneWidth: wideThreshold,
      cardWidth,
    }),
    0,
  );

  assert.equal(
    layout.computeFloatingSideCardContentPaddingRight({
      active: true,
      compact: false,
      paneWidth: wideThreshold - 1,
      cardWidth,
    }),
    footprint,
  );
  assert.equal(
    layout.computeFloatingSideCardContentPaddingRight({
      active: true,
      compact: false,
      paneWidth: 1168,
      cardWidth,
    }),
    footprint,
  );

  assert.equal(
    layout.computeFloatingSideCardContentPaddingRight({
      active: false,
      compact: false,
      paneWidth: 1168,
      cardWidth,
    }),
    0,
  );
  assert.equal(
    layout.computeFloatingSideCardContentPaddingRight({
      active: true,
      compact: true,
      paneWidth: 700,
      cardWidth: 336,
    }),
    0,
  );

  const clampedAt384 = layout.computeFloatingSideCardWidth(cardWidth, 384);
  assert.equal(
    layout.computeFloatingSideCardContentPaddingRight({
      active: true,
      compact: false,
      paneWidth: 384,
      cardWidth: clampedAt384,
    }),
    0,
  );
});

test('floating side card claims zero dock budget for browser, preview, and side panes', () => {
  assert.equal(layout.sideCardBudget(), 0);

  // Exact threshold for docking sidebar without stage preview
  const sidebarThreshold = layout.CENTER_DOCK_WIDTH + layout.BROWSER_MIN;
  assert.equal(layout.canDockBrowserWidth(sidebarThreshold, false), true);
  assert.equal(layout.canDockBrowserWidth(sidebarThreshold - 1, false), false);

  // Exact threshold for docking stage preview
  const previewThreshold = layout.CENTER_DOCK_WIDTH + layout.PREVIEW_MIN;
  assert.equal(layout.canDockPreviewWidth(previewThreshold), true);
  assert.equal(layout.canDockPreviewWidth(previewThreshold - 1), false);

  // Exact threshold for docking both sidebar and stage preview
  const bothThreshold = layout.CENTER_DOCK_WIDTH + layout.BROWSER_MIN + layout.PREVIEW_MIN;
  assert.equal(layout.canDockBrowserWidth(bothThreshold, true), true);
  assert.equal(layout.canDockPreviewWidth(bothThreshold), true);

  // Side pane room is computed solely from available width, browser, and preview
  const twoPaneWidth = layout.BROWSER_MIN + layout.PREVIEW_MIN + layout.CENTER_MIN * 2;
  assert.equal(layout.sidePaneRoomWidth(twoPaneWidth, true, true), 1);
});
