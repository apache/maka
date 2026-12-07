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
  windowSize,
  type GestureResponderEvent,
  type ResponderGestureState,
  type ViewRef,
} from 'nsh';
import { Icon, type IconName } from './Icon';
import {
  createDropCore,
  createReorderCore,
  DRAG_SLOP,
  type DragPoint,
  type DropDragState,
  type DropTargetBox,
  type MeasuredReorderTrack,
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

const dragSupported = () =>
  platform.idiom !== 'terminal' && platform.idiom !== 'phone' && platform.idiom !== 'pad';

export interface DropTargetRegistration<TargetData> {
  readonly id: string;
  readonly label?: string;
  readonly data: TargetData;
  readonly priority?: number;
  readonly node: ViewRef;
}

export interface DropSessionOptions<Item, TargetData> {
  canDrop?: (item: Item, target: DropTargetBox<TargetData>) => boolean;
  onDrop(item: Item, target: DropTargetBox<TargetData>): void;
  /** Invoked when pointer stays over a target for `dwellMs` (e.g. auto-expanding a folder). */
  onHoverDwell?: (target: DropTargetBox<TargetData>) => boolean | void;
  dwellMs?: number;
  slop?: number;
}

/**
 * Reusable container/tree drag-and-drop session (e.g. dragging notes into folders
 * or conversations into pinned/project groups).
 */
export function createDropSession<Item, TargetData>(options: DropSessionOptions<Item, TargetData>) {
  const state = signal<DropDragState<Item, TargetData> | null>(null);
  const icon = signal<IconName | undefined>(undefined);
  const targets = new Map<string, DropTargetRegistration<TargetData>>();
  let dwellTargetId: string | null = null;
  let dwellTimer: ReturnType<typeof setTimeout> | null = null;

  const clearDwell = () => {
    dwellTargetId = null;
    if (dwellTimer !== null) {
      clearTimeout(dwellTimer);
      dwellTimer = null;
    }
  };

  const measureAllTargets = (): Promise<readonly DropTargetBox<TargetData>[]> => {
    const entries = [...targets.values()];
    return Promise.all(
      entries.map((entry) =>
        entry.node
          .measure()
          .then((box): DropTargetBox<TargetData> | null =>
            box
              ? {
                  id: entry.id,
                  label: entry.label,
                  data: entry.data,
                  priority: entry.priority,
                  rect: {
                    left: box.pagePosition.x,
                    top: box.pagePosition.y,
                    width: box.bounds.size.width,
                    height: box.bounds.size.height,
                  },
                }
              : null,
          )
          .catch(() => null),
      ),
    ).then((boxes) => boxes.filter((b): b is DropTargetBox<TargetData> => b !== null));
  };

  const core = createDropCore<Item, TargetData>({
    canDrop: options.canDrop,
    slop: options.slop,
    onChange(next) {
      state.set(next);
      const nextTarget = next?.target ?? null;
      if (!next || !nextTarget || !options.onHoverDwell) {
        clearDwell();
        return;
      }
      if (dwellTargetId !== nextTarget.id) {
        clearDwell();
        dwellTargetId = nextTarget.id;
        dwellTimer = setTimeout(() => {
          dwellTimer = null;
          if (!core.isActive()) return;
          const expanded = options.onHoverDwell?.(nextTarget);
          if (expanded) {
            setTimeout(() => {
              if (core.isActive()) core.refreshTargets(measureAllTargets());
            }, 40);
          }
        }, options.dwellMs ?? 550);
      }
    },
    onDrop(item, target) {
      clearDwell();
      icon.set(undefined);
      options.onDrop(item, target);
    },
  });

  const cancel = () => {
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

  const registerTarget =
    (id: string, data: TargetData, opts?: { label?: string; priority?: number }) =>
    (node: ViewRef | null) => {
      if (node) {
        targets.set(id, {
          id,
          data,
          label: opts?.label,
          priority: opts?.priority,
          node,
        });
      } else {
        targets.delete(id);
      }
    };

  const draggableProps = (
    getItem: () => Item,
    getMeta: () => { label: string; icon?: IconName; disabled?: boolean },
  ) => ({
    onMoveShouldSetResponder: (_event: GestureResponderEvent, gesture: ResponderGestureState) =>
      dragSupported() && !getMeta().disabled && Math.hypot(gesture.dx, gesture.dy) > DRAG_SLOP,
    onResponderTerminationRequest: () => false,
    onResponderGrant: (event: GestureResponderEvent) => {
      const meta = getMeta();
      if (meta.disabled) return false;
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
      core.release({ pageX: event.pageX, pageY: event.pageY });
    },
    onResponderTerminate: cancel,
  });

  return {
    state: () => state(),
    icon: () => icon(),
    isDragging: () => state() !== null,
    hoveredTargetId: () => state()?.target?.id ?? null,
    registerTarget,
    draggableProps,
    refreshTargets: () => core.refreshTargets(measureAllTargets()),
    cancel,
  };
}

export interface ReorderSessionOptions<Id extends string> {
  axis: ReorderAxis;
  getOrder(): readonly Id[];
  onCommit(id: Id, targetIndex: number): void;
  alongMargin?: number;
  crossMargin?: number;
}

/**
 * Reusable 1D drag-to-reorder session (e.g. Stage tabs, Composer toolbar widgets,
 * pinned sidebar rows).
 */
export function createReorderSession<Id extends string>(options: ReorderSessionOptions<Id>) {
  const state = signal<ReorderDragState<Id> | null>(null);
  const icon = signal<IconName | undefined>(undefined);
  const slotRefs = new Map<Id, ViewRef>();
  let trackRef: ViewRef | null = null;

  const measureTrack = (order: readonly Id[]): Promise<MeasuredReorderTrack | null> => {
    const track = trackRef;
    if (!track) return Promise.resolve(null);
    return Promise.all([
      track.measure().catch(() => null),
      ...order.map(
        (id) =>
          slotRefs
            .get(id)
            ?.measure()
            .catch(() => null) ?? Promise.resolve(null),
      ),
    ]).then(([trackBox, ...slotBoxes]) => {
      if (!trackBox) return null;
      const slots: ReorderSlotBox[] = [];
      for (let i = 0; i < order.length; i += 1) {
        const box = slotBoxes[i];
        const start =
          options.axis === 'horizontal'
            ? (box?.pagePosition.x ?? trackBox.pagePosition.x)
            : (box?.pagePosition.y ?? trackBox.pagePosition.y);
        const size =
          options.axis === 'horizontal'
            ? (box?.bounds.size.width ?? 0)
            : (box?.bounds.size.height ?? 0);
        slots.push({ id: order[i]!, start, size });
      }
      return {
        axis: options.axis,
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
    onChange: (next) => state.set(next),
    onCommit: (id, targetIndex) => {
      icon.set(undefined);
      options.onCommit(id, targetIndex);
    },
  });

  const cancel = () => {
    icon.set(undefined);
    core.cancel();
  };

  effect(() => {
    if (state() !== null) {
      return keymap.bind('escape', cancel, { when: 'always' });
    }
  });

  cleanup(cancel);

  const registerSlot = (id: Id) => (node: ViewRef | null) => {
    if (node) slotRefs.set(id, node);
    else slotRefs.delete(id);
  };

  const draggableProps = (
    getId: () => Id,
    getMeta: () => { label: string; icon?: IconName; disabled?: boolean },
  ) => ({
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
      icon.set(meta.icon);
      core.start(
        id,
        meta.label,
        initialIndex,
        { pageX: event.pageX, pageY: event.pageY },
        measureTrack(order),
      );
      return true;
    },
    onResponderMove: (event: GestureResponderEvent) => {
      core.move({ pageX: event.pageX, pageY: event.pageY });
    },
    onResponderRelease: (event: GestureResponderEvent) => {
      core.release({ pageX: event.pageX, pageY: event.pageY });
    },
    onResponderTerminate: cancel,
  });

  return {
    state: () => state(),
    icon: () => icon(),
    isDragging: () => state() !== null,
    setTrackRef: (node: ViewRef | null) => {
      trackRef = node;
    },
    registerSlot,
    draggableProps,
    cancel,
  };
}

/**
 * Floating pointer-following drag ghost rendered in an unclipped non-interactive Overlay.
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
  const position = () => {
    const g = ghost();
    if (!g) return { left: 0, top: 0 };
    const win = windowSize();
    const maxW = 240;
    const left = Math.max(8, Math.min(win.width - maxW - 8, Math.round(g.point.pageX + 12)));
    const top = Math.max(8, Math.min(win.height - 44, Math.round(g.point.pageY - 14)));
    return { left, top };
  };

  return (
    <If when={ghost() !== null}>
      <Overlay
        focusable={false}
        style={[
          { position: 'absolute', top: 0, left: 0, right: 0, bottom: 0 },
          { pointerEvents: 'none' },
        ]}
      >
        <View
          accessibilityElementsHidden
          style={[
            {
              ...floatingStyle(),
              position: 'absolute',
              left: position().left,
              top: position().top,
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
