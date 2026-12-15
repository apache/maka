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
  cleanup,
  computed,
  effect,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import {
  easeOutCubicBezier,
  hexWithAlpha,
  isCjkChar,
  mixHexWithOklch,
  nextStreamUnitEnd,
  pickDecodeStandin,
  stepStreamPacer,
  STREAM_TOKENS,
  subscribeStreamFrame,
  type StreamEffectKind,
  type StreamUnitKind,
} from './streamPacing';
import { C, isDark } from './ui';

type Segment =
  | { kind: 'plain'; text: string }
  | { kind: 'tinted'; text: string; color: string }
  | { kind: 'decode'; real: string; standin: string; color: string }
  | { kind: 'motion'; text: string; opacity: number; translateY: number; blurPx: number };

/** Non-Markdown paced streaming text with Decode, Soft edge, Blur in, or Rise. */
export function StreamText(props: {
  text: () => string;
  active?: () => boolean;
  effect: StreamEffectKind;
  unit: StreamUnitKind;
  speed?: number;
  fontSize?: number;
  color?: () => string;
  style?: object;
  textProps?: object;
  /** Animate text that is already present on mount or replaces the previous value (titles, suggestions). */
  animateOnAppear?: boolean;
}) {
  const speed = props.speed ?? STREAM_TOKENS.speedCharsPerSec;
  const fontSize = props.fontSize ?? 14;
  const shownLen = signal(0);
  const frontPos = signal(0);
  const tickNow = signal<number | null>(null);
  const animating = signal(false);

  let raw = '';
  let initialized = false;
  let rate: number = speed;
  let carry = 0;
  let lastFrameMs: number | null = null;
  let endedAtMs: number | null = null;
  let settledBefore = 0;
  let pendingBirth = false;
  const births = new Map<number, { born: number; end: number }>();

  const birthTime = (offset: number, end: number, nowMs: number): number => {
    if (offset < settledBefore) return Number.NEGATIVE_INFINITY;
    const existing = births.get(offset);
    if (existing) return existing.born;
    births.set(offset, { born: nowMs, end });
    return nowMs;
  };
  let unsub: (() => void) | null = null;

  const isFrontDriven = () =>
    !reduceMotion() && (props.effect === 'softEdge' || props.effect === 'decode');

  const clearDistance = () =>
    props.effect === 'softEdge'
      ? STREAM_TOKENS.softEdge.tint <= 0.001
        ? STREAM_TOKENS.softEdge.edgeLetters
        : 2.4 * STREAM_TOKENS.softEdge.edgeLetters
      : props.effect === 'decode'
        ? STREAM_TOKENS.decode.tailLetters
        : 0;

  const durationMs = () =>
    reduceMotion()
      ? STREAM_TOKENS.reducedFadeMs
      : props.effect === 'rise'
        ? STREAM_TOKENS.rise.durationMs
        : STREAM_TOKENS.blurIn.durationMs;

  const stopLoop = () => {
    if (unsub) {
      unsub();
      unsub = null;
    }
    lastFrameMs = null;
    animating.set(false);
  };

  const ensureLoop = () => {
    if (platform.idiom === 'terminal') return;
    if (unsub) return;
    animating.set(true);
    unsub = subscribeStreamFrame((nowMs) => {
      const active = props.active?.() ?? false;
      const dtSec =
        lastFrameMs === null
          ? 1 / 60
          : Math.max(0.001, Math.min(0.05, (nowMs - lastFrameMs) / 1000));
      lastFrameMs = nowMs;

      const prevShown = untracked(shownLen);
      const step = stepStreamPacer({
        raw,
        active,
        unit: props.unit,
        speed,
        dtSec,
        nowMs,
        shown: prevShown,
        rate,
        carry,
        endedAtMs,
      });
      rate = step.rate;
      carry = step.carry;
      endedAtMs = step.endedAtMs;

      let nextFront = untracked(frontPos);
      if (step.shown > prevShown) {
        shownLen.set(step.shown);
        if (nextFront < step.shown) nextFront = step.shown;
      }

      const frontDriven = isFrontDriven();
      const targetFront = step.shown + clearDistance();
      if (frontDriven && !active && step.shown >= raw.length && nextFront < targetFront) {
        nextFront = Math.min(targetFront, nextFront + Math.max(rate, speed) * dtSec);
      }
      frontPos.set(nextFront);

      let hasActiveBirth = false;
      if (frontDriven) {
        settledBefore = Math.max(settledBefore, Math.floor(nextFront - clearDistance()));
      } else {
        const dur = durationMs();
        let oldest = Number.POSITIVE_INFINITY;
        let maxExpiredEnd = 0;
        for (const [k, entry] of births) {
          if (nowMs - entry.born < dur) {
            hasActiveBirth = true;
            if (k < oldest) oldest = k;
          } else if (entry.end > maxExpiredEnd) {
            maxExpiredEnd = entry.end;
          }
        }
        if (oldest !== Number.POSITIVE_INFINITY) {
          settledBefore = Math.max(settledBefore, oldest);
          for (const k of births.keys()) {
            if (k < settledBefore) births.delete(k);
          }
        } else {
          if (maxExpiredEnd > 0) settledBefore = Math.max(settledBefore, maxExpiredEnd);
          else if (!active && step.shown >= raw.length)
            settledBefore = Math.max(settledBefore, step.shown);
          births.clear();
        }
      }

      const hadPendingBirth = pendingBirth;
      pendingBirth = false;
      tickNow.set(nowMs);
      const stillRunning =
        active ||
        step.shown < raw.length ||
        hadPendingBirth ||
        (frontDriven ? nextFront < targetFront - 0.01 : hasActiveBirth);
      if (!stillRunning) {
        settledBefore = Math.max(settledBefore, step.shown);
        births.clear();
        unsub = null;
        lastFrameMs = null;
        animating.set(false);
      }
      return stillRunning;
    });
  };

  cleanup(stopLoop);

  effect(() => {
    const next = props.text();
    const active = props.active?.() ?? false;
    if (platform.idiom === 'terminal') {
      raw = next;
      shownLen.set(next.length);
      frontPos.set(next.length);
      settledBefore = next.length;
      return;
    }
    if (!initialized) {
      initialized = true;
      raw = next;
      if (props.animateOnAppear && next.length > 0 && !reduceMotion()) {
        shownLen.set(next.length);
        frontPos.set(0);
        settledBefore = 0;
        births.clear();
        endedAtMs = null;
        pendingBirth = true;
        ensureLoop();
      } else {
        shownLen.set(next.length);
        frontPos.set(next.length + clearDistance());
        settledBefore = next.length;
      }
      return;
    }

    const isAppend = next.length >= raw.length && next.startsWith(raw);
    if (!isAppend) {
      raw = next;
      births.clear();
      carry = 0;
      rate = speed;
      if (props.animateOnAppear && next.length > 0 && !reduceMotion()) {
        shownLen.set(next.length);
        frontPos.set(0);
        settledBefore = 0;
        endedAtMs = null;
        pendingBirth = true;
        ensureLoop();
      } else {
        const initShown = active && next.length === 0 ? 0 : next.length;
        shownLen.set(initShown);
        frontPos.set(initShown);
        settledBefore = initShown;
        if (active) ensureLoop();
        else stopLoop();
      }
      return;
    }

    raw = next;
    if (active) {
      endedAtMs = null;
    }
    if (active || untracked(shownLen) < raw.length || animating()) {
      ensureLoop();
    }
  });

  const segments = computed<Segment[]>(() => {
    const shown = shownLen();
    const visible = raw.slice(0, shown);
    if (!visible) return [];
    if (!animating()) return [{ kind: 'plain', text: visible }];

    const nowMs = tickNow();
    if (nowMs === null) return [{ kind: 'plain', text: visible }];
    const front = frontPos();
    const dark = isDark();
    const baseColor = props.color?.() ?? C.text;
    const reduced = reduceMotion();
    const out: Segment[] = [];

    if (reduced) {
      let idx = 0;
      let plainStart: number | null = null;
      while (idx < visible.length) {
        const unit = nextStreamUnitEnd(visible, idx, props.unit, false);
        if (!unit) break;
        const born = birthTime(idx, unit.end, nowMs);
        const p = Math.max(0, Math.min(1, (nowMs - born) / STREAM_TOKENS.reducedFadeMs));
        if (p >= 1) {
          if (plainStart === null) plainStart = idx;
        } else {
          if (plainStart !== null) {
            out.push({ kind: 'plain', text: visible.slice(plainStart, idx) });
            plainStart = null;
          }
          const alpha = easeOutCubicBezier(p);
          out.push({
            kind: 'tinted',
            text: visible.slice(idx, unit.end),
            color: mixHexWithOklch(baseColor, 0, 0, 0, 0, alpha),
          });
        }
        idx = unit.end;
      }
      if (plainStart !== null) out.push({ kind: 'plain', text: visible.slice(plainStart) });
      return out;
    }

    if (props.effect === 'softEdge') {
      const { edgeLetters, tint, hueSpanDeg, lightL, lightC, darkL, darkC } =
        STREAM_TOKENS.softEdge;
      const clear = tint <= 0.001 ? edgeLetters : 2.4 * edgeLetters;
      const L = dark ? darkL : lightL;
      const chC = dark ? darkC : lightC;
      const plainEnd = Math.max(0, Math.min(visible.length, Math.floor(front - clear)));
      if (plainEnd > 0) out.push({ kind: 'plain', text: visible.slice(0, plainEnd) });
      for (let i = plainEnd; i < visible.length; i++) {
        const ch = visible[i]!;
        const dist = Math.max(0, front - i);
        if (dist >= clear || /\s/.test(ch)) {
          out.push({ kind: 'plain', text: ch });
          continue;
        }
        const opacity = Math.min(1, dist / edgeLetters);
        const u = Math.min(1, dist / clear);
        const mixW = tint * (1 - u * u);
        const color =
          mixW <= 0.001
            ? hexWithAlpha(baseColor, opacity)
            : mixHexWithOklch(baseColor, L, chC, 300 + hueSpanDeg * (0.5 - u), mixW, opacity);
        out.push({
          kind: 'tinted',
          text: ch,
          color,
        });
      }
      return out;
    }

    if (props.effect === 'decode') {
      const { tailLetters, flickerMs, strength } = STREAM_TOKENS.decode;
      const tick = Math.floor(nowMs / flickerMs);
      const plainEnd = Math.max(0, Math.min(visible.length, Math.floor(front - tailLetters)));
      if (plainEnd > 0) out.push({ kind: 'plain', text: visible.slice(0, plainEnd) });
      for (let i = plainEnd; i < visible.length; i++) {
        const ch = visible[i]!;
        const dist = Math.max(0, front - i);
        if (dist >= tailLetters || /\s/.test(ch)) {
          out.push({ kind: 'plain', text: ch });
          continue;
        }
        const t = Math.min(1, dist / tailLetters);
        const alpha = strength * (0.45 + 0.55 * t);
        out.push({
          kind: 'decode',
          real: ch,
          standin: pickDecodeStandin(ch, i, tick),
          color: hexWithAlpha(baseColor, alpha),
        });
      }
      return out;
    }

    // Blur in or Rise
    const dur = durationMs();
    const isRise = props.effect === 'rise';
    const maxBlur = fontSize * (isRise ? STREAM_TOKENS.rise.blurEm : STREAM_TOKENS.blurIn.blurEm);
    const maxDy = isRise ? fontSize * STREAM_TOKENS.rise.distanceEm : 0;
    let idx = 0;
    let plainStart: number | null = null;
    while (idx < visible.length) {
      const unit = nextStreamUnitEnd(visible, idx, props.unit, false);
      if (!unit) break;
      const piece = visible.slice(idx, unit.end);
      const born = birthTime(idx, unit.end, nowMs);
      const p = Math.max(0, Math.min(1, (nowMs - born) / dur));
      if (p >= 1 || /^\s+$/.test(piece)) {
        if (plainStart === null) plainStart = idx;
      } else {
        if (plainStart !== null) {
          out.push({ kind: 'plain', text: visible.slice(plainStart, idx) });
          plainStart = null;
        }
        const e = easeOutCubicBezier(p);
        const blurPx = isRise
          ? maxBlur * (1 - e)
          : maxBlur *
            (1 - easeOutCubicBezier(Math.min(1, p / STREAM_TOKENS.blurIn.blurClearFraction)));
        const dy = maxDy * (1 - e);
        if (blurPx > 0.05 || dy > 0.05) {
          // Split whitespace out so words stay single-line and wrap like settled text.
          let wIdx = 0;
          while (wIdx < piece.length) {
            const ch = piece[wIdx]!;
            if (/\s/.test(ch)) {
              let end = wIdx + 1;
              while (end < piece.length && /\s/.test(piece[end]!)) end++;
              out.push({ kind: 'plain', text: piece.slice(wIdx, end) });
              wIdx = end;
            } else if (isCjkChar(ch)) {
              out.push({ kind: 'motion', text: ch, opacity: e, translateY: dy, blurPx });
              wIdx += 1;
            } else {
              let end = wIdx + 1;
              while (end < piece.length && !/\s/.test(piece[end]!) && !isCjkChar(piece[end]!))
                end++;
              out.push({
                kind: 'motion',
                text: piece.slice(wIdx, end),
                opacity: e,
                translateY: dy,
                blurPx,
              });
              wIdx = end;
            }
          }
        } else {
          out.push({
            kind: 'tinted',
            text: piece,
            color: hexWithAlpha(baseColor, e),
          });
        }
      }
      idx = unit.end;
    }
    if (plainStart !== null) out.push({ kind: 'plain', text: visible.slice(plainStart) });
    return out;
  });

  return (
    <Text
      accessibilityState={{ busy: Boolean(props.active?.()) }}
      style={[
        { color: props.color?.() ?? C.text, ...(props.style ?? {}) },
        ...(props.textProps ? [props.textProps] : []),
      ]}
    >
      <If
        when={animating()}
        else={(() => {
          shownLen();
          return raw.slice(0, shownLen());
        })()}
      >
        <Each of={segments()} key={(s, i) => `${s.kind}:${i}`}>
          {(seg) => {
            const kind = seg().kind;
            if (kind === 'plain')
              return (
                <Text>
                  {(() => {
                    const s = seg();
                    return s.kind === 'plain' ? s.text : '';
                  })()}
                </Text>
              );
            if (kind === 'tinted') {
              return (
                <Text
                  style={{
                    color: (() => {
                      const s = seg();
                      return s.kind === 'tinted' ? s.color : (props.color?.() ?? C.text);
                    })(),
                  }}
                >
                  {(() => {
                    const s = seg();
                    return s.kind === 'tinted' ? s.text : '';
                  })()}
                </Text>
              );
            }
            if (kind === 'decode') {
              return (
                <View
                  style={{ position: 'relative', alignItems: 'center', justifyContent: 'center' }}
                >
                  <Text style={{ color: 'transparent' }}>
                    {(() => {
                      const s = seg();
                      return s.kind === 'decode' ? s.real : '';
                    })()}
                  </Text>
                  <Text
                    accessibilityElementsHidden
                    style={{
                      position: 'absolute',
                      color: (() => {
                        const s = seg();
                        return s.kind === 'decode' ? s.color : (props.color?.() ?? C.text);
                      })(),
                    }}
                  >
                    {(() => {
                      const s = seg();
                      return s.kind === 'decode' ? s.standin : '';
                    })()}
                  </Text>
                </View>
              );
            }
            return (
              <View
                style={{
                  opacity: (() => {
                    const s = seg();
                    return s.kind === 'motion' ? s.opacity : 1;
                  })(),
                  transform: (() => {
                    const s = seg();
                    return s.kind === 'motion' && s.translateY > 0.05
                      ? [{ translateY: s.translateY }]
                      : undefined;
                  })(),
                  filter: (() => {
                    const s = seg();
                    return s.kind === 'motion' && s.blurPx > 0.05
                      ? `blur(${s.blurPx.toFixed(2)}px)`
                      : undefined;
                  })(),
                }}
              >
                <Text style={{ color: props.color?.() ?? C.text }}>
                  {(() => {
                    const s = seg();
                    return s.kind === 'motion' ? s.text : '';
                  })()}
                </Text>
              </View>
            );
          }}
        </Each>
      </If>
    </Text>
  );
}
