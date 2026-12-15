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
  createAgentLoaderDriver,
  createAgentLoaderEngine,
  drawAgentLoader,
  LOADER_TOKENS,
  mixHexOpaque,
  setAgentLoaderState,
  stepAgentLoader,
} from '../app/agentLoader.ts';
import {
  easeOutCubicBezier,
  hexWithAlpha,
  nextStreamLetterEnd,
  stepStreamPacer,
  STREAM_TOKENS,
} from '../app/streamPacing.ts';

test('Letter units preserve surrogate pairs and combining marks', () => {
  const text = 'A🔍e\u0301你';
  const u1 = nextStreamLetterEnd(text, 0);
  assert.equal(text.slice(0, u1.end), 'A');
  const u2 = nextStreamLetterEnd(text, u1.end);
  assert.equal(text.slice(u1.end, u2.end), '🔍');
  const u3 = nextStreamLetterEnd(text, u2.end);
  assert.equal(text.slice(u2.end, u3.end), 'e\u0301');
  const u4 = nextStreamLetterEnd(text, u3.end);
  assert.equal(text.slice(u3.end, u4.end), '你');
});

test('Pacer smooths bursty chunks and finishes remaining backlog within ~0.3s of stream end', () => {
  const raw = 'The quick brown fox jumps over the lazy dog. '.repeat(4);
  let state = { shown: 0, rate: STREAM_TOKENS.speedCharsPerSec, carry: 0, endedAtMs: null };
  const dt = 1 / 60;
  for (let f = 0; f < 24; f++) {
    state = stepStreamPacer({
      raw,
      active: true,
      speed: 110,
      dtSec: dt,
      nowMs: f * 16.67,
      ...state,
    });
  }
  assert.ok(state.shown > 40 && state.shown < raw.length);
  for (let f = 24; f < 46; f++) {
    state = stepStreamPacer({
      raw,
      active: false,
      speed: 110,
      dtSec: dt,
      nowMs: f * 16.67,
      ...state,
    });
  }
  assert.equal(state.shown, raw.length);
});

test('Ease-out and hex alpha helpers stay bounded', () => {
  assert.ok(easeOutCubicBezier(0.5) > 0.7 && easeOutCubicBezier(1) === 1);
  assert.match(hexWithAlpha('#12161c', 0.5), /^rgba\(/);
});

test('AgentLoader curves stay within radius 26, morph continuously, mix opaquely, and auto-stop on Done/Error', () => {
  const engine = createAgentLoaderEngine('thinking');
  assert.equal(engine.currentCurve.length, LOADER_TOKENS.samples * 2);
  const maxRadius = (pts) => {
    let peak = 0;
    for (let i = 0; i < pts.length; i += 2) peak = Math.max(peak, Math.hypot(pts[i], pts[i + 1]));
    return peak;
  };
  assert.ok(maxRadius(engine.currentCurve) <= 26.01);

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
  assert.ok(strokes.length > 10 && strokes.length <= 32);
  assert.ok(strokes.every((c) => /^rgb\(\d+, \d+, \d+\)$/.test(c)));
  assert.equal(mixHexOpaque('#000000', '#ffffff', 0.5), 'rgb(128, 128, 128)');

  const settled = [];
  let frameCb = null;
  const driver = createAgentLoaderDriver({
    initialState: 'thinking',
    isStill: () => false,
    subscribeFrame: (cb) => {
      frameCb = cb;
      return () => {
        if (frameCb === cb) frameCb = null;
      };
    },
    onFrame: () => {},
    onSettled: (s) => settled.push(s),
  });
  driver.sync('error', false);
  for (let i = 0; i < 120 && frameCb; i++) {
    now += 16;
    if (!frameCb(now)) frameCb = null;
  }
  assert.deepEqual(settled, ['error']);
  assert.equal(frameCb, null);

  driver.sync('working', false);
  driver.sync('done', true);
  assert.deepEqual(settled, ['error', 'done']);

  // Enabling reduced motion mid-transition settles leavingMark/angle even when state stays working.
  driver.sync('working', false);
  now += 16;
  if (frameCb) frameCb(now);
  assert.ok(driver.engine.leavingMark !== null);
  driver.sync('working', true);
  assert.equal(driver.engine.leavingMark, null);
  assert.equal(driver.engine.loaderAlpha, 1);
  assert.equal(driver.engine.angle, 0);
  driver.stop();

  // An already-settled terminal loader (e.g. historical failed tool card) does not spin an idle rAF.
  let subCalls = 0;
  const settledHistorical = [];
  const historical = createAgentLoaderDriver({
    initialState: 'error',
    isStill: () => false,
    subscribeFrame: () => {
      subCalls += 1;
      return () => {};
    },
    onFrame: () => {},
    onSettled: (s) => settledHistorical.push(s),
  });
  historical.sync('error', false);
  assert.equal(subCalls, 0);
  assert.deepEqual(settledHistorical, ['error']);
  historical.stop();

  // Frame throttling caps 120 Hz rAF redraws at ~30 fps active and ~20 fps in steady waiting.
  let draws = 0;
  let capCb = null;
  const capped = createAgentLoaderDriver({
    initialState: 'working',
    isStill: () => false,
    subscribeFrame: (cb) => {
      capCb = cb;
      return () => {
        if (capCb === cb) capCb = null;
      };
    },
    onFrame: () => {
      draws += 1;
    },
  });
  capped.sync('working', false);
  let t = 0;
  for (let i = 0; i < 120; i++) {
    t += 1000 / 120;
    capCb(t);
  }
  assert.ok(draws <= 32, `expected <= 32 working draws/sec at 120Hz, got ${draws}`);

  capped.sync('waiting', false);
  for (let i = 0; i < 240; i++) {
    t += 1000 / 120;
    capCb(t);
  }
  draws = 0;
  for (let i = 0; i < 120; i++) {
    t += 1000 / 120;
    capCb(t);
  }
  assert.ok(draws <= 21, `expected <= 21 steady waiting draws/sec at 120Hz, got ${draws}`);
  capped.stop();

  // Reduced-motion static draw renders a visible outline (>= 0.40 contrast) and a multi-segment rest arc.
  let lineToCount = 0;
  const rmStrokes = [];
  const rmCtx = {
    lineWidth: 1,
    lineCap: 'butt',
    lineJoin: 'miter',
    strokeStyle: '',
    save() {},
    restore() {},
    scale() {},
    beginPath() {},
    moveTo() {},
    lineTo() {
      lineToCount += 1;
    },
    closePath() {},
    stroke() {
      rmStrokes.push(String(this.strokeStyle));
    },
  };
  const rmEngine = createAgentLoaderEngine('waiting');
  drawAgentLoader(rmCtx, 16, rmEngine, '#ffffff', '#000000', true);
  assert.equal(rmStrokes.length, 2);
  const outlineRgb = Number(rmStrokes[0].match(/\d+/)[0]);
  assert.ok(
    outlineRgb >= 100,
    `expected visible reduced-motion waiting outline, got ${rmStrokes[0]}`,
  );
  assert.ok(
    lineToCount > LOADER_TOKENS.samples + 5,
    'expected multi-segment rest arc under reduced motion',
  );
});
