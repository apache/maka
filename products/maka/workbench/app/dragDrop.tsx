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

import {
  cleanup,
  effect,
  keymap,
  Overlay,
  platform,
  signal,
  Text,
  View,
  type GestureResponderEvent,
  type ResponderGestureState,
  type ViewRef,
} from 'nsh';
import { Icon, type IconName } from './Icon';
import {
  createDropCore,
  createReorderCore,
  DRAG_SLOP,
  intersectRect,
  type DragPoint,
  type DropDragState,
  type DropTargetBox,
  type MeasuredReorderTrack,
  type RectBox,
  type ReorderAxis,
  type ReorderDragState,
  type ReorderSlotBox,
} from './dragDropCore';
import {
  C,
  captionTextStyle,
  floatingStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from './ui';

export * from './dragDropCore';

export const dragSupported = () =>
  platform.idiom !== 'terminal' && platform.idiom !== 'phone' && platform.idiom !== 'pad';

export interface DropTargetRegistration<TargetData> {
  readonly id: string;
  readonly label?: string;
  readonly data: TargetData;
  readonly priority?: number;
  readonly clip?: string;
  readonly node: ViewRef;
}

export interface DropSessionOptions<Item, TargetData> {
  canDrop?: (item: Item, target: DropTargetBox<TargetData>) => boolean;
  onDrop(item: Item, target: DropTargetBox<TargetData>): void;
  /** Optional custom target measurement for drop targets outside local ViewRef ownership. */
  measureTargets?: () => Promise<readonly DropTargetBox<TargetData>[]>;
  /** Optional spring-load callback fired after hovering a target continuously for `dwellMs`. */
  onHoverDwell?: (target: DropTargetBox<TargetData>) => boolean | void;
  dwellMs?: number;
  slop?: number;
}

/**
 * Reactive drag-and-drop session for dragging items onto registered drop targets
 * (e.g. notes into folders, conversations into Pinned/Unpinned sections).
 */
export function createDropSession<Item, TargetData>(options: DropSessionOptions<Item, TargetData>) {
  const state = signal<DropDragState<Item, TargetData> | null>(null);
  const icon = signal<IconName | undefined>(undefined);
  const targets = new Map<string, DropTargetRegistration<TargetData>>();
  const clipNodes = new Map<string, ViewRef>();
  let dwellTimer: ReturnType<typeof setTimeout> | null = null;
  let dwellTargetId: string | null = null;
  let invalidateScheduled = false;

  const clearDwell = () => {
    if (dwellTimer !== null) {
      clearTimeout(dwellTimer);
      dwellTimer = null;
    }
    dwellTargetId = null;
  };

  const measureAllTargets = (): Promise<readonly DropTargetBox<TargetData>[]> => {
    const entries = [...targets.values()];
    const extraPromise = options.measureTargets
      ? options.measureTargets().catch(() => [] as readonly DropTargetBox<TargetData>[])
      : null;
    if (entries.length === 0) {
      return extraPromise ?? Promise.resolve([]);
    }
    const activeClips = [...clipNodes.entries()];
    const clipPromise = Promise.all(
      activeClips.map(([key, node]) =>
        node.measure().then(
          (box): [string, RectBox] | null =>
            box
              ? [
                  key,
                  {
                    left: box.pagePosition.x,
                    top: box.pagePosition.y,
                    width: box.bounds.size.width,
                    height: box.bounds.size.height,
                  },
                ]
              : null,
          () => null,
        ),
      ),
    );
    const targetPromise = Promise.all(
      entries.map((entry) =>
        entry.node.measure().then(
          (box) =>
            box
              ? {
                  entry,
                  rect: {
                    left: box.pagePosition.x,
                    top: box.pagePosition.y,
                    width: box.bounds.size.width,
                    height: box.bounds.size.height,
                  },
                }
              : null,
          () => null,
        ),
      ),
    );
    return Promise.all([clipPromise, targetPromise, extraPromise]).then(
      ([measuredClips, measuredTargets, extraTargets]) => {
        const clips = new Map<string, RectBox>();
        for (const pair of measuredClips) {
          if (pair) clips.set(pair[0], pair[1]);
        }
        const boxes: DropTargetBox<TargetData>[] = [];
        for (const item of measuredTargets) {
          if (!item) continue;
          let rect: RectBox | null = item.rect;
          if (item.entry.clip) {
            const clipRect = clips.get(item.entry.clip);
            if (clipRect) {
              rect = intersectRect(rect, clipRect);
            } else if (clipNodes.has(item.entry.clip)) {
              rect = null;
            }
          }
          if (!rect) continue;
          boxes.push({
            id: item.entry.id,
            label: item.entry.label,
            data: item.entry.data,
            priority: item.entry.priority,
            rect,
          });
        }
        if (extraTargets) boxes.push(...extraTargets);
        return boxes;
      },
    );
  };

  const core = createDropCore<Item, TargetData>({
    canDrop: options.canDrop,
    slop: options.slop,
    onChange: (next) => {
      state.set(next);
      const target = next?.target ?? null;
      if (!target || !options.onHoverDwell) {
        clearDwell();
        return;
      }
      if (target.id === dwellTargetId) return;
      clearDwell();
      dwellTargetId = target.id;
      dwellTimer = setTimeout(() => {
        dwellTimer = null;
        if (!core.isActive()) return;
        const expanded = options.onHoverDwell?.(target);
        if (expanded) invalidate();
      }, options.dwellMs ?? 550);
    },
    onDrop: (item, target) => {
      clearDwell();
      icon.set(undefined);
      options.onDrop(item, target);
    },
  });

  const invalidate = () => {
    invalidateScheduled = false;
    if (!core.isActive()) return;
    core.invalidate(measureAllTargets());
  };

  const scheduleInvalidate = () => {
    if (!core.isActive() || invalidateScheduled) return;
    invalidateScheduled = true;
    queueMicrotask(() => {
      if (!invalidateScheduled) return;
      invalidate();
    });
  };

  let activeOwner: object | null = null;

  const cancel = () => {
    activeOwner = null;
    invalidateScheduled = false;
    clearDwell();
    icon.set(undefined);
    core.cancel();
  };

  effect(() => {
    if (state() !== null) {
      return keymap.bind('escape', cancel, { when: 'always' });
    }
  });

  cleanup(cancel);

  // NSH ref callbacks run on mount only, never with null on unmount.
  // Register per-owner cleanup so removed rows do not linger in the hit map.
  const registerTarget =
    (id: string, data: TargetData, meta?: { label?: string; priority?: number; clip?: string }) =>
    (node: ViewRef | null) => {
      if (node) {
        targets.set(id, {
          id,
          data,
          label: meta?.label,
          priority: meta?.priority,
          clip: meta?.clip,
          node,
        });
        scheduleInvalidate();
        cleanup(() => {
          if (targets.get(id)?.node === node) {
            targets.delete(id);
            scheduleInvalidate();
          }
        });
      } else if (targets.delete(id)) {
        scheduleInvalidate();
      }
    };

  const registerClip = (key: string) => (node: ViewRef | null) => {
    if (node) {
      clipNodes.set(key, node);
      scheduleInvalidate();
      cleanup(() => {
        if (clipNodes.get(key) === node) {
          clipNodes.delete(key);
          scheduleInvalidate();
        }
      });
    } else if (clipNodes.delete(key)) {
      scheduleInvalidate();
    }
  };

  const draggableProps = (
    getItem: () => Item,
    getMeta: () => { label: string; icon?: IconName; disabled?: boolean },
  ) => {
    const owner = {};
    cleanup(() => {
      if (activeOwner === owner) cancel();
    });
    return {
      onMoveShouldSetResponder: (_event: GestureResponderEvent, gesture: ResponderGestureState) =>
        dragSupported() && !getMeta().disabled && Math.hypot(gesture.dx, gesture.dy) > DRAG_SLOP,
      onResponderTerminationRequest: () => false,
      onResponderGrant: (event: GestureResponderEvent) => {
        const meta = getMeta();
        if (meta.disabled) return false;
        activeOwner = owner;
        icon.set(meta.icon);
        core.start(
          getItem(),
          meta.label,
          { pageX: event.pageX, pageY: event.pageY },
          measureAllTargets(),
        );
        return true;
      },
      onResponderMove: (event: GestureResponderEvent) => {
        core.move({ pageX: event.pageX, pageY: event.pageY });
      },
      onResponderRelease: (event: GestureResponderEvent) => {
        activeOwner = null;
        if (invalidateScheduled) invalidate();
        core.release({ pageX: event.pageX, pageY: event.pageY });
      },
      onResponderTerminate: cancel,
    };
  };

  return {
    state: () => state(),
    icon: () => icon(),
    isDragging: () => state() !== null,
    hoveredTargetId: () => state()?.target?.id ?? null,
    registerTarget,
    registerClip,
    invalidate,
    draggableProps,
    cancel,
  };
}

export interface ReorderSessionOptions<Id extends string> {
  readonly axis: ReorderAxis;
  getOrder(): readonly Id[];
  onCommit(id: Id, targetIndex: number): void;
  measureDropTarget?(id: Id): Promise<RectBox | null>;
  onDrop?(id: Id): void;
  alongMargin?: number;
  crossMargin?: number;
}

/**
 * Reactive drag-to-reorder session for horizontal or vertical item strips
 * (e.g. Stage tabs, Composer toolbar settings).
 */
export function createReorderSession<Id extends string>(options: ReorderSessionOptions<Id>) {
  const state = signal<ReorderDragState<Id> | null>(null);
  const icon = signal<IconName | undefined>(undefined);
  const slotRefs = new Map<Id, ViewRef>();
  let trackRef: ViewRef | null = null;
  let invalidateScheduled = false;

  const measureTrack = (
    order: readonly Id[],
    dragged: Id,
  ): Promise<MeasuredReorderTrack | null> => {
    const track = trackRef;
    if (!track) return Promise.resolve(null);
    return Promise.all([
      track.measure().catch(() => null),
      options.measureDropTarget?.(dragged),
      ...order.map((id) => {
        const node = slotRefs.get(id);
        return node
          ? node.measure().then(
              (box): ReorderSlotBox | null =>
                box
                  ? {
                      id,
                      start:
                        options.axis === 'horizontal' ? box.pagePosition.x : box.pagePosition.y,
                      size:
                        options.axis === 'horizontal'
                          ? box.bounds.size.width
                          : box.bounds.size.height,
                    }
                  : null,
              () => null,
            )
          : Promise.resolve(null);
      }),
    ]).then(([trackBox, dropRect, ...slotBoxes]) => {
      if (!trackBox) return null;
      const slots = slotBoxes.filter((slot): slot is ReorderSlotBox => slot !== null);
      if (!slots.length) return null;
      return {
        axis: options.axis,
        dropRect,
        rect: {
          left: trackBox.pagePosition.x,
          top: trackBox.pagePosition.y,
          width: trackBox.bounds.size.width,
          height: trackBox.bounds.size.height,
        },
        slots,
      };
    });
  };

  const core = createReorderCore<Id>({
    alongMargin: options.alongMargin,
    crossMargin: options.crossMargin,
    onDrop: options.onDrop,
    onChange: (next) => state.set(next),
    onCommit: (id, targetIndex) => {
      icon.set(undefined);
      options.onCommit(id, targetIndex);
    },
  });

  const invalidate = () => {
    invalidateScheduled = false;
    const current = state();
    if (!current || !core.isActive()) return;
    core.invalidate(measureTrack(options.getOrder(), current.id));
  };

  const scheduleInvalidate = () => {
    if (!core.isActive() || invalidateScheduled) return;
    invalidateScheduled = true;
    queueMicrotask(() => {
      if (!invalidateScheduled) return;
      invalidate();
    });
  };

  const cancel = () => {
    activeOwner = null;
    invalidateScheduled = false;
    icon.set(undefined);
    core.cancel();
  };

  let activeOwner: object | null = null;

  effect(() => {
    if (state() !== null) {
      return keymap.bind('escape', cancel, { when: 'always' });
    }
  });

  cleanup(cancel);

  const registerSlot = (id: Id) => (node: ViewRef | null) => {
    if (node) {
      slotRefs.set(id, node);
      scheduleInvalidate();
      cleanup(() => {
        if (slotRefs.get(id) === node) {
          slotRefs.delete(id);
          scheduleInvalidate();
        }
      });
    } else if (slotRefs.delete(id)) {
      scheduleInvalidate();
    }
  };

  const setTrackRef = (node: ViewRef | null) => {
    trackRef = node;
    if (node) {
      scheduleInvalidate();
      cleanup(() => {
        if (trackRef === node) {
          trackRef = null;
          scheduleInvalidate();
        }
      });
    }
  };

  const draggableProps = (
    getId: () => Id,
    getMeta: () => { label: string; icon?: IconName; disabled?: boolean },
  ) => {
    const owner = {};
    cleanup(() => {
      if (activeOwner === owner) cancel();
    });
    return {
      onMoveShouldSetResponder: (_event: GestureResponderEvent, gesture: ResponderGestureState) =>
        dragSupported() && !getMeta().disabled && Math.hypot(gesture.dx, gesture.dy) > DRAG_SLOP,
      onResponderTerminationRequest: () => false,
      onResponderGrant: (event: GestureResponderEvent) => {
        const meta = getMeta();
        if (meta.disabled) return false;
        const id = getId();
        const order = options.getOrder();
        const initialIndex = order.indexOf(id);
        if (initialIndex < 0) return false;
        activeOwner = owner;
        icon.set(meta.icon);
        core.start(
          id,
          meta.label,
          initialIndex,
          { pageX: event.pageX, pageY: event.pageY },
          measureTrack(order, id),
        );
        return true;
      },
      onResponderMove: (event: GestureResponderEvent) => {
        core.move({ pageX: event.pageX, pageY: event.pageY });
      },
      onResponderRelease: (event: GestureResponderEvent) => {
        activeOwner = null;
        if (invalidateScheduled) invalidate();
        core.release({ pageX: event.pageX, pageY: event.pageY });
      },
      onResponderTerminate: cancel,
    };
  };

  return {
    state: () => state(),
    icon: () => icon(),
    isDragging: () => state() !== null,
    setTrackRef,
    registerSlot,
    invalidate,
    draggableProps,
    cancel,
  };
}

/**
 * Floating pointer-following drag ghost rendered in an anchored non-interactive
 * Overlay so it stays above open Popovers on desktop backends.
 */
export function DragGhostOverlay(props: {
  active(): {
    readonly label: string;
    readonly point: DragPoint;
    readonly icon?: IconName;
    readonly targetLabel?: string;
  } | null;
}) {
  const ghost = () => props.active();

  return (
    <If when={ghost() !== null}>
      <Overlay
        anchor={{
          origin: {
            x: Math.round(ghost()!.point.pageX + 12),
            y: Math.round(ghost()!.point.pageY - 12),
          },
          size: { width: 1, height: 1 },
        }}
        placement="bottom"
        align="start"
        offset={0}
        margin={8}
        focusable={false}
        style={{ pointerEvents: 'none' }}
      >
        <View
          accessibilityElementsHidden
          style={[
            {
              ...floatingStyle(),
              maxWidth: 240,
              paddingHorizontal: 10,
              paddingVertical: 6,
              borderRadius: radius(8),
              borderWidth: lineWidth(),
              borderColor: ghost()?.targetLabel ? C.accent : C.line,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              opacity: 0.94,
            },
            { pointerEvents: 'none' },
          ]}
        >
          <If when={Boolean(ghost()?.icon)}>
            <Icon name={ghost()!.icon!} size={13} color={C.accentText} />
          </If>
          <Text
            style={[
              {
                ...captionTextStyle,
                color: C.text,
                fontWeight: fontWeights.medium,
                flexShrink: 1,
                minWidth: 0,
              },
              { numberOfLines: 1 },
            ]}
          >
            {ghost()!.label}
          </Text>
          <If when={Boolean(ghost()?.targetLabel)}>
            <View
              style={{
                paddingHorizontal: 6,
                paddingVertical: 1,
                borderRadius: radius(4),
                backgroundColor: stateLayer('selected'),
                flexShrink: 0,
              }}
            >
              <Text
                style={[
                  { ...captionTextStyle, color: C.accentText, fontWeight: fontWeights.medium },
                  { numberOfLines: 1 },
                ]}
              >
                {`→ ${ghost()!.targetLabel}`}
              </Text>
            </View>
          </If>
        </View>
      </Overlay>
    </If>
  );
}
