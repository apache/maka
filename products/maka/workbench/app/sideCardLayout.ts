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

export const WORKBENCH_CELL = 8;
export const CENTER_DOCK_WIDTH = 72 * WORKBENCH_CELL;
export const CENTER_MIN = 48 * WORKBENCH_CELL;
export const BROWSER_MIN = 24 * WORKBENCH_CELL;
export const BROWSER_MAX = 40 * WORKBENCH_CELL;
export const PREVIEW_MIN = 40 * WORKBENCH_CELL;
export const DEFAULT_SIDEBAR_WIDTH = 30 * WORKBENCH_CELL;
export const MOBILE_BREAKPOINT = 768;
export const SIDE_CARD_WIDTH = 47 * WORKBENCH_CELL;

export const CARD_GAP = 8;
export const PAGE_MIN = 560;
export const SECOND_MIN = 288;
export const SECOND_WIDTH = 320;
export const innerRadius = (outer: number, gap: number) => Math.max(4, outer - gap);
export const PAGE_RADIUS = innerRadius(28, CARD_GAP);
export const CONTROL_RADIUS = innerRadius(PAGE_RADIUS, CARD_GAP);

export function insetLayout(width: number, sidebarWidth: number, sides: number, preview: boolean) {
  const compact = width < MOBILE_BREAKPOINT;
  const page = width - 2 * CARD_GAP;
  const slot = SECOND_MIN + CARD_GAP;
  const capacity = Math.max(0, Math.floor((page - PAGE_MIN) / slot));
  const previewDocked = preview && capacity > 0;
  const slots = capacity - Number(previewDocked);
  const dockedSides = Math.min(slots, sides);
  const room = width - CARD_GAP - PAGE_MIN;
  const maxSidebar = Math.min(BROWSER_MAX, room - (dockedSides + Number(previewDocked)) * slot);
  const navigationWidth = Math.min(sidebarWidth, Math.max(BROWSER_MIN, room));
  const sideOverlay = sides > 0 && slots === 0;
  return {
    canDock:
      !compact && maxSidebar >= navigationWidth && !sideOverlay && (!preview || previewDocked),
    maxSidebar,
    navigationWidth,
    previewDocked,
    sideOverlay,
    slots,
    sideLimit: compact ? 0 : Math.max(1, slots),
  };
}

export const SIDE_CARD_EDGE_INSET = 12;
export const SIDE_CARD_MIN_HEIGHT = 280;
/** Above the main conversation stream, below the hover sidebar (20) and modal dialogs. */
export const SIDE_CARD_Z_INDEX = 10;

export const canDockPreviewWidth = (availableWidth: number, gap = 0) =>
  availableWidth >= CENTER_DOCK_WIDTH + PREVIEW_MIN + gap;

export const canDockBrowserWidth = (availableWidth: number, withPreview = false, gap = 0) =>
  availableWidth >=
  CENTER_DOCK_WIDTH +
    BROWSER_MIN +
    gap +
    (withPreview && canDockPreviewWidth(availableWidth, gap) ? PREVIEW_MIN + gap : 0);

/** Side conversations that fit beside the selected one at the panels' minimum widths. */
export const sidePaneRoomWidth = (availableWidth: number, browser: boolean, preview: boolean) =>
  Math.max(
    0,
    Math.floor(
      (availableWidth - (browser ? BROWSER_MIN : 0) - (preview ? PREVIEW_MIN : 0)) / CENTER_MIN,
    ) - 1,
  );

export function terminalWorkbenchLayout(width: number, sidebar: number, preview: boolean) {
  const canDock = canDockBrowserWidth(width, preview, WORKBENCH_CELL);
  const previewDocked = preview && canDockPreviewWidth(width, WORKBENCH_CELL);
  const slots = sidePaneRoomWidth(width, canDock, previewDocked);
  return {
    canDock,
    previewDocked,
    sideLimit: slots,
    slots,
    sideOverlay: false,
    maxSidebar: BROWSER_MAX,
    navigationWidth: sidebar,
  };
}

/**
 * Clamps the floating side-chat card width to the measured conversation pane so
 * both left and right edge insets stay visible even when the pane narrows to CENTER_MIN.
 */
export function computeFloatingSideCardWidth(
  desiredWidth: number,
  paneWidth: number,
  inset = SIDE_CARD_EDGE_INSET,
): number {
  const safeDesired = Number.isFinite(desiredWidth) ? Math.max(0, desiredWidth) : 0;
  const safeInset = Math.max(0, inset);
  if (!Number.isFinite(paneWidth) || paneWidth <= 0) return safeDesired;
  return Math.max(0, Math.min(safeDesired, paneWidth - 2 * safeInset));
}

export interface FloatingSideCardFrameInput {
  /** Measured height of the conversation pane container (px). */
  containerHeight: number;
  /** Measured page Y coordinate of the conversation pane container's top edge (px). */
  containerTop?: number;
  /** Optional vertical page Y coordinate (px) where the side chat was triggered. */
  anchorTop?: number | null;
  /** Top/bottom inset from the container edges (px). Defaults to 12. */
  inset?: number;
  /** Minimum top offset inside the container (px), e.g. to stay clear of the 48px title bar. */
  minTop?: number;
  /** Minimum visible height reserved for the floating card (px). Defaults to 280. */
  minHeight?: number;
}

export interface FloatingSideCardFrame {
  top: number;
  bottom: number;
  maxHeight: number;
}

/**
 * Computes the clamped vertical bounds of the floating side-chat card inside the
 * conversation pane container so it aligns to the triggering selection while staying
 * clear of the top bar, keeping enough visible height, and never overflowing the bottom edge.
 */
export function computeFloatingSideCardFrame(
  input: FloatingSideCardFrameInput,
): FloatingSideCardFrame {
  const inset = Math.max(0, input.inset ?? SIDE_CARD_EDGE_INSET);
  const topFloor = Math.max(
    inset,
    input.minTop !== undefined && Number.isFinite(input.minTop) ? input.minTop : inset,
  );
  const minHeight = Math.max(0, input.minHeight ?? SIDE_CARD_MIN_HEIGHT);
  const containerHeight =
    Number.isFinite(input.containerHeight) && input.containerHeight > 0 ? input.containerHeight : 0;
  const containerTop = Number.isFinite(input.containerTop) ? input.containerTop! : 0;

  if (containerHeight <= 0) {
    return { top: topFloor, bottom: inset, maxHeight: 0 };
  }

  const usableHeight = Math.max(0, containerHeight - topFloor - inset);
  const effectiveMinHeight = Math.min(minHeight, usableHeight);
  const maxTop = Math.max(topFloor, containerHeight - inset - effectiveMinHeight);

  if (input.anchorTop == null || !Number.isFinite(input.anchorTop)) {
    return {
      top: topFloor,
      bottom: inset,
      maxHeight: usableHeight,
    };
  }

  const localTop = Math.round(input.anchorTop - containerTop);
  const top = Math.min(maxTop, Math.max(topFloor, localTop));
  return {
    top,
    bottom: inset,
    maxHeight: Math.max(0, containerHeight - top - inset),
  };
}
