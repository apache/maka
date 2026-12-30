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
  CONTRAST_FOREGROUND_ROLES,
  CONTRAST_SURFACE_STATES,
  SURFACE_LEVELS,
  auditLookContrast,
  auditThemeContrast,
  compositeOver,
  compositeStack,
  contrast,
  lookChoice,
  lookIds,
  lookTokens,
  presetLooks,
  relativeLuminance,
  resolveTheme,
} from '@maka-agent/ui/tokens';

test('WCAG relative luminance and alpha compositing follow exact sRGB formulas', () => {
  assert.equal(relativeLuminance('#000000'), 0);
  assert.equal(relativeLuminance('#ffffff'), 1);
  assert.equal(Math.round(contrast('#000000', '#ffffff')), 21);
  assert.equal(contrast('#777777', '#777777'), 1);
  assert.equal(compositeOver('#ffffff80', '#000000'), '#808080');
  assert.equal(compositeOver('#ff0000ff', '#00ff00'), '#ff0000');
  assert.equal(compositeOver('#ff000000', '#00ff00'), '#00ff00');
  assert.equal(compositeStack(['#ffffff80', '#00000080'], '#000000'), '#404040');
  assert.equal(contrast('#ffffff80', '#000000'), contrast('#808080', '#000000'));
  assert.equal(contrast(' #ffffff ', ' #000000ff '), contrast('#ffffff', '#000000'));
});

test('all built-in Looks keep muted and accentText >= 4.5:1 on C.surface (Paper, Morandi, Blueprint, etc.)', () => {
  for (const id of lookIds) {
    const look = presetLooks[id];
    const min = lookChoice(look, 'contrast') === 'high' ? 7 : 4.5;
    for (const mode of ['light', 'dark']) {
      const tokens = lookTokens(look.cssVars[mode], look);
      const mutedOnSurface = contrast(tokens.muted, tokens.surface);
      const accentOnSurface = contrast(tokens.accentText, tokens.surface);
      assert.ok(
        mutedOnSurface >= min,
        `${id} (${mode}) muted (${tokens.muted}) on surface (${tokens.surface}) = ${mutedOnSurface.toFixed(2)} < ${min}`,
      );
      assert.ok(
        accentOnSurface >= min,
        `${id} (${mode}) accentText (${tokens.accentText}) on surface (${tokens.surface}) = ${accentOnSurface.toFixed(2)} < ${min}`,
      );
    }
  }
});

test('full 4x7x5 per-surface contrast matrix passes with zero tolerance across all built-in Looks and states', () => {
  const expectedEntries =
    CONTRAST_FOREGROUND_ROLES.length * SURFACE_LEVELS.length * CONTRAST_SURFACE_STATES.length;

  for (const id of lookIds) {
    const look = presetLooks[id];
    for (const appearance of ['light', 'dark']) {
      const theme = resolveTheme({ look, environment: { systemColorScheme: appearance } });
      const report = auditThemeContrast(theme, { tolerance: 0 });
      assert.equal(report.entries.length, expectedEntries);
      assert.equal(
        report.pass,
        true,
        `${id} (${appearance}) failures: ${JSON.stringify([...report.failures, ...report.auxiliaryFailures])}`,
      );
    }
  }

  // Both unchanged default (look: null) and modified-default derived paths must pass full 4x7x5.
  const modifiedDefault = {
    ...presetLooks.default,
    cssVars: {
      ...presetLooks.default.cssVars,
      theme: { ...presetLooks.default.cssVars.theme, radius: 12 },
    },
  };
  for (const look of [null, modifiedDefault]) {
    for (const appearance of ['light', 'dark']) {
      const report = auditLookContrast(look, appearance, undefined, { tolerance: 0 });
      assert.equal(report.entries.length, expectedEntries);
      assert.equal(
        report.pass,
        true,
        `default variant (${appearance}) failures: ${JSON.stringify([...report.failures, ...report.auxiliaryFailures])}`,
      );
    }
  }
});

test('highContrast accessibility override enforces >= 7:1 across full 4x7x5 matrix and capsule glass', () => {
  const expectedEntries =
    CONTRAST_FOREGROUND_ROLES.length * SURFACE_LEVELS.length * CONTRAST_SURFACE_STATES.length;

  for (const id of lookIds) {
    const look = presetLooks[id];
    for (const appearance of ['light', 'dark']) {
      const report = auditLookContrast(look, appearance, { highContrast: true }, { tolerance: 0 });
      assert.equal(report.minimum, 7);
      assert.equal(report.entries.length, expectedEntries);
      assert.equal(
        report.pass,
        true,
        `${id} (${appearance}) highContrast failures: ${JSON.stringify([...report.failures, ...report.auxiliaryFailures])}`,
      );
    }
  }
});

test('auditThemeContrast detects intentionally low-contrast custom looks', () => {
  const lowContrastLook = {
    ...presetLooks.paper,
    cssVars: {
      ...presetLooks.paper.cssVars,
      light: {
        ...presetLooks.paper.cssVars.light,
        'muted-foreground': '#b5afa2',
      },
    },
  };
  const report = auditLookContrast(lowContrastLook, 'light', undefined, {
    foregrounds: ['muted'],
    surfaces: ['panel', 'group'],
    states: ['rest'],
  });
  assert.equal(report.pass, false);
  assert.equal(report.failures.length, 2);
  assert.ok(report.worst !== null && report.worst.ratio < 4.5);
});
