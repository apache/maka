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

import test from 'node:test';
import assert from 'node:assert/strict';
import {
  buildImageTabLabels,
  fitImageScale,
  INLINE_CANVAS_INSET,
  inlineFitViewport,
  inlineFrameBorderWidth,
  inlineInitialScale,
  nextInlineZoomKind,
} from '../app/stage/imagePreviewCore.ts';

test('single unnamed image keeps the fallback title without a badge', () => {
  const only = { kind: 'image', instance: 1, image: {} };
  const labels = buildImageTabLabels([only], 'Original image');
  assert.deepEqual(labels.get(1), {
    base: 'Original image',
    ordinal: null,
    badge: null,
    full: 'Original image',
  });
});

test('multiple unnamed images receive trailing badges while unique named images stay plain', () => {
  const first = { kind: 'image', instance: 1, image: {} };
  const named = { kind: 'image', instance: 2, image: { title: 'diagram.png' } };
  const second = { kind: 'image', instance: 3, image: {} };
  const third = { kind: 'image', instance: 4, image: { title: '  ' } };
  const labels = buildImageTabLabels([first, named, second, third], 'Original image');

  assert.deepEqual(labels.get(1), {
    base: 'Original image',
    ordinal: 1,
    badge: '#1',
    full: 'Original image #1',
  });
  assert.deepEqual(labels.get(2), {
    base: 'diagram.png',
    ordinal: null,
    badge: null,
    full: 'diagram.png',
  });
  assert.deepEqual(labels.get(3), {
    base: 'Original image',
    ordinal: 2,
    badge: '#2',
    full: 'Original image #2',
  });
  assert.deepEqual(labels.get(4), {
    base: 'Original image',
    ordinal: 3,
    badge: '#3',
    full: 'Original image #3',
  });
});

test('duplicate long filenames keep separate unclipped badges without affecting non-image tabs', () => {
  const longName = 'Screenshot 2026-12-29 at 18.37.54.png';
  const a = { kind: 'image', instance: 10, image: { title: longName } };
  const file = { kind: 'file', instance: 11 };
  const b = { kind: 'image', instance: 12, image: { title: longName } };
  const labels = buildImageTabLabels([a, file, b], 'Original image');

  assert.equal(labels.has(11), false);
  assert.deepEqual(labels.get(10), {
    base: longName,
    ordinal: 1,
    badge: '#1',
    full: `${longName} #1`,
  });
  assert.deepEqual(labels.get(12), {
    base: longName,
    ordinal: 2,
    badge: '#2',
    full: `${longName} #2`,
  });
});

test('inlineInitialScale leaves breathing inset on large images and caps small images at 100%', () => {
  const viewport = { width: 416, height: 516 };
  assert.deepEqual(inlineFitViewport(viewport), {
    width: 416 - INLINE_CANVAS_INSET * 2,
    height: 516 - INLINE_CANVAS_INSET * 2,
  });
  assert.equal(fitImageScale(viewport, { width: 100, height: 100 }), 4.16);
  assert.equal(inlineInitialScale(viewport, { width: 100, height: 100 }), 1);
  assert.ok(Math.abs(inlineInitialScale(viewport, { width: 800, height: 1000 }) - 0.5) < 1e-6);
});

test('inlineFrameBorderWidth keeps a constant 1pt screen stroke across zoom-out and high zoom-in', () => {
  for (const scale of [0.1, 0.36, 1, 4, 12]) {
    const screenStroke = inlineFrameBorderWidth(scale, 0.05) * scale;
    assert.ok(
      Math.abs(screenStroke - 1) < 1e-6,
      `expected 1pt at scale ${scale}, got ${screenStroke}`,
    );
  }
});

test('nextInlineZoomKind handles near-100% fit round-trips and low-fit single zoom steps', () => {
  // Near-100% fit (98.72%): toggles to 100% and toggles cleanly back to fit.
  assert.equal(nextInlineZoomKind(0.9872, 0.9872), 'actual');
  assert.equal(nextInlineZoomKind(1, 0.9872), 'fit');

  // Very tall image fit (5.4%): a single +25% step (6.75%) switches toggle back to fit.
  assert.equal(nextInlineZoomKind(0.054, 0.054), 'actual');
  assert.equal(nextInlineZoomKind(0.0675, 0.054), 'fit');

  // Standard cases.
  assert.equal(nextInlineZoomKind(0.5, 0.5), 'actual');
  assert.equal(nextInlineZoomKind(1, 0.5), 'fit');
  assert.equal(nextInlineZoomKind(1.5, 0.5), 'fit');
  assert.equal(nextInlineZoomKind(1, 1), 'fit');
  assert.equal(nextInlineZoomKind(2, 1), 'fit');
});
