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
import type { RichNodeViewProps } from 'nsh/base';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import {
  Button,
  C,
  captionTextStyle,
  lineWidth,
  radius,
} from '../../../../../products/maka/workbench/app/ui';
import type { CanvasStroke } from '../markdownCodec';

const PALETTE = ['#60A5FA', '#34D399', '#FBBF24', '#F87171', '#E5E7EB'] as const;

export function CanvasBlockView(props: RichNodeViewProps) {
  const colorIdx = signal(0);
  const activePoints = signal<[number, number][]>([]);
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

  const commitActive = () => {
    const pts = activePoints();
    activePoints.set([]);
    if (pts.length < 2) return;
    const next = [...strokes(), { color: PALETTE[colorIdx()], points: pts }];
    props.updateAttributes({ strokesJson: JSON.stringify(next) });
  };

  const undoStroke = () => {
    const current = strokes();
    if (current.length === 0) return;
    props.updateAttributes({ strokesJson: JSON.stringify(current.slice(0, -1)) });
  };

  const clearCanvas = () => {
    props.updateAttributes({ strokesJson: '[]' });
  };

  const draw = (ctx: CanvasRenderingContext2D, size: { width: number; height: number }) => {
    ctx.fillStyle = 'rgba(148, 163, 184, 0.16)';
    for (let x = 20; x < size.width; x += 24) {
      for (let y = 20; y < size.height; y += 24) {
        ctx.fillRect(x, y, 1.5, 1.5);
      }
    }
    const all: CanvasStroke[] = [
      ...strokes(),
      ...(activePoints().length >= 2
        ? [{ color: PALETTE[colorIdx()], points: activePoints() }]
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
      path.moveTo(stroke.points[0][0], stroke.points[0][1]);
      for (let i = 1; i < stroke.points.length; i++) {
        path.lineTo(stroke.points[i][0], stroke.points[i][1]);
      }
      ctx.strokeStyle = stroke.color;
      ctx.lineWidth = 2.2;
      ctx.lineCap = 'round';
      ctx.lineJoin = 'round';
      ctx.stroke(path);
    }
  };

  return (
    <View
      style={{
        marginVertical: 8,
        borderRadius: radius(12),
        borderWidth: lineWidth(),
        borderColor: props.selected ? C.accent : C.lineSoft,
        backgroundColor: C.card,
        overflow: 'hidden',
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 10,
          paddingVertical: 6,
          gap: 6,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
        }}
      >
        <Icon name="pen" size={13} color={C.secondary} />
        <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Sketch')}</Text>
        <View style={{ flex: 1 }} />
        <Each of={[...PALETTE]} key={(hex) => hex}>
          {(hex, idx) => (
            <Button
              accessibilityLabel={tr('Ink color {color}', { color: hex() })}
              onPress={() => colorIdx.set(idx())}
              style={{
                width: 18,
                height: 18,
                borderRadius: 9,
                alignItems: 'center',
                justifyContent: 'center',
                borderWidth: colorIdx() === idx() ? 1.5 : 0,
                borderColor: C.text,
              }}
            >
              <View style={{ width: 10, height: 10, borderRadius: 5, backgroundColor: hex() }} />
            </Button>
          )}
        </Each>
        <Button
          accessibilityLabel={tr('Undo stroke')}
          onPress={undoStroke}
          style={{
            width: 24,
            height: 24,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="undo" size={13} color={C.muted} />
        </Button>
        <Button
          accessibilityLabel={tr('Clear canvas')}
          onPress={clearCanvas}
          style={{
            width: 24,
            height: 24,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="refresh" size={13} color={C.muted} />
        </Button>
        <Button
          accessibilityLabel={tr('Remove sketch')}
          onPress={() => props.deleteNode()}
          style={{
            width: 24,
            height: 24,
            borderRadius: radius(6),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="trash" size={13} color={C.muted} />
        </Button>
      </View>

      <Canvas
        onStartShouldSetResponder={() => true}
        onResponderGrant={(e) => {
          activePoints.set([pointOf(e)]);
          return true;
        }}
        onResponderTerminationRequest={() => false}
        onResponderMove={(e) => {
          const pts = activePoints();
          if (pts.length === 0) return;
          activePoints.set([...pts, pointOf(e)]);
        }}
        onResponderRelease={() => commitActive()}
        onResponderTerminate={() => commitActive()}
        draw={draw}
        style={{ height: 190, width: '100%' }}
      />
    </View>
  );
}
