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

export function insetLayout(
  width: number,
  sidebarWidth: number,
  sides: number,
  preview: boolean,
  minSidebar = BROWSER_MIN,
) {
  const compact = width < MOBILE_BREAKPOINT;
  const page = width - 2 * CARD_GAP;
  const slot = SECOND_MIN + CARD_GAP;
  const capacity = Math.max(0, Math.floor((page - PAGE_MIN) / slot));
  const previewDocked = preview && capacity > 0;
  const slots = capacity - Number(previewDocked);
  const dockedSides = Math.min(slots, sides);
  const room = width - CARD_GAP - PAGE_MIN;
  const maxSidebar = Math.min(BROWSER_MAX, room - (dockedSides + Number(previewDocked)) * slot);
  const navigationWidth = Math.max(minSidebar, Math.min(sidebarWidth, room));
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

export function sidePaneVisible(index: number, slots: number, preferred: number): boolean {
  if (index < 0) return false;
  if (preferred < slots) return index < slots;
  return index === preferred || index < slots - 1;
}

/**
 * Promotes a hidden side pane to index 0 so it enters a visible slot without
 * closing or resetting other open side panes. Returns `null` when the pane is
 * already visible, out of bounds, or no slot is available (for example when a
 * docked preview pins the only slot to a different conversation).
 */
export function promoteSidePane<T>(
  sides: readonly T[],
  targetIndex: number,
  visibleSlots: number,
  preferred: number,
): T[] | null {
  if (visibleSlots <= 0 || targetIndex < 0 || targetIndex >= sides.length) return null;
  if (sidePaneVisible(targetIndex, visibleSlots, preferred)) return null;
  const target = sides[targetIndex]!;
  const next = [target, ...sides.slice(0, targetIndex), ...sides.slice(targetIndex + 1)];
  const nextPreferred =
    preferred < 0
      ? -1
      : preferred === targetIndex
        ? 0
        : preferred < targetIndex
          ? preferred + 1
          : preferred;
  if (!sidePaneVisible(0, visibleSlots, nextPreferred)) return null;
  return next;
}

export type ExistingSideRevealPlan<T> =
  | { readonly kind: 'blocked' }
  | {
      readonly kind: 'reveal';
      readonly promoted: T[] | null;
      readonly exitPreviewFullscreen: boolean;
    };

/**
 * Computes whether an already-open side pane at `targetIndex` can actually be
 * shown in the target (post-fullscreen) workbench layout without mutating hidden
 * state or exiting fullscreen preview when another surface would still cover it.
 */
export function planExistingSideReveal<T>(
  sides: readonly T[],
  targetIndex: number,
  options: {
    readonly visibleSlots: number;
    readonly preferred: number;
    readonly previewFullscreen: boolean;
    readonly previewOverlay: boolean;
  },
): ExistingSideRevealPlan<T> {
  if (options.previewOverlay || targetIndex < 0 || targetIndex >= sides.length) {
    return { kind: 'blocked' };
  }
  if (sidePaneVisible(targetIndex, options.visibleSlots, options.preferred)) {
    return {
      kind: 'reveal',
      promoted: null,
      exitPreviewFullscreen: options.previewFullscreen,
    };
  }
  const promoted = promoteSidePane(sides, targetIndex, options.visibleSlots, options.preferred);
  if (!promoted) {
    return { kind: 'blocked' };
  }
  return {
    kind: 'reveal',
    promoted,
    exitPreviewFullscreen: options.previewFullscreen,
  };
}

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

export interface FloatingSideCardPosition {
  left: number;
  top: number;
}

export interface FloatingSideCardPlacementInput extends FloatingSideCardFrameInput {
  containerWidth: number;
  defaultAnchorWidth?: number;
  rtl?: boolean;
  cardWidth: number;
  position?: FloatingSideCardPosition | null;
}

export interface FloatingSideCardPlacement extends FloatingSideCardFrame {
  left: number | null;
  custom: boolean;
}

export function computeFloatingSideCardPlacement(
  input: FloatingSideCardPlacementInput,
): FloatingSideCardPlacement {
  const inset = Math.max(0, input.inset ?? SIDE_CARD_EDGE_INSET);
  const topFloor = Math.max(
    inset,
    input.minTop !== undefined && Number.isFinite(input.minTop) ? input.minTop : inset,
  );
  const minHeight = Math.max(0, input.minHeight ?? SIDE_CARD_MIN_HEIGHT);
  const containerWidth =
    Number.isFinite(input.containerWidth) && input.containerWidth > 0 ? input.containerWidth : 0;
  const containerHeight =
    Number.isFinite(input.containerHeight) && input.containerHeight > 0 ? input.containerHeight : 0;
  const cardWidth = Number.isFinite(input.cardWidth) && input.cardWidth > 0 ? input.cardWidth : 0;
  const maxLeft = containerWidth > 0 ? Math.max(inset, containerWidth - cardWidth - inset) : 0;

  const customPos =
    input.position != null &&
    Number.isFinite(input.position.left) &&
    Number.isFinite(input.position.top)
      ? input.position
      : null;

  if (!customPos) {
    const frame = computeFloatingSideCardFrame(input);
    const anchorWidth =
      input.defaultAnchorWidth !== undefined &&
      Number.isFinite(input.defaultAnchorWidth) &&
      input.defaultAnchorWidth > 0
        ? containerWidth > 0
          ? Math.min(input.defaultAnchorWidth, containerWidth)
          : input.defaultAnchorWidth
        : containerWidth;
    const rawDefaultLeft = input.rtl
      ? Math.round(containerWidth - anchorWidth + inset)
      : Math.round(anchorWidth - cardWidth - inset);
    const left =
      containerWidth > 0 && anchorWidth > 0
        ? Math.min(maxLeft, Math.max(inset, rawDefaultLeft))
        : null;
    return { ...frame, left, custom: false };
  }

  const left =
    containerWidth > 0 ? Math.min(maxLeft, Math.max(inset, Math.round(customPos.left))) : null;

  if (containerHeight <= 0) {
    return { left, top: topFloor, bottom: inset, maxHeight: 0, custom: true };
  }

  const usableHeight = Math.max(0, containerHeight - topFloor - inset);
  const effectiveMinHeight = Math.min(minHeight, usableHeight);
  const maxTop = Math.max(topFloor, containerHeight - inset - effectiveMinHeight);
  const top = Math.min(maxTop, Math.max(topFloor, Math.round(customPos.top)));

  return {
    left,
    top,
    bottom: inset,
    maxHeight: Math.max(0, containerHeight - top - inset),
    custom: true,
  };
}

export function moveFloatingSideCard(
  origin: FloatingSideCardPosition,
  deltaX: number,
  deltaY: number,
  bounds: Omit<FloatingSideCardPlacementInput, 'position'>,
): FloatingSideCardPosition {
  const next = computeFloatingSideCardPlacement({
    ...bounds,
    position: {
      left: origin.left + deltaX,
      top: origin.top + deltaY,
    },
  });
  return {
    left: next.left ?? origin.left,
    top: next.top,
  };
}

export const SIDE_CARD_DRAG_SLOP = 4;
export const SIDE_CARD_RESET_CLICK_MS = 350;
export const SIDE_CARD_RESET_CLICK_DISTANCE = 8;

export interface SideCardDragPoint {
  pageX: number;
  pageY: number;
}

export interface SideCardDragControllerOptions {
  canDrag(): boolean;
  getPlacement(): FloatingSideCardPlacement;
  getBounds(): Omit<FloatingSideCardPlacementInput, 'position'>;
  getCustomPosition(): FloatingSideCardPosition | null;
  setCustomPosition(position: FloatingSideCardPosition | null): void;
  setDragging(active: boolean): void;
  now?(): number;
}

export function createSideCardDragController(options: SideCardDragControllerOptions) {
  const now = options.now ?? Date.now;
  let active: {
    startPos: FloatingSideCardPosition;
    startPageX: number;
    startPageY: number;
    previousCustom: FloatingSideCardPosition | null;
    moved: boolean;
  } | null = null;
  let lastTap: { time: number; pageX: number; pageY: number } | null = null;

  return {
    start(point: SideCardDragPoint) {
      if (!options.canDrag()) return false;
      const current = options.getPlacement();
      if (current.left === null) return false;
      active = {
        startPos: { left: current.left, top: current.top },
        startPageX: point.pageX,
        startPageY: point.pageY,
        previousCustom: options.getCustomPosition(),
        moved: false,
      };
      options.setDragging(true);
      return true;
    },
    move(point: SideCardDragPoint) {
      if (!active) return;
      const dx = point.pageX - active.startPageX;
      const dy = point.pageY - active.startPageY;
      if (!active.moved && Math.hypot(dx, dy) > SIDE_CARD_DRAG_SLOP) {
        active.moved = true;
        lastTap = null;
      }
      if (!active.moved) return;
      options.setCustomPosition(moveFloatingSideCard(active.startPos, dx, dy, options.getBounds()));
    },
    release(point: SideCardDragPoint) {
      if (!active) return;
      const finished = active;
      active = null;
      options.setDragging(false);
      if (finished.moved) {
        const dx = point.pageX - finished.startPageX;
        const dy = point.pageY - finished.startPageY;
        options.setCustomPosition(
          moveFloatingSideCard(finished.startPos, dx, dy, options.getBounds()),
        );
        lastTap = null;
        return;
      }
      const time = now();
      if (
        finished.previousCustom !== null &&
        lastTap !== null &&
        time - lastTap.time <= SIDE_CARD_RESET_CLICK_MS &&
        Math.hypot(point.pageX - lastTap.pageX, point.pageY - lastTap.pageY) <=
          SIDE_CARD_RESET_CLICK_DISTANCE
      ) {
        options.setCustomPosition(null);
        lastTap = null;
      } else {
        lastTap = { time, pageX: point.pageX, pageY: point.pageY };
      }
    },
    cancel() {
      if (!active) return;
      const cancelled = active;
      active = null;
      options.setDragging(false);
      options.setCustomPosition(cancelled.previousCustom);
    },
    terminate() {
      if (!active) return;
      active = null;
      options.setDragging(false);
    },
    dispose() {
      active = null;
      lastTap = null;
      options.setDragging(false);
    },
  };
}

export async function leaveSidePanes(
  panes: readonly { handle(): { leave(current: () => boolean): Promise<boolean> } | null }[],
  current: () => boolean,
) {
  if (!current()) return false;
  const owners = panes.map((pane) => pane.handle());
  const valid = () => current() && panes.every((pane, index) => pane.handle() === owners[index]);
  const left = await Promise.all(owners.map((owner) => owner?.leave(valid)));
  return valid() && !left.includes(false);
}

type SidebarVisibility = { shown(): boolean; set(open: boolean): void };

export function selectSidebarControl(
  canDock: boolean,
  preference: SidebarVisibility,
  drawer: SidebarVisibility,
) {
  return canDock ? preference : drawer;
}
