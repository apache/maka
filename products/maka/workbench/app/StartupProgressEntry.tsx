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

import { Canvas, Text, View, host as shell, mount, reduceMotion, signal } from 'nsh';
import { Window } from 'nsh/desktop';
import { WINDOW_CONTROLS_OFFSET, WINDOW_MIN_SIZE, windowTitleBarHeight } from './chrome';
import { tr } from './locale';
import { installWorkbenchLocaleCatalog } from './localeCatalog';
import {
  Button,
  C,
  controlStyle,
  fontSizes,
  fontWeights,
  lineWidth,
  motion,
  quietFocusStyle,
} from './ui';

interface StartupProgressPayload {
  upgrading: boolean;
  completed: number;
  total: number;
  version?: number | null;
  elapsedSeconds: number;
  error?: string | null;
}

const DEFAULT_PAYLOAD: StartupProgressPayload = {
  upgrading: false,
  completed: 0,
  total: 0,
  version: null,
  elapsedSeconds: 0,
  error: null,
};

function readPayload(raw: unknown): StartupProgressPayload {
  if (!raw || typeof raw !== 'object') return DEFAULT_PAYLOAD;
  const obj = raw as Record<string, unknown>;
  return {
    upgrading: Boolean(obj.upgrading),
    completed: typeof obj.completed === 'number' && obj.completed >= 0 ? obj.completed : 0,
    total: typeof obj.total === 'number' && obj.total >= 0 ? obj.total : 0,
    version: typeof obj.version === 'number' ? obj.version : null,
    elapsedSeconds:
      typeof obj.elapsedSeconds === 'number' && obj.elapsedSeconds >= 0 ? obj.elapsedSeconds : 0,
    error: typeof obj.error === 'string' && obj.error.length > 0 ? obj.error : null,
  };
}

function formatElapsed(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const mins = Math.floor(s / 60);
  const rem = s % 60;
  return `${String(mins).padStart(2, '0')}:${String(rem).padStart(2, '0')}`;
}

function BrandMark(props: { pulsing: boolean }) {
  const size = 40;
  return (
    <View
      role="progressbar"
      accessibilityLabel={tr('Loading…')}
      style={{
        alignItems: 'center',
        justifyContent: 'center',
        animationName: props.pulsing && !reduceMotion() ? 'pulse' : 'none',
        animationDuration: motion.pulse,
        animationTimingFunction: 'ease-in-out',
        animationIterationCount: 'infinite',
        animationFrameRate: 24,
      }}
    >
      <Canvas
        accessibilityElementsHidden
        style={[{ width: size, height: size }, { pointerEvents: 'none' }]}
        draw={(cx) => {
          cx.scale(size / 18, size / 18);
          cx.strokeStyle = C.secondary;
          cx.lineWidth = 1.75;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          cx.beginPath();
          cx.moveTo(2.7, 15.6);
          cx.lineTo(9, 6);
          cx.lineTo(15.3, 15.6);
          cx.moveTo(6.165, 10.32);
          cx.lineTo(9, 14.765);
          cx.lineTo(11.835, 10.32);
          cx.moveTo(6.25, 2.4);
          cx.lineTo(11.75, 2.4);
          cx.stroke();
        }}
      />
    </View>
  );
}

function StartupProgressEntry() {
  installWorkbenchLocaleCatalog();
  const state = signal<StartupProgressPayload>(readPayload(shell.params));
  shell.on('startup.progress', (next: unknown) => {
    state.set(readPayload(next));
  });
  shell.post('startup.ready');

  const barWidth = 220;
  const fillWidth = () => {
    const s = state();
    if (!s.upgrading || s.total <= 0) return 0;
    const ratio = Math.min(1, Math.max(0.08, (s.completed + 0.35) / s.total));
    return Math.round(barWidth * ratio);
  };
  const stepLine = () => {
    const s = state();
    if (!s.upgrading || s.total <= 0) return '';
    const current = Math.min(s.total, s.completed + 1);
    const base = tr('startup.stepProgress', { current, total: s.total });
    return s.elapsedSeconds >= 3 ? `${base} · ${formatElapsed(s.elapsedSeconds)}` : base;
  };

  return (
    <Window
      id="main"
      title="Maka"
      titleBar={{
        style: 'hidden',
        height: windowTitleBarHeight,
        controlsOffset: WINDOW_CONTROLS_OFFSET,
      }}
      minSize={WINDOW_MIN_SIZE}
      onClosePress={() => shell.post('desktop.quit')}
      restoreBounds
    >
      <View
        windowDrag
        style={{
          flex: 1,
          minHeight: 0,
          justifyContent: 'center',
          alignItems: 'center',
          gap: 14,
          padding: 24,
          backgroundColor: C.background,
        }}
      >
        <BrandMark pulsing={!state().error} />
        <If when={Boolean(state().error) || state().upgrading}>
          <Text
            style={{
              fontSize: fontSizes.title,
              fontWeight: fontWeights.medium,
              color: C.text,
            }}
          >
            {state().error ? tr('startup.failed') : tr('startup.upgradingDatabase')}
          </Text>
        </If>
        <If when={!state().error && state().upgrading && state().total > 0}>
          <View
            style={{
              width: barWidth,
              height: 4,
              borderRadius: 2,
              backgroundColor: C.line,
              overflow: 'hidden',
            }}
          >
            <View
              style={{
                width: fillWidth(),
                height: 4,
                borderRadius: 2,
                backgroundColor: C.accent,
              }}
            />
          </View>
          <Text
            style={{
              fontSize: fontSizes.caption,
              color: C.secondary,
            }}
          >
            {stepLine()}
          </Text>
        </If>
        <If when={Boolean(state().error)}>
          <Text
            style={{
              fontSize: fontSizes.caption,
              lineHeight: 18,
              color: C.danger,
              maxWidth: 440,
            }}
          >
            {state().error ?? ''}
          </Text>
          <Button
            accessibilityLabel={tr('Close')}
            onPress={() => shell.post('desktop.quit')}
            style={{ ...controlStyle(), borderWidth: lineWidth(), borderColor: C.line }}
            focusStyle={quietFocusStyle()}
          >
            <Text style={{ color: C.text }}>{tr('Close')}</Text>
          </Button>
        </If>
      </View>
    </Window>
  );
}

mount(() => <StartupProgressEntry />);
