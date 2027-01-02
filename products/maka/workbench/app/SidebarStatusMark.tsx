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
  Canvas,
  type CanvasRenderingContext2D,
  Path2D,
  platform,
  reduceMotion,
  Text,
  View,
  type ViewStyle,
} from 'nsh';
import {
  darkBackground,
  lookRadius,
  resolveReadableToneAcross,
  sidebarSelectedUsesSheet,
  type SurfaceLevel,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Icon } from './Icon';

/**
 * What a sidebar row tells by shape: `blocked` stopped until the person answers, `asking` has a
 * question that can wait, `failed` went wrong, `unread` has something new.
 */
export type SidebarStatusKind = 'working' | 'blocked' | 'asking' | 'failed' | 'unread' | 'done';

export const SIDEBAR_MARK_SLOT = 20;
export const SIDEBAR_MARK_GAP = 8;
export const SIDEBAR_STATUS_SLOT = 16;
export const SIDEBAR_SPIN_MS = 1600;

const MARK = SIDEBAR_STATUS_SLOT;
const bubble =
  'M5 1.8h6a3.7 3.7 0 0 1 3.7 3.7v2.7a3.7 3.7 0 0 1-3.7 3.7H7.8l-3 2.7c-.5.4-1.1.1-1.1-.5v-2.5A3.7 3.7 0 0 1 1.3 8.2V5.5A3.7 3.7 0 0 1 5 1.8z';
const question = 'M6.4 5.4a1.65 1.65 0 1 1 2.3 1.5c-.5.2-.7.45-.7.9';

const paths = new Map<string, Path2D>();
function path(d: string): Path2D {
  let cached = paths.get(d);
  if (!cached) {
    cached = new Path2D(d);
    paths.set(d, cached);
  }
  return cached;
}

const identityLight = ['#3f75bd', '#b8588a', '#4a9163', '#8769bd', '#2f8f93'];
const identityDark = ['#7da6dd', '#dd8bb4', '#76b98d', '#ab93d9', '#6dbfc3'];

function identityIndex(id: string): number {
  let hash = 0;
  for (let index = 0; index < id.length; index += 1)
    hash = (hash * 31 + id.charCodeAt(index)) >>> 0;
  return hash;
}

export type IdentityColors = ReadonlyMap<string, number>;

/** Gives every project or room a color of its own while there are enough; known ones keep theirs. */
export function assignIdentityColors(
  ids: readonly string[],
  known: IdentityColors = new Map(),
): IdentityColors {
  const fresh = ids.filter((id) => !known.has(id)).sort();
  if (fresh.length === 0) return known;
  const result = new Map(known);
  const uses = identityLight.map(() => 0);
  for (const color of known.values()) uses[color]! += 1;
  for (const id of fresh) {
    let color = identityIndex(id) % uses.length;
    for (let step = 1; step < uses.length; step += 1) {
      const next = (identityIndex(id) + step) % uses.length;
      if (uses[next]! < uses[color]!) color = next;
    }
    uses[color]! += 1;
    result.set(id, color);
  }
  return result;
}

/** What a row's mark lies on: a selected row can be a light sheet on a dark sidebar. */
const markGround = (selected: boolean) => {
  const t = useResolvedTheme();
  return selected && sidebarSelectedUsesSheet(t)
    ? t.surfaces.sheet.background
    : t.surfaces.canvas.background;
};

/** Never the orange that means the person is waited for. */
export function identityColor(colors: IdentityColors, id: string, selected = false): string {
  return (darkBackground(markGround(selected)) ? identityDark : identityLight)[
    colors.get(id) ?? 0
  ]!;
}

function dotAt(cx: CanvasRenderingContext2D, x: number, y: number, r: number) {
  cx.beginPath();
  cx.arc(x, y, r, 0, Math.PI * 2);
  cx.fill();
}

function drawMark(
  cx: CanvasRenderingContext2D,
  kind: SidebarStatusKind,
  color: string,
  cutout: string,
) {
  cx.lineCap = 'round';
  cx.lineJoin = 'round';
  cx.fillStyle = color;
  cx.strokeStyle = color;
  switch (kind) {
    case 'working':
      cx.lineWidth = 2;
      cx.globalAlpha = 0.28;
      cx.beginPath();
      cx.arc(8, 8, 5, 0, Math.PI * 2);
      cx.stroke();
      cx.globalAlpha = 1;
      cx.beginPath();
      cx.arc(8, 8, 5, -Math.PI / 2, 0);
      cx.stroke();
      return;
    case 'unread':
      dotAt(cx, 8, 8, 4);
      return;
    case 'blocked':
      cx.fill(path(bubble));
      cx.strokeStyle = cutout;
      cx.fillStyle = cutout;
      cx.lineWidth = 1.35;
      cx.stroke(path(question));
      dotAt(cx, 8, 9.7, 0.85);
      return;
    case 'asking':
      cx.lineWidth = 1.3;
      cx.stroke(path(bubble));
      cx.stroke(path(question));
      dotAt(cx, 8, 9.7, 0.8);
      return;
    case 'failed':
      cx.lineWidth = 1.4;
      cx.beginPath();
      cx.arc(8, 8, 6, 0, Math.PI * 2);
      cx.stroke();
      cx.lineWidth = 1.5;
      cx.beginPath();
      cx.moveTo(8, 5);
      cx.lineTo(8, 8.3);
      cx.stroke();
      dotAt(cx, 8, 10.9, 0.95);
      return;
    case 'done':
      return;
  }
}

const glyphs: Record<SidebarStatusKind, string> = {
  working: '◌',
  blocked: '?',
  asking: '?',
  failed: '!',
  unread: '●',
  done: '✓',
};

export function SidebarStatusMark(props: {
  kind(): SidebarStatusKind;
  size?: number;
  spin?: () => boolean;
  visible?: () => boolean;
  surface?: SurfaceLevel;
  selected?: () => boolean;
  testID?: string;
}) {
  const theme = () => useResolvedTheme();
  const size = props.size ?? MARK;
  const surfaceSpec = () => {
    const t = theme();
    const level = props.surface ?? 'canvas';
    if (level === 'canvas' && props.selected?.() && sidebarSelectedUsesSheet(t)) {
      return t.surfaces.sheet;
    }
    return t.surfaces[level];
  };
  const color = () => {
    const t = theme();
    const spec = surfaceSpec();
    switch (props.kind()) {
      case 'unread':
        return resolveReadableToneAcross(t.colors.accent, [spec.background], t);
      case 'blocked':
        return resolveReadableToneAcross(t.colors.warning, [spec.background], t);
      default:
        return spec.foregrounds.secondary;
    }
  };
  const spinning = () =>
    props.kind() === 'working' &&
    (props.spin?.() ?? true) &&
    (props.visible?.() ?? true) &&
    !reduceMotion();
  if (platform.idiom === 'terminal')
    return (
      <Text testID={props.testID} accessibilityElementsHidden style={{ color: color() }}>
        {glyphs[props.kind()]}
      </Text>
    );
  return (
    <View
      testID={props.testID}
      accessibilityElementsHidden
      style={{
        width: size,
        height: size,
        flexShrink: 0,
        animationName: spinning() ? 'spin' : 'none',
        animationDuration: SIDEBAR_SPIN_MS,
        animationTimingFunction: 'linear',
        animationIterationCount: 'infinite',
        animationFrameRate: 30,
      }}
    >
      <If
        when={props.kind() === 'done'}
        else={
          <Canvas
            style={[{ width: size, height: size }, { pointerEvents: 'none' }]}
            draw={(cx) => {
              cx.scale(size / MARK, size / MARK);
              drawMark(cx, props.kind(), color(), surfaceSpec().background);
            }}
          />
        }
      >
        <Icon name="check" size={size} color={surfaceSpec().foregrounds.muted} />
      </If>
    </View>
  );
}

// One dot for each Agent, as on a die; four stand for four or more.
const seatLayouts: readonly (readonly (readonly [number, number])[])[] = [
  [],
  [[10, 10]],
  [
    [6, 10],
    [14, 10],
  ],
  [
    [10, 6],
    [6, 14],
    [14, 14],
  ],
  [
    [6, 6],
    [14, 6],
    [6, 14],
    [14, 14],
  ],
];

const SEAT = 3;
const WORKING_SEAT = 2;
const WORKING_RING = 3.5;
const GLOBE_RING = 7.8;

/** A room's own tile. While an Agent works, a ring stays around its dot. */
export function SidebarRoomTile(props: {
  /** How many Agents are inside, or null for a Room on another computer. */
  agents(): number | null;
  color(): string;
  unread(): boolean;
  selected(): boolean;
  working(): boolean;
  visible(): boolean;
}) {
  const theme = () => useResolvedTheme();
  const working = props.working;
  const ground = () => markGround(props.selected());
  const seats = () => {
    const agents = props.agents();
    if (agents === null) return [];
    return seatLayouts[Math.min(Math.max(agents, working() ? 1 : 0), seatLayouts.length - 1)]!;
  };
  const pulse = (): ViewStyle => ({
    animationName: working() && props.visible() && !reduceMotion() ? 'pulse' : 'none',
    animationDuration: SIDEBAR_SPIN_MS,
    animationTimingFunction: 'ease-in-out',
    animationIterationCount: 'infinite',
    animationFrameRate: 30,
  });
  if (platform.idiom === 'terminal')
    return (
      <Text
        accessibilityElementsHidden
        style={{ color: props.unread() ? theme().colors.accentText : theme().colors.secondary }}
      >
        #
      </Text>
    );
  return (
    <View style={{ width: SIDEBAR_MARK_SLOT, height: SIDEBAR_MARK_SLOT, flexShrink: 0 }}>
      <Canvas
        accessibilityElementsHidden
        style={[
          { position: 'absolute', left: 0, top: 0, width: 20, height: 20 },
          { pointerEvents: 'none' },
        ]}
        draw={(cx) => {
          const t = theme();
          cx.fillStyle = props.color();
          cx.globalAlpha = darkBackground(ground()) ? 0.2 : 0.14;
          cx.beginPath();
          cx.roundRect(0, 0, 20, 20, t.terminal ? 0 : lookRadius(t.look, 6));
          cx.fill();
          cx.globalAlpha = 1;
          cx.fillStyle = props.color();
          cx.strokeStyle = props.color();
          const dots = seats();
          dots.forEach(([x, y], index) => {
            if (!working() || index > 0) dotAt(cx, x, y, SEAT);
          });
          if (working()) {
            const [x, y] = dots[0] ?? [10, 10];
            cx.lineWidth = 1.2;
            cx.beginPath();
            cx.arc(x, y, dots.length > 0 ? WORKING_RING : GLOBE_RING, 0, Math.PI * 2);
            cx.stroke();
          } else if (props.agents() === 0) {
            cx.lineWidth = 1.4;
            cx.beginPath();
            cx.arc(10, 10, 3.2, 0, Math.PI * 2);
            cx.stroke();
          }
        }}
      />
      <If when={props.agents() === null}>
        <View style={{ position: 'absolute', left: 4, top: 4, ...pulse() }}>
          <Icon name="globe" size={12} color={props.color()} />
        </View>
      </If>
      <If when={working() ? seats()[0] : undefined}>
        {(seat) => (
          <View
            accessibilityElementsHidden
            style={{
              position: 'absolute',
              left: seat()[0] - WORKING_SEAT,
              top: seat()[1] - WORKING_SEAT,
              width: WORKING_SEAT * 2,
              height: WORKING_SEAT * 2,
              borderRadius: WORKING_SEAT,
              backgroundColor: props.color(),
              ...pulse(),
            }}
          />
        )}
      </If>
    </View>
  );
}
