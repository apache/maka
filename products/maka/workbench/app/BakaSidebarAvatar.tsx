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
  computed,
  effect,
  Image,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  type CanvasRenderingContext2D,
} from 'nsh';
import { defaultBakaAppearance, type BakaAppearance, type BakaVisualState } from './bakaAppearance';
import { createBakaAvatarDriver, sampleBakaAvatarPose } from './bakaAvatarMotion';
import { customAvatarImage, visualState, type BakaAvatarState } from './bakaAvatarState';
import { AvatarStillImage, face, oval } from './BakaAvatarArt';
import { useResolvedTheme, type ResolvedTheme } from '@maka-agent/ui';
import { Icon } from './Icon';
import { subscribeStreamFrame } from './streamPacing';

type Context = CanvasRenderingContext2D;

function badge(
  cx: Context,
  state: BakaAvatarState,
  scale: number,
  cutout: string,
  t: ResolvedTheme,
) {
  if (state === 'idle' || scale <= 0) return;
  cx.save();
  cx.translate(20.4, 19.8);
  cx.scale(scale, scale);
  cx.fillStyle = cutout;
  oval(cx, 0, 0, 4.8);
  cx.fillStyle =
    state === 'failed'
      ? t.colors.danger
      : state === 'waiting-for-you'
        ? t.colors.warning
        : t.colors.accent;
  oval(cx, 0, 0, 3.8);
  cx.fillStyle = cutout;
  if (state === 'failed') {
    cx.fillRect(-0.7, -2.5, 1.4, 3);
    oval(cx, 0, 1.8, 0.76);
  } else if (state === 'waiting-for-you') {
    oval(cx, 0, 0, 1.55);
  } else if (state === 'thinking') {
    for (const x of [-2, 0, 2]) oval(cx, x, 0, 0.65);
  }
  cx.restore();
}

const terminalGlyph = {
  idle: '◌',
  thinking: '◎',
  'waiting-for-you': '◉',
  'has-news': '●',
  failed: '!',
};

const avatarStates = {
  idle: 'idle',
  working: 'thinking',
  waiting: 'waiting-for-you',
  error: 'failed',
} as const satisfies Record<BakaVisualState, BakaAvatarState>;

export function BakaAvatarView(props: {
  appearance: Pick<BakaAppearance, 'avatar'>;
  state: BakaVisualState;
  size: number;
  visible?: boolean;
  hideBadge?: boolean;
}) {
  const theme = () => useResolvedTheme();
  return (
    <BakaSidebarAvatar
      appearance={props.appearance}
      state={() => avatarStates[props.state]}
      size={() => props.size}
      selected={() => false}
      cutoutColor={() => theme().colors.background}
      visible={() => props.visible ?? true}
      hideBadge={props.hideBadge}
    />
  );
}

export function BakaSidebarAvatar(props: {
  appearance?: Pick<BakaAppearance, 'avatar'>;
  state(): BakaAvatarState;
  selected(): boolean;
  size(): number;
  cutoutColor(): string;
  visible?(): boolean;
  hideBadge?: boolean;
}) {
  const theme = () => useResolvedTheme();
  if (platform.idiom === 'terminal') {
    const color = () => {
      const t = theme();
      switch (props.state()) {
        case 'failed':
          return t.colors.danger;
        case 'waiting-for-you':
          return t.colors.warning;
        case 'thinking':
          return t.colors.accent;
        case 'has-news':
          return t.colors.text;
        case 'idle':
          return props.selected() ? t.colors.text : t.colors.secondary;
      }
    };
    return (
      <Text
        accessibilityElementsHidden
        style={{
          width: 16,
          height: 16,
          lineHeight: 16,
          color: color(),
          textAlign: 'center',
          flexShrink: 0,
          userSelect: 'none',
          pointerEvents: 'none',
        }}
      >
        {terminalGlyph[props.state()]}
      </Text>
    );
  }

  const avatar = () => (props.appearance ?? defaultBakaAppearance).avatar;
  const image = computed(() => {
    const value = avatar();
    return value.kind === 'custom'
      ? customAvatarImage(value, visualState(props.state()), reduceMotion())
      : null;
  });
  const visible = () => props.visible?.() ?? true;
  const tick = signal(0);
  const driver = createBakaAvatarDriver({
    initialState: untracked(props.state),
    isReducedMotion: reduceMotion,
    isVisible: visible,
    isCustom: () => avatar().kind === 'custom',
    subscribeFrame: subscribeStreamFrame,
    onFrame: (nowMs) => tick.set(nowMs),
  });

  effect(() => {
    driver.sync(props.state(), reduceMotion(), visible());
    tick.set(untracked(tick) + 1);
  });
  cleanup(driver.stop);

  const pose = computed(() => {
    tick();
    return sampleBakaAvatarPose(driver.engine, reduceMotion());
  });
  const pad = () => Math.ceil(props.size() * 0.25);
  const canvasSize = () => props.size() + pad() * 2;
  return (
    <View
      accessibilityElementsHidden
      style={{
        width: props.size(),
        height: props.size(),
        flexShrink: 0,
        position: 'relative',
        pointerEvents: 'none',
      }}
    >
      <If when={!!image() && visible()}>
        <View
          style={{
            width: props.size(),
            height: props.size(),
            borderRadius: props.size() / 2,
            overflow: 'hidden',
            transform: [{ translateY: (pose().dy * props.size()) / 24 }],
          }}
        >
          <If
            when={!image()!.play}
            else={
              <Image
                src={image()!.src}
                fadeDuration={0}
                style={{
                  width: props.size(),
                  height: props.size(),
                  borderRadius: props.size() / 2,
                  objectFit: 'cover',
                }}
              />
            }
          >
            <AvatarStillImage src={image()!.src} size={props.size()} />
          </If>
        </View>
      </If>
      <If
        when={
          visible() &&
          (!image() || (!props.hideBadge && (image()?.showStatus || props.state() === 'has-news')))
        }
      >
        <Canvas
          testID="baka-sidebar-avatar-canvas"
          accessibilityElementsHidden
          style={{
            position: 'absolute',
            left: -pad(),
            top: -pad(),
            width: canvasSize(),
            height: canvasSize(),
          }}
          draw={(cx) => {
            const value = avatar();
            const frame = pose();
            const scale = props.size() / 24;
            cx.save();
            cx.translate(pad(), pad());
            cx.scale(scale, scale);
            const t = theme();
            if (value.kind === 'preset') {
              if (frame.rippleAlpha > 0.01) {
                cx.save();
                cx.globalAlpha = frame.rippleAlpha;
                cx.strokeStyle = t.colors.warning;
                cx.lineWidth = 1.25;
                cx.beginPath();
                cx.arc(12, 12, 9 + frame.rippleProgress * 7, 0, Math.PI * 2);
                cx.stroke();
                cx.restore();
              }
              cx.save();
              cx.translate(12 + frame.dx, 12.6 + frame.dy);
              cx.rotate(frame.tiltRad);
              cx.scale(frame.scaleX, frame.scaleY);
              cx.translate(-12, -12.6);
              face(cx, value, frame);
              cx.restore();
            }
            const state = props.state();
            if (!props.hideBadge && (state !== 'thinking' || value.kind === 'custom')) {
              badge(cx, state, frame.badgeScale, props.cutoutColor(), t);
            }
            cx.restore();
          }}
        />
      </If>
    </View>
  );
}

export function BakaStaticAvatar(props: { size?: number; color?: () => string }) {
  const theme = () => useResolvedTheme();
  return (
    <Icon name="baka" size={props.size ?? 18} color={props.color?.() ?? theme().colors.text} />
  );
}
