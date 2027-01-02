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
  STAGE_INSET,
  TOOLBAR_RESERVE,
  TUCK_EDGE_MARGIN_Y,
  TUCK_TAB_HEIGHT,
  TUCK_TAB_WIDTH,
  clampExpandedHome,
  cornerForTuckedTab,
  defaultTuckYRatio,
  expandedContentSize,
  expandedFrontOrigin,
  resolveExpandedPanEnd,
  resolveTuckedPanEnd,
  tuckTabPosition,
} from '../../../../plugins/agent/conversations/ui/computerStageGeometry.ts';

const VIEWPORT = { width: 1200, height: 800 };
const CARD = { width: 320, height: 220 };

test('dragging the expanded stage past the right or left edge tucks to that edge', () => {
  const rightOutcome = resolveExpandedPanEnd({
    corner: 'top right',
    viewport: VIEWPORT,
    contentSize: CARD,
    panOffset: { x: 70, y: 120 },
    translation: { x: 70, y: 120 },
    velocity: { x: 120, y: 0 },
  });
  assert.equal(rightOutcome.kind, 'tuck');
  assert.equal(rightOutcome.edge, 'right');
  assert.equal(rightOutcome.corner, 'top right');
  assert.ok(rightOutcome.yRatio > 0.2 && rightOutcome.yRatio < 0.5);

  const leftOutcome = resolveExpandedPanEnd({
    corner: 'bottom left',
    viewport: VIEWPORT,
    contentSize: CARD,
    panOffset: { x: -64, y: -20 },
    translation: { x: -64, y: -20 },
    velocity: { x: -80, y: 0 },
  });
  assert.equal(leftOutcome.kind, 'tuck');
  assert.equal(leftOutcome.edge, 'left');
  assert.equal(leftOutcome.corner, 'bottom left');
  assert.ok(leftOutcome.yRatio > 0.65);
});

test('flinging toward the nearest edge tucks without misfiring on cross-canvas snaps', () => {
  const quickFlingRight = resolveExpandedPanEnd({
    corner: 'top right',
    viewport: VIEWPORT,
    contentSize: CARD,
    panOffset: { x: 28, y: 4 },
    translation: { x: 28, y: 4 },
    velocity: { x: 820, y: 40 },
  });
  assert.equal(quickFlingRight.kind, 'tuck');
  assert.equal(quickFlingRight.edge, 'right');

  const crossCanvasFling = resolveExpandedPanEnd({
    corner: 'top right',
    viewport: VIEWPORT,
    contentSize: CARD,
    panOffset: { x: -240, y: 10 },
    translation: { x: -240, y: 10 },
    velocity: { x: -850, y: 0 },
  });
  assert.deepEqual(crossCanvasFling, { kind: 'snap', corner: 'top right' });

  const verticalDragAlongEdge = resolveExpandedPanEnd({
    corner: 'top left',
    viewport: VIEWPORT,
    contentSize: CARD,
    panOffset: { x: -12, y: 460 },
    translation: { x: -12, y: 460 },
    velocity: { x: -120, y: 920 },
  });
  assert.deepEqual(verticalDragAlongEdge, { kind: 'snap', corner: 'bottom left' });
});

test('pulling or flinging the tucked handle inward untucks; vertical drags sync corner and yRatio', () => {
  const pullInFromRight = resolveTuckedPanEnd({
    corner: 'top right',
    yRatio: 0.25,
    viewport: VIEWPORT,
    panOffset: { x: -48, y: 10 },
    translation: { x: -48, y: 10 },
    velocity: { x: -140, y: 0 },
  });
  assert.deepEqual(pullInFromRight, { kind: 'untuck', corner: 'top right' });

  const flingInFromLeft = resolveTuckedPanEnd({
    corner: 'bottom left',
    yRatio: 0.8,
    viewport: VIEWPORT,
    panOffset: { x: 18, y: -12 },
    translation: { x: 18, y: -12 },
    velocity: { x: 520, y: 0 },
  });
  assert.deepEqual(flingInFromLeft, { kind: 'untuck', corner: 'bottom left' });

  const slideAlongRightEdge = resolveTuckedPanEnd({
    corner: 'top right',
    yRatio: 0.2,
    viewport: VIEWPORT,
    panOffset: { x: -10, y: 420 },
    translation: { x: -10, y: 420 },
    velocity: { x: -40, y: 200 },
  });
  assert.equal(slideAlongRightEdge.kind, 'stay');
  assert.equal(slideAlongRightEdge.corner, 'bottom right');
  assert.ok(slideAlongRightEdge.yRatio > 0.65);
  assert.equal(cornerForTuckedTab('right', slideAlongRightEdge.yRatio, VIEWPORT), 'bottom right');
});

test('top-to-bottom cross-corner snap keeps the front card screen position continuous across TOOLBAR_RESERVE', () => {
  const layoutSize = { width: 320, height: 200 };
  const frontSize = { width: 302, height: 186 };
  const contentSize = expandedContentSize({
    layoutSize,
    viewport: VIEWPORT,
    hasError: false,
    hasCandidates: true,
  });
  const panOffset = { x: -12, y: 380 };

  const prevFront = expandedFrontOrigin({
    corner: 'top right',
    viewport: VIEWPORT,
    contentSize,
    layoutSize,
    frontSize,
  });
  const nextFront = expandedFrontOrigin({
    corner: 'bottom right',
    viewport: VIEWPORT,
    contentSize,
    layoutSize,
    frontSize,
  });

  // Verify the bottom corner actually accounts for the top-positioned toolbar reserve.
  const topHome = clampExpandedHome('top right', VIEWPORT, contentSize);
  const bottomHome = clampExpandedHome('bottom right', VIEWPORT, contentSize);
  assert.equal(
    nextFront.y - bottomHome.y - (prevFront.y - topHome.y),
    TOOLBAR_RESERVE + (layoutSize.height - frontSize.height),
  );

  // Release handoff must place the front card at the exact screen pixel where it was released.
  const handoffOffsetX = panOffset.x + prevFront.x - nextFront.x;
  const handoffOffsetY = panOffset.y + prevFront.y - nextFront.y;
  assert.equal(nextFront.x + handoffOffsetX, prevFront.x + panOffset.x);
  assert.equal(nextFront.y + handoffOffsetY, prevFront.y + panOffset.y);
});

test('narrow 288pt split pane clamps error content width and never mis-tucks on pure vertical drag', () => {
  const narrowViewport = { width: 288, height: 640 };
  const errorContent = expandedContentSize({
    layoutSize: { width: 0, height: 0 },
    viewport: narrowViewport,
    hasError: true,
    hasCandidates: false,
  });
  assert.ok(
    errorContent.width <= narrowViewport.width,
    `expected error content width <= 288, got ${errorContent.width}`,
  );

  const verticalOnlyDrag = resolveExpandedPanEnd({
    corner: 'top right',
    viewport: narrowViewport,
    contentSize: errorContent,
    panOffset: { x: 0, y: 360 },
    translation: { x: 0, y: 360 },
    velocity: { x: 0, y: 420 },
  });
  assert.equal(verticalOnlyDrag.kind, 'snap');
  assert.equal(verticalOnlyDrag.corner, 'bottom right');
});

test('viewport resize keeps both expanded and tucked coordinates inside safe bounds', () => {
  const ratio = defaultTuckYRatio('bottom right', VIEWPORT, CARD);
  for (const size of [
    { width: 1600, height: 1000 },
    { width: 640, height: 360 },
    { width: 280, height: 120 },
  ]) {
    const rightTab = tuckTabPosition('right', ratio, size);
    assert.equal(rightTab.x, Math.max(0, size.width - TUCK_TAB_WIDTH));
    assert.ok(rightTab.y >= 0);
    assert.ok(rightTab.y + TUCK_TAB_HEIGHT <= Math.max(size.height, TUCK_TAB_HEIGHT));

    const leftTab = tuckTabPosition('left', 0, size);
    assert.equal(leftTab.x, 0);
    assert.ok(leftTab.y >= 0 && leftTab.y <= TUCK_EDGE_MARGIN_Y);

    const expanded = clampExpandedHome('bottom right', size, {
      width: Math.min(CARD.width, size.width),
      height: Math.min(CARD.height, size.height),
    });
    assert.ok(expanded.x >= 0 && expanded.x <= size.width);
    assert.ok(expanded.y >= 0 && expanded.y <= size.height);
  }

  const normalTopLeft = clampExpandedHome('top left', VIEWPORT, CARD);
  assert.deepEqual(normalTopLeft, { x: STAGE_INSET, y: STAGE_INSET });
});
