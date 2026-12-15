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
  cleanup,
  createAnimatedValue,
  effect,
  reduceMotion,
  signal,
  Text,
  token,
  View,
} from 'nsh';
import {
  drawWaitMark,
  STREAM_TOKENS,
  subscribeStreamFrame,
} from '../../../workbench/app/streamPacing';

export function ShimmerText(props: {
  text: string;
  style: object;
  surface?: 'grouped-bg' | 'surface' | 'inline-card' | 'canvas';
}) {
  const width = signal(0);
  const sweep = createAnimatedValue(0);
  const still = () => reduceMotion();
  effect(() => {
    const span = width();
    if (still() || span === 0) return;
    sweep.set(-2 * span);
    void sweep.keyframes([-2 * span, 0], {
      duration: STREAM_TOKENS.wait.shimmerCycleMs,
      easing: 'linear',
      iterations: 'infinite',
      frameRate: 60,
    });
    cleanup(() => sweep.stop());
  });
  const surface = () => token(props.surface ?? 'grouped-bg').slice(0, 7);
  const veil = () => `${surface()}66`;
  return (
    <View
      style={{ flexShrink: 1, minWidth: 0, overflow: 'hidden' }}
      onLayout={({ bounds }) => width.set(Math.round(bounds.size.width))}
    >
      <Text
        style={[
          { ...props.style, color: still() ? token('muted-foreground') : token('foreground') },
          { numberOfLines: 1 },
        ]}
      >
        {props.text}
      </Text>
      <If when={!still() && width() > 0}>
        <View
          accessibilityElementsHidden
          style={[
            {
              position: 'absolute',
              top: 0,
              bottom: 0,
              left: 0,
              width: 3 * width(),
              backgroundImage: `linear-gradient(90deg, ${veil()} 0%, ${veil()} 38%, ${surface()}00 50%, ${veil()} 62%, ${veil()} 100%)`,
              transform: [{ translateX: sweep }],
            },
            { pointerEvents: 'none' },
          ]}
        />
      </If>
    </View>
  );
}

let iosMarkOriginMs: number | null = null;

export function ThinkingMark(props: { size?: number; labelSize?: number }) {
  const size = () =>
    props.size ?? Math.round((props.labelSize ?? 13) * STREAM_TOKENS.wait.sizeRatio);
  const still = () => reduceMotion();
  const phase = signal(0);
  effect(() => {
    if (still()) return;
    const stop = subscribeStreamFrame((nowMs) => {
      if (iosMarkOriginMs === null) iosMarkOriginMs = nowMs;
      phase.set(
        ((nowMs - iosMarkOriginMs) % STREAM_TOKENS.wait.markCycleMs) /
          STREAM_TOKENS.wait.markCycleMs,
      );
      return true;
    });
    cleanup(stop);
  });
  return (
    <Canvas
      accessibilityElementsHidden
      style={[{ width: size(), height: size(), flexShrink: 0 }, { pointerEvents: 'none' }]}
      draw={(cx) => {
        drawWaitMark(cx, size(), phase(), token('foreground'), still());
      }}
    />
  );
}
