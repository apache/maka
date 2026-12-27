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
  effect,
  Path2D,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  type CanvasRenderingContext2D,
} from 'nsh';
import {
  createBakaAvatarDriver,
  sampleBakaAvatarPose,
  type BakaEyeStyle,
} from './bakaAvatarMotion';
import type { BakaAvatarState } from './bakaAvatarState';
import { bakaOutlinePath } from './Icon';
import { subscribeStreamFrame } from './streamPacing';
import { C } from './ui';

const BAKA_LINE_WIDTH = 1.7;
const HEAD_CENTER_X = 12;
const HEAD_CENTER_Y = 12.6;
const LEFT_EYE_X = 9.05;
const RIGHT_EYE_X = 14.95;
const EYE_Y = 14.35;
const EYE_RX = 1.16;
const EYE_RY = 1.54;

let cachedOutline: Path2D | null = null;

function outlinePath(): Path2D {
  if (!cachedOutline) cachedOutline = new Path2D(bakaOutlinePath);
  return cachedOutline;
}

function terminalGlyph(state: BakaAvatarState): string {
  switch (state) {
    case 'failed':
      return '!';
    case 'waiting-for-you':
      return '◉';
    case 'thinking':
      return '◎';
    case 'has-news':
      return '●';
    case 'idle':
      return '◌';
  }
}

function avatarColor(state: BakaAvatarState, selected: boolean): string {
  switch (state) {
    case 'failed':
      return C.danger;
    case 'waiting-for-you':
      return C.warning;
    case 'thinking':
      return C.accent;
    case 'has-news':
      return C.text;
    case 'idle':
      return selected ? C.text : C.secondary;
  }
}

function shouldFillAvatar(state: BakaAvatarState, selected: boolean): boolean {
  return selected || state === 'waiting-for-you' || state === 'failed';
}

function drawEye(
  cx: CanvasRenderingContext2D,
  centerX: number,
  centerY: number,
  open: number,
  style: BakaEyeStyle,
  isLeft: boolean,
  eyeColor: string,
) {
  cx.save();
  cx.translate(centerX, centerY);
  cx.fillStyle = eyeColor;
  cx.strokeStyle = eyeColor;

  if (style === 'happy') {
    // Cheerful curved upward smile-eyes during the has-news pop.
    cx.lineWidth = 1.65;
    cx.lineCap = 'round';
    cx.beginPath();
    cx.arc(0, 0.55, 1.35, Math.PI * 1.14, Math.PI * 1.86);
    cx.stroke();
  } else if (style === 'alert') {
    // Crisp, angled furrowed eyes legible even at 16px without muddying into tiny X marks.
    const angle = isLeft ? 0.34 : -0.34;
    cx.rotate(angle);
    cx.beginPath();
    cx.ellipse(0, 0, EYE_RX * 1.15, EYE_RY * 0.62, 0, 0, Math.PI * 2);
    cx.fill();
  } else {
    const ry = Math.max(0.28, EYE_RY * open);
    const rx = EYE_RX * (1 + (1 - open) * 0.22);
    cx.beginPath();
    cx.ellipse(0, 0, rx, ry, 0, 0, Math.PI * 2);
    cx.fill();
  }
  cx.restore();
}

function drawWaitingRipple(
  cx: CanvasRenderingContext2D,
  progress: number,
  alpha: number,
  color: string,
) {
  if (alpha <= 0.01) return;
  const r = 9.5 + progress * 7.2;
  cx.save();
  cx.translate(HEAD_CENTER_X, HEAD_CENTER_Y);
  cx.globalAlpha = alpha;
  cx.strokeStyle = color;
  cx.lineWidth = Math.max(0.8, 1.9 * (1 - progress * 0.55));
  cx.beginPath();
  cx.arc(0, 0, r, 0, Math.PI * 2);
  cx.stroke();
  cx.restore();
}

function drawCornerBadge(
  cx: CanvasRenderingContext2D,
  state: BakaAvatarState,
  scale: number,
  alpha: number,
  cutout: string,
) {
  if (alpha <= 0.01 || scale <= 0.02 || state === 'idle' || state === 'thinking') return;
  const badgeX = 20.6;
  const badgeY = 19.6;
  const outerR = 5.4;
  const innerR = 4.05;

  cx.save();
  cx.translate(badgeX, badgeY);
  cx.scale(scale, scale);
  cx.globalAlpha = alpha;

  // Surface cutout ring keeps the badge crisp against the animated silhouette.
  cx.beginPath();
  cx.arc(0, 0, outerR, 0, Math.PI * 2);
  cx.fillStyle = cutout;
  cx.fill();

  if (state === 'failed') {
    cx.beginPath();
    cx.arc(0, 0, innerR, 0, Math.PI * 2);
    cx.fillStyle = C.danger;
    cx.fill();
    // Crisp "!" glyph so failed stays legible without relying on color alone.
    cx.fillStyle = C.onAction;
    cx.fillRect(-0.72, -2.55, 1.44, 3.05);
    cx.beginPath();
    cx.arc(0, 1.85, 0.8, 0, Math.PI * 2);
    cx.fill();
  } else if (state === 'waiting-for-you') {
    cx.beginPath();
    cx.arc(0, 0, innerR, 0, Math.PI * 2);
    cx.fillStyle = C.warning;
    cx.fill();
    cx.beginPath();
    cx.arc(0, 0, 1.55, 0, Math.PI * 2);
    cx.fillStyle = cutout;
    cx.fill();
  } else if (state === 'has-news') {
    cx.beginPath();
    cx.arc(0, 0, innerR, 0, Math.PI * 2);
    cx.fillStyle = C.accent;
    cx.fill();
  }
  cx.restore();
}

/**
 * Lively, physically-animated 5-state sidebar Baka avatar.
 * Keeps an exact `size x size` layout footprint while giving the Canvas an internal
 * bleed margin so hops, tilts, ripples, and shakes never clip or shift labels.
 */
export function BakaSidebarAvatar(props: {
  state(): BakaAvatarState;
  selected(): boolean;
  size(): number;
  cutoutColor(): string;
  /** Pauses all rAF and wake timers when the enclosing workspace is hidden (e.g. Settings / Rooms). */
  visible?(): boolean;
}) {
  if (platform.idiom === 'terminal') {
    return (
      <Text
        accessibilityElementsHidden
        style={[
          {
            width: 16,
            height: 16,
            lineHeight: 16,
            color: avatarColor(props.state(), props.selected()),
            textAlign: 'center',
            flexShrink: 0,
          },
          { userSelect: 'none', pointerEvents: 'none' },
        ]}
      >
        {terminalGlyph(props.state())}
      </Text>
    );
  }

  const still = () => reduceMotion();
  const isVisible = () => props.visible?.() ?? true;
  const tick = signal(0);
  const driver = createBakaAvatarDriver({
    initialState: untracked(props.state),
    isReducedMotion: still,
    isVisible,
    subscribeFrame: subscribeStreamFrame,
    onFrame: (nowMs) => tick.set(nowMs),
  });

  effect(() => {
    driver.sync(props.state(), still(), isVisible());
    tick.set(untracked(tick) + 1);
  });

  cleanup(driver.stop);

  const iconSize = () => props.size();
  // Bleed margin in layout pixels (around 42% each side) so ripple, hop, and shake never clip.
  const pad = () => Math.max(6, Math.round(iconSize() * 0.42));
  const canvasSize = () => iconSize() + pad() * 2;

  return (
    <View
      accessibilityElementsHidden
      style={[
        {
          width: iconSize(),
          height: iconSize(),
          flexShrink: 0,
          position: 'relative',
          alignItems: 'center',
          justifyContent: 'center',
        },
        { pointerEvents: 'none' },
      ]}
    >
      <Canvas
        accessibilityElementsHidden
        style={{
          position: 'absolute',
          left: -pad(),
          top: -pad(),
          width: canvasSize(),
          height: canvasSize(),
        }}
        draw={(cx) => {
          tick();
          const size = iconSize();
          const margin = pad();
          const state = props.state();
          const selected = props.selected();
          const cutout = props.cutoutColor();
          const color = avatarColor(state, selected);
          const filled = shouldFillAvatar(state, selected);
          const pose = sampleBakaAvatarPose(driver.engine, still());

          cx.save();
          // Map the 24x24 Baka grid onto the centered `size x size` box inside the bleed canvas.
          cx.translate(margin, margin);
          const scale = size / 24;
          cx.scale(scale, scale);

          // 1. Soft ambient glow & waiting ripple behind the head.
          if (pose.glowAlpha > 0.005) {
            cx.save();
            cx.translate(HEAD_CENTER_X + pose.dx * 0.35, HEAD_CENTER_Y + pose.dy * 0.35);
            cx.globalAlpha = pose.glowAlpha;
            cx.fillStyle =
              state === 'failed' ? C.danger : state === 'waiting-for-you' ? C.warning : C.accent;
            cx.beginPath();
            cx.arc(0, 0, 12.2, 0, Math.PI * 2);
            cx.fill();
            cx.restore();
          }

          if (pose.rippleAlpha > 0.01) {
            drawWaitingRipple(cx, pose.rippleProgress, pose.rippleAlpha, C.warning);
          }

          // 2. Living Baka head silhouette + expressive eyes.
          cx.save();
          cx.translate(HEAD_CENTER_X + pose.dx, HEAD_CENTER_Y + pose.dy);
          cx.rotate(pose.tiltRad);
          cx.scale(pose.scaleX, pose.scaleY);
          cx.translate(-HEAD_CENTER_X, -HEAD_CENTER_Y);

          cx.fillStyle = color;
          cx.strokeStyle = color;
          if (filled) {
            cx.save();
            cx.translate(12, 12);
            cx.scale(1.042, 1.042);
            cx.translate(-12, -12);
            cx.fill(outlinePath());
            cx.restore();
          } else {
            cx.lineWidth = BAKA_LINE_WIDTH;
            cx.lineCap = 'round';
            cx.lineJoin = 'round';
            cx.stroke(outlinePath());
          }

          const eyeColor = filled ? cutout : color;
          drawEye(
            cx,
            LEFT_EYE_X + pose.eyeX,
            EYE_Y + pose.eyeY,
            pose.eyeOpen,
            pose.eyeStyle,
            true,
            eyeColor,
          );
          drawEye(
            cx,
            RIGHT_EYE_X + pose.eyeX,
            EYE_Y + pose.eyeY,
            pose.eyeOpen,
            pose.eyeStyle,
            false,
            eyeColor,
          );
          cx.restore();

          // 3. Spring-popped corner state badge (waiting-for-you, has-news, failed).
          drawCornerBadge(cx, state, pose.badgeScale, pose.badgeAlpha, cutout);

          cx.restore();
        }}
      />
    </View>
  );
}

/**
 * Static Baka avatar mark for message headers in the Baka main chat.
 * Renders the crisp idle silhouette without ambient motion, glow, or state badges.
 */
export function BakaStaticAvatar(props: { size?: number; color?: () => string }) {
  const size = () => props.size ?? 18;
  const color = () => props.color?.() ?? C.text;
  if (platform.idiom === 'terminal') {
    return (
      <Text
        accessibilityElementsHidden
        style={[
          {
            width: 16,
            height: 16,
            lineHeight: 16,
            color: color(),
            textAlign: 'center',
            flexShrink: 0,
          },
          { userSelect: 'none', pointerEvents: 'none' },
        ]}
      >
        {terminalGlyph('idle')}
      </Text>
    );
  }
  return (
    <View
      accessibilityElementsHidden
      style={[
        {
          width: size(),
          height: size(),
          flexShrink: 0,
          alignItems: 'center',
          justifyContent: 'center',
        },
        { pointerEvents: 'none' },
      ]}
    >
      <Canvas
        accessibilityElementsHidden
        style={{ width: size(), height: size() }}
        draw={(cx) => {
          const s = size();
          const stroke = color();
          cx.save();
          const scale = s / 24;
          cx.scale(scale, scale);
          cx.fillStyle = stroke;
          cx.strokeStyle = stroke;
          cx.lineWidth = BAKA_LINE_WIDTH;
          cx.lineCap = 'round';
          cx.lineJoin = 'round';
          cx.stroke(outlinePath());
          drawEye(cx, LEFT_EYE_X, EYE_Y, 1, 'normal', true, stroke);
          drawEye(cx, RIGHT_EYE_X, EYE_Y, 1, 'normal', false, stroke);
          cx.restore();
        }}
      />
    </View>
  );
}
