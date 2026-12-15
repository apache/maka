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
  untracked,
  View,
} from 'nsh';
import {
  createAgentLoaderEngine,
  drawAgentLoader,
  LOADER_TOKENS,
  setAgentLoaderState,
  stepAgentLoader,
  type AgentLoaderState,
} from '../../../workbench/app/agentLoader';
import { STREAM_TOKENS, subscribeStreamFrame } from '../../../workbench/app/streamPacing';

export type { AgentLoaderState };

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

export function ThinkingMark(props: {
  state?: () => AgentLoaderState;
  size?: number;
  labelSize?: number;
  surface?: 'grouped-bg' | 'surface' | 'inline-card' | 'canvas';
}) {
  const state = () => props.state?.() ?? 'thinking';
  const size = () => props.size ?? Math.round((props.labelSize ?? 13) * LOADER_TOKENS.sizeRatio);
  const still = () => reduceMotion();
  const engine = createAgentLoaderEngine(untracked(state));
  const tick = signal(0);
  let unsub: (() => void) | null = null;

  const stop = () => {
    if (unsub) {
      unsub();
      unsub = null;
    }
  };

  const ensureRunning = () => {
    if (still() || unsub) return;
    unsub = subscribeStreamFrame((nowMs) => {
      const alive = stepAgentLoader(engine, nowMs, still());
      tick.set(nowMs);
      if (!alive) unsub = null;
      return alive;
    });
  };

  effect(() => {
    const next = state();
    const isStill = still();
    setAgentLoaderState(engine, next, isStill);
    tick.set(untracked(tick) + 1);
    if (isStill) {
      stop();
    } else {
      ensureRunning();
    }
  });

  cleanup(stop);

  return (
    <Canvas
      accessibilityElementsHidden
      style={[
        { width: size(), height: size(), flexShrink: 0, marginTop: 1 },
        { pointerEvents: 'none' },
      ]}
      draw={(cx) => {
        tick();
        drawAgentLoader(
          cx,
          size(),
          engine,
          token('foreground'),
          token(props.surface ?? 'grouped-bg'),
          still(),
        );
      }}
    />
  );
}
