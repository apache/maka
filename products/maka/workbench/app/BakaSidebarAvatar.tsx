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
  Path2D,
  platform,
  reduceMotion,
  resource,
  signal,
  Text,
  untracked,
  View,
  type CanvasRenderingContext2D,
} from 'nsh';
import {
  defaultBakaAppearance,
  type BakaAppearance,
  type BakaAvatar,
  type BakaVisualState,
} from './bakaAppearance';
import {
  createBakaAvatarDriver,
  sampleBakaAvatarPose,
  type BakaAvatarPose,
} from './bakaAvatarMotion';
import { customAvatarImage, visualState, type BakaAvatarState } from './bakaAvatarState';
import { bakaOutlinePath, Icon } from './Icon';
import { subscribeStreamFrame } from './streamPacing';
import { C } from './ui';

type Preset = Extract<BakaAvatar, { kind: 'preset' }>;
type Context = CanvasRenderingContext2D;

export const avatarPalettes = {
  sky: ['#b8d8f4', '#6794c9', '#527fb5', '#4a73a5'],
  coral: ['#f3c2ac', '#d2846e', '#c16f59', '#ae6450'],
  mint: ['#b3dabd', '#6ca684', '#568e70', '#42795c'],
  amber: ['#f4d7a0', '#cfa05b', '#bc8745', '#9b6c32'],
  grape: ['#cec6ef', '#8d82c4', '#7b6fb4', '#685c9c'],
  teal: ['#afe0dc', '#5c9ea3', '#47878e', '#35717b'],
  berry: ['#efbecb', '#c57e91', '#b0697d', '#985669'],
  slate: ['#c5d5e4', '#7b8ea3', '#677f98', '#536b85'],
} satisfies Record<Preset['color'], [string, string, string, string]>;

const shapes = {
  classic: {
    body: bakaOutlinePath,
    shine: 'M10.6 5.3 Q10.8 4.1 12 4.1 M6.8 10.7 Q7.5 9.5 9.3 9.2',
    eyeY: 14.35,
  },
  cloud: {
    body: 'M6.4 20 C0.1 20 0 11.9 4.6 10.7 C4.1 6.4 8 3.1 11.8 4.6 Q14.2 5.5 15.1 8 C18 6.8 20.9 9.1 20.4 12 C24.7 14.5 22 20.4 18 20 Q14.7 21.6 12 20 Q9 21.5 6.4 20 Z',
    shine: 'M6.6 9.2 Q7.2 5.9 10.1 6.1 M3.7 15 Q3.9 13.6 5.4 13',
    eyeY: 14.3,
  },
  ghost: {
    body: 'M3.5 12 C3.5 6.4 7 2.7 12 2.7 C17 2.7 20.4 6.3 20.4 11.5 Q20.2 16.6 22 18.6 C22.6 20.4 20.2 22.3 18.4 21.2 L16.7 20 Q15.9 19.4 15 20.3 Q12.1 23.9 9.4 20.5 Q8.4 19.3 7.2 20.4 C4.5 23.1 1.3 21.5 2.3 18.3 Q3.6 15.2 3.5 12 Z',
    shine: 'M6.1 9.2 Q7 5.9 10 5',
    eyeY: 11.9,
  },
  cat: {
    body: 'M3.4 10.9 Q2.3 1.2 5.6 3.1 L9.6 6.2 Q12 5.6 14.4 6.2 L18.4 3.1 Q21.7 1.2 20.6 10.9 C24.8 18.8 18.6 21.6 12 21.6 C5.4 21.6 -0.8 18.8 3.4 10.9 Z',
    shine: 'M5.4 10.8 Q6.2 9.3 8 8.9',
    eyeY: 13.2,
  },
  sprout: {
    body: 'M12 8.4 C16.4 8.4 21 11 21 16 C21 20.3 16.9 22 12 22 C7.1 22 3 20.3 3 16 C3 11 7.6 8.4 12 8.4 Z',
    shine: 'M5.6 13.9 Q6.7 11.7 9 11',
    eyeY: 15.6,
  },
  pebble: {
    body: 'M2 15.8 C2 11 7.3 4.1 13.9 4.1 C18.5 4.1 19.2 8 21.2 12 C24.1 18 19.6 21 13.6 21 C6.6 21 2 20.1 2 15.8 Z',
    shine: 'M6.1 11 Q8.5 7.2 12.4 6.4 M15.1 6.5 L15.5 6.7',
    eyeY: 14.2,
  },
  flower: {
    body: 'M8.4 5.7 C9.2 0.2 14.8 0.2 15.6 5.7 C20.6 3 23.9 8.4 19.3 12 C23.9 15.6 20.6 21 15.6 18.3 C14.8 23.8 9.2 23.8 8.4 18.3 C3.4 21 0.1 15.6 4.7 12 C0.1 8.4 3.4 3 8.4 5.7 Z',
    shine: 'M10.9 4.5 Q11.2 3.7 12 3.7 M4.9 8.6 Q5.2 7.7 6.2 7.7',
    eyeY: 12,
  },
  robot: {
    body: 'M10 2 H14 V5 H12.8 V7 H19 V9 H21 V12 H23 V17 H21 V19 H19 V21 H5 V19 H3 V17 H1 V12 H3 V9 H5 V7 H11.2 V5 H10 Z',
    shine: 'M6 8.6 H10 M12 8.6 H12.4',
    eyeY: 14.4,
  },
} satisfies Record<Preset['shape'], { body: string; shine: string; eyeY: number }>;

const paths = new Map<string, Path2D>();

function path(data: string) {
  let cached = paths.get(data);
  if (!cached) {
    cached = new Path2D(data);
    paths.set(data, cached);
  }
  return cached;
}

function oval(cx: Context, x: number, y: number, rx: number, ry = rx) {
  cx.beginPath();
  cx.ellipse(x, y, rx, ry, 0, 0, Math.PI * 2);
  cx.fill();
}

function face(cx: Context, avatar: Preset, pose: BakaAvatarPose) {
  const { shape, color } = avatar;
  const { body, shine, eyeY } = shapes[shape];
  const [light, middle, shade, edge] = avatarPalettes[color];
  const robot = shape === 'robot';
  const ink = '#142134';
  const gradient = cx.createLinearGradient(10, 3, 14, 22);
  gradient.addColorStop(0, light);
  gradient.addColorStop(0.6, middle);
  gradient.addColorStop(1, shade);
  cx.fillStyle = gradient;
  cx.strokeStyle = edge;
  cx.lineJoin = robot ? 'miter' : 'round';
  cx.lineCap = 'round';
  cx.lineWidth = 1.05;
  cx.fill(path(body));
  cx.stroke(path(body));
  cx.strokeStyle = '#ffffff9c';
  cx.stroke(path(shine));

  if (shape === 'cat') {
    cx.fillStyle = edge;
    cx.fill(path('M4.7 5 L7.6 7.1 L4.8 8.8 Z M19.3 5 L16.4 7.1 L19.2 8.8 Z'));
    cx.strokeStyle = ink;
    cx.lineWidth = 0.85;
    cx.stroke(path('M10.4 16 Q11.2 17.3 12 15.9 Q12.8 17.3 13.6 16'));
  } else if (shape === 'sprout') {
    const leaves = path(
      'M12 9 C9.2 8.1 5.4 8.8 4.8 3.2 C9.4 2.7 11.4 5.1 12 7 C12.5 3.3 15.6 1.4 19.6 1.9 C19 6.5 16.5 8.4 12 9 Z',
    );
    cx.fillStyle = '#a3bf97';
    cx.strokeStyle = '#577a64';
    cx.fill(leaves);
    cx.stroke(leaves);
    cx.lineWidth = 0.8;
    cx.stroke(path('M8.3 5.8 L12 8.6 L16.2 4.8'));
  } else if (shape === 'flower') {
    cx.fillStyle = '#f6dc9c';
    cx.strokeStyle = edge;
    cx.lineWidth = 0.8;
    oval(cx, 12, 12, 6.35, 5.9);
    cx.stroke();
  } else if (robot) {
    cx.fillStyle = '#211e35';
    const panel = path('M6 10.5 H18 V11.8 H19.3 V17.2 H18 V18.5 H6 V17.2 H4.7 V11.8 H6 Z');
    cx.fill(panel);
  }

  for (const side of [-1, 1]) {
    if (!robot) {
      cx.fillStyle = '#f2988d99';
      oval(cx, 12 + side * (shape === 'flower' ? 4.3 : 5.1), eyeY + 1.9, 1.18, 0.65);
    }
    cx.save();
    cx.translate(12 + side * 2.95 + pose.eyeX, eyeY + pose.eyeY);
    const eye = robot ? light : ink;
    cx.fillStyle = eye;
    if (pose.eyeStyle === 'alert') cx.rotate(-side * 0.38);
    if (pose.eyeStyle === 'happy') {
      cx.strokeStyle = eye;
      cx.lineWidth = 1.4;
      cx.stroke(path('M-1.3 0.3 Q0 -1.9 1.3 0.3'));
    } else {
      const height = pose.eyeStyle === 'alert' ? 0.86 : 1.67 * pose.eyeOpen;
      if (robot) cx.fillRect(-1.16, -height, 2.32, height * 2);
      else oval(cx, 0, 0, 1.28, height);
      if (!robot && height > 1.3) {
        cx.fillStyle = '#ffffffc9';
        oval(cx, -0.32, -0.6, 0.43);
      }
    }
    cx.restore();
  }
}

function badge(cx: Context, state: BakaAvatarState, scale: number, cutout: string) {
  if (state === 'idle' || scale <= 0) return;
  cx.save();
  cx.translate(20.4, 19.8);
  cx.scale(scale, scale);
  cx.fillStyle = cutout;
  oval(cx, 0, 0, 4.8);
  cx.fillStyle = state === 'failed' ? C.danger : state === 'waiting-for-you' ? C.warning : C.accent;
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
  return (
    <BakaSidebarAvatar
      appearance={props.appearance}
      state={() => avatarStates[props.state]}
      size={() => props.size}
      selected={() => false}
      cutoutColor={() => C.background}
      visible={() => props.visible ?? true}
      hideBadge={props.hideBadge}
    />
  );
}

export function AvatarStillImage(props: { src: string; size: number }) {
  // NSH Image autoplays animated sources. Canvas draws the first frame.
  const dimensions = resource(
    () => props.src,
    (src) => Image.getSize(src),
  );
  return (
    <Canvas
      style={{ width: props.size, height: props.size }}
      draw={(cx) => {
        const size = dimensions();
        if (!size) return;
        const scale = props.size / Math.min(size.width, size.height);
        const w = size.width * scale;
        const h = size.height * scale;
        cx.drawImage(props.src, (props.size - w) / 2, (props.size - h) / 2, w, h);
      }}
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
  if (platform.idiom === 'terminal') {
    const color = () => {
      switch (props.state()) {
        case 'failed':
          return C.danger;
        case 'waiting-for-you':
          return C.warning;
        case 'thinking':
          return C.accent;
        case 'has-news':
          return C.text;
        case 'idle':
          return props.selected() ? C.text : C.secondary;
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
            if (value.kind === 'preset') {
              if (frame.rippleAlpha > 0.01) {
                cx.save();
                cx.globalAlpha = frame.rippleAlpha;
                cx.strokeStyle = C.warning;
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
              badge(cx, state, frame.badgeScale, props.cutoutColor());
            }
            cx.restore();
          }}
        />
      </If>
    </View>
  );
}

export function BakaStaticAvatar(props: { size?: number; color?: () => string }) {
  return <Icon name="baka" size={props.size ?? 18} color={props.color?.() ?? C.text} />;
}
