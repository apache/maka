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

export const STREAM_TOKENS = {
  speedCharsPerSec: 110,
  minSpeedRatio: 0.4,
  backlogTargetSec: 0.4,
  rateSmoothing: 5,
  drainDurationSec: 0.3,
  reducedFadeMs: 150,
  softEdge: { edgeLetters: 18 },
  decode: { tailLetters: 7, flickerMs: 55, strength: 0.48 },
  blurIn: { durationMs: 400 },
  rise: { durationMs: 500, distanceEm: 0.13 },
  wait: {
    skipThresholdMs: 300,
    enterMs: 280,
    enterScale: 0.9,
    exitMs: 200,
    shimmerCycleMs: 2200,
  },
} as const;

export const CHAT_STREAM_PRESET = {
  effect: 'blurIn' as const,
  unit: 'word' as const,
  speed: STREAM_TOKENS.speedCharsPerSec,
  blurDurationMs: STREAM_TOKENS.blurIn.durationMs,
};

export const THINKING_STREAM_PRESET = {
  effect: 'softEdge' as const,
  unit: 'letter' as const,
  speed: STREAM_TOKENS.speedCharsPerSec,
  edge: STREAM_TOKENS.softEdge.edgeLetters,
};

type FrameCallback = (nowMs: number) => boolean;

const frameSubscribers = new Set<FrameCallback>();
let frameHandle: number | null = null;

function runSharedFrame(nowMs: number) {
  frameHandle = null;
  try {
    for (const cb of [...frameSubscribers]) {
      if (!frameSubscribers.has(cb)) continue;
      let keep = false;
      try {
        keep = cb(nowMs);
      } finally {
        if (!keep) frameSubscribers.delete(cb);
      }
    }
  } finally {
    if (frameSubscribers.size > 0 && frameHandle === null) {
      frameHandle = requestAnimationFrame(runSharedFrame);
    }
  }
}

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

export function isCjkChar(ch: string): boolean {
  const cp = ch.codePointAt(0) ?? 0;
  return (
    (cp >= 0x2e80 && cp <= 0x2fff) ||
    (cp >= 0x3040 && cp <= 0x30ff) ||
    (cp >= 0x31f0 && cp <= 0x31ff) ||
    (cp >= 0x3400 && cp <= 0x4dbf) ||
    (cp >= 0x4e00 && cp <= 0x9fff) ||
    (cp >= 0xac00 && cp <= 0xd7af) ||
    (cp >= 0xf900 && cp <= 0xfaff) ||
    (cp >= 0xff66 && cp <= 0xff9f)
  );
}

function isCombiningMark(cp: number): boolean {
  return (
    (cp >= 0x0300 && cp <= 0x036f) ||
    (cp >= 0x1ab0 && cp <= 0x1aff) ||
    (cp >= 0x20d0 && cp <= 0x20ff) ||
    (cp >= 0xfe20 && cp <= 0xfe2f)
  );
}

export function nextStreamLetterEnd(
  text: string,
  start: number,
): { end: number; chars: number } | null {
  if (start >= text.length) return null;
  const first = String.fromCodePoint(text.codePointAt(start)!);
  let end = start + first.length;
  let chars = 1;
  while (end < text.length) {
    const cp = text.codePointAt(end)!;
    if (!isCombiningMark(cp)) break;
    end += String.fromCodePoint(cp).length;
    chars += 1;
  }
  return { end, chars };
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

export interface PacerStepInput {
  raw: string;
  active: boolean;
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

export function stepStreamPacer(input: PacerStepInput): PacerStepResult {
  let { shown, rate, carry, endedAtMs } = input;
  const backlog = input.raw.length - shown;
  if (backlog <= 0) return { shown, rate, carry: 0, endedAtMs };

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
    const next = nextStreamLetterEnd(input.raw, shown);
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
