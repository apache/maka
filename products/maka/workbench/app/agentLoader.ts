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

import type { CanvasRenderingContext2D } from 'nsh';

function parseHexRgb(color: string): [number, number, number] {
  const m = /^#([0-9a-f]{6})/i.exec(color.trim());
  if (!m) return [0.08, 0.08, 0.08];
  const hex = m[1]!;
  return [
    parseInt(hex.slice(0, 2), 16) / 255,
    parseInt(hex.slice(2, 4), 16) / 255,
    parseInt(hex.slice(4, 6), 16) / 255,
  ];
}

export type AgentLoaderState = 'thinking' | 'working' | 'waiting' | 'done' | 'error';
export type ActiveLoaderState = 'thinking' | 'working' | 'waiting';

export const LOADER_TOKENS = {
  grid: 64,
  center: 32,
  samples: 240,
  guideWidth: 2.8,
  guideTone: 0.16,
  headWidth: 5.2,
  fadeCurve: 1.6,
  widthCurve: 1.1,
  morphMs: 520,
  fadeOutMs: 240,
  writeDelayMs: 140,
  writeMs: 420,
  markWidth: 4.8,
  shakeAmp: 1.6,
  shakeFreqHz: 7,
  shakeDecay: 7,
  shakeSettleSec: 0.75,
  leaveMarkMs: 160,
  returnLoaderMs: 240,
  shimmerCycleMs: 2200,
  sizeRatio: 1.5,
  states: {
    thinking: { speed: 60, spin: 0, trail: 0.28, guide: 1.0 },
    working: { speed: 96, spin: 0.9, trail: 0.22, guide: 1.0 },
    waiting: { speed: 26, spin: 0, trail: 0.42, guide: 0.6 },
  },
} as const;

type Point = readonly [number, number];

function easeOutCubic(t: number): number {
  const c = Math.max(0, Math.min(1, t));
  return 1 - (1 - c) ** 3;
}

function resampleClosedCurve(raw: readonly Point[], count: number): Float32Array {
  const n = raw.length;
  const cum = new Float64Array(n + 1);
  let total = 0;
  for (let i = 0; i < n; i++) {
    const a = raw[i]!;
    const b = raw[(i + 1) % n]!;
    total += Math.hypot(b[0] - a[0], b[1] - a[1]);
    cum[i + 1] = total;
  }
  const out = new Float32Array(count * 2);
  if (total <= 1e-6) return out;
  let seg = 0;
  for (let i = 0; i < count; i++) {
    const target = (i / count) * total;
    while (seg + 1 < n && cum[seg + 1]! < target) seg += 1;
    const startDist = cum[seg]!;
    const segLen = Math.max(1e-6, cum[seg + 1]! - startDist);
    const u = (target - startDist) / segLen;
    const a = raw[seg]!;
    const b = raw[(seg + 1) % n]!;
    out[i * 2] = a[0] + (b[0] - a[0]) * u;
    out[i * 2 + 1] = a[1] + (b[1] - a[1]) * u;
  }
  return out;
}

function measureClosedLength(pts: Float32Array): number {
  const count = pts.length / 2;
  let total = 0;
  for (let i = 0; i < count; i++) {
    const j = (i + 1) % count;
    total += Math.hypot(pts[j * 2]! - pts[i * 2]!, pts[j * 2 + 1]! - pts[i * 2 + 1]!);
  }
  return total;
}

function normalizeAndRotateTop(raw: Point[], maxRadius: number): Float32Array {
  let peakR = 0;
  for (const [x, y] of raw) {
    const r = Math.hypot(x, y);
    if (r > peakR) peakR = r;
  }
  const scale = peakR > 1e-6 ? maxRadius / peakR : 1;
  const scaled: Point[] = raw.map(([x, y]) => [x * scale, y * scale]);

  // Align index 0 to the top-most apex so every curve morphs clockwise without twist.
  let topIdx = 0;
  let bestScore = Number.POSITIVE_INFINITY;
  for (let i = 0; i < scaled.length; i++) {
    const [x, y] = scaled[i]!;
    const score = y + Math.abs(x) * 0.15;
    if (score < bestScore) {
      bestScore = score;
      topIdx = i;
    }
  }
  const rotated: Point[] = [];
  for (let i = 0; i < scaled.length; i++) {
    rotated.push(scaled[(topIdx + i) % scaled.length]!);
  }
  return resampleClosedCurve(rotated, LOADER_TOKENS.samples);
}

// Maka Origami family:
// - thinking: 4-lobe rounded Maka origami star echoing peak & valley geometry
// - working: lively 5-petal hypotrochoid ribbon knot (spins briskly while working)
// - waiting: calm superellipse rounded diamond ring
function buildThinkingCurve(): Float32Array {
  const steps = 480;
  const pts: Point[] = [];
  for (let i = 0; i < steps; i++) {
    const theta = -Math.PI / 2 + (i / steps) * Math.PI * 2;
    const r =
      20.6 + 4.8 * Math.cos(4 * (theta + Math.PI / 2)) - 0.9 * Math.cos(8 * (theta + Math.PI / 2));
    pts.push([r * Math.cos(theta), r * Math.sin(theta)]);
  }
  return normalizeAndRotateTop(pts, 25.6);
}

function buildWorkingCurve(): Float32Array {
  const steps = 720;
  const pts: Point[] = [];
  // 5-lobe hypotrochoid (R=5, r=3, d=4.2) with playful star-knot loops within radius 25.8.
  const R = 5;
  const r = 3;
  const d = 4.2;
  const period = Math.PI * 6;
  for (let i = 0; i < steps; i++) {
    const t = (i / steps) * period;
    const x = (R - r) * Math.cos(t) + d * Math.cos(((R - r) / r) * t);
    const y = (R - r) * Math.sin(t) - d * Math.sin(((R - r) / r) * t);
    // Orient clockwise in y-down space with a petal apex at 12 o'clock.
    pts.push([-y, -x]);
  }
  return normalizeAndRotateTop(pts, 25.8);
}

function buildWaitingCurve(): Float32Array {
  const steps = 480;
  const pts: Point[] = [];
  const n = 2.6;
  const inv = 2 / n;
  for (let i = 0; i < steps; i++) {
    const theta = -Math.PI / 2 + (i / steps) * Math.PI * 2;
    const c = Math.cos(theta);
    const s = Math.sin(theta);
    const x = Math.sign(c) * Math.abs(c) ** inv;
    const y = Math.sign(s) * Math.abs(s) ** inv;
    pts.push([x, y]);
  }
  return normalizeAndRotateTop(pts, 22.8);
}

const CURVES: Record<ActiveLoaderState, Float32Array> = {
  thinking: buildThinkingCurve(),
  working: buildWorkingCurve(),
  waiting: buildWaitingCurve(),
};

export function mixHexOpaque(surfaceHex: string, inkHex: string, weight: number): string {
  const [sr, sg, sb] = parseHexRgb(surfaceHex);
  const [ir, ig, ib] = parseHexRgb(inkHex);
  const w = Math.max(0, Math.min(1, weight));
  const r = Math.round((sr + (ir - sr) * w) * 255);
  const g = Math.round((sg + (ig - sg) * w) * 255);
  const b = Math.round((sb + (ib - sb) * w) * 255);
  return `rgb(${r}, ${g}, ${b})`;
}

export interface AgentLoaderEngine {
  state: AgentLoaderState;
  activeShape: ActiveLoaderState;
  fromCurve: Float32Array;
  toCurve: Float32Array;
  currentCurve: Float32Array;
  morphMs: number;
  headU: number;
  angle: number;
  speed: number;
  spin: number;
  trail: number;
  guide: number;
  /** Progress since entering done/error, or null when active. */
  terminalElapsedMs: number | null;
  /** Mark fade-out timer when leaving done/error back into an active state. */
  leavingMark: { kind: 'done' | 'error'; elapsedMs: number } | null;
  loaderAlpha: number;
  lastNowMs: number | null;
}

export function createAgentLoaderEngine(initial: AgentLoaderState): AgentLoaderEngine {
  const activeShape: ActiveLoaderState =
    initial === 'working' || initial === 'waiting' ? initial : 'thinking';
  const base = CURVES[activeShape];
  const cfg = LOADER_TOKENS.states[activeShape];
  const terminal = initial === 'done' || initial === 'error';
  return {
    state: initial,
    activeShape,
    fromCurve: new Float32Array(base),
    toCurve: new Float32Array(base),
    currentCurve: new Float32Array(base),
    morphMs: LOADER_TOKENS.morphMs,
    headU: 0,
    angle: 0,
    speed: terminal ? 0 : cfg.speed,
    spin: terminal ? 0 : cfg.spin,
    trail: cfg.trail,
    guide: terminal ? 0 : cfg.guide,
    terminalElapsedMs: terminal
      ? LOADER_TOKENS.writeDelayMs + LOADER_TOKENS.writeMs + LOADER_TOKENS.shakeSettleSec * 1000
      : null,
    leavingMark: null,
    loaderAlpha: terminal ? 0 : 1,
    lastNowMs: null,
  };
}

export function setAgentLoaderState(
  engine: AgentLoaderEngine,
  next: AgentLoaderState,
  reducedMotion: boolean,
): void {
  if (engine.state === next) return;
  const prev = engine.state;
  engine.state = next;

  if (reducedMotion) {
    if (next === 'done' || next === 'error') {
      engine.terminalElapsedMs =
        LOADER_TOKENS.writeDelayMs + LOADER_TOKENS.writeMs + LOADER_TOKENS.shakeSettleSec * 1000;
      engine.leavingMark = null;
      engine.loaderAlpha = 0;
      engine.speed = 0;
      engine.spin = 0;
    } else {
      engine.activeShape = next;
      const curve = CURVES[next];
      engine.fromCurve.set(curve);
      engine.toCurve.set(curve);
      engine.currentCurve.set(curve);
      engine.morphMs = LOADER_TOKENS.morphMs;
      engine.headU = 0;
      engine.angle = 0;
      engine.terminalElapsedMs = null;
      engine.leavingMark = null;
      engine.loaderAlpha = 1;
      const cfg = LOADER_TOKENS.states[next];
      engine.speed = cfg.speed;
      engine.spin = 0;
      engine.trail = cfg.trail;
      engine.guide = cfg.guide;
    }
    return;
  }

  if (next === 'done' || next === 'error') {
    engine.terminalElapsedMs = 0;
    engine.leavingMark = null;
    return;
  }

  // Transitioning to an active state (thinking / working / waiting).
  if (prev === 'done' || prev === 'error') {
    engine.leavingMark = { kind: prev, elapsedMs: 0 };
    engine.terminalElapsedMs = null;
    engine.activeShape = next;
    const curve = CURVES[next];
    engine.fromCurve.set(curve);
    engine.toCurve.set(curve);
    engine.currentCurve.set(curve);
    engine.morphMs = LOADER_TOKENS.morphMs;
    const cfg = LOADER_TOKENS.states[next];
    engine.trail = cfg.trail;
    engine.guide = cfg.guide;
    return;
  }

  // Morph smoothly from current interpolated curve to target active shape.
  engine.activeShape = next;
  engine.fromCurve.set(engine.currentCurve);
  engine.toCurve.set(CURVES[next]);
  engine.morphMs = 0;
}

/**
 * Advances the loader state by one animation frame. Returns false once a
 * terminal Done/Error mark has completely settled so the shared rAF can stop.
 */
export function stepAgentLoader(
  engine: AgentLoaderEngine,
  nowMs: number,
  reducedMotion: boolean,
): boolean {
  if (reducedMotion) {
    engine.lastNowMs = null;
    return false;
  }
  const dt =
    engine.lastNowMs === null
      ? 1 / 60
      : Math.max(0.001, Math.min(0.05, (nowMs - engine.lastNowMs) / 1000));
  engine.lastNowMs = nowMs;

  const isTerminal = engine.state === 'done' || engine.state === 'error';
  const rateFactor = engine.state === 'error' ? 16 : engine.state === 'done' ? 4 : 7;
  const follow = Math.min(1, dt * rateFactor);

  if (isTerminal) {
    engine.speed += (0 - engine.speed) * follow;
    engine.spin += (0 - engine.spin) * follow;
    engine.guide += (0 - engine.guide) * follow;
    engine.terminalElapsedMs = (engine.terminalElapsedMs ?? 0) + dt * 1000;
    engine.loaderAlpha = Math.max(0, 1 - engine.terminalElapsedMs / LOADER_TOKENS.fadeOutMs);
  } else {
    const cfg = LOADER_TOKENS.states[engine.activeShape];
    engine.speed += (cfg.speed - engine.speed) * follow;
    engine.spin += (cfg.spin - engine.spin) * follow;
    engine.trail += (cfg.trail - engine.trail) * follow;
    engine.guide += (cfg.guide - engine.guide) * follow;

    if (engine.loaderAlpha < 1) {
      engine.loaderAlpha = Math.min(
        1,
        engine.loaderAlpha + (dt * 1000) / LOADER_TOKENS.returnLoaderMs,
      );
    }
    if (engine.leavingMark) {
      engine.leavingMark.elapsedMs += dt * 1000;
      if (engine.leavingMark.elapsedMs >= LOADER_TOKENS.leaveMarkMs) {
        engine.leavingMark = null;
      }
    }
  }

  // Blend curve points over morphMs.
  if (engine.morphMs < LOADER_TOKENS.morphMs) {
    engine.morphMs = Math.min(LOADER_TOKENS.morphMs, engine.morphMs + dt * 1000);
    const e = easeOutCubic(engine.morphMs / LOADER_TOKENS.morphMs);
    const from = engine.fromCurve;
    const to = engine.toCurve;
    const cur = engine.currentCurve;
    for (let i = 0; i < cur.length; i++) {
      cur[i] = from[i]! + (to[i]! - from[i]!) * e;
    }
  }

  // Advance head by arc length and rotate smoothly.
  if (engine.loaderAlpha > 0.001) {
    const curveLen = Math.max(1, measureClosedLength(engine.currentCurve));
    engine.headU = (engine.headU + (engine.speed * dt) / curveLen) % 1;
    if (Math.abs(engine.spin) > 1e-4) {
      engine.angle = (engine.angle + engine.spin * dt) % (Math.PI * 2);
    } else if (Math.abs(engine.angle) > 1e-4) {
      // Ease angle smoothly back to upright 0 when leaving spinning Working state.
      let diff = -engine.angle;
      if (diff > Math.PI) diff -= Math.PI * 2;
      if (diff < -Math.PI) diff += Math.PI * 2;
      engine.angle += diff * Math.min(1, dt * 6);
      if (Math.abs(engine.angle) < 0.002) engine.angle = 0;
    }
  }

  if (isTerminal) {
    const elapsed = engine.terminalElapsedMs ?? 0;
    const totalMs =
      engine.state === 'error'
        ? LOADER_TOKENS.writeDelayMs + LOADER_TOKENS.writeMs + LOADER_TOKENS.shakeSettleSec * 1000
        : LOADER_TOKENS.writeDelayMs + LOADER_TOKENS.writeMs;
    if (elapsed >= totalMs && engine.loaderAlpha <= 0.001) {
      engine.lastNowMs = null;
      return false;
    }
  }
  return true;
}

function drawTick(ctx: CanvasRenderingContext2D, progress: number, color: string): void {
  const p = Math.max(0, Math.min(1, progress));
  if (p <= 0) return;
  const x0 = 17;
  const y0 = 33;
  const x1 = 27;
  const y1 = 43;
  const x2 = 47;
  const y2 = 22;
  const len1 = Math.hypot(x1 - x0, y1 - y0);
  const len2 = Math.hypot(x2 - x1, y2 - y1);
  const drawn = p * (len1 + len2);

  ctx.strokeStyle = color;
  ctx.lineWidth = LOADER_TOKENS.markWidth;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.beginPath();
  ctx.moveTo(x0, y0);
  if (drawn <= len1) {
    const u = drawn / len1;
    ctx.lineTo(x0 + (x1 - x0) * u, y0 + (y1 - y0) * u);
  } else {
    ctx.lineTo(x1, y1);
    const u = Math.min(1, (drawn - len1) / len2);
    ctx.lineTo(x1 + (x2 - x1) * u, y1 + (y2 - y1) * u);
  }
  ctx.stroke();
}

function drawCross(
  ctx: CanvasRenderingContext2D,
  progress: number,
  shakeDx: number,
  color: string,
): void {
  const p = Math.max(0, Math.min(1, progress));
  if (p <= 0) return;
  ctx.strokeStyle = color;
  ctx.lineWidth = LOADER_TOKENS.markWidth;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';

  const p1 = Math.min(1, p * 2);
  ctx.beginPath();
  ctx.moveTo(21 + shakeDx, 21);
  ctx.lineTo(21 + (43 - 21) * p1 + shakeDx, 21 + (43 - 21) * p1);
  ctx.stroke();

  if (p > 0.5) {
    const p2 = Math.min(1, (p - 0.5) * 2);
    ctx.beginPath();
    ctx.moveTo(43 + shakeDx, 21);
    ctx.lineTo(43 + (21 - 43) * p2 + shakeDx, 21 + (43 - 21) * p2);
    ctx.stroke();
  }
}

export function drawAgentLoader(
  ctx: CanvasRenderingContext2D,
  size: number,
  engine: AgentLoaderEngine,
  inkHex: string,
  surfaceHex: string,
  reducedMotion: boolean,
): void {
  const scale = size / LOADER_TOKENS.grid;
  const cx = LOADER_TOKENS.center;
  const cy = LOADER_TOKENS.center;

  ctx.save();
  ctx.scale(scale, scale);
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';

  // 1. Active / fading closed curve with opaque surface-to-ink mixed trail.
  if (engine.loaderAlpha > 0.005) {
    const pts = engine.currentCurve;
    const count = LOADER_TOKENS.samples;
    const cosA = Math.cos(engine.angle);
    const sinA = Math.sin(engine.angle);
    const px = (i: number) => {
      const idx = ((i % count) + count) % count;
      const x = pts[idx * 2]!;
      const y = pts[idx * 2 + 1]!;
      return cx + x * cosA - y * sinA;
    };
    const py = (i: number) => {
      const idx = ((i % count) + count) % count;
      const x = pts[idx * 2]!;
      const y = pts[idx * 2 + 1]!;
      return cy + x * sinA + y * cosA;
    };

    const guideTone = LOADER_TOKENS.guideTone * engine.guide * engine.loaderAlpha;
    ctx.strokeStyle = mixHexOpaque(surfaceHex, inkHex, guideTone);
    ctx.lineWidth = LOADER_TOKENS.guideWidth;
    ctx.beginPath();
    ctx.moveTo(px(0), py(0));
    for (let i = 1; i < count; i++) {
      ctx.lineTo(px(i), py(i));
    }
    ctx.closePath();
    ctx.stroke();

    if (reducedMotion) {
      // Static resting head at the top apex.
      ctx.strokeStyle = mixHexOpaque(surfaceHex, inkHex, engine.loaderAlpha);
      ctx.lineWidth = LOADER_TOKENS.headWidth;
      ctx.beginPath();
      ctx.moveTo(px(0), py(0));
      ctx.lineTo(px(1), py(1));
      ctx.stroke();
    } else {
      const trailSamples = Math.max(8, Math.round(count * engine.trail));
      const headFloat = engine.headU * count;
      const tailStart = headFloat - trailSamples;
      for (let step = 0; step < trailSamples; step++) {
        const s = (step + 1) / trailSamples;
        const i0 = Math.floor(tailStart + step);
        const i1 = i0 + 1;
        const rawTone =
          (LOADER_TOKENS.guideTone + (1 - LOADER_TOKENS.guideTone) * s ** LOADER_TOKENS.fadeCurve) *
          (0.6 + 0.4 * engine.guide);
        const tone = Math.max(guideTone, Math.min(1, rawTone * engine.loaderAlpha));
        ctx.strokeStyle = mixHexOpaque(surfaceHex, inkHex, tone);
        ctx.lineWidth =
          LOADER_TOKENS.guideWidth +
          (LOADER_TOKENS.headWidth - LOADER_TOKENS.guideWidth) * s ** LOADER_TOKENS.widthCurve;
        ctx.beginPath();
        ctx.moveTo(px(i0), py(i0));
        ctx.lineTo(px(i1), py(i1));
        ctx.stroke();
      }
    }
  }

  // 2. Terminal Done / Error mark (stroke-by-stroke write + cross shake).
  if (engine.state === 'done' || engine.state === 'error') {
    const elapsed = engine.terminalElapsedMs ?? 0;
    const writeProgress = reducedMotion
      ? 1
      : easeOutCubic((elapsed - LOADER_TOKENS.writeDelayMs) / LOADER_TOKENS.writeMs);
    if (writeProgress > 0) {
      const color = mixHexOpaque(surfaceHex, inkHex, 1);
      if (engine.state === 'done') {
        drawTick(ctx, writeProgress, color);
      } else {
        const shakeElapsedSec = Math.max(
          0,
          (elapsed - LOADER_TOKENS.writeDelayMs - LOADER_TOKENS.writeMs) / 1000,
        );
        const shakeDx =
          reducedMotion || shakeElapsedSec <= 0
            ? 0
            : LOADER_TOKENS.shakeAmp *
              Math.sin(2 * Math.PI * LOADER_TOKENS.shakeFreqHz * shakeElapsedSec) *
              Math.exp(-LOADER_TOKENS.shakeDecay * shakeElapsedSec);
        drawCross(ctx, writeProgress, shakeDx, color);
      }
    }
  } else if (engine.leavingMark) {
    const fade = Math.max(0, 1 - engine.leavingMark.elapsedMs / LOADER_TOKENS.leaveMarkMs);
    if (fade > 0.01) {
      const color = mixHexOpaque(surfaceHex, inkHex, fade);
      if (engine.leavingMark.kind === 'done') {
        drawTick(ctx, 1, color);
      } else {
        drawCross(ctx, 1, 0, color);
      }
    }
  }

  ctx.restore();
}
