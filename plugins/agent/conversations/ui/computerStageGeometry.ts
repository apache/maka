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

export type ComputerCorner = 'top left' | 'top right' | 'bottom left' | 'bottom right';
export type ComputerTuckEdge = 'left' | 'right';
export type StageSize = { width: number; height: number };
export type StagePoint = { x: number; y: number };

export const STAGE_INSET = 8;
export const STAGE_PADDING = 16;
export const TOOLBAR_HEIGHT = 32;
export const TOOLBAR_GAP = 6;
export const TOOLBAR_RESERVE = TOOLBAR_HEIGHT + TOOLBAR_GAP;
export const TUCK_TAB_WIDTH = 24;
export const TUCK_TAB_HEIGHT = 60;
export const TUCK_TAB_PEEK = 4;
export const TUCK_EDGE_MARGIN_Y = 16;

const TUCK_OVERHANG_MAX = 48;
const TUCK_OVERHANG_MIN = 24;
const TUCK_OVERHANG_RATIO = 0.25;
const TUCK_FLING_VELOCITY = 650;
const TUCK_FLING_MIN_DRAG = 24;
const TUCK_FLING_PROJECTION_SEC = 0.12;
const TUCK_FLING_OVERHANG_PX = 16;
const TUCK_FLING_AXIS_RATIO = 1.15;
const SNAP_PROJECTION_SEC = 0.08;
const SNAP_PROJECTION_CAP = 160;
const UNTUCK_DRAG_PX = 40;
const UNTUCK_FLING_VELOCITY = 450;
const UNTUCK_FLING_MIN_DRAG = 12;

export type ExpandedDropOutcome =
  | { kind: 'snap'; corner: ComputerCorner }
  | { kind: 'tuck'; corner: ComputerCorner; edge: ComputerTuckEdge; yRatio: number };

export type TuckedDropOutcome =
  | { kind: 'stay'; corner: ComputerCorner; yRatio: number }
  | { kind: 'untuck'; corner: ComputerCorner };

export function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  if (max < min) return min;
  return Math.min(max, Math.max(min, value));
}

export function clamp01(value: number): number {
  return clamp(value, 0, 1);
}

export function edgeForCorner(corner: ComputerCorner): ComputerTuckEdge {
  return corner.endsWith('left') ? 'left' : 'right';
}

export function cornerForEdge(edge: ComputerTuckEdge, vertical: 'top' | 'bottom'): ComputerCorner {
  return vertical === 'bottom'
    ? edge === 'left'
      ? 'bottom left'
      : 'bottom right'
    : edge === 'left'
      ? 'top left'
      : 'top right';
}

export function expandedContentSize(input: {
  layoutSize: StageSize;
  viewport: StageSize;
  hasError: boolean;
  hasCandidates: boolean;
}): StageSize {
  const desiredWidth =
    Math.max(input.layoutSize.width, input.hasError ? 320 : 144) + STAGE_PADDING * 2;
  const desiredHeight =
    input.layoutSize.height +
    STAGE_PADDING * 2 +
    (input.hasError ? 80 : input.hasCandidates ? TOOLBAR_RESERVE : 40);
  const maxWidth =
    input.viewport.width > 0
      ? Math.max(1, input.viewport.width - (input.viewport.width >= 360 ? STAGE_INSET * 2 : 0))
      : desiredWidth;
  const maxHeight = input.viewport.height > 0 ? Math.max(1, input.viewport.height) : desiredHeight;
  return {
    width: Math.min(desiredWidth, maxWidth),
    height: Math.min(desiredHeight, maxHeight),
  };
}

export function clampExpandedHome(
  corner: ComputerCorner,
  viewport: StageSize,
  contentSize: StageSize,
): StagePoint {
  const usableWidth = Math.max(0, viewport.width);
  const usableHeight = Math.max(0, viewport.height);
  const maxX = Math.max(0, usableWidth - contentSize.width);
  const maxY = Math.max(0, usableHeight - contentSize.height);
  const insetX =
    usableWidth >= contentSize.width + STAGE_INSET * 2 ? STAGE_INSET : Math.floor(maxX / 2);
  const insetY =
    usableHeight >= contentSize.height + STAGE_INSET * 2 ? STAGE_INSET : Math.floor(maxY / 2);
  const left = corner.endsWith('left');
  const bottom = corner.startsWith('bottom');
  return {
    x: left ? clamp(insetX, 0, maxX) : clamp(usableWidth - contentSize.width - insetX, 0, maxX),
    y: bottom ? clamp(usableHeight - contentSize.height - insetY, 0, maxY) : clamp(insetY, 0, maxY),
  };
}

export function expandedFrontOrigin(input: {
  corner: ComputerCorner;
  viewport: StageSize;
  contentSize: StageSize;
  layoutSize: StageSize;
  frontSize?: StageSize;
}): StagePoint {
  const origin = clampExpandedHome(input.corner, input.viewport, input.contentSize);
  const innerWidth = Math.max(0, input.contentSize.width - STAGE_PADDING * 2);
  const innerHeight = Math.max(0, input.contentSize.height - STAGE_PADDING * 2);
  const left = input.corner.endsWith('left');
  const bottom = input.corner.startsWith('bottom');
  const groupX = origin.x + STAGE_PADDING + (left ? 0 : innerWidth - input.layoutSize.width);
  const groupY = origin.y + STAGE_PADDING + (bottom ? innerHeight - input.layoutSize.height : 0);
  const card = input.frontSize;
  return {
    x: groupX + (card && !left ? input.layoutSize.width - card.width : 0),
    y: groupY + (card && bottom ? input.layoutSize.height - card.height : 0),
  };
}

function tuckTrackY(viewportHeight: number, tabHeight: number): { minY: number; maxY: number } {
  const usableHeight = Math.max(0, viewportHeight);
  const spare = Math.max(0, usableHeight - tabHeight);
  const minY = Math.min(TUCK_EDGE_MARGIN_Y, Math.floor(spare / 2));
  const maxY = Math.max(minY, spare - minY);
  return { minY, maxY };
}

export function yRatioFromCenter(
  centerY: number,
  viewportHeight: number,
  tabHeight = TUCK_TAB_HEIGHT,
): number {
  const { minY, maxY } = tuckTrackY(viewportHeight, tabHeight);
  if (maxY <= minY) return 0.5;
  return clamp01((centerY - tabHeight / 2 - minY) / (maxY - minY));
}

export function defaultTuckYRatio(
  corner: ComputerCorner,
  viewport: StageSize,
  contentSize: StageSize,
  tabHeight = TUCK_TAB_HEIGHT,
): number {
  if (viewport.height <= 0 || contentSize.height <= 0) {
    return corner.startsWith('bottom') ? 0.82 : 0.18;
  }
  const origin = clampExpandedHome(corner, viewport, contentSize);
  return yRatioFromCenter(origin.y + contentSize.height / 2, viewport.height, tabHeight);
}

export function tuckTabPosition(
  edge: ComputerTuckEdge,
  yRatio: number,
  viewport: StageSize,
  tabSize: StageSize = { width: TUCK_TAB_WIDTH, height: TUCK_TAB_HEIGHT },
): StagePoint {
  const { minY, maxY } = tuckTrackY(viewport.height, tabSize.height);
  const y = Math.round(minY + clamp01(yRatio) * (maxY - minY));
  const x = edge === 'left' ? 0 : Math.max(0, Math.round(viewport.width - tabSize.width));
  return { x, y };
}

export function cornerForTuckedTab(
  edge: ComputerTuckEdge,
  yRatio: number,
  viewport: StageSize,
  tabSize: StageSize = { width: TUCK_TAB_WIDTH, height: TUCK_TAB_HEIGHT },
): ComputerCorner {
  const pos = tuckTabPosition(edge, yRatio, viewport, tabSize);
  const vertical = pos.y + tabSize.height / 2 > viewport.height / 2 ? 'bottom' : 'top';
  return cornerForEdge(edge, vertical);
}

export function resolveExpandedPanEnd(input: {
  corner: ComputerCorner;
  viewport: StageSize;
  contentSize: StageSize;
  panOffset: StagePoint;
  translation: StagePoint;
  velocity: StagePoint;
}): ExpandedDropOutcome {
  const { corner, viewport, contentSize, panOffset, translation, velocity } = input;
  const origin = clampExpandedHome(corner, viewport, contentSize);
  const rectX = origin.x + panOffset.x;
  const rectY = origin.y + panOffset.y;
  const overhangThreshold = Math.min(
    TUCK_OVERHANG_MAX,
    Math.max(TUCK_OVERHANG_MIN, contentSize.width * TUCK_OVERHANG_RATIO),
  );
  const horizontalDominant = Math.abs(velocity.x) > Math.abs(velocity.y) * TUCK_FLING_AXIS_RATIO;
  const projectedLeft = rectX + velocity.x * TUCK_FLING_PROJECTION_SEC;
  const projectedRight = rectX + contentSize.width + velocity.x * TUCK_FLING_PROJECTION_SEC;

  const movingLeft = translation.x < 0 || panOffset.x < 0;
  const movingRight = translation.x > 0 || panOffset.x > 0;
  const overhangLeft = movingLeft && rectX <= -overhangThreshold;
  const overhangRight =
    movingRight && rectX + contentSize.width >= viewport.width + overhangThreshold;
  const flingLeft =
    horizontalDominant &&
    velocity.x <= -TUCK_FLING_VELOCITY &&
    translation.x <= -TUCK_FLING_MIN_DRAG &&
    projectedLeft <= -TUCK_FLING_OVERHANG_PX;
  const flingRight =
    horizontalDominant &&
    velocity.x >= TUCK_FLING_VELOCITY &&
    translation.x >= TUCK_FLING_MIN_DRAG &&
    projectedRight >= viewport.width + TUCK_FLING_OVERHANG_PX;

  const tuckLeft = overhangLeft || flingLeft;
  const tuckRight = overhangRight || flingRight;
  if (tuckLeft || tuckRight) {
    const edge: ComputerTuckEdge =
      tuckLeft && tuckRight
        ? translation.x < 0 || (translation.x === 0 && velocity.x < 0)
          ? 'left'
          : 'right'
        : tuckLeft
          ? 'left'
          : 'right';
    const centerY = rectY + contentSize.height / 2 + clamp(velocity.y * 0.04, -48, 48);
    const yRatio = yRatioFromCenter(centerY, viewport.height, TUCK_TAB_HEIGHT);
    const vertical = centerY > viewport.height / 2 ? 'bottom' : 'top';
    return {
      kind: 'tuck',
      edge,
      corner: cornerForEdge(edge, vertical),
      yRatio,
    };
  }

  const projCenterX =
    rectX +
    contentSize.width / 2 +
    clamp(velocity.x * SNAP_PROJECTION_SEC, -SNAP_PROJECTION_CAP, SNAP_PROJECTION_CAP);
  const projCenterY =
    rectY +
    contentSize.height / 2 +
    clamp(velocity.y * SNAP_PROJECTION_SEC, -SNAP_PROJECTION_CAP, SNAP_PROJECTION_CAP);
  const edge: ComputerTuckEdge = projCenterX < viewport.width / 2 ? 'left' : 'right';
  const vertical = projCenterY > viewport.height / 2 ? 'bottom' : 'top';
  return { kind: 'snap', corner: cornerForEdge(edge, vertical) };
}

export function resolveTuckedPanEnd(input: {
  corner: ComputerCorner;
  yRatio: number;
  viewport: StageSize;
  tabSize?: StageSize;
  panOffset: StagePoint;
  translation: StagePoint;
  velocity: StagePoint;
}): TuckedDropOutcome {
  const { corner, yRatio, viewport, panOffset, translation, velocity } = input;
  const tabSize = input.tabSize ?? { width: TUCK_TAB_WIDTH, height: TUCK_TAB_HEIGHT };
  const edge = edgeForCorner(corner);
  const origin = tuckTabPosition(edge, yRatio, viewport, tabSize);
  const centerY = origin.y + panOffset.y + tabSize.height / 2;
  const inwardDelta = edge === 'left' ? translation.x : -translation.x;
  const inwardVelocity = edge === 'left' ? velocity.x : -velocity.x;
  const vertical = centerY > viewport.height / 2 ? 'bottom' : 'top';
  const nextCorner = cornerForEdge(edge, vertical);

  if (
    inwardDelta >= UNTUCK_DRAG_PX ||
    (inwardVelocity >= UNTUCK_FLING_VELOCITY && inwardDelta >= UNTUCK_FLING_MIN_DRAG)
  ) {
    return { kind: 'untuck', corner: nextCorner };
  }

  return {
    kind: 'stay',
    corner: nextCorner,
    yRatio: yRatioFromCenter(centerY, viewport.height, tabSize.height),
  };
}
