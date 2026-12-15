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

function alignCodePointFloor(str: string, index: number): number {
  let idx = Math.max(0, Math.min(str.length, Math.floor(index)));
  if (idx > 0 && idx < str.length) {
    const code = str.charCodeAt(idx);
    if (code >= 0xdc00 && code <= 0xdfff) {
      idx -= 1;
    }
  }
  return idx;
}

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
}) {
  const speed = props.speed ?? STREAM_TOKENS.speedCharsPerSec;
  const fontSize = props.fontSize ?? 14;
  const raw = signal('');
  const shownLen = signal(0);
  const frontPos = signal(0);
  const tickNow = signal<number | null>(null);
  const animating = signal(false);

  let initialized = false;
  let rate: number = speed;
  let carry = 0;
  let lastFrameMs: number | null = null;
  let endedAtMs: number | null = null;
  let settledBefore = 0;
  let awaitingRender = false;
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
    awaitingRender = false;
    animating.set(false);
  };

  const ensureLoop = () => {
    if (platform.idiom === 'terminal') return;
    if (unsub) return;
    animating.set(true);
    unsub = subscribeStreamFrame((nowMs) => {
      const curRaw = untracked(raw);
      const active = props.active?.() ?? false;
      const dtSec =
        lastFrameMs === null
          ? 1 / 60
          : Math.max(0.001, Math.min(0.05, (nowMs - lastFrameMs) / 1000));
      lastFrameMs = nowMs;

      const prevShown = untracked(shownLen);
      const step = stepStreamPacer({
        raw: curRaw,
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
      const advanced = step.shown > prevShown;
      if (advanced) {
        shownLen.set(step.shown);
        if (settledBefore >= prevShown || nextFront < step.shown) {
          nextFront = step.shown;
        }
        awaitingRender = true;
      }

      const blockedOnPhrase =
        step.shown < curRaw.length &&
        nextStreamUnitEnd(curRaw, step.shown, props.unit, active) === null;
      const hasReleasableBacklog = step.shown < curRaw.length && !blockedOnPhrase;

      const frontDriven = isFrontDriven();
      const clearDist = clearDistance();
      const targetFront = step.shown + clearDist;
      if (frontDriven && !hasReleasableBacklog && nextFront < targetFront) {
        nextFront = Math.min(targetFront, nextFront + Math.max(rate, speed) * dtSec);
      }
      frontPos.set(nextFront);

      let hasActiveBirth = false;
      if (frontDriven) {
        settledBefore = Math.max(
          settledBefore,
          alignCodePointFloor(curRaw, Math.min(step.shown, nextFront - clearDist)),
        );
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
          else if (!awaitingRender && step.shown >= curRaw.length)
            settledBefore = Math.max(settledBefore, step.shown);
          births.clear();
        }
      }

      const keepForRender = awaitingRender;
      if (!advanced) {
        awaitingRender = false;
      }

      tickNow.set(nowMs);
      const stillRunning =
        hasReleasableBacklog ||
        keepForRender ||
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
    const prevRaw = untracked(raw);

    if (platform.idiom === 'terminal') {
      raw.set(next);
      shownLen.set(next.length);
      frontPos.set(next.length);
      settledBefore = next.length;
      return;
    }
    if (!initialized) {
      initialized = true;
      raw.set(next);
      shownLen.set(next.length);
      frontPos.set(next.length + clearDistance());
      settledBefore = next.length;
      return;
    }

    const isAppend = next.length >= prevRaw.length && next.startsWith(prevRaw);
    if (!isAppend) {
      raw.set(next);
      births.clear();
      carry = 0;
      rate = speed;
      awaitingRender = false;
      const initShown = active && next.length === 0 ? 0 : next.length;
      shownLen.set(initShown);
      frontPos.set(initShown + clearDistance());
      settledBefore = initShown;
      stopLoop();
      return;
    }

    raw.set(next);
    if (active) {
      endedAtMs = null;
    }
    const curShown = untracked(shownLen);
    if (curShown < next.length || animating()) {
      ensureLoop();
    }
  });

  const segments = computed<Segment[]>(() => {
    const curRaw = raw();
    const shown = shownLen();
    const visible = curRaw.slice(0, shown);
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
          out.push({
            kind: 'tinted',
            text: visible.slice(idx, unit.end),
            color: hexWithAlpha(baseColor, easeOutCubicBezier(p)),
          });
        }
        idx = unit.end;
      }
      if (plainStart !== null) out.push({ kind: 'plain', text: visible.slice(plainStart) });
      return out;
    }

    if (props.effect === 'softEdge') {
      const edge = STREAM_TOKENS.softEdge.edgeLetters;
      const tint = STREAM_TOKENS.softEdge.tint;
      const clear = tint <= 0.001 ? edge : 2.4 * edge;
      const L = dark ? STREAM_TOKENS.softEdge.darkL : STREAM_TOKENS.softEdge.lightL;
      const Cch = dark ? STREAM_TOKENS.softEdge.darkC : STREAM_TOKENS.softEdge.lightC;
      const plainEnd = alignCodePointFloor(visible, Math.max(settledBefore, front - clear));
      if (plainEnd > 0) out.push({ kind: 'plain', text: visible.slice(0, plainEnd) });
      for (let i = plainEnd; i < visible.length; ) {
        const cp = visible.codePointAt(i)!;
        const ch = String.fromCodePoint(cp);
        const dist = Math.max(0, front - i);
        if (dist >= clear || /\s/.test(ch)) {
          out.push({ kind: 'plain', text: ch });
        } else {
          const opacity = Math.max(0, Math.min(1, dist / edge));
          const u = Math.max(0, Math.min(1, dist / clear));
          const mixW = tint * (1 - u * u);
          const color =
            mixW <= 0.001
              ? hexWithAlpha(baseColor, opacity)
              : mixHexWithOklch(
                  baseColor,
                  L,
                  Cch,
                  300 + STREAM_TOKENS.softEdge.hueSpanDeg * (0.5 - u),
                  mixW,
                  opacity,
                );
          out.push({ kind: 'tinted', text: ch, color });
        }
        i += ch.length;
      }
      return out;
    }

    if (props.effect === 'decode') {
      const tail = STREAM_TOKENS.decode.tailLetters;
      const tick = Math.floor(nowMs / STREAM_TOKENS.decode.flickerMs);
      const plainEnd = alignCodePointFloor(visible, Math.max(settledBefore, front - tail));
      if (plainEnd > 0) out.push({ kind: 'plain', text: visible.slice(0, plainEnd) });
      for (let i = plainEnd; i < visible.length; ) {
        const cp = visible.codePointAt(i)!;
        const ch = String.fromCodePoint(cp);
        const dist = Math.max(0, front - i);
        if (dist >= tail || /\s/.test(ch)) {
          out.push({ kind: 'plain', text: ch });
        } else {
          const t = Math.max(0, Math.min(1, dist / tail));
          const opacity = STREAM_TOKENS.decode.strength * (0.45 + 0.55 * t);
          out.push({
            kind: 'decode',
            real: ch,
            standin: pickDecodeStandin(ch, i, tick),
            color: hexWithAlpha(baseColor, opacity),
          });
        }
        i += ch.length;
      }
      return out;
    }

    const isRise = props.effect === 'rise';
    const dur = isRise ? STREAM_TOKENS.rise.durationMs : STREAM_TOKENS.blurIn.durationMs;
    const maxDy = isRise ? fontSize * STREAM_TOKENS.rise.distanceEm : 0;
    const maxBlur = fontSize * (isRise ? STREAM_TOKENS.rise.blurEm : STREAM_TOKENS.blurIn.blurEm);
    let idx = 0;
    let plainStart: number | null = null;
    while (idx < visible.length) {
      const unit = nextStreamUnitEnd(visible, idx, props.unit, false);
      if (!unit) break;
      const piece = visible.slice(idx, unit.end);
      if (!piece.trim()) {
        if (plainStart === null) plainStart = idx;
        idx = unit.end;
        continue;
      }
      const born = birthTime(idx, unit.end, nowMs);
      const p = Math.max(0, Math.min(1, (nowMs - born) / dur));
      if (p >= 1) {
        if (plainStart === null) plainStart = idx;
      } else {
        if (plainStart !== null) {
          out.push({ kind: 'plain', text: visible.slice(plainStart, idx) });
          plainStart = null;
        }
        const e = easeOutCubicBezier(p);
        const blurP = isRise ? e : easeOutCubicBezier(Math.min(1, p / 0.6));
        const blurPx = maxBlur * (1 - blurP);
        const translateY = maxDy * (1 - e);
        if (blurPx > 0.05 || translateY > 0.05) {
          let w = 0;
          while (w < piece.length) {
            const c = String.fromCodePoint(piece.codePointAt(w)!);
            if (/\s/.test(c)) {
              let we = w + c.length;
              while (we < piece.length && /\s/.test(piece[we]!)) we += 1;
              out.push({ kind: 'plain', text: piece.slice(w, we) });
              w = we;
            } else if (isCjkChar(c)) {
              out.push({ kind: 'motion', text: c, opacity: e, translateY, blurPx });
              w += c.length;
            } else {
              let we = w;
              while (we < piece.length) {
                const wc = String.fromCodePoint(piece.codePointAt(we)!);
                if (/\s/.test(wc) || isCjkChar(wc)) break;
                we += wc.length;
              }
              out.push({
                kind: 'motion',
                text: piece.slice(w, we),
                opacity: e,
                translateY,
                blurPx,
              });
              w = we;
            }
          }
        } else {
          out.push({ kind: 'tinted', text: piece, color: hexWithAlpha(baseColor, e) });
        }
      }
      idx = unit.end;
    }
    if (plainStart !== null) out.push({ kind: 'plain', text: visible.slice(plainStart) });
    return out;
  });

  return (
    <Text
      accessibilityState={{ busy: Boolean(props.active?.()) || shownLen() < raw().length }}
      {...(props.textProps ?? {})}
      style={[props.style ?? {}, { color: props.color?.() ?? C.text }]}
    >
      <If when={animating()} else={() => raw().slice(0, shownLen())}>
        <Each of={segments()}>
          {(seg) => {
            const item = seg();
            if (item.kind === 'plain') return item.text;
            if (item.kind === 'tinted') {
              return <Text style={{ color: item.color }}>{item.text}</Text>;
            }
            if (item.kind === 'decode') {
              return (
                <View
                  copyText={item.real}
                  style={{ position: 'relative', alignItems: 'center', justifyContent: 'center' }}
                >
                  <Text style={{ color: 'transparent' }}>{item.real}</Text>
                  <Text
                    accessibilityElementsHidden
                    style={{ position: 'absolute', color: item.color }}
                  >
                    {item.standin}
                  </Text>
                </View>
              );
            }
            return (
              <View
                copyText={item.text}
                style={{
                  opacity: item.opacity,
                  transform: item.translateY > 0.05 ? [{ translateY: item.translateY }] : undefined,
                  filter: item.blurPx > 0.05 ? `blur(${item.blurPx.toFixed(2)}px)` : undefined,
                }}
              >
                <Text>{item.text}</Text>
              </View>
            );
          }}
        </Each>
      </If>
    </Text>
  );
}
