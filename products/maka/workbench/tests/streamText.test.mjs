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

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  createAgentLoaderEngine,
  drawAgentLoader,
  LOADER_TOKENS,
  mixHexOpaque,
  setAgentLoaderState,
  stepAgentLoader,
} from '../app/agentLoader.ts';
import {
  easeOutCubicBezier,
  mixHexWithOklch,
  nextStreamUnitEnd,
  pickDecodeStandin,
  stepStreamPacer,
  STREAM_TOKENS,
} from '../app/streamPacing.ts';

test('Word units split Latin by spaces and CJK by character with closing punctuation', () => {
  const text = '你好，世界！hello world';
  const u1 = nextStreamUnitEnd(text, 0, 'word', true);
  assert.equal(text.slice(0, u1.end), '你');
  const u2 = nextStreamUnitEnd(text, u1.end, 'word', true);
  assert.equal(text.slice(u1.end, u2.end), '好，');
  const u3 = nextStreamUnitEnd(text, u2.end, 'word', true);
  assert.equal(text.slice(u2.end, u3.end), '世');
  const u4 = nextStreamUnitEnd(text, u3.end, 'word', true);
  assert.equal(text.slice(u3.end, u4.end), '界！');
  const u5 = nextStreamUnitEnd(text, u4.end, 'word', true);
  assert.equal(text.slice(u4.end, u5.end), 'hello ');
});

test('Phrase units hold back incomplete phrases while active and release once terminated', () => {
  assert.equal(nextStreamUnitEnd('Waiting for end', 0, 'phrase', true), null);
  assert.deepEqual(nextStreamUnitEnd('Waiting for end', 0, 'phrase', false), {
    end: 15,
    chars: 15,
  });
  const full = 'First clause, second clause! 中文短句，结束。';
  const p1 = nextStreamUnitEnd(full, 0, 'phrase', true);
  assert.equal(full.slice(0, p1.end), 'First clause, ');
  const numeric = 'Pi is 3.14 and count is 1,000 today. Next.';
  const pn = nextStreamUnitEnd(numeric, 0, 'phrase', true);
  assert.equal(numeric.slice(0, pn.end), 'Pi is 3.14 and count is 1,000 today. ');
  const p2 = nextStreamUnitEnd(full, p1.end, 'phrase', true);
  assert.equal(full.slice(p1.end, p2.end), 'second clause! ');
  const p3 = nextStreamUnitEnd(full, p2.end, 'phrase', true);
  assert.equal(full.slice(p2.end, p3.end), '中文短句，');
});

test('Pacer smooths bursty chunks and finishes remaining backlog within ~0.3s of stream end', () => {
  let raw = 'The quick brown fox jumps over the lazy dog. '.repeat(4);
  let state = { shown: 0, rate: STREAM_TOKENS.speedCharsPerSec, carry: 0, endedAtMs: null };
  const dt = 1 / 60;
  // Simulate 0.4s of streaming while backlog sits in buffer.
  for (let f = 0; f < 24; f++) {
    state = stepStreamPacer({
      raw,
      active: true,
      unit: 'letter',
      speed: 110,
      dtSec: dt,
      nowMs: f * 16.67,
      ...state,
    });
  }
  assert.ok(
    state.shown > 40 && state.shown < raw.length,
    `expected paced progress, got ${state.shown}/${raw.length}`,
  );
  // Stream ends: remaining backlog drains within 0.35s (21 frames).
  for (let f = 24; f < 46; f++) {
    state = stepStreamPacer({
      raw,
      active: false,
      unit: 'letter',
      speed: 110,
      dtSec: dt,
      nowMs: f * 16.67,
      ...state,
    });
  }
  assert.equal(state.shown, raw.length);
});

test('Decode stand-ins match width class and ease-out/OKLab helpers stay bounded', () => {
  assert.ok('il1!:;|.'.includes(pickDecodeStandin('i', 7, 2)));
  assert.ok('acenorsuvxz0235689=+*'.includes(pickDecodeStandin('a', 7, 2)));
  assert.ok(easeOutCubicBezier(0.5) > 0.7 && easeOutCubicBezier(1) === 1);
  assert.match(mixHexWithOklch('#12161c', 0.62, 0.21, 300, 0.85, 0.5), /^rgba\(/);
});

test('AgentLoader curves stay within radius 26, morph continuously, mix opaquely, and auto-stop on Done/Error', () => {
  const engine = createAgentLoaderEngine('thinking');
  assert.equal(engine.currentCurve.length, LOADER_TOKENS.samples * 2);
  const maxRadius = (pts) => {
    let peak = 0;
    for (let i = 0; i < pts.length; i += 2) {
      peak = Math.max(peak, Math.hypot(pts[i], pts[i + 1]));
    }
    return peak;
  };
  assert.ok(maxRadius(engine.currentCurve) <= 26.01);

  // Morph thinking -> working -> waiting smoothly with no out-of-bounds points.
  setAgentLoaderState(engine, 'working', false);
  let now = 0;
  for (let i = 0; i < 40; i++) {
    now += 16;
    assert.equal(stepAgentLoader(engine, now, false), true);
    assert.ok(maxRadius(engine.currentCurve) <= 26.01);
  }
  assert.ok(engine.speed > 75 && engine.spin > 0.5);

  setAgentLoaderState(engine, 'waiting', false);
  for (let i = 0; i < 40; i++) {
    now += 16;
    assert.equal(stepAgentLoader(engine, now, false), true);
  }
  assert.ok(engine.speed < 40 && engine.guide < 0.7);

  // Drawing uses opaque rgb() tones mixed against the surface, never alpha.
  const strokes = [];
  const ctx = {
    lineWidth: 1,
    lineCap: 'butt',
    lineJoin: 'miter',
    strokeStyle: '',
    save() {},
    restore() {},
    scale() {},
    beginPath() {},
    moveTo() {},
    lineTo() {},
    closePath() {},
    stroke() {
      strokes.push(String(this.strokeStyle));
    },
  };
  drawAgentLoader(ctx, 20, engine, '#ffffff', '#12161c', false);
  assert.ok(strokes.length > 10);
  assert.ok(strokes.every((c) => /^rgb\(\d+, \d+, \d+\)$/.test(c)));
  assert.equal(mixHexOpaque('#000000', '#ffffff', 0.5), 'rgb(128, 128, 128)');

  // Error writes cross, shakes, and stops rAF once settled.
  setAgentLoaderState(engine, 'error', false);
  let alive = true;
  for (let i = 0; i < 120 && alive; i++) {
    now += 16;
    alive = stepAgentLoader(engine, now, false);
  }
  assert.equal(alive, false);

  // Reduced motion settles immediately with zero frame work.
  setAgentLoaderState(engine, 'done', true);
  assert.equal(stepAgentLoader(engine, now + 16, true), false);
});
