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
  terminalHoldMs: 500,
  activeFrameMs: 33,
  waitingFrameMs: 50,
  sizeRatio: 1.5,
  states: {
    thinking: { speed: 60, spin: 0, trail: 0.28, guide: 1.0 },
    working: { speed: 96, spin: 0.9, trail: 0.22, guide: 1.0 },
    waiting: { speed: 26, spin: 0, trail: 0.42, guide: 0.6 },
  },
} as const;

type Point = readonly [number, number];
type Rgb = readonly [number, number, number];

const TRAIL_SEGMENTS = 28;
const TERMINAL_SETTLED_MS =
  LOADER_TOKENS.writeDelayMs + LOADER_TOKENS.writeMs + LOADER_TOKENS.shakeSettleSec * 1000;

function parseHexRgb(color: string): Rgb {
  const m = /^#([0-9a-f]{6})/i.exec(color.trim());
  if (!m) return [0.08, 0.08, 0.08];
  const hex = m[1]!;
  return [
    parseInt(hex.slice(0, 2), 16) / 255,
    parseInt(hex.slice(2, 4), 16) / 255,
    parseInt(hex.slice(4, 6), 16) / 255,
  ];
}

function mixRgbOpaque(surface: Rgb, ink: Rgb, weight: number): string {
  const w = Math.max(0, Math.min(1, weight));
  return `rgb(${Math.round((surface[0] + (ink[0] - surface[0]) * w) * 255)}, ${Math.round((surface[1] + (ink[1] - surface[1]) * w) * 255)}, ${Math.round((surface[2] + (ink[2] - surface[2]) * w) * 255)})`;
}

export function mixHexOpaque(surfaceHex: string, inkHex: string, weight: number): string {
  return mixRgbOpaque(parseHexRgb(surfaceHex), parseHexRgb(inkHex), weight);
}

function measureClosedCurve(pts: Float32Array): number {
  const count = LOADER_TOKENS.samples;
  let total = 0;
  for (let i = 0; i < count; i++) {
    const j = (i + 1) % count;
    total += Math.hypot(pts[j * 2]! - pts[i * 2]!, pts[j * 2 + 1]! - pts[i * 2 + 1]!);
  }
  return Math.max(1, total);
}

const easeOutCubic = (t: number) => 1 - (1 - Math.max(0, Math.min(1, t))) ** 3;

function buildNormalizedCurve(raw: readonly Point[], maxRadius: number): Float32Array {
  let peakR = 0;
  for (const [x, y] of raw) peakR = Math.max(peakR, Math.hypot(x, y));
  const scale = peakR > 1e-6 ? maxRadius / peakR : 1;
  const scaled: Point[] = raw.map(([x, y]) => [x * scale, y * scale]);

  let topIdx = 0;
  let best = Number.POSITIVE_INFINITY;
  for (let i = 0; i < scaled.length; i++) {
    const score = scaled[i]![1] + Math.abs(scaled[i]![0]) * 0.15;
    if (score < best) {
      best = score;
      topIdx = i;
    }
  }
  const n = scaled.length;
  const cum = new Float64Array(n + 1);
  let total = 0;
  for (let i = 0; i < n; i++) {
    const a = scaled[(topIdx + i) % n]!;
    const b = scaled[(topIdx + i + 1) % n]!;
    total += Math.hypot(b[0] - a[0], b[1] - a[1]);
    cum[i + 1] = total;
  }
  const count = LOADER_TOKENS.samples;
  const out = new Float32Array(count * 2);
  if (total <= 1e-6) return out;
  let seg = 0;
  for (let i = 0; i < count; i++) {
    const target = (i / count) * total;
    while (seg + 1 < n && cum[seg + 1]! < target) seg += 1;
    const u = (target - cum[seg]!) / Math.max(1e-6, cum[seg + 1]! - cum[seg]!);
    const a = scaled[(topIdx + seg) % n]!;
    const b = scaled[(topIdx + seg + 1) % n]!;
    out[i * 2] = a[0] + (b[0] - a[0]) * u;
    out[i * 2 + 1] = a[1] + (b[1] - a[1]) * u;
  }
  return out;
}

const CURVES: Record<ActiveLoaderState, Float32Array> = {
  thinking: buildNormalizedCurve(
    Array.from({ length: 480 }, (_, i): Point => {
      const a = -Math.PI / 2 + (i / 480) * Math.PI * 2;
      const r =
        20.6 + 4.8 * Math.cos(4 * (a + Math.PI / 2)) - 0.9 * Math.cos(8 * (a + Math.PI / 2));
      return [r * Math.cos(a), r * Math.sin(a)];
    }),
    25.6,
  ),
  working: buildNormalizedCurve(
    Array.from({ length: 720 }, (_, i): Point => {
      const t = (i / 720) * Math.PI * 6;
      const x = 2 * Math.cos(t) + 4.2 * Math.cos((2 / 3) * t);
      const y = 2 * Math.sin(t) - 4.2 * Math.sin((2 / 3) * t);
      // Orient clockwise in y-down space with a petal apex at 12 o'clock.
      return [-y, -x];
    }),
    25.8,
  ),
  waiting: buildNormalizedCurve(
    Array.from({ length: 480 }, (_, i): Point => {
      const a = -Math.PI / 2 + (i / 480) * Math.PI * 2;
      const inv = 2 / 2.6;
      const c = Math.cos(a);
      const s = Math.sin(a);
      return [Math.sign(c) * Math.abs(c) ** inv, Math.sign(s) * Math.abs(s) ** inv];
    }),
    22.8,
  ),
};

const CURVE_LENGTHS: Record<ActiveLoaderState, number> = {
  thinking: measureClosedCurve(CURVES.thinking),
  working: measureClosedCurve(CURVES.working),
  waiting: measureClosedCurve(CURVES.waiting),
};

export interface AgentLoaderEngine {
  state: AgentLoaderState;
  activeShape: ActiveLoaderState;
  fromCurve: Float32Array;
  toCurve: Float32Array;
  currentCurve: Float32Array;
  curveLength: number;
  morphMs: number;
  headU: number;
  angle: number;
  speed: number;
  spin: number;
  trail: number;
  guide: number;
  terminalElapsedMs: number | null;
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
    curveLength: CURVE_LENGTHS[activeShape],
    morphMs: LOADER_TOKENS.morphMs,
    headU: 0,
    angle: 0,
    speed: terminal ? 0 : cfg.speed,
    spin: terminal ? 0 : cfg.spin,
    trail: cfg.trail,
    guide: terminal ? 0 : cfg.guide,
    terminalElapsedMs: terminal ? TERMINAL_SETTLED_MS : null,
    leavingMark: null,
    loaderAlpha: terminal ? 0 : 1,
    lastNowMs: null,
  };
}

function isTerminalSettled(engine: AgentLoaderEngine): boolean {
  if (engine.state !== 'done' && engine.state !== 'error') return false;
  const totalMs =
    engine.state === 'error'
      ? TERMINAL_SETTLED_MS
      : LOADER_TOKENS.writeDelayMs + LOADER_TOKENS.writeMs;
  return (engine.terminalElapsedMs ?? 0) >= totalMs && engine.loaderAlpha <= 0.001;
}

export function setAgentLoaderState(
  engine: AgentLoaderEngine,
  next: AgentLoaderState,
  reducedMotion: boolean,
): void {
  if (engine.state === next && !reducedMotion) return;
  const prev = engine.state;
  engine.state = next;

  if (reducedMotion) {
    if (next === 'done' || next === 'error') {
      engine.terminalElapsedMs = TERMINAL_SETTLED_MS;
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
      engine.curveLength = CURVE_LENGTHS[next];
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

  engine.activeShape = next;
  if (prev === 'done' || prev === 'error') {
    engine.leavingMark = { kind: prev, elapsedMs: 0 };
    engine.terminalElapsedMs = null;
    const curve = CURVES[next];
    engine.fromCurve.set(curve);
    engine.toCurve.set(curve);
    engine.currentCurve.set(curve);
    engine.curveLength = CURVE_LENGTHS[next];
    engine.morphMs = LOADER_TOKENS.morphMs;
    const cfg = LOADER_TOKENS.states[next];
    engine.trail = cfg.trail;
    engine.guide = cfg.guide;
    return;
  }

  engine.fromCurve.set(engine.currentCurve);
  engine.toCurve.set(CURVES[next]);
  engine.morphMs = 0;
}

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
      : Math.max(0.001, Math.min(0.08, (nowMs - engine.lastNowMs) / 1000));
  engine.lastNowMs = nowMs;

  const isTerminal = engine.state === 'done' || engine.state === 'error';
  const follow = Math.min(
    1,
    dt * (engine.state === 'error' ? 16 : engine.state === 'done' ? 4 : 7),
  );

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
      if (engine.leavingMark.elapsedMs >= LOADER_TOKENS.leaveMarkMs) engine.leavingMark = null;
    }
  }

  if (engine.morphMs < LOADER_TOKENS.morphMs) {
    engine.morphMs = Math.min(LOADER_TOKENS.morphMs, engine.morphMs + dt * 1000);
    const e = easeOutCubic(engine.morphMs / LOADER_TOKENS.morphMs);
    const { fromCurve: from, toCurve: to, currentCurve: cur } = engine;
    for (let i = 0; i < cur.length; i++) cur[i] = from[i]! + (to[i]! - from[i]!) * e;
    engine.curveLength =
      engine.morphMs >= LOADER_TOKENS.morphMs
        ? CURVE_LENGTHS[engine.activeShape]
        : measureClosedCurve(cur);
  }

  if (engine.loaderAlpha > 0.001) {
    engine.headU = (engine.headU + (engine.speed * dt) / engine.curveLength) % 1;
    if (Math.abs(engine.spin) > 0.01) {
      engine.angle = (engine.angle + engine.spin * dt) % (Math.PI * 2);
    } else {
      engine.spin = 0;
      if (Math.abs(engine.angle) > 0.002) {
        let diff = -engine.angle;
        if (diff > Math.PI) diff -= Math.PI * 2;
        if (diff < -Math.PI) diff += Math.PI * 2;
        engine.angle += diff * Math.min(1, dt * 6);
        if (Math.abs(engine.angle) < 0.003) engine.angle = 0;
      }
    }
  }

  if (isTerminal) {
    const totalMs =
      engine.state === 'error'
        ? TERMINAL_SETTLED_MS
        : LOADER_TOKENS.writeDelayMs + LOADER_TOKENS.writeMs;
    if ((engine.terminalElapsedMs ?? 0) >= totalMs && engine.loaderAlpha <= 0.001) {
      engine.lastNowMs = null;
      return false;
    }
  }
  return true;
}

function drawMark(
  ctx: CanvasRenderingContext2D,
  kind: 'done' | 'error',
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
  if (kind === 'done') {
    const len1 = Math.hypot(10, 10);
    const len2 = Math.hypot(20, -21);
    const drawn = p * (len1 + len2);
    ctx.beginPath();
    ctx.moveTo(17, 33);
    if (drawn <= len1) {
      const u = drawn / len1;
      ctx.lineTo(17 + 10 * u, 33 + 10 * u);
    } else {
      ctx.lineTo(27, 43);
      const u = Math.min(1, (drawn - len1) / len2);
      ctx.lineTo(27 + 20 * u, 43 - 21 * u);
    }
    ctx.stroke();
    return;
  }
  const p1 = Math.min(1, p * 2);
  ctx.beginPath();
  ctx.moveTo(21 + shakeDx, 21);
  ctx.lineTo(21 + 22 * p1 + shakeDx, 21 + 22 * p1);
  ctx.stroke();
  if (p > 0.5) {
    const p2 = Math.min(1, (p - 0.5) * 2);
    ctx.beginPath();
    ctx.moveTo(43 + shakeDx, 21);
    ctx.lineTo(43 - 22 * p2 + shakeDx, 21 + 22 * p2);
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
  const surfaceRgb = parseHexRgb(surfaceHex);
  const inkRgb = parseHexRgb(inkHex);

  ctx.save();
  ctx.scale(scale, scale);
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';

  if (engine.loaderAlpha > 0.005) {
    const pts = engine.currentCurve;
    const count = LOADER_TOKENS.samples;
    const cosA = Math.cos(engine.angle);
    const sinA = Math.sin(engine.angle);
    const px = (i: number) => {
      const idx = ((i % count) + count) % count;
      return cx + pts[idx * 2]! * cosA - pts[idx * 2 + 1]! * sinA;
    };
    const py = (i: number) => {
      const idx = ((i % count) + count) % count;
      return cy + pts[idx * 2]! * sinA + pts[idx * 2 + 1]! * cosA;
    };
    const sampleAt = (pos: number): [number, number] => {
      const i0 = Math.floor(pos);
      const frac = pos - i0;
      const a = ((i0 % count) + count) % count;
      const b = (a + 1) % count;
      const lx = pts[a * 2]! + (pts[b * 2]! - pts[a * 2]!) * frac;
      const ly = pts[a * 2 + 1]! + (pts[b * 2 + 1]! - pts[a * 2 + 1]!) * frac;
      return [cx + lx * cosA - ly * sinA, cy + lx * sinA + ly * cosA];
    };

    const guideTone = reducedMotion
      ? Math.max(0.42, 0.52 * engine.guide) * engine.loaderAlpha
      : LOADER_TOKENS.guideTone * engine.guide * engine.loaderAlpha;
    ctx.strokeStyle = mixRgbOpaque(surfaceRgb, inkRgb, guideTone);
    ctx.lineWidth = LOADER_TOKENS.guideWidth;
    ctx.beginPath();
    ctx.moveTo(px(0), py(0));
    for (let i = 1; i < count; i++) ctx.lineTo(px(i), py(i));
    ctx.closePath();
    ctx.stroke();

    if (reducedMotion) {
      const restArc = Math.max(6, Math.round(count * 0.14));
      ctx.strokeStyle = mixRgbOpaque(surfaceRgb, inkRgb, engine.loaderAlpha);
      ctx.lineWidth = LOADER_TOKENS.headWidth;
      ctx.beginPath();
      ctx.moveTo(px(0), py(0));
      for (let i = 1; i <= restArc; i++) ctx.lineTo(px(i), py(i));
      ctx.stroke();
    } else {
      const trailSpan = count * engine.trail;
      const tailStart = engine.headU * count - trailSpan;
      const stepSpan = trailSpan / TRAIL_SEGMENTS;
      let [prevX, prevY] = sampleAt(tailStart);
      for (let step = 0; step < TRAIL_SEGMENTS; step++) {
        const s = (step + 1) / TRAIL_SEGMENTS;
        const [nextX, nextY] = sampleAt(tailStart + stepSpan * (step + 1));
        const rawTone =
          (LOADER_TOKENS.guideTone + (1 - LOADER_TOKENS.guideTone) * s ** LOADER_TOKENS.fadeCurve) *
          (0.6 + 0.4 * engine.guide);
        ctx.strokeStyle = mixRgbOpaque(
          surfaceRgb,
          inkRgb,
          Math.max(guideTone, Math.min(1, rawTone * engine.loaderAlpha)),
        );
        ctx.lineWidth =
          LOADER_TOKENS.guideWidth +
          (LOADER_TOKENS.headWidth - LOADER_TOKENS.guideWidth) * s ** LOADER_TOKENS.widthCurve;
        ctx.beginPath();
        ctx.moveTo(prevX, prevY);
        ctx.lineTo(nextX, nextY);
        ctx.stroke();
        prevX = nextX;
        prevY = nextY;
      }
    }
  }

  if (engine.state === 'done' || engine.state === 'error') {
    const elapsed = engine.terminalElapsedMs ?? 0;
    const writeProgress = reducedMotion
      ? 1
      : easeOutCubic((elapsed - LOADER_TOKENS.writeDelayMs) / LOADER_TOKENS.writeMs);
    if (writeProgress > 0) {
      const shakeSec = Math.max(
        0,
        (elapsed - LOADER_TOKENS.writeDelayMs - LOADER_TOKENS.writeMs) / 1000,
      );
      const shakeDx =
        engine.state === 'error' && !reducedMotion && shakeSec > 0
          ? LOADER_TOKENS.shakeAmp *
            Math.sin(2 * Math.PI * LOADER_TOKENS.shakeFreqHz * shakeSec) *
            Math.exp(-LOADER_TOKENS.shakeDecay * shakeSec)
          : 0;
      drawMark(ctx, engine.state, writeProgress, shakeDx, mixRgbOpaque(surfaceRgb, inkRgb, 1));
    }
  } else if (engine.leavingMark) {
    const fade = Math.max(0, 1 - engine.leavingMark.elapsedMs / LOADER_TOKENS.leaveMarkMs);
    if (fade > 0.01) {
      drawMark(ctx, engine.leavingMark.kind, 1, 0, mixRgbOpaque(surfaceRgb, inkRgb, fade));
    }
  }

  ctx.restore();
}

export function createAgentLoaderDriver(options: {
  initialState: AgentLoaderState;
  isStill: () => boolean;
  subscribeFrame: (cb: (nowMs: number) => boolean) => () => void;
  onFrame: (nowMs: number) => void;
  onSettled?: (state: 'done' | 'error') => void;
}) {
  const engine = createAgentLoaderEngine(options.initialState);
  let unsub: (() => void) | null = null;
  let settledReported: 'done' | 'error' | null = null;
  let lastDrawMs: number | null = null;

  const isSteadyWaiting = () =>
    engine.state === 'waiting' &&
    engine.morphMs >= LOADER_TOKENS.morphMs &&
    engine.loaderAlpha >= 0.999 &&
    engine.leavingMark === null &&
    Math.abs(engine.angle) < 1e-3;

  const stop = () => {
    if (unsub) {
      unsub();
      unsub = null;
    }
    lastDrawMs = null;
  };

  const notifySettled = (state: AgentLoaderState) => {
    if ((state === 'done' || state === 'error') && settledReported !== state) {
      settledReported = state;
      options.onSettled?.(state);
    }
  };

  const ensureRunning = () => {
    if (options.isStill() || unsub) return;
    unsub = options.subscribeFrame((nowMs) => {
      const minInterval = isSteadyWaiting()
        ? LOADER_TOKENS.waitingFrameMs
        : LOADER_TOKENS.activeFrameMs;
      if (lastDrawMs !== null && nowMs - lastDrawMs < minInterval) return true;
      lastDrawMs = nowMs;
      let alive = false;
      let threw = true;
      try {
        alive = stepAgentLoader(engine, nowMs, options.isStill());
        options.onFrame(nowMs);
        threw = false;
        return alive;
      } finally {
        if (threw || !alive) {
          unsub = null;
          lastDrawMs = null;
          if (!threw) notifySettled(engine.state);
        }
      }
    });
  };

  const sync = (next: AgentLoaderState, isStill: boolean) => {
    if (next !== 'done' && next !== 'error') settledReported = null;
    lastDrawMs = null;
    setAgentLoaderState(engine, next, isStill);
    if (isStill || isTerminalSettled(engine)) {
      stop();
      notifySettled(next);
    } else {
      ensureRunning();
    }
  };

  return { engine, sync, stop };
}
