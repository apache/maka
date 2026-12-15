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

export type StreamEffectKind = 'softEdge' | 'decode' | 'pixelTrail' | 'blurIn' | 'rise';
export type StreamUnitKind = 'letter' | 'word' | 'phrase';

export interface StreamRevealConfig {
  active: boolean;
  effect: StreamEffectKind;
  unit: StreamUnitKind;
  speed?: number;
  edge?: number;
  tint?: number;
  hueSpan?: number;
  tail?: number;
  flickerMs?: number;
  strength?: number;
  blurDurationMs?: number;
  blurEm?: number;
  riseDurationMs?: number;
  riseEm?: number;
  riseBlurEm?: number;
}

export const STREAM_TOKENS = {
  speedCharsPerSec: 110,
  minSpeedRatio: 0.4,
  backlogTargetSec: 0.4,
  rateSmoothing: 5,
  drainDurationSec: 0.3,
  reducedFadeMs: 150,
  softEdge: {
    edgeLetters: 18,
    tint: 0,
    hueSpanDeg: 140,
    lightL: 0.62,
    lightC: 0.21,
    darkL: 0.8,
    darkC: 0.15,
  },
  decode: {
    tailLetters: 7,
    flickerMs: 55,
    strength: 0.48,
    hueSpanDeg: 120,
    lightL: 0.62,
    lightC: 0.21,
    darkL: 0.8,
    darkC: 0.15,
  },
  blurIn: {
    durationMs: 400,
    blurClearFraction: 0.6,
    blurEm: 0.09,
  },
  rise: {
    durationMs: 500,
    distanceEm: 0.13,
    blurEm: 0.06,
  },
  wait: {
    skipThresholdMs: 300,
    enterMs: 280,
    enterScale: 0.9,
    exitMs: 200,
    shimmerCycleMs: 1600,
    sizeRatio: 1.5,
    markGrid: 16,
    markGuideAlpha: 0.24,
    markGuideWidth: 1.35,
    markCycleMs: 1800,
    markTrailSteps: 40,
  },
} as const;

export const CHAT_STREAM_PRESET = {
  effect: 'blurIn' as const,
  unit: 'word' as const,
  speed: STREAM_TOKENS.speedCharsPerSec,
  blurDurationMs: STREAM_TOKENS.blurIn.durationMs,
  blurEm: STREAM_TOKENS.blurIn.blurEm,
};

export const THINKING_STREAM_PRESET = {
  effect: 'softEdge' as const,
  unit: 'letter' as const,
  speed: STREAM_TOKENS.speedCharsPerSec,
  edge: STREAM_TOKENS.softEdge.edgeLetters,
  tint: STREAM_TOKENS.softEdge.tint,
  hueSpan: STREAM_TOKENS.softEdge.hueSpanDeg,
};

export const TERMINAL_STREAM_PRESET = {
  effect: 'decode' as const,
  unit: 'letter' as const,
  speed: STREAM_TOKENS.speedCharsPerSec,
  tail: STREAM_TOKENS.decode.tailLetters,
  flickerMs: STREAM_TOKENS.decode.flickerMs,
  strength: STREAM_TOKENS.decode.strength,
};

export const SHORT_TEXT_STREAM_PRESET = {
  effect: 'rise' as const,
  unit: 'phrase' as const,
  speed: STREAM_TOKENS.speedCharsPerSec,
  riseDurationMs: STREAM_TOKENS.rise.durationMs,
  riseEm: STREAM_TOKENS.rise.distanceEm,
  riseBlurEm: STREAM_TOKENS.rise.blurEm,
};

type FrameCallback = (nowMs: number) => boolean;

const frameSubscribers = new Set<FrameCallback>();
let frameHandle: number | null = null;

function runSharedFrame(nowMs: number) {
  frameHandle = null;
  const snapshot = [...frameSubscribers];
  for (const cb of snapshot) {
    if (!frameSubscribers.has(cb)) continue;
    let keep = false;
    try {
      keep = cb(nowMs);
    } catch {
      keep = false;
    }
    if (!keep) frameSubscribers.delete(cb);
  }
  if (frameSubscribers.size > 0) {
    frameHandle = requestAnimationFrame(runSharedFrame);
  }
}

/** Subscribes to the single page-wide animation-frame loop; stops when idle. */
export function subscribeStreamFrame(cb: FrameCallback): () => void {
  frameSubscribers.add(cb);
  if (frameHandle === null) {
    frameHandle = requestAnimationFrame(runSharedFrame);
  }
  return () => {
    frameSubscribers.delete(cb);
    if (frameSubscribers.size === 0 && frameHandle !== null) {
      cancelAnimationFrame(frameHandle);
      frameHandle = null;
    }
  };
}

export function nowTimestampMs(): number {
  return typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();
}

/** Exact CSS cubic-bezier(0, 0, 0.2, 1) ease-out curve. */
export function easeOutCubicBezier(x: number): number {
  const clamped = Math.max(0, Math.min(1, x));
  let t = clamped;
  for (let i = 0; i < 6; i++) {
    const bx = 0.6 * t * t + 0.4 * t * t * t;
    const dx = 1.2 * t + 1.2 * t * t;
    if (Math.abs(dx) < 1e-6) break;
    t = Math.max(0, Math.min(1, t - (bx - clamped) / dx));
  }
  return Math.max(0, Math.min(1, 3 * t * t - 2 * t * t * t));
}

const CJK_RE =
  /[\u2e80-\u2fff\u3040-\u30ff\u31f0-\u31ff\u3400-\u4dbf\u4e00-\u9fff\uac00-\ud7af\uf900-\ufaff\uff66-\uff9f]/;
const CLOSING_PUNCT = new Set(Array.from(',.;:!?)]}\'"’”、。，；：！？》）】」』…'));
const PHRASE_END = new Set(Array.from(',.;:!?，。；：！？'));

export function isCjkChar(ch: string): boolean {
  return CJK_RE.test(ch);
}

/** Next whole unit end index (UTF-16 index) in `text` starting at `start`. */
export function nextStreamUnitEnd(
  text: string,
  start: number,
  unit: StreamUnitKind,
  active: boolean,
): { end: number; chars: number } | null {
  if (start >= text.length) return null;
  const cp = text.codePointAt(start)!;
  const first = String.fromCodePoint(cp);
  const firstLen = first.length;

  if (unit === 'letter') {
    let end = start + firstLen;
    let chars = 1;
    while (end < text.length) {
      const ncp = text.codePointAt(end)!;
      if ((ncp >= 0x0300 && ncp <= 0x036f) || (ncp >= 0xfe20 && ncp <= 0xfe2f)) {
        end += String.fromCodePoint(ncp).length;
        chars += 1;
      } else break;
    }
    return { end, chars };
  }

  if (unit === 'word') {
    if (/\s/.test(first)) {
      let end = start;
      let chars = 0;
      while (end < text.length && /\s/.test(text[end]!)) {
        end += 1;
        chars += 1;
      }
      return { end, chars };
    }
    if (isCjkChar(first)) {
      let end = start + firstLen;
      let chars = 1;
      while (end < text.length && CLOSING_PUNCT.has(text[end]!)) {
        end += 1;
        chars += 1;
      }
      return { end, chars };
    }
    let end = start;
    let chars = 0;
    while (end < text.length) {
      const ch = String.fromCodePoint(text.codePointAt(end)!);
      if (/\s/.test(ch) || isCjkChar(ch)) break;
      end += ch.length;
      chars += 1;
    }
    while (end < text.length && (text[end] === ' ' || text[end] === '\t')) {
      end += 1;
      chars += 1;
    }
    return { end, chars };
  }

  // Phrase: hold until punctuation or newline arrives while active.
  let end = start;
  let chars = 0;
  let found = false;
  while (end < text.length) {
    const ch = String.fromCodePoint(text.codePointAt(end)!);
    end += ch.length;
    chars += 1;
    if (PHRASE_END.has(ch) || ch === '\n') {
      while (
        end < text.length &&
        (CLOSING_PUNCT.has(text[end]!) || text[end] === ' ' || text[end] === '\t')
      ) {
        end += 1;
        chars += 1;
      }
      found = true;
      break;
    }
  }
  return found || !active ? { end, chars } : null;
}

const DECODE_WIDE = 'acenorsuvxz0235689=+*';
const DECODE_NARROW = 'il1!:;|.';
const DECODE_NARROW_SET = new Set(Array.from('ijlftriI1!.,;:\'"|()[]-'));
const DECODE_CJK =
  '的一是在不了有和人这中大为上个国我以要他时来用们生到作地于出就分对成会可主发年动同工也能下过子说产种面而方后多定行学法所';

export function pickDecodeStandin(real: string, pos: number, tick: number): string {
  let h = (Math.imul(pos | 0, 2654435761) ^ Math.imul(tick | 0, 2246822519)) >>> 0;
  h = Math.imul(h ^ (h >>> 15), 2246822519) >>> 0;
  h = (h ^ (h >>> 13)) >>> 0;
  if (isCjkChar(real)) return DECODE_CJK[h % DECODE_CJK.length]!;
  if (DECODE_NARROW_SET.has(real)) return DECODE_NARROW[h % DECODE_NARROW.length]!;
  return DECODE_WIDE[h % DECODE_WIDE.length]!;
}

function srgbToLinear(v: number): number {
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
}

function linearToSrgb(v: number): number {
  const c = Math.max(0, Math.min(1, v));
  return c <= 0.0031308 ? c * 12.92 : 1.055 * c ** (1 / 2.4) - 0.055;
}

export function parseHexRgb(color: string): [number, number, number] {
  const m = /^#([0-9a-f]{6})/i.exec(color.trim());
  if (!m) return [0.08, 0.08, 0.08];
  const hex = m[1]!;
  return [
    parseInt(hex.slice(0, 2), 16) / 255,
    parseInt(hex.slice(2, 4), 16) / 255,
    parseInt(hex.slice(4, 6), 16) / 255,
  ];
}

export function hexWithAlpha(color: string, alpha: number): string {
  const [r, g, b] = parseHexRgb(color);
  const aa = Math.max(0, Math.min(1, alpha));
  return `rgba(${Math.round(r * 255)}, ${Math.round(g * 255)}, ${Math.round(b * 255)}, ${aa.toFixed(3)})`;
}

function rgbToOklab(r: number, g: number, b: number): [number, number, number] {
  const lr = srgbToLinear(r);
  const lg = srgbToLinear(g);
  const lb = srgbToLinear(b);
  const l = Math.cbrt(0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb);
  const m = Math.cbrt(0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb);
  const s = Math.cbrt(0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

function oklabToRgbaCss(L: number, a: number, b: number, alpha: number): string {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const r = Math.round(linearToSrgb(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s) * 255);
  const g = Math.round(linearToSrgb(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s) * 255);
  const bl = Math.round(linearToSrgb(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s) * 255);
  const aa = Math.max(0, Math.min(1, alpha));
  return `rgba(${r}, ${g}, ${bl}, ${aa.toFixed(3)})`;
}

export function oklchToRgbaCss(L: number, C: number, hDeg: number, alpha: number): string {
  const rad = (hDeg * Math.PI) / 180;
  return oklabToRgbaCss(L, C * Math.cos(rad), C * Math.sin(rad), alpha);
}

export function mixHexWithOklch(
  baseHex: string,
  L: number,
  C: number,
  hDeg: number,
  mixWeight: number,
  alpha: number,
): string {
  const [r, g, b] = parseHexRgb(baseHex);
  const [bL, bA, bB] = rgbToOklab(r, g, b);
  const rad = (hDeg * Math.PI) / 180;
  const aA = C * Math.cos(rad);
  const aB = C * Math.sin(rad);
  const w = Math.max(0, Math.min(1, mixWeight));
  return oklabToRgbaCss(bL + (L - bL) * w, bA + (aA - bA) * w, bB + (aB - bB) * w, alpha);
}

// Maka's 5-stroke geometric mark in its 16-unit box: crown bar, outer Λ, inner V.
// The inner fold endpoints (4.95, 8.5) and (11.05, 8.5) sit directly on the
// outer Λ legs, forming a physically closed 4-edge diamond loop inside the mark.
const WAIT_CROWN: readonly [number, number, number, number] = [6.1, 1.3, 9.9, 1.3];
const WAIT_OUTER_PEAK: readonly (readonly [number, number])[] = [
  [1.35, 14.35],
  [8, 3.55],
  [14.65, 14.35],
];
const WAIT_INNER_FOLD: readonly (readonly [number, number])[] = [
  [11.05, 8.5],
  [8, 13.6],
  [4.95, 8.5],
];
// Closed clockwise loop along existing strokes: apex -> right waist -> valley -> left waist -> apex.
const WAIT_CLOSED_LOOP: readonly (readonly [number, number])[] = [
  [8, 3.55],
  [11.05, 8.5],
  [8, 13.6],
  [4.95, 8.5],
];

const CLOSED_LOOP_EDGES = (() => {
  const segs: { x0: number; y0: number; x1: number; y1: number; len: number; acc: number }[] = [];
  let total = 0;
  for (let i = 0; i < WAIT_CLOSED_LOOP.length; i++) {
    const a = WAIT_CLOSED_LOOP[i]!;
    const b = WAIT_CLOSED_LOOP[(i + 1) % WAIT_CLOSED_LOOP.length]!;
    const len = Math.hypot(b[0] - a[0], b[1] - a[1]);
    segs.push({ x0: a[0], y0: a[1], x1: b[0], y1: b[1], len, acc: total });
    total += len;
  }
  return { segs, total };
})();

function sampleClosedLoop(phase: number): [number, number] {
  const d = (((phase % 1) + 1) % 1) * CLOSED_LOOP_EDGES.total;
  for (let i = CLOSED_LOOP_EDGES.segs.length - 1; i >= 0; i--) {
    const seg = CLOSED_LOOP_EDGES.segs[i]!;
    if (d >= seg.acc) {
      const u = (d - seg.acc) / seg.len;
      return [seg.x0 + (seg.x1 - seg.x0) * u, seg.y0 + (seg.y1 - seg.y0) * u];
    }
  }
  return [WAIT_CLOSED_LOOP[0]![0], WAIT_CLOSED_LOOP[0]![1]];
}

/**
 * Draws Maka's geometric mark in pure ink with a single continuous tapered ink
 * comet tracing the physically closed inner diamond (apex -> right waist ->
 * valley -> left waist -> apex) so the last step returns directly to the start
 * with zero jumps or cuts. The crown bar breathes softly as the head crests the apex.
 */
export function drawWaitMark(
  ctx: CanvasRenderingContext2D,
  size: number,
  phase: number,
  inkColor: string,
  still: boolean,
): void {
  const { markGrid, markGuideAlpha, markGuideWidth, markTrailSteps } = STREAM_TOKENS.wait;
  const scale = size / markGrid;
  const p = ((phase % 1) + 1) % 1;

  ctx.save();
  ctx.scale(scale, scale);
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.strokeStyle = inkColor;

  // Guide layer: complete 5-stroke Maka geometric mark in restrained ink.
  ctx.globalAlpha = still ? 0.85 : markGuideAlpha;
  ctx.lineWidth = markGuideWidth;
  ctx.beginPath();
  ctx.moveTo(WAIT_CROWN[0], WAIT_CROWN[1]);
  ctx.lineTo(WAIT_CROWN[2], WAIT_CROWN[3]);
  ctx.moveTo(WAIT_OUTER_PEAK[0]![0], WAIT_OUTER_PEAK[0]![1]);
  ctx.lineTo(WAIT_OUTER_PEAK[1]![0], WAIT_OUTER_PEAK[1]![1]);
  ctx.lineTo(WAIT_OUTER_PEAK[2]![0], WAIT_OUTER_PEAK[2]![1]);
  ctx.moveTo(WAIT_INNER_FOLD[0]![0], WAIT_INNER_FOLD[0]![1]);
  ctx.lineTo(WAIT_INNER_FOLD[1]![0], WAIT_INNER_FOLD[1]![1]);
  ctx.lineTo(WAIT_INNER_FOLD[2]![0], WAIT_INNER_FOLD[2]![1]);
  ctx.stroke();

  if (!still) {
    // Single continuous closed-loop comet (tail s = 0 to head s = 1, spanning 55% of the loop).
    const trailSpan = 0.55;
    let prevX = 0;
    let prevY = 0;
    for (let i = 0; i <= markTrailSteps; i++) {
      const s = i / markTrailSteps;
      const [x, y] = sampleClosedLoop(p - (1 - s) * trailSpan);
      if (i > 0) {
        ctx.globalAlpha = Math.pow(s, 1.8) * 0.96;
        ctx.lineWidth = 0.45 + 1.35 * Math.pow(s, 0.9);
        ctx.beginPath();
        ctx.moveTo(prevX, prevY);
        ctx.lineTo(x, y);
        ctx.stroke();
      }
      prevX = x;
      prevY = y;
    }

    // Crown bar gently brightens each time the comet returns to the apex (p = 0 / 1).
    const apexDist = Math.min(p, 1 - p);
    if (apexDist < 0.25) {
      const pulse = 0.5 * (1 + Math.cos((apexDist / 0.25) * Math.PI));
      ctx.globalAlpha = markGuideAlpha + (0.95 - markGuideAlpha) * pulse;
      ctx.lineWidth = markGuideWidth + 0.25 * pulse;
      ctx.beginPath();
      ctx.moveTo(WAIT_CROWN[0], WAIT_CROWN[1]);
      ctx.lineTo(WAIT_CROWN[2], WAIT_CROWN[3]);
      ctx.stroke();
    }
  }
  ctx.restore();
}

export interface PacerStepInput {
  raw: string;
  active: boolean;
  unit: StreamUnitKind;
  speed: number;
  dtSec: number;
  nowMs: number;
  shown: number;
  rate: number;
  carry: number;
  endedAtMs: number | null;
}

export interface PacerStepResult {
  shown: number;
  rate: number;
  carry: number;
  endedAtMs: number | null;
}

/** Pure pacing step shared across TS streaming surfaces and unit tests. */
export function stepStreamPacer(input: PacerStepInput): PacerStepResult {
  let { shown, rate, carry, endedAtMs } = input;
  const backlog = input.raw.length - shown;
  if (backlog <= 0) {
    return { shown, rate, carry: 0, endedAtMs };
  }
  const dt = Math.max(0.001, Math.min(0.05, input.dtSec));
  const speed = Math.max(20, Math.min(600, input.speed));
  if (input.active) {
    endedAtMs = null;
    const target = Math.max(
      STREAM_TOKENS.minSpeedRatio * speed,
      backlog / STREAM_TOKENS.backlogTargetSec,
    );
    rate += (target - rate) * Math.min(1, dt * STREAM_TOKENS.rateSmoothing);
  } else {
    if (endedAtMs === null) endedAtMs = input.nowMs;
    const elapsed = (input.nowMs - endedAtMs) / 1000;
    const budget = Math.max(0.02, STREAM_TOKENS.drainDurationSec - elapsed);
    const target = Math.max(rate, backlog / budget);
    rate += (target - rate) * Math.min(1, dt * 12);
  }
  carry += rate * dt;
  while (shown < input.raw.length) {
    const next = nextStreamUnitEnd(input.raw, shown, input.unit, input.active);
    if (!next) break;
    if (carry >= next.chars || (!input.active && carry >= 1)) {
      carry = Math.max(0, carry - next.chars);
      shown = next.end;
    } else {
      break;
    }
  }
  return { shown, rate, carry, endedAtMs };
}
