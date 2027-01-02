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
  fitImageScale,
  INLINE_CANVAS_INSET,
  inlineFitViewport,
  inlineFrameBorderWidth,
  inlineInitialScale,
  isRasterImagePath,
  nextInlineZoomKind,
  stripAssetRetryFragment,
  withAssetRetryAttempt,
} from '../app/stage/imagePreviewCore.ts';

test('isRasterImagePath matches supported raster extensions and rejects dotfiles or non-raster files', () => {
  for (const valid of [
    'shot.png',
    'assets/hero.JPG',
    'dir\\nested\\photo.jpeg',
    'anim.gif',
    'banner.webp',
    '  trimmed.png  ',
  ]) {
    assert.equal(isRasterImagePath(valid), true, `expected raster: ${valid}`);
  }
  for (const invalid of [
    '',
    '   ',
    '.png',
    'dir/.png',
    'icon.svg',
    'photo.avif',
    'notes.md',
    'README',
    'fake_png',
  ]) {
    assert.equal(isRasterImagePath(invalid), false, `expected non-raster: ${invalid}`);
  }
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

test('withAssetRetryAttempt appends or replaces #retry=<n> on asset:/ URIs only', () => {
  assert.equal(withAssetRetryAttempt('asset:/remote-image/abc', 0), 'asset:/remote-image/abc');
  assert.equal(
    withAssetRetryAttempt('asset:/remote-image/abc', 1),
    'asset:/remote-image/abc#retry=1',
  );
  assert.equal(
    withAssetRetryAttempt('asset:/ui-image/xyz#retry=1', 2),
    'asset:/ui-image/xyz#retry=2',
  );
  assert.equal(withAssetRetryAttempt('data:image/png;base64,AAA', 2), 'data:image/png;base64,AAA');
  assert.equal(
    stripAssetRetryFragment('asset:/remote-image/abc#retry=4'),
    'asset:/remote-image/abc',
  );
  assert.equal(
    stripAssetRetryFragment('asset:/remote-image/abc#retry=bad'),
    'asset:/remote-image/abc#retry=bad',
  );
});
