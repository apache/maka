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
import { contrast, compositeOver } from '../../../../packages/maka-ui/src/tokens/color.ts';
import { defaultRuntimePalette } from '../../../../packages/maka-ui/src/tokens/look.ts';
import { bakaCapsuleColors } from '../app/bakaCapsuleLayout.ts';
import {
  glassFrame,
  interpolateFrame,
  parsePin,
  pinAt,
  solveOverlay,
} from '../app/floating/FloatingOverlayController.ts';

const bounds = (x, y, width, height) => ({ origin: { x, y }, size: { width, height } });
const screen = { id: 'main', visibleBounds: bounds(0, 40, 1280, 840), cutouts: [] };
const base = { screens: [screen], windows: [], pin: null, dictating: false, now: 0 };

test('avoid the occupied edge and the cutout without leaving the work area', () => {
  const layout = solveOverlay({
    ...base,
    screens: [{ ...screen, cutouts: [bounds(0, 40, 450, 150)] }],
    windows: [{ x: 490, y: 0, width: 790, height: 900 }],
  });
  for (const r of [layout.capsule, layout.panel]) {
    assert.ok(r.x >= 0 && r.x + r.width <= 490);
    assert.ok(r.y >= 190 && r.y + r.height <= 880);
  }
});

test('keep a resting capsule steady during rapid requests, then respect the next placement', () => {
  const previous = solveOverlay({ ...base, placement: 'left' });
  assert.deepEqual(
    solveOverlay({ ...base, placement: 'right', previous, now: 100 }).capsule,
    previous.capsule,
  );
  assert.ok(
    solveOverlay({ ...base, placement: 'right', previous, now: 5000 }).capsule.x >
      previous.capsule.x,
  );
});

test('a drag survives new content, another active display, and display rearrangement', () => {
  const second = { ...screen, id: 'external', visibleBounds: bounds(-1280, 40, 1280, 840) };
  const pin = pinAt({ x: -802, y: 340 }, [screen, second]);
  const screens = [screen, { ...second, visibleBounds: bounds(1280, 80, 1280, 840) }];
  const layout = solveOverlay({
    ...base,
    screens,
    pin,
    placement: 'right',
    windows: [{ x: 0, y: 0, width: 2200, height: 900 }],
  });
  assert.equal(layout.capsule.x, 1758);
  assert.equal(layout.capsule.y, 380);
  assert.ok(
    layout.panel.y >= layout.capsule.y + layout.capsule.height ||
      layout.panel.y + layout.panel.height <= layout.capsule.y,
  );
});

test('a disconnected display releases the pin until it returns', () => {
  const other = { ...screen, id: 'other', visibleBounds: bounds(-1280, 40, 1280, 840) };
  const pin = pinAt({ x: -920, y: 305 }, [screen, other]);
  const previous = solveOverlay({ ...base, screens: [screen, other], pin });
  const detached = solveOverlay({
    ...base,
    pin,
    previous,
    placement: 'right',
    windows: [{ x: 0, y: 0, width: 600, height: 900 }],
  });
  assert.ok(detached.capsule.x > 600);
  assert.deepEqual(
    solveOverlay({ ...base, screens: [screen, other], pin, previous: detached }).capsule,
    previous.capsule,
  );
});
test('invalid storage cannot supply non-numeric desktop coordinates', () => {
  assert.equal(parsePin('{"x":20,"y":"30","display":"main"}'), null);
  assert.equal(parsePin('{"x":20,"y":30}'), null);
  assert.equal(parsePin('null'), null);
  assert.deepEqual(parsePin('{"display":"main","x":20,"y":30}'), { display: 'main', x: 20, y: 30 });
});

test('floating body text stays legible over black and white desktops', () => {
  for (const dark of [true, false]) {
    const ink = dark ? defaultRuntimePalette.dark : defaultRuntimePalette.light;
    const colors = bakaCapsuleColors(dark);
    for (const tint of [colors.desktopTint, colors.desktopActiveTint]) {
      for (const backdrop of ['#000000', '#ffffff']) {
        const glass = compositeOver(tint, backdrop);
        for (const text of [ink.text, ink.secondary]) {
          assert.ok(contrast(text, glass) >= 4.5, `${text} against ${glass}`);
        }
      }
    }
  }
});

test('a single glass surface grows inward at the bottom right and returns to its pin', () => {
  const pin = pinAt({ x: 1104, y: 808 }, [screen]);
  const layout = solveOverlay({ ...base, pin });
  const closed = glassFrame(layout, 0);
  assert.deepEqual(closed, { x: 1104, y: 808, width: 160, height: 56 });
  const expanded = glassFrame(layout, 208);
  assert.deepEqual(expanded, { x: 900, y: 600, width: 364, height: 264 });
  for (const [from, to] of [
    [closed, expanded],
    [expanded, closed],
  ]) {
    assert.deepEqual(interpolateFrame(from, to, 0), from);
    assert.deepEqual(interpolateFrame(from, to, 1), to);
    const midway = interpolateFrame(from, to, 0.25);
    assert.ok(midway.width > closed.width && midway.width < expanded.width);
    assert.equal(midway.x + midway.width, 1264);
    assert.equal(midway.y + midway.height, 864);
  }
  assert.equal(glassFrame(layout, 1000).height, 436);
});
