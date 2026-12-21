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

export const DRAG_SLOP = 8;

export interface DragPoint {
  readonly pageX: number;
  readonly pageY: number;
}

export interface RectBox {
  readonly left: number;
  readonly top: number;
  readonly width: number;
  readonly height: number;
}

export interface DropTargetBox<T = unknown> {
  readonly id: string;
  readonly label?: string;
  readonly data: T;
  readonly rect: RectBox;
  /** Higher priority wins when targets overlap (e.g. folder row over root container). */
  readonly priority?: number;
}

export type ReorderAxis = 'horizontal' | 'vertical';

export interface ReorderSlotBox {
  readonly id: string;
  readonly start: number;
  readonly size: number;
}

export interface MeasuredReorderTrack {
  readonly axis: ReorderAxis;
  readonly rect: RectBox;
  readonly slots: readonly ReorderSlotBox[];
  readonly dropRect?: RectBox | null;
}

export interface ReorderProjection {
  readonly targetIndex: number;
  readonly indicatorOffset: number;
  readonly hoveredSlotId: string | null;
}

export function pointInRect(point: DragPoint, rect: RectBox, margin = 0): boolean {
  return (
    point.pageX >= rect.left - margin &&
    point.pageX <= rect.left + rect.width + margin &&
    point.pageY >= rect.top - margin &&
    point.pageY <= rect.top + rect.height + margin
  );
}

/** Returns the overlapping portion of two rects, or null when disjoint. */
export function intersectRect(a: RectBox, b: RectBox): RectBox | null {
  const left = Math.max(a.left, b.left);
  const top = Math.max(a.top, b.top);
  const right = Math.min(a.left + a.width, b.left + b.width);
  const bottom = Math.min(a.top + a.height, b.top + b.height);
  const width = right - left;
  const height = bottom - top;
  if (width <= 0 || height <= 0) return null;
  return { left, top, width, height };
}

/**
 * Resolves the topmost drop target under `point`. Higher `priority` wins;
 * ties break toward the smaller area so nested targets beat enclosing containers.
 */
export function hitDropTarget<T>(
  point: DragPoint,
  targets: readonly DropTargetBox<T>[],
  slop = 0,
): DropTargetBox<T> | null {
  let best: DropTargetBox<T> | null = null;
  let bestPriority = -Infinity;
  let bestArea = Infinity;
  for (const target of targets) {
    if (target.rect.width <= 0 || target.rect.height <= 0) continue;
    if (!pointInRect(point, target.rect, slop)) continue;
    const priority = target.priority ?? 0;
    const area = target.rect.width * target.rect.height;
    if (priority > bestPriority || (priority === bestPriority && area < bestArea)) {
      best = target;
      bestPriority = priority;
      bestArea = area;
    }
  }
  return best;
}

export function isInsideReorderTrack(
  point: DragPoint,
  track: MeasuredReorderTrack,
  alongMargin = 32,
  crossMargin = 56,
): boolean {
  const marginX = track.axis === 'horizontal' ? alongMargin : crossMargin;
  const marginY = track.axis === 'horizontal' ? crossMargin : alongMargin;
  return (
    point.pageX >= track.rect.left - marginX &&
    point.pageX <= track.rect.left + track.rect.width + marginX &&
    point.pageY >= track.rect.top - marginY &&
    point.pageY <= track.rect.top + track.rect.height + marginY
  );
}

export function computeReorderProjection(
  point: DragPoint,
  track: MeasuredReorderTrack,
  alongMargin = 32,
  crossMargin = 56,
): ReorderProjection | null {
  if (!track.slots.length || !isInsideReorderTrack(point, track, alongMargin, crossMargin)) {
    return null;
  }
  const coord = track.axis === 'horizontal' ? point.pageX : point.pageY;
  const trackStart = track.axis === 'horizontal' ? track.rect.left : track.rect.top;
  const trackSize = track.axis === 'horizontal' ? track.rect.width : track.rect.height;

  let hoveredSlotId: string | null = null;
  for (const slot of track.slots) {
    if (coord >= slot.start - 4 && coord <= slot.start + slot.size + 4) {
      hoveredSlotId = slot.id;
      break;
    }
  }

  let targetIndex = track.slots.length;
  let indicatorOffset = Math.max(0, trackSize - 2);
  for (let i = 0; i < track.slots.length; i += 1) {
    const slot = track.slots[i]!;
    if (coord < slot.start + slot.size / 2) {
      targetIndex = i;
      indicatorOffset = Math.max(0, slot.start - trackStart - 2);
      return { targetIndex, indicatorOffset, hoveredSlotId };
    }
    indicatorOffset = Math.min(Math.max(0, trackSize - 2), slot.start + slot.size - trackStart + 1);
  }
  return { targetIndex, indicatorOffset, hoveredSlotId };
}

/**
 * Moves an element from `fromIndex` to insertion slot `targetIndex`
 * (in the coordinate space of `items` before removal).
 */
export function moveArrayItem<T>(items: readonly T[], fromIndex: number, targetIndex: number): T[] {
  if (fromIndex < 0 || fromIndex >= items.length) return [...items];
  const clampedTarget = Math.max(0, Math.min(items.length, targetIndex));
  const next = [...items];
  const [moved] = next.splice(fromIndex, 1);
  const insertAt = fromIndex < clampedTarget ? clampedTarget - 1 : clampedTarget;
  next.splice(Math.max(0, Math.min(next.length, insertAt)), 0, moved!);
  return next;
}

export interface DropDragState<Item, TargetData> {
  readonly item: Item;
  readonly label: string;
  readonly point: DragPoint;
  readonly target: DropTargetBox<TargetData> | null;
}

export function createDropCore<Item, TargetData>(callbacks: {
  canDrop?: (item: Item, target: DropTargetBox<TargetData>) => boolean;
  onChange(state: DropDragState<Item, TargetData> | null): void;
  onDrop(item: Item, target: DropTargetBox<TargetData>): void;
  slop?: number;
}) {
  let generation = 0;
  let active: {
    id: number;
    measureVersion: number;
    item: Item;
    label: string;
    point: DragPoint;
    released: boolean;
    targets: readonly DropTargetBox<TargetData>[] | null;
  } | null = null;

  // Pick the topmost geometric target first, then validate with canDrop.
  // A rejected higher-priority target must never fall through to an enclosing container.
  const resolveTarget = (
    item: Item,
    point: DragPoint,
    targets: readonly DropTargetBox<TargetData>[],
  ): DropTargetBox<TargetData> | null => {
    const top = hitDropTarget(point, targets, callbacks.slop ?? 0);
    if (!top) return null;
    if (callbacks.canDrop && !callbacks.canDrop(item, top)) return null;
    return top;
  };

  const emit = () => {
    if (!active) {
      callbacks.onChange(null);
      return;
    }
    const target = active.targets ? resolveTarget(active.item, active.point, active.targets) : null;
    callbacks.onChange({
      item: active.item,
      label: active.label,
      point: active.point,
      target,
    });
  };

  const commitIfReady = () => {
    if (!active || !active.released || !active.targets) return;
    const { item, point, targets } = active;
    active = null;
    callbacks.onChange(null);
    const target = resolveTarget(item, point, targets);
    if (target) callbacks.onDrop(item, target);
  };

  const acceptMeasure = (
    id: number,
    version: number,
    measureTargets: Promise<readonly DropTargetBox<TargetData>[]>,
  ) => {
    void measureTargets.then(
      (targets) => {
        if (!active || active.id !== id || active.measureVersion !== version) return;
        active.targets = targets;
        if (active.released) commitIfReady();
        else emit();
      },
      () => {
        if (active && active.id === id && active.measureVersion === version) {
          active = null;
          callbacks.onChange(null);
        }
      },
    );
  };

  return {
    start(
      item: Item,
      label: string,
      point: DragPoint,
      measureTargets: Promise<readonly DropTargetBox<TargetData>[]>,
    ) {
      const id = ++generation;
      active = {
        id,
        measureVersion: 1,
        item,
        label,
        point,
        released: false,
        targets: null,
      };
      emit();
      acceptMeasure(id, 1, measureTargets);
    },
    invalidate(measureTargets: Promise<readonly DropTargetBox<TargetData>[]>) {
      if (!active || active.released) return;
      active.measureVersion += 1;
      active.targets = null;
      acceptMeasure(active.id, active.measureVersion, measureTargets);
    },
    move(point: DragPoint) {
      if (!active || active.released) return;
      active.point = point;
      emit();
    },
    release(point?: DragPoint) {
      if (!active) return;
      if (point) active.point = point;
      active.released = true;
      if (active.targets) commitIfReady();
      else callbacks.onChange(null);
    },
    cancel() {
      generation += 1;
      active = null;
      callbacks.onChange(null);
    },
    isActive(): boolean {
      return active !== null && !active.released;
    },
  };
}

export interface ReorderDragState<Id extends string> {
  readonly id: Id;
  readonly label: string;
  readonly point: DragPoint;
  readonly targetIndex: number;
  readonly indicatorOffset: number;
  readonly hoveredSlotId: string | null;
  readonly insideTrack: boolean;
  readonly overDropTarget: boolean;
}

export function createReorderCore<Id extends string>(callbacks: {
  onChange(state: ReorderDragState<Id> | null): void;
  onCommit(id: Id, targetIndex: number): void;
  onDrop?(id: Id): void;
  alongMargin?: number;
  crossMargin?: number;
}) {
  let generation = 0;
  let active: {
    gen: number;
    measureVersion: number;
    id: Id;
    label: string;
    initialIndex: number;
    point: DragPoint;
    released: boolean;
    measured: MeasuredReorderTrack | null;
  } | null = null;

  const project = (point: DragPoint, track: MeasuredReorderTrack) => {
    if (callbacks.onDrop && track.dropRect && pointInRect(point, track.dropRect)) return 'drop';
    return computeReorderProjection(
      point,
      track,
      callbacks.alongMargin ?? 32,
      callbacks.crossMargin ?? 56,
    );
  };

  const emit = () => {
    if (!active) {
      callbacks.onChange(null);
      return;
    }
    const projection = active.measured && project(active.point, active.measured);
    const p = projection === 'drop' ? null : projection;
    callbacks.onChange({
      id: active.id,
      label: active.label,
      point: active.point,
      targetIndex: p ? p.targetIndex : active.initialIndex,
      indicatorOffset: p ? p.indicatorOffset : 0,
      hoveredSlotId: p ? p.hoveredSlotId : null,
      insideTrack: p !== null,
      overDropTarget: projection === 'drop',
    });
  };

  const commitIfReady = () => {
    if (!active || !active.released || !active.measured) return;
    const { id, point, measured } = active;
    active = null;
    callbacks.onChange(null);
    if (!measured.slots.length) return;
    const p = project(point, measured);
    if (p === 'drop') callbacks.onDrop?.(id);
    else if (p) callbacks.onCommit(id, p.targetIndex);
  };

  const acceptMeasure = (
    gen: number,
    version: number,
    measureTrack: Promise<MeasuredReorderTrack | null>,
  ) => {
    void measureTrack.then(
      (measured) => {
        if (!active || active.gen !== gen || active.measureVersion !== version) return;
        if (!measured) {
          active = null;
          callbacks.onChange(null);
          return;
        }
        active.measured = measured;
        if (active.released) commitIfReady();
        else emit();
      },
      () => {
        if (active && active.gen === gen && active.measureVersion === version) {
          active = null;
          callbacks.onChange(null);
        }
      },
    );
  };

  return {
    start(
      id: Id,
      label: string,
      initialIndex: number,
      point: DragPoint,
      measureTrack: Promise<MeasuredReorderTrack | null>,
    ) {
      const gen = ++generation;
      active = {
        gen,
        measureVersion: 1,
        id,
        label,
        initialIndex,
        point,
        released: false,
        measured: null,
      };
      emit();
      acceptMeasure(gen, 1, measureTrack);
    },
    invalidate(measureTrack: Promise<MeasuredReorderTrack | null>) {
      if (!active || active.released) return;
      active.measureVersion += 1;
      active.measured = null;
      acceptMeasure(active.gen, active.measureVersion, measureTrack);
    },
    move(point: DragPoint) {
      if (!active || active.released) return;
      active.point = point;
      emit();
    },
    release(point?: DragPoint) {
      if (!active) return;
      if (point) active.point = point;
      active.released = true;
      if (active.measured) commitIfReady();
      else callbacks.onChange(null);
    },
    cancel() {
      generation += 1;
      active = null;
      callbacks.onChange(null);
    },
    isActive(): boolean {
      return active !== null && !active.released;
    },
  };
}
