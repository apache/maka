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
  Image,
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
  bakaAppearance,
  type BakaAvatarPresetId,
  type BakaAvatarSource,
  type BakaMotionStyle,
  type BakaStateMotionConfig,
} from './bakaAppearance';
import {
  createBakaAvatarDriver,
  sampleBakaAvatarPose,
  type BakaAvatarPose,
  type BakaEyeStyle,
} from './bakaAvatarMotion';
import type { BakaAvatarState } from './bakaAvatarState';
import { bakaOutlinePath } from './Icon';
import { subscribeStreamFrame } from './streamPacing';
import { C, radius } from './ui';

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

function drawPresetArtwork(
  cx: CanvasRenderingContext2D,
  presetId: BakaAvatarPresetId,
  eyeOpen = 1,
) {
  cx.save();
  if (presetId === 'orange-cat') {
    // Warm ginger cat head with pointed ears & tiny whiskers (legible at 15–18px).
    cx.fillStyle = '#E88A3E';
    cx.beginPath();
    cx.moveTo(4.2, 10.5);
    cx.lineTo(5.6, 3.8);
    cx.lineTo(10.2, 7.2);
    cx.lineTo(13.8, 7.2);
    cx.lineTo(18.4, 3.8);
    cx.lineTo(19.8, 10.5);
    cx.quadraticCurveTo(21.2, 15.6, 17.5, 19.2);
    cx.quadraticCurveTo(12, 21.8, 6.5, 19.2);
    cx.quadraticCurveTo(2.8, 15.6, 4.2, 10.5);
    cx.closePath();
    cx.fill();
    // Inner ears
    cx.fillStyle = '#F7C59F';
    cx.beginPath();
    cx.moveTo(6.3, 9.2);
    cx.lineTo(6.9, 5.7);
    cx.lineTo(9.4, 7.9);
    cx.closePath();
    cx.fill();
    cx.beginPath();
    cx.moveTo(17.7, 9.2);
    cx.lineTo(17.1, 5.7);
    cx.lineTo(14.6, 7.9);
    cx.closePath();
    cx.fill();
    // Eyes
    const ry = Math.max(0.35, 1.35 * eyeOpen);
    cx.fillStyle = '#2B1B12';
    cx.beginPath();
    cx.ellipse(9.1, 13.4, 1.15, ry, 0, 0, Math.PI * 2);
    cx.fill();
    cx.beginPath();
    cx.ellipse(14.9, 13.4, 1.15, ry, 0, 0, Math.PI * 2);
    cx.fill();
    // Tiny nose
    cx.fillStyle = '#C95A3A';
    cx.beginPath();
    cx.moveTo(11.1, 15.3);
    cx.lineTo(12.9, 15.3);
    cx.lineTo(12, 16.5);
    cx.closePath();
    cx.fill();
  } else if (presetId === 'pixel-bot') {
    // Crisp retro visor bot with antenna.
    cx.fillStyle = '#4F6DF5';
    cx.fillRect(11.2, 3.0, 1.6, 3.2);
    cx.beginPath();
    cx.arc(12, 3.0, 1.5, 0, Math.PI * 2);
    cx.fill();
    cx.beginPath();
    cx.roundRect(4.0, 6.2, 16.0, 13.6, 3.6);
    cx.fill();
    // Visor screen
    cx.fillStyle = '#151C2E';
    cx.beginPath();
    cx.roundRect(6.2, 9.4, 11.6, 6.6, 2.0);
    cx.fill();
    // Glowing cyan eyes
    const h = Math.max(0.9, 2.8 * eyeOpen);
    cx.fillStyle = '#7CE8FF';
    cx.fillRect(8.4, 12.7 - h / 2, 2.2, h);
    cx.fillRect(13.4, 12.7 - h / 2, 2.2, h);
  } else if (presetId === 'moon-spirit') {
    // Calm midnight circle with warm gold crescent & star.
    cx.fillStyle = '#2E3A59';
    cx.beginPath();
    cx.arc(12, 12, 9.4, 0, Math.PI * 2);
    cx.fill();
    cx.fillStyle = '#F5D372';
    cx.beginPath();
    cx.arc(11.2, 12.2, 5.8, 0, Math.PI * 2);
    cx.fill();
    cx.fillStyle = '#2E3A59';
    cx.beginPath();
    cx.arc(13.8, 10.6, 5.0, 0, Math.PI * 2);
    cx.fill();
    // Sparkle dot
    cx.fillStyle = '#FFF1B8';
    cx.beginPath();
    cx.arc(16.6, 8.2, 1.25, 0, Math.PI * 2);
    cx.fill();
  } else {
    // Fresh leaf sprout on soft sage circle.
    cx.fillStyle = '#E6F4EA';
    cx.beginPath();
    cx.arc(12, 12.2, 9.4, 0, Math.PI * 2);
    cx.fill();
    cx.strokeStyle = '#2E8B57';
    cx.lineWidth = 1.9;
    cx.lineCap = 'round';
    cx.beginPath();
    cx.moveTo(12, 18.6);
    cx.lineTo(12, 11.4);
    cx.stroke();
    cx.fillStyle = '#38A169';
    cx.beginPath();
    cx.ellipse(8.8, 10.6, 3.6, 2.2, -0.55, 0, Math.PI * 2);
    cx.fill();
    cx.fillStyle = '#2F855A';
    cx.beginPath();
    cx.ellipse(15.2, 10.2, 3.5, 2.1, 0.55, 0, Math.PI * 2);
    cx.fill();
  }
  cx.restore();
}

function modulatePose(
  raw: BakaAvatarPose,
  cfg: BakaStateMotionConfig,
  still: boolean,
  timeSec: number,
): BakaAvatarPose {
  if (still || !cfg.enabled || cfg.style === 'still') {
    return {
      ...raw,
      dx: 0,
      dy: 0,
      tiltRad: 0,
      scaleX: 1,
      scaleY: 1,
      eyeX: 0,
      eyeY: 0,
      eyeOpen: 1,
      rippleAlpha: 0,
    };
  }
  const k = cfg.intensity;
  if (cfg.style === 'default') {
    return {
      ...raw,
      dx: raw.dx * k,
      dy: raw.dy * k,
      tiltRad: raw.tiltRad * k,
      scaleX: 1 + (raw.scaleX - 1) * k,
      scaleY: 1 + (raw.scaleY - 1) * k,
      eyeX: raw.eyeX * k,
      eyeY: raw.eyeY * k,
    };
  }
  const style: Exclude<BakaMotionStyle, 'default' | 'still'> = cfg.style;
  let dx = 0;
  let dy = 0;
  let tiltRad = 0;
  let scaleX = 1;
  let scaleY = 1;
  if (style === 'breathe') {
    const wave = Math.sin(timeSec * 2.8);
    scaleX = 1 + 0.055 * k * wave;
    scaleY = 1 + 0.055 * k * wave;
    dy = -0.45 * k * wave;
  } else if (style === 'nod') {
    dy = 0.9 * k * Math.sin(timeSec * 4.2);
    tiltRad = 0.11 * k * Math.sin(timeSec * 2.1);
  } else if (style === 'hop') {
    const hop = Math.abs(Math.sin(timeSec * 3.6));
    dy = -2.1 * k * hop;
    scaleX = 1 - 0.05 * k * hop;
    scaleY = 1 + 0.06 * k * hop;
  } else if (style === 'shake') {
    const cycle = timeSec % 1.4;
    const env = Math.exp(-cycle * 3.0);
    dx = 2.0 * k * Math.sin(cycle * 22) * env;
    tiltRad = 0.08 * k * Math.sin(cycle * 22) * env;
  }
  return {
    ...raw,
    dx,
    dy,
    tiltRad,
    scaleX,
    scaleY,
  };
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
  /** Optional preview overrides (used in Settings). */
  sourceOverride?(): BakaAvatarSource;
  motionOverride?(state: BakaAvatarState): BakaStateMotionConfig;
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

  const resolvedSource = () => props.sourceOverride?.() ?? bakaAppearance.source();
  const resolvedMotion = () =>
    props.motionOverride?.(props.state()) ?? bakaAppearance.motionFor(props.state());
  const still = () => {
    const cfg = resolvedMotion();
    return reduceMotion() || !cfg.enabled || cfg.style === 'still';
  };
  const isVisible = () => props.visible?.() ?? true;
  const needsCustomLoop = () => {
    const cfg = resolvedMotion();
    return !still() && isVisible() && cfg.style !== 'default';
  };
  const tick = signal(0);
  const customClockSec = signal(0);
  const imageBroken = signal(false);
  effect(() => {
    const src = resolvedSource();
    if (src.kind === 'image') src.dataUri;
    imageBroken.set(false);
  });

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

  effect(() => {
    if (!needsCustomLoop()) return;
    let startMs: number | null = null;
    const unsubscribe = subscribeStreamFrame((nowMs) => {
      if (startMs === null) startMs = nowMs;
      customClockSec.set((nowMs - startMs) / 1000);
      tick.set(nowMs);
      return true;
    });
    return unsubscribe;
  });

  cleanup(driver.stop);

  const iconSize = () => props.size();
  // Bleed margin in layout pixels (around 42% each side) so ripple, hop, and shake never clip.
  const pad = () => Math.max(6, Math.round(iconSize() * 0.42));
  const canvasSize = () => iconSize() + pad() * 2;
  const activePose = () => {
    tick();
    const raw = sampleBakaAvatarPose(driver.engine, still());
    return modulatePose(raw, resolvedMotion(), still(), customClockSec());
  };
  const useCustomImage = () => {
    const src = resolvedSource();
    return src.kind === 'image' && Boolean(src.dataUri) && !imageBroken();
  };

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
      <If when={useCustomImage()}>
        {() => {
          const src = () => {
            const current = resolvedSource();
            return current.kind === 'image' ? current.dataUri : '';
          };
          const pose = () => activePose();
          const scaleFactor = () => iconSize() / 24;
          return (
            <View
              style={{
                width: iconSize(),
                height: iconSize(),
                borderRadius: radius(Math.round(iconSize() * 0.28)),
                overflow: 'hidden',
                transform: [
                  { translateX: pose().dx * scaleFactor() },
                  { translateY: pose().dy * scaleFactor() },
                  { rotate: `${(pose().tiltRad * 180) / Math.PI}deg` },
                  { scaleX: pose().scaleX },
                  { scaleY: pose().scaleY },
                ],
              }}
            >
              <Image
                src={src()}
                onError={() => imageBroken.set(true)}
                style={{
                  width: iconSize(),
                  height: iconSize(),
                  objectFit: 'cover',
                }}
              />
            </View>
          );
        }}
      </If>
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
          const size = iconSize();
          const margin = pad();
          const state = props.state();
          const selected = props.selected();
          const cutout = props.cutoutColor();
          const color = avatarColor(state, selected);
          const filled = shouldFillAvatar(state, selected);
          const pose = activePose();
          const src = resolvedSource();
          const hasImage = useCustomImage();

          cx.save();
          // Map the 24x24 Baka grid onto the centered `size x size` box inside the bleed canvas.
          cx.translate(margin, margin);
          const scale = size / 24;
          cx.scale(scale, scale);

          // 1. Soft ambient glow & waiting ripple behind the head.
          if (!hasImage && pose.glowAlpha > 0.005) {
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

          // 2. Vector silhouette or preset (skipped when rendering a live local image beneath).
          if (!hasImage) {
            cx.save();
            cx.translate(HEAD_CENTER_X + pose.dx, HEAD_CENTER_Y + pose.dy);
            cx.rotate(pose.tiltRad);
            cx.scale(pose.scaleX, pose.scaleY);
            cx.translate(-HEAD_CENTER_X, -HEAD_CENTER_Y);

            if (src.kind === 'preset') {
              drawPresetArtwork(cx, src.presetId, pose.eyeOpen);
            } else {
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
            }
            cx.restore();
          }

          // 3. Spring-popped corner state badge (waiting-for-you, has-news, failed) — ALWAYS on top.
          drawCornerBadge(cx, state, pose.badgeScale, pose.badgeAlpha, cutout);

          cx.restore();
        }}
      />
    </View>
  );
}

/**
 * Lightweight static Baka head icon for previews and headers.
 * Draws the shared avatar source without creating an animation driver, timer, or rAF loop.
 */
export function BakaStaticAvatar(props: {
  size?: number;
  color?: () => string;
  sourceOverride?(): BakaAvatarSource;
}) {
  const size = () => props.size ?? 18;
  const color = () => props.color?.() ?? C.text;
  const resolvedSource = () => props.sourceOverride?.() ?? bakaAppearance.source();
  const imageBroken = signal(false);
  effect(() => {
    const src = resolvedSource();
    if (src.kind === 'image') src.dataUri;
    imageBroken.set(false);
  });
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
  const useCustomImage = () => {
    const src = resolvedSource();
    return src.kind === 'image' && Boolean(src.dataUri) && !imageBroken();
  };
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
      <If
        when={useCustomImage()}
        else={
          <Canvas
            accessibilityElementsHidden
            style={{ width: size(), height: size() }}
            draw={(cx) => {
              const s = size();
              const stroke = color();
              const src = resolvedSource();
              cx.save();
              const scale = s / 24;
              cx.scale(scale, scale);
              if (src.kind === 'preset') {
                drawPresetArtwork(cx, src.presetId, 1);
              } else {
                cx.fillStyle = stroke;
                cx.strokeStyle = stroke;
                cx.lineWidth = BAKA_LINE_WIDTH;
                cx.lineCap = 'round';
                cx.lineJoin = 'round';
                cx.stroke(outlinePath());
                drawEye(cx, LEFT_EYE_X, EYE_Y, 1, 'normal', true, stroke);
                drawEye(cx, RIGHT_EYE_X, EYE_Y, 1, 'normal', false, stroke);
              }
              cx.restore();
            }}
          />
        }
      >
        {() => {
          const src = () => {
            const current = resolvedSource();
            return current.kind === 'image' ? current.dataUri : '';
          };
          return (
            <View
              style={{
                width: size(),
                height: size(),
                borderRadius: radius(Math.round(size() * 0.28)),
                overflow: 'hidden',
              }}
            >
              <Image
                src={src()}
                onError={() => imageBroken.set(true)}
                style={{ width: size(), height: size(), objectFit: 'cover' }}
              />
            </View>
          );
        }}
      </If>
    </View>
  );
}
