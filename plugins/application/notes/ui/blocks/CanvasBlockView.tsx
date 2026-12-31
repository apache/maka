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
  Path2D,
  signal,
  Text,
  View,
  type CanvasRenderingContext2D,
  type GestureResponderEvent,
} from 'nsh';
import { Input, type RichNodeViewProps } from 'nsh/base';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import {
  Button,
  FONT_SIZES,
  lookRadius,
  resolveButtonRecipe,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { CanvasStroke } from '../markdownCodec';

const PALETTE = ['#3B82F6', '#10B981', '#F59E0B', '#EF4444', '#8B5CF6', '#94A3B8'] as const;
const WIDTHS = [1.6, 2.8, 5.0] as const;

type SketchTool = 'pen' | 'line' | 'rect' | 'arrow' | 'eraser';

export interface CanvasBlockCallbacks {
  quoteSketch?: (payload: { title: string; strokeCount: number; svg: string }) => void;
}

function shapePoints(
  tool: SketchTool,
  start: [number, number],
  end: [number, number],
): [number, number][] {
  const [x1, y1] = start;
  const [x2, y2] = end;
  if (tool === 'line') return [start, end];
  if (tool === 'rect') {
    return [
      [x1, y1],
      [x2, y1],
      [x2, y2],
      [x1, y2],
      [x1, y1],
    ];
  }
  if (tool === 'arrow') {
    const dx = x2 - x1;
    const dy = y2 - y1;
    const len = Math.hypot(dx, dy);
    if (len < 6) return [start, end];
    const head = Math.min(14, len * 0.35);
    const angle = Math.atan2(dy, dx);
    const a1 = angle - Math.PI / 6;
    const a2 = angle + Math.PI / 6;
    return [
      [x1, y1],
      [x2, y2],
      [Math.round(x2 - head * Math.cos(a1)), Math.round(y2 - head * Math.sin(a1))],
      [x2, y2],
      [Math.round(x2 - head * Math.cos(a2)), Math.round(y2 - head * Math.sin(a2))],
    ];
  }
  return [start, end];
}

function distToSegment(
  px: number,
  py: number,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
): number {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const lenSq = dx * dx + dy * dy;
  if (lenSq === 0) return Math.hypot(px - x1, py - y1);
  const t = Math.max(0, Math.min(1, ((px - x1) * dx + (py - y1) * dy) / lenSq));
  return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
}

function pointNearStroke(pt: [number, number], stroke: CanvasStroke, threshold = 14): boolean {
  const [px, py] = pt;
  const pts = stroke.points;
  if (pts.length === 0) return false;
  if (pts.length === 1) {
    return Math.hypot(px - pts[0]![0], py - pts[0]![1]) <= threshold;
  }
  for (let i = 0; i < pts.length - 1; i += 1) {
    const [x1, y1] = pts[i]!;
    const [x2, y2] = pts[i + 1]!;
    if (distToSegment(px, py, x1, y1, x2, y2) <= threshold) return true;
  }
  return false;
}

function strokesToSvg(strokes: readonly CanvasStroke[]): string {
  let maxX = 480;
  let maxY = 220;
  for (const s of strokes) {
    for (const [x, y] of s.points) {
      if (x + 16 > maxX) maxX = x + 16;
      if (y + 16 > maxY) maxY = y + 16;
    }
  }
  const paths = strokes
    .filter((s) => s.points.length >= 2)
    .map((s) => {
      const d = s.points.map((p, i) => `${i === 0 ? 'M' : 'L'}${p[0]} ${p[1]}`).join(' ');
      return `<path d="${d}" fill="none" stroke="${s.color}" stroke-width="${s.width ?? 2.4}" stroke-linecap="round" stroke-linejoin="round" />`;
    })
    .join('');
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${Math.ceil(maxX)} ${Math.ceil(maxY)}">${paths}</svg>`;
}

export function createCanvasBlockView(callbacks?: CanvasBlockCallbacks) {
  return function CanvasBlockView(props: RichNodeViewProps) {
    const tool = signal<SketchTool>('pen');
    const colorIdx = signal(0);
    const widthIdx = signal(1);
    const tall = signal(false);
    const editingTitle = signal(false);
    const titleDraft = signal('');
    const activePoints = signal<[number, number][]>([]);
    const undoStack = signal<CanvasStroke[][]>([]);
    const redoStack = signal<CanvasStroke[][]>([]);
    let preEraseSnapshot: CanvasStroke[] | null = null;
    let erasedInGesture = false;

    const title = () =>
      typeof props.node.attrs.title === 'string' && props.node.attrs.title.trim()
        ? props.node.attrs.title.trim()
        : '';

    const pointOf = (e: GestureResponderEvent): [number, number] => [
      Math.round(e.locationX),
      Math.round(e.locationY),
    ];

    const strokes = (): CanvasStroke[] => {
      const raw = props.node.attrs.strokesJson;
      if (typeof raw !== 'string') return [];
      try {
        const parsed = JSON.parse(raw) as CanvasStroke[];
        return Array.isArray(parsed) ? parsed : [];
      } catch {
        return [];
      }
    };

    const writeStrokes = (next: CanvasStroke[]) => {
      props.updateAttributes({ strokesJson: JSON.stringify(next) });
    };

    const pushHistory = (snapshot: CanvasStroke[]) => {
      undoStack.set([...undoStack().slice(-49), snapshot]);
      redoStack.set([]);
    };

    const eraseAt = (pt: [number, number]) => {
      const current = strokes();
      const filtered = current.filter((s) => !pointNearStroke(pt, s));
      if (filtered.length !== current.length) {
        erasedInGesture = true;
        writeStrokes(filtered);
      }
    };

    const commitActive = () => {
      const pts = activePoints();
      activePoints.set([]);
      if (tool() === 'eraser') {
        if (erasedInGesture && preEraseSnapshot) {
          pushHistory(preEraseSnapshot);
        }
        preEraseSnapshot = null;
        erasedInGesture = false;
        return;
      }
      if (pts.length < 2) return;
      const finalPts = tool() === 'pen' ? pts : shapePoints(tool(), pts[0]!, pts[pts.length - 1]!);
      if (finalPts.length < 2) return;
      const prev = strokes();
      const next: CanvasStroke[] = [
        ...prev,
        {
          color: PALETTE[colorIdx()]!,
          width: WIDTHS[widthIdx()]!,
          points: finalPts,
        },
      ];
      pushHistory(prev);
      writeStrokes(next);
    };

    const undoStroke = () => {
      const stack = undoStack();
      if (stack.length === 0) return;
      const prev = stack[stack.length - 1]!;
      undoStack.set(stack.slice(0, -1));
      redoStack.set([...redoStack().slice(-49), strokes()]);
      writeStrokes(prev);
    };

    const redoStroke = () => {
      const stack = redoStack();
      if (stack.length === 0) return;
      const next = stack[stack.length - 1]!;
      redoStack.set(stack.slice(0, -1));
      undoStack.set([...undoStack().slice(-49), strokes()]);
      writeStrokes(next);
    };

    const clearCanvas = () => {
      const current = strokes();
      if (current.length === 0) return;
      pushHistory(current);
      writeStrokes([]);
    };

    const commitTitle = () => {
      props.updateAttributes({ title: titleDraft().trim() });
      editingTitle.set(false);
    };

    const draw = (ctx: CanvasRenderingContext2D, size: { width: number; height: number }) => {
      ctx.fillStyle = 'rgba(148, 163, 184, 0.16)';
      for (let x = 20; x < size.width; x += 24) {
        for (let y = 20; y < size.height; y += 24) {
          ctx.fillRect(x, y, 1.5, 1.5);
        }
      }
      const previewPts =
        tool() === 'eraser' || activePoints().length < 2
          ? []
          : tool() === 'pen'
            ? activePoints()
            : shapePoints(tool(), activePoints()[0]!, activePoints()[activePoints().length - 1]!);
      const all: CanvasStroke[] = [
        ...strokes(),
        ...(previewPts.length >= 2
          ? [{ color: PALETTE[colorIdx()]!, width: WIDTHS[widthIdx()]!, points: previewPts }]
          : []),
      ];
      if (all.length === 0) {
        ctx.font = '400 12px system-ui';
        ctx.fillStyle = 'rgba(148, 163, 184, 0.55)';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(tr('Drag to sketch'), size.width / 2, size.height / 2);
        return;
      }
      for (const stroke of all) {
        if (stroke.points.length < 2) continue;
        const path = new Path2D();
        path.moveTo(stroke.points[0]![0], stroke.points[0]![1]);
        for (let i = 1; i < stroke.points.length; i += 1) {
          path.lineTo(stroke.points[i]![0], stroke.points[i]![1]);
        }
        ctx.strokeStyle = stroke.color;
        ctx.lineWidth = stroke.width ?? 2.4;
        ctx.lineCap = 'round';
        ctx.lineJoin = 'round';
        ctx.stroke(path);
      }
    };

    const toolsList = [
      { id: 'pen', icon: 'pen', label: 'Freehand pen' },
      { id: 'line', icon: 'minus', label: 'Line' },
      { id: 'rect', icon: 'rectangle', label: 'Rectangle' },
      { id: 'arrow', icon: 'arrow', label: 'Arrow' },
      { id: 'eraser', icon: 'close', label: 'Eraser' },
    ] as const;

    const theme = () => useResolvedTheme();
    const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
    const caption = () => ({
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme().terminal ? 16 : 20,
    });

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: r(12),
          borderWidth: theme().geometry.lineWidth,
          borderColor: props.selected ? theme().colors.accent : theme().colors.lineSoft,
          backgroundColor: theme().surfaces.group.background,
          overflow: 'hidden',
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            flexWrap: 'wrap',
            paddingHorizontal: 10,
            paddingVertical: 6,
            gap: 6,
            borderBottomWidth: theme().geometry.lineWidth,
            borderBottomColor: theme().colors.lineSoft,
          }}
        >
          <Icon name="pen" size={13} color={theme().surfaces.group.foregrounds.secondary} />
          <If
            when={editingTitle()}
            else={
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Rename sketch')}
                onPress={() => {
                  titleDraft.set(title());
                  editingTitle.set(true);
                }}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 4,
                  paddingVertical: 0,
                  height: 22,
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.secondary }}>
                  {title() || tr('Sketch')}
                </Text>
              </Button>
            }
          >
            <Input
              value={titleDraft()}
              onChange={({ value }) => titleDraft.set(value)}
              onSubmit={commitTitle}
              onBlur={commitTitle}
              placeholder={tr('Sketch title…')}
              autoFocus
              style={{
                ...caption(),
                width: 120,
                height: 22,
                paddingHorizontal: 6,
                borderRadius: r(5),
                backgroundColor: theme().surfaces.panel.background,
                color: theme().surfaces.panel.foregrounds.text,
              }}
            />
          </If>

          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
            <Each of={toolsList} key={(t) => t.id}>
              {(item) => {
                const active = () => tool() === item().id;
                return (
                  <Button
                    emphasis="quiet"
                    surface="group"
                    size="sm"
                    selected={active()}
                    accessibilityLabel={tr(item().label)}
                    onPress={() => tool.set(item().id)}
                    style={{
                      minHeight: 0,
                      paddingHorizontal: 0,
                      paddingVertical: 0,
                      width: 24,
                      height: 24,
                      borderRadius: r(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Icon
                      name={item().icon}
                      size={12}
                      color={
                        active()
                          ? resolveButtonRecipe(theme(), {
                              emphasis: 'quiet',
                              size: 'sm',
                              surface: 'group',
                              selected: true,
                            }).iconColor
                          : theme().surfaces.group.foregrounds.secondary
                      }
                    />
                  </Button>
                );
              }}
            </Each>
          </View>

          <View style={{ flex: 1 }} />

          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <Each of={[...PALETTE]} key={(hex) => hex}>
              {(hex, idx) => (
                <Button
                  emphasis="bare"
                  surface="group"
                  accessibilityLabel={tr('Select ink color {color}', { color: hex() })}
                  onPress={() => {
                    colorIdx.set(idx());
                    if (tool() === 'eraser') tool.set('pen');
                  }}
                  style={{
                    width: 15,
                    height: 15,
                    borderRadius: r(8),
                    backgroundColor: hex(),
                    borderWidth: colorIdx() === idx() && tool() !== 'eraser' ? 2 : 0,
                    borderColor: theme().surfaces.group.foregrounds.text,
                  }}
                />
              )}
            </Each>
          </View>

          <Button
            emphasis="subtle"
            surface="group"
            size="sm"
            accessibilityLabel={tr('Cycle stroke thickness')}
            onPress={() => widthIdx.set((widthIdx() + 1) % WIDTHS.length)}
            style={{
              minHeight: 0,
              height: 22,
              paddingHorizontal: 6,
              paddingVertical: 0,
              borderRadius: r(6),
              backgroundColor: theme().surfaces.panel.background,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <View
              style={{
                width: 12,
                height: Math.max(2, Math.round(WIDTHS[widthIdx()]!)),
                borderRadius: r(4),
                backgroundColor: theme().surfaces.panel.foregrounds.text,
              }}
            />
          </Button>

          <Button
            emphasis="quiet"
            surface="group"
            size="sm"
            accessibilityLabel={tr('Undo stroke')}
            disabled={undoStack().length === 0}
            onPress={undoStroke}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 24,
              height: 24,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="undo" size={12} color={theme().surfaces.group.foregrounds.secondary} />
          </Button>
          <Button
            emphasis="quiet"
            surface="group"
            size="sm"
            accessibilityLabel={tr('Redo stroke')}
            disabled={redoStack().length === 0}
            onPress={redoStroke}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 24,
              height: 24,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="redo" size={12} color={theme().surfaces.group.foregrounds.secondary} />
          </Button>
          <Button
            emphasis="quiet"
            surface="group"
            size="sm"
            accessibilityLabel={tall() ? tr('Compact canvas height') : tr('Expand canvas height')}
            onPress={() => tall.set(!tall())}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 24,
              height: 24,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon
              name={tall() ? 'minimize' : 'expand'}
              size={12}
              color={theme().surfaces.group.foregrounds.secondary}
            />
          </Button>
          <If when={Boolean(callbacks?.quoteSketch) && strokes().length > 0}>
            <Button
              emphasis="quiet"
              surface="group"
              size="sm"
              accessibilityLabel={tr('Quote sketch to Agent')}
              onPress={() =>
                callbacks?.quoteSketch?.({
                  title: title() || tr('Sketch'),
                  strokeCount: strokes().length,
                  svg: strokesToSvg(strokes()),
                })
              }
              style={{
                minHeight: 0,
                height: 22,
                paddingHorizontal: 7,
                paddingVertical: 0,
                borderRadius: r(6),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.accentText }}>
                {tr('Quote')}
              </Text>
            </Button>
          </If>
          <Button
            emphasis="quiet"
            surface="group"
            size="sm"
            accessibilityLabel={tr('Clear canvas')}
            disabled={strokes().length === 0}
            onPress={clearCanvas}
            style={{
              minHeight: 0,
              paddingHorizontal: 0,
              paddingVertical: 0,
              width: 24,
              height: 24,
              borderRadius: r(6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="trash" size={12} color={theme().surfaces.group.foregrounds.muted} />
          </Button>
        </View>

        <Canvas
          onStartShouldSetResponder={() => true}
          onResponderGrant={(e) => {
            const pt = pointOf(e);
            if (tool() === 'eraser') {
              preEraseSnapshot = strokes();
              erasedInGesture = false;
              eraseAt(pt);
            }
            activePoints.set([pt]);
            return true;
          }}
          onResponderTerminationRequest={() => false}
          onResponderMove={(e) => {
            const pts = activePoints();
            if (pts.length === 0) return;
            const pt = pointOf(e);
            if (tool() === 'eraser') {
              eraseAt(pt);
              return;
            }
            if (tool() === 'pen') {
              activePoints.set([...pts, pt]);
            } else {
              activePoints.set([pts[0]!, pt]);
            }
          }}
          onResponderRelease={commitActive}
          onResponderTerminate={commitActive}
          draw={draw}
          style={{ width: '100%', height: tall() ? 360 : 210 }}
        />
      </View>
    );
  };
}
