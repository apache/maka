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

import type { FloatingSessionInput } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import type { Output } from '../host';
import type { DesktopRect, WindowBounds } from './windowBounds';

export type OverlayState = Output<'agent', 'watchDesktopOverlay'>;
export type Shown = Extract<OverlayState, { kind: 'shown' }>;

export interface FloatingCapsuleInput {
  readonly hasRequest: boolean;
  readonly dictating: boolean;
  readonly voice: 'call' | 'ready' | undefined;
}

export interface FloatingCapsuleVisibility {
  readonly canHide: boolean;
  readonly shouldClearHidden: boolean;
  readonly temporarilyHidden: boolean;
  readonly visible: boolean;
}

export function resolveFloatingCapsuleVisibility(
  input: FloatingCapsuleInput,
  temporarilyHidden: boolean,
): FloatingCapsuleVisibility {
  const hasActiveDemand = input.hasRequest || input.dictating || input.voice === 'call';
  const standbyReady = !hasActiveDemand && input.voice === 'ready';
  const shouldClearHidden = temporarilyHidden && !standbyReady;
  const effectiveHidden = standbyReady && temporarilyHidden;
  return {
    canHide: standbyReady,
    shouldClearHidden,
    temporarilyHidden: effectiveHidden,
    visible: hasActiveDemand || (standbyReady && !effectiveHidden),
  };
}

export function noticeForDictationTransition(
  notice: Shown | null,
  wasDictating: boolean,
  dictating: boolean,
): Shown | null {
  return !wasDictating && dictating ? null : notice;
}
export type FloatingOverlayViewState = {
  request: Shown | null;
  expanded: boolean;
  notice: Shown | null;
};

export function applyDesktopOverlayState(
  current: FloatingOverlayViewState,
  incoming: Shown | { kind: 'hidden' },
  editing: { kind: 'quick' | 'call' | 'note'; targetKey?: string } | null,
): FloatingOverlayViewState {
  if (incoming.kind !== 'shown') {
    return { request: null, expanded: false, notice: null };
  }
  if (incoming.attention === 'glance') {
    if (current.expanded && editing !== null) {
      const preserveTarget =
        current.request === null ||
        editing.kind === 'call' ||
        editing.kind === 'note' ||
        current.request.target.sessionId !== incoming.target.sessionId;
      return {
        request: preserveTarget ? current.request : incoming,
        expanded: true,
        notice: incoming,
      };
    }
    return { request: incoming, expanded: false, notice: incoming };
  }
  return { request: incoming, expanded: true, notice: null };
}

export function settleDesktopOverlayExpansion(
  current: FloatingOverlayViewState,
  nextExpanded: boolean,
): FloatingOverlayViewState {
  if (!nextExpanded) {
    return {
      request: current.request,
      expanded: false,
      notice: current.notice,
    };
  }
  const deferred =
    current.notice !== null && current.notice !== current.request ? current.notice : null;
  return {
    request: deferred ?? current.request,
    expanded: true,
    notice: null,
  };
}

export function floatingTargetKey(item: Shown['target']) {
  return item.kind === 'session'
    ? `session:${item.sessionId}`
    : `${item.kind}:${item.sessionId}:${item.sequence}`;
}

export function resourceSessions(
  mounted: readonly string[],
  floating: FloatingSessionInput | null,
) {
  if (floating?.open() && !mounted.includes(floating.target.sessionId))
    return [...mounted, floating.target.sessionId];
  return mounted;
}

type Point = { x: number; y: number };
type Bounds = { origin: Point; size: { width: number; height: number } };
type Screen = { id: string; bounds: Bounds; visibleBounds: Bounds; cutouts: Bounds[] };
export type Pin = { display: string; x: number; y: number };
export type Layout = {
  capsule: DesktopRect;
  panel: DesktopRect;
  display: string;
  movedAt: number | undefined;
  bottom: number;
};

const margin = 16;
export const capsuleWindowId = 'baka-capsule';
export const headerHeight = 56;
export const glassRadius = 24;
export const glassInset = 12;
export const controlRadius = glassRadius - glassInset;
const rect = (bounds: Bounds) => ({ ...bounds.origin, ...bounds.size });
const overlap = (a: DesktopRect, b: DesktopRect) =>
  Math.max(0, Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x)) *
  Math.max(0, Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y));

export function parsePin(raw: string | null): Pin | null {
  if (raw === null) return null;
  const pin = JSON.parse(raw);
  return typeof pin?.display === 'string' &&
    pin.display.length > 0 &&
    Number.isFinite(pin.x) &&
    Number.isFinite(pin.y)
    ? pin
    : null;
}

export function pinAt(point: Point, screens: Screen[]): Pin {
  const screen =
    screens.find(({ visibleBounds }) =>
      overlap(rect(visibleBounds), { ...point, width: 1, height: 1 }),
    ) ?? screens[0]!;
  return {
    display: screen.id,
    x: point.x - screen.visibleBounds.origin.x,
    y: point.y - screen.visibleBounds.origin.y,
  };
}

type Moved = Extract<OverlayState, { kind: 'moved' }>;
const anchors = {
  top_left: { x: 0, y: 0 },
  top_center: { x: 0.5, y: 0 },
  top_right: { x: 1, y: 0 },
  left: { x: 0, y: 0.5 },
  center: { x: 0.5, y: 0.5 },
  right: { x: 1, y: 0.5 },
  bottom_left: { x: 0, y: 1 },
  bottom_center: { x: 0.5, y: 1 },
  bottom_right: { x: 1, y: 1 },
};

type CapsuleGeometry = {
  screens: Screen[];
  dictating: boolean;
  realtime?: 'ready' | 'call' | undefined;
  canHide?: boolean;
};

export function desktopMover(
  geometry: () => CapsuleGeometry,
  cursorPosition: () => Promise<Point>,
  windowBounds: () => Promise<WindowBounds[] | null>,
  apply: (state: { pin: Pin | null; temporarilyHidden: false }) => void,
) {
  let lastSeq = 0;
  return async ({ seq, destination }: Moved) => {
    if (seq <= lastSeq) return;
    lastSeq = seq;
    let center: Point | { cursor: Point };
    if ('position' in destination) {
      const { position } = destination;
      if (position === 'auto') {
        apply({ pin: null, temporarilyHidden: false });
        return;
      }
      center = position === 'cursor' ? { cursor: await cursorPosition() } : anchors[position];
    } else {
      center = destination;
    }
    const windows = 'cursor' in center ? [] : await windowBounds();
    const input = geometry();
    const next = solveOverlay({
      ...input,
      center,
      windows: windows ?? [],
      pin: null,
      now: Date.now(),
    });
    apply({ pin: pinAt(next.capsule, input.screens), temporarilyHidden: false });
  };
}

export function clearPlacementCooldown(layout: Layout | undefined) {
  return layout?.movedAt === undefined ? layout : { ...layout, movedAt: undefined };
}

export function solveOverlay(
  input: CapsuleGeometry & {
    center?: Point | { cursor: Point };
    windows: WindowBounds[];
    placement?: Shown['placement'];
    previous?: Layout;
    pin: Pin | null;
    now: number;
  },
): Layout {
  const { screens, windows, pin, previous, now, placement } = input;
  const pinned = screens.find((d) => d.id === pin?.display);
  const center = input.center;
  const cursor = center && 'cursor' in center ? center.cursor : undefined;
  const pointed =
    cursor &&
    screens.find(({ bounds }) => {
      const { x, y, width, height } = rect(bounds);
      return cursor.x >= x && cursor.x < x + width && cursor.y >= y && cursor.y < y + height;
    });
  const cooling = previous?.movedAt !== undefined && now - previous.movedAt < 1600;
  const active = windows[0];
  const heldScreen = cooling ? screens.find((d) => d.id === previous.display) : undefined;
  const display =
    pointed ??
    pinned ??
    heldScreen ??
    screens.find((screen) => screen.id === active?.display) ??
    (active
      ? screens.reduce((a, b) =>
          overlap(rect(a.visibleBounds), active) >= overlap(rect(b.visibleBounds), active) ? a : b,
        )
      : screens[0]!);
  const area = rect(display.visibleBounds);
  const cutouts = display.cutouts.map(rect);
  const left = area.x + margin;
  const top = area.y + margin;
  const right = area.x + area.width - margin;
  const bottom = area.y + area.height - margin;
  const width = Math.min(
    input.dictating
      ? 420
      : input.realtime === 'call'
        ? 364
        : input.realtime
          ? input.canHide
            ? 236
            : 204
          : 160,
    right - left,
  );
  const height = input.dictating ? 112 : headerHeight;
  const panelWidth = Math.min(364, right - left);
  const fitX = (x: number, w: number) => Math.round(Math.max(left, Math.min(x, right - w)));
  const layout = (point: Point, movedAt?: number): Layout => {
    const x = fitX(point.x, width);
    const y = Math.round(Math.max(top, Math.min(point.y, bottom - height)));
    const below = bottom - y - height;
    const above = y - top;
    const down = below >= 380 || below >= above;
    const h = Math.max(120, Math.min(380, down ? below : above));
    return {
      display: display.id,
      movedAt,
      bottom,
      capsule: { x, y, width, height },
      panel: {
        x: fitX(x, panelWidth),
        y: down ? y + height : y - h,
        width: panelWidth,
        height: h,
      },
    };
  };
  if (center) {
    const point =
      'cursor' in center
        ? center.cursor
        : {
            x: area.x + area.width * center.x,
            y: area.y + area.height * center.y,
          };
    return layout({ x: point.x - width / 2, y: point.y - height / 2 });
  }
  if (pin && pinned) return layout({ x: area.x + pin.x, y: area.y + pin.y });
  const clear = (l: Layout) => !cutouts.some((c) => overlap(l.capsule, c) || overlap(l.panel, c));
  if (cooling && previous.display === display.id) {
    const held = layout(previous.capsule, previous.movedAt);
    if (clear(held)) return held;
  }
  const xs = placement === 'left' ? [left, right - width] : [right - width, left];
  const candidates = xs.flatMap((x) =>
    [top, bottom - height, (top + bottom - height) / 2].map((y) => layout({ x, y }, now)),
  );
  const score = (l: Layout) => {
    const covered = (r: DesktopRect) => overlap(l.capsule, r) + overlap(l.panel, r);
    const side = placement && placement !== 'nearby' && l.capsule.x !== xs[0] ? width * height : 0;
    return (
      (clear(l) ? 0 : Number.MAX_SAFE_INTEGER / 2) +
      side +
      windows.reduce((sum, r, i) => sum + covered(r) / (i + 1), 0)
    );
  };
  return candidates.reduce((a, b) => (score(a) <= score(b) ? a : b));
}

export function glassFrame(layout: Layout, contentHeight: number): DesktopRect {
  const { capsule, panel, bottom } = layout;
  if (contentHeight <= 0) return capsule;
  const height = capsule.height + Math.min(panel.height, Math.ceil(contentHeight));
  return { x: panel.x, y: Math.min(capsule.y, bottom - height), width: panel.width, height };
}

export function interpolateFrame(from: DesktopRect, to: DesktopRect, t: number): DesktopRect {
  const travel = (1 - Math.cos(Math.PI * Math.min(1, t / 0.84))) / 2;
  const settle = 2 * Math.sin(Math.PI * Math.max(0, (t - 0.84) / 0.16));
  const stretch =
    to.width > from.width || to.height > from.height
      ? 1 + (t - 1) ** 2 * (1.75 * t - 1)
      : (1 - Math.cos(t * Math.PI)) / 2;
  const edge = (a: number, b: number, resizing: boolean) =>
    Math.round(
      a + (b - a) * (resizing ? stretch : travel) + (resizing ? 0 : Math.sign(b - a) * settle),
    );
  // Interpolate both edges so rounding never shifts an anchored edge by a pixel.
  const horizontal = from.width !== to.width;
  const vertical = from.height !== to.height;
  const x = edge(from.x, to.x, horizontal);
  const y = edge(from.y, to.y, vertical);
  return {
    x,
    y,
    width: edge(from.x + from.width, to.x + to.width, horizontal) - x,
    height: edge(from.y + from.height, to.y + to.height, vertical) - y,
  };
}
