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
  PILL,
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  SURFACE_LEVELS,
  TOPBAR_CONTROL_SIZE,
  TOPBAR_SLOT_HEIGHT,
  TOPBAR_SLOT_INSET,
  capsuleRadius,
  concentricRadius,
  lookIds,
  outerConcentricRadius,
  presetLooks,
  resolveCornerRadius,
  resolveTheme,
} from '@maka-agent/ui/tokens';

test('7-level surface hierarchy defines fills, borders, elevations, and state layers cleanly', () => {
  const light = resolveTheme({ look: null, environment: { systemColorScheme: 'light' } });
  const dark = resolveTheme({ look: null, environment: { systemColorScheme: 'dark' } });
  assert.deepEqual(Object.keys(light.surfaces), [...SURFACE_LEVELS]);
  assert.deepEqual(Object.keys(dark.surfaces), [...SURFACE_LEVELS]);

  assert.equal(light.surfaces.canvas.elevation, 0);
  assert.equal(light.surfaces.panel.elevation, 0);
  assert.equal(light.surfaces.group.elevation, 0);
  assert.equal(light.surfaces.sheet.elevation, 0);
  assert.equal(light.surfaces.inline.elevation, 0);
  assert.equal(light.surfaces.floating.elevation, 2);
  assert.equal(light.surfaces.modal.elevation, 3);

  assert.equal(light.surfaces.panel.boxShadow, null);
  assert.ok(light.surfaces.floating.boxShadow !== null);
  assert.ok(light.surfaces.modal.boxShadow !== null);
  assert.notEqual(light.surfaces.floating.boxShadow, light.surfaces.modal.boxShadow);

  // Dark sheets step above panel while light sheets sit flush on panel with soft border.
  assert.equal(light.surfaces.sheet.background, light.colors.background);
  assert.equal(dark.surfaces.sheet.background, dark.colors.surface);
  assert.equal(light.surfaces.inline.background, light.colors.surface);
  assert.equal(dark.surfaces.inline.background, dark.colors.raised);

  // Flat looks omit top highlights while retaining floating drop shadows.
  const paper = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light' },
  });
  assert.equal(paper.surfaces.floating.topHighlight, null);
  assert.ok(paper.surfaces.floating.boxShadow !== null);
});

test('geometry-aware concentric radius derivation supports Morandi floating, progress bars, and arbitrary insets', () => {
  // Morandi floating outer radius = 18, row radius = 12; with 4pt padding concentric inner radius = 14.
  const morandiFloating = resolveCornerRadius(presetLooks.morandi, { kind: 'floating' });
  const morandiRow = resolveCornerRadius(presetLooks.morandi, { kind: 'row' });
  assert.equal(morandiFloating, 18);
  assert.equal(morandiRow, 12);
  assert.equal(
    resolveCornerRadius(presetLooks.morandi, {
      kind: 'concentric',
      outer: morandiFloating,
      inset: 4,
    }),
    14,
  );

  // 12pt progress bar naturally resolves to 6pt radius; 6pt status dot to 3pt radius.
  assert.equal(capsuleRadius(12), 6);
  assert.equal(resolveCornerRadius(presetLooks.default, { kind: 'capsule', height: 12 }), 6);
  assert.equal(capsuleRadius(STATUS_DOT_SIZE), STATUS_DOT_RADIUS);

  // Sharp corners remain sharp; pill corners remain pill; arbitrary non-enum radii work freely.
  assert.equal(concentricRadius(0, 4), 0);
  assert.equal(concentricRadius(PILL, 4), PILL);
  assert.equal(concentricRadius(18, 4), 14);
  assert.equal(concentricRadius(10, 12), 0);
  assert.equal(concentricRadius(10, 12, 2), 2);
  assert.equal(outerConcentricRadius(14, 4), 18);
  assert.equal(outerConcentricRadius(0, 4), 0);
  assert.equal(outerConcentricRadius(PILL, 4), PILL);
});

test('topbar geometry locks 36pt slot, 28x28pt controls, and concentric slot radius across looks', () => {
  assert.equal(TOPBAR_SLOT_HEIGHT, 36);
  assert.equal(TOPBAR_CONTROL_SIZE, 28);
  assert.equal(TOPBAR_SLOT_INSET, 4);

  const defaultTheme = resolveTheme({ look: presetLooks.default });
  assert.equal(defaultTheme.geometry.topbar.slotHeight, 36);
  assert.equal(defaultTheme.geometry.topbar.controlSize, 28);
  assert.equal(defaultTheme.geometry.topbar.controlHeight, 28);
  assert.equal(defaultTheme.geometry.topbar.verticalInset, 4);
  assert.equal(defaultTheme.geometry.topbar.controlRadius, 8);
  assert.equal(defaultTheme.geometry.topbar.slotRadius, 12);

  const morandiTheme = resolveTheme({ look: presetLooks.morandi });
  assert.equal(morandiTheme.geometry.topbar.controlRadius, PILL);
  assert.equal(morandiTheme.geometry.topbar.slotRadius, PILL);

  const bauhausTheme = resolveTheme({ look: presetLooks.bauhaus });
  assert.equal(bauhausTheme.geometry.topbar.controlRadius, 0);
  assert.equal(bauhausTheme.geometry.topbar.slotRadius, 0);
});

test('status dot recipe enforces 6pt size and 3pt radius across all semantic tones', () => {
  const theme = resolveTheme({
    look: presetLooks.blueprint,
    environment: { systemColorScheme: 'dark' },
  });
  for (const tone of ['accent', 'success', 'warning', 'danger', 'muted']) {
    const dot = theme.geometry.statusDots[tone];
    assert.equal(dot.size, 6);
    assert.equal(dot.radius, 3);
    assert.equal(dot.color, theme.colors[tone]);
  }
});

test('Look-derived translucent capsule tint tracks active Look tone while staying translucent', () => {
  const blueprintDark = resolveTheme({
    look: presetLooks.blueprint,
    environment: { systemColorScheme: 'dark' },
  });
  const paperDark = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'dark' },
  });
  assert.notEqual(blueprintDark.geometry.capsule.tint, paperDark.geometry.capsule.tint);

  for (const id of lookIds) {
    for (const appearance of ['light', 'dark']) {
      const theme = resolveTheme({
        look: presetLooks[id],
        environment: { systemColorScheme: appearance },
      });
      const { tint, hoverTint, activeTint } = theme.geometry.capsule;
      for (const hex of [tint, hoverTint, activeTint]) {
        assert.match(hex, /^#[0-9a-f]{8}$/, `${id} (${appearance}) translucent hex ${hex}`);
        assert.notEqual(
          hex.slice(7, 9),
          'ff',
          `${id} (${appearance}) capsule tint must be translucent`,
        );
      }
    }
  }
});
