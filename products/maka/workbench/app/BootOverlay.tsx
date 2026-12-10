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
  Easing,
  effect,
  platform,
  reduceMotion,
  signal,
  View,
} from 'nsh';
import {
  BOOT_REVEAL_TIMEOUT_MS,
  createBootRevealCore,
  type BootRevealReason,
} from './bootRevealCore';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingState } from './Loading';
import { tr } from './locale';
import { C, durations, easeOut } from './ui';

export function BrandBootState(props?: { delay?: number }) {
  if (platform.idiom === 'terminal') return <LoadingState delay={props?.delay} />;
  const ms = props?.delay ?? LOADING_DELAY_MS;
  const shown = ms <= 0 ? () => true : delayed(() => true, ms);
  const size = 40;
  return (
    <If when={shown()}>
      <View
        role="progressbar"
        accessibilityLabel={tr('Loading…')}
        style={{
          alignItems: 'center',
          justifyContent: 'center',
          animationName: reduceMotion() ? 'none' : 'pulse',
          animationDuration: 2000,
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
    </If>
  );
}

export function BootOverlay(props: {
  workbenchReady: () => boolean;
  bootError: () => boolean;
  timeoutMs?: number;
  onDismissed?: (reason: BootRevealReason) => void;
}) {
  const revealed = signal(false);
  const mounted = signal(true);
  const opacity = createAnimatedValue(1);
  let alive = true;

  const dismiss = (reason: BootRevealReason) => {
    if (!alive) return;
    mounted.set(false);
    props.onDismissed?.(reason);
  };

  const core = createBootRevealCore({
    timeoutMs: props.timeoutMs ?? BOOT_REVEAL_TIMEOUT_MS,
    onReveal(reason) {
      if (!alive) return;
      revealed.set(true);
      // Terminal mode has no alpha fade; errors and reduced motion must reveal immediately.
      if (platform.idiom === 'terminal' || reduceMotion() || reason === 'error') {
        dismiss(reason);
        return;
      }
      void opacity
        .timing(0, { duration: durations.fast, easing: Easing.bezier(...easeOut) })
        .then(() => {
          dismiss(reason);
        });
    },
  });

  effect(() => {
    core.update({
      workbenchReady: props.workbenchReady(),
      bootError: props.bootError(),
    });
  });

  cleanup(() => {
    alive = false;
    opacity.stop();
    core.dispose();
  });

  return (
    <If when={mounted()}>
      <View
        accessibilityElementsHidden={revealed()}
        style={[
          {
            position: 'absolute',
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            justifyContent: 'center',
            alignItems: 'center',
            backgroundColor: C.background,
            ...(platform.idiom === 'terminal' ? {} : { opacity }),
          },
          { pointerEvents: revealed() ? 'none' : 'auto' },
        ]}
      >
        <BrandBootState />
      </View>
    </If>
  );
}
