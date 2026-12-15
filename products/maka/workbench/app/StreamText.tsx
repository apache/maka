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
  nextStreamLetterEnd,
  pickDecodeStandin,
  stepStreamPacer,
  STREAM_TOKENS,
  subscribeStreamFrame,
} from './streamPacing';
import { C } from './ui';

type Segment =
  | { kind: 'plain'; text: string }
  | { kind: 'tinted'; text: string; color: string }
  | { kind: 'decode'; real: string; standin: string; color: string };

function alignCodePointFloor(str: string, index: number): number {
  let idx = Math.max(0, Math.min(str.length, Math.floor(index)));
  if (idx > 0 && idx < str.length) {
    const code = str.charCodeAt(idx);
    if (code >= 0xdc00 && code <= 0xdfff) idx -= 1;
  }
  return idx;
}

export function StreamText(props: {
  text: () => string;
  active?: () => boolean;
  effect: 'softEdge' | 'decode';
  speed?: number;
  color?: () => string;
  style?: object;
}) {
  const speed = props.speed ?? STREAM_TOKENS.speedCharsPerSec;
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
  let unsub: (() => void) | null = null;

  const clearDistance = () =>
    props.effect === 'softEdge'
      ? STREAM_TOKENS.softEdge.edgeLetters
      : STREAM_TOKENS.decode.tailLetters;

  const birthTime = (offset: number, end: number, nowMs: number): number => {
    if (offset < settledBefore) return Number.NEGATIVE_INFINITY;
    const existing = births.get(offset);
    if (existing) return existing.born;
    births.set(offset, { born: nowMs, end });
    return nowMs;
  };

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
    if (platform.idiom === 'terminal' || unsub) return;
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
        if (settledBefore >= prevShown || nextFront < step.shown) nextFront = step.shown;
        awaitingRender = true;
      }

      const hasBacklog = step.shown < curRaw.length;
      const reduced = reduceMotion();
      const clearDist = clearDistance();
      const targetFront = step.shown + clearDist;
      if (!reduced && !hasBacklog && nextFront < targetFront) {
        nextFront = Math.min(targetFront, nextFront + Math.max(rate, speed) * dtSec);
      }
      frontPos.set(nextFront);

      let hasActiveBirth = false;
      if (!reduced) {
        settledBefore = Math.max(
          settledBefore,
          alignCodePointFloor(curRaw, Math.min(step.shown, nextFront - clearDist)),
        );
      } else {
        const dur = STREAM_TOKENS.reducedFadeMs;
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
          else if (!awaitingRender && !hasBacklog)
            settledBefore = Math.max(settledBefore, step.shown);
          births.clear();
        }
      }

      const keepForRender = awaitingRender;
      if (!advanced) awaitingRender = false;

      tickNow.set(nowMs);
      const stillRunning =
        hasBacklog || keepForRender || (!reduced ? nextFront < targetFront - 0.01 : hasActiveBirth);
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
    if (active) endedAtMs = null;
    if (untracked(shownLen) < next.length || animating()) ensureLoop();
  });

  const segments = computed<Segment[]>(() => {
    const visible = raw().slice(0, shownLen());
    if (!visible) return [];
    if (!animating()) return [{ kind: 'plain', text: visible }];
    const nowMs = tickNow();
    if (nowMs === null) return [{ kind: 'plain', text: visible }];

    const front = frontPos();
    const baseColor = props.color?.() ?? C.text;
    const out: Segment[] = [];

    if (reduceMotion()) {
      const plainEnd = alignCodePointFloor(visible, settledBefore);
      if (plainEnd > 0) out.push({ kind: 'plain', text: visible.slice(0, plainEnd) });
      let idx = plainEnd;
      let plainStart: number | null = null;
      while (idx < visible.length) {
        const unit = nextStreamLetterEnd(visible, idx);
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

    const clear = clearDistance();
    const plainEnd = alignCodePointFloor(visible, Math.max(settledBefore, front - clear));
    if (plainEnd > 0) out.push({ kind: 'plain', text: visible.slice(0, plainEnd) });

    const tick = props.effect === 'decode' ? Math.floor(nowMs / STREAM_TOKENS.decode.flickerMs) : 0;
    for (let i = plainEnd; i < visible.length; ) {
      const ch = String.fromCodePoint(visible.codePointAt(i)!);
      const dist = Math.max(0, front - i);
      if (dist >= clear || /\s/.test(ch)) {
        out.push({ kind: 'plain', text: ch });
      } else if (props.effect === 'softEdge') {
        const opacity = Math.max(0, Math.min(1, dist / clear));
        out.push({ kind: 'tinted', text: ch, color: hexWithAlpha(baseColor, opacity) });
      } else {
        const t = Math.max(0, Math.min(1, dist / clear));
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
  });

  return (
    <Text
      accessibilityState={{ busy: Boolean(props.active?.()) || shownLen() < raw().length }}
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
          }}
        </Each>
      </If>
    </Text>
  );
}
