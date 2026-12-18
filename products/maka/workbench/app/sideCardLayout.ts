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
export const DEFAULT_SIDEBAR_WIDTH = 32 * WORKBENCH_CELL;
export const MOBILE_BREAKPOINT = 768;
export const SIDE_CARD_WIDTH = 47 * WORKBENCH_CELL;

export const SIDE_CARD_EDGE_INSET = 12;
export const SIDE_CARD_MIN_HEIGHT = 280;
/** Above the main conversation stream, below the hover sidebar (20) and modal dialogs. */
export const SIDE_CARD_Z_INDEX = 10;

/**
 * The floating side-chat card overlays the conversation pane's right edge without
 * claiming horizontal flex budget from the conversation, sidebar, or stage preview.
 */
export const sideCardBudget = () => 0;

export const canDockPreviewWidth = (availableWidth: number, gap = 0) =>
  availableWidth >= CENTER_DOCK_WIDTH + PREVIEW_MIN + gap;

export const canDockBrowserWidth = (availableWidth: number, withPreview = false, gap = 0) =>
  availableWidth >=
  CENTER_DOCK_WIDTH +
    BROWSER_MIN +
    gap +
    (withPreview && canDockPreviewWidth(availableWidth, gap) ? PREVIEW_MIN + gap : 0);

/** Side conversations that fit beside the selected one at the panels' minimum widths. */
export const sidePaneRoomWidth = (
  availableWidth: number,
  browser: boolean,
  preview: boolean,
) =>
  Math.max(
    0,
    Math.floor(
      (availableWidth - (browser ? BROWSER_MIN : 0) - (preview ? PREVIEW_MIN : 0)) / CENTER_MIN,
    ) - 1,
  );

export interface FloatingSideCardFrameInput {
  /** Measured height of the conversation pane container (px). */
  containerHeight: number;
  /** Measured page Y coordinate of the conversation pane container's top edge (px). */
  containerTop?: number;
  /** Optional vertical page Y coordinate (px) where the side chat was triggered. */
  anchorTop?: number | null;
  /** Top/bottom inset from the container edges (px). Defaults to 12. */
  inset?: number;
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
 * conversation pane container so it aligns to the triggering selection while keeping
 * enough visible height and never overflowing the bottom edge.
 */
export function computeFloatingSideCardFrame(
  input: FloatingSideCardFrameInput,
): FloatingSideCardFrame {
  const inset = Math.max(0, input.inset ?? SIDE_CARD_EDGE_INSET);
  const minHeight = Math.max(0, input.minHeight ?? SIDE_CARD_MIN_HEIGHT);
  const containerHeight =
    Number.isFinite(input.containerHeight) && input.containerHeight > 0
      ? input.containerHeight
      : 0;
  const containerTop = Number.isFinite(input.containerTop) ? input.containerTop! : 0;

  if (containerHeight <= 0) {
    return { top: inset, bottom: inset, maxHeight: 0 };
  }

  const usableHeight = Math.max(0, containerHeight - inset * 2);
  const effectiveMinHeight = Math.min(minHeight, usableHeight);
  const maxTop = Math.max(inset, containerHeight - inset - effectiveMinHeight);

  if (input.anchorTop == null || !Number.isFinite(input.anchorTop)) {
    return {
      top: inset,
      bottom: inset,
      maxHeight: usableHeight,
    };
  }

  const localTop = Math.round(input.anchorTop - containerTop);
  const top = Math.min(maxTop, Math.max(inset, localTop));
  return {
    top,
    bottom: inset,
    maxHeight: Math.max(0, containerHeight - top - inset),
  };
}
