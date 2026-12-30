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

test('full per-surface contrast matrix passes across all built-in Looks, 7 surface levels, and state overlays', () => {
  const interactiveSurfaces = ['canvas', 'panel', 'group', 'sheet', 'floating', 'modal'];

  for (const id of lookIds) {
    const look = presetLooks[id];
    for (const appearance of ['light', 'dark']) {
      const theme = resolveTheme({ look, environment: { systemColorScheme: appearance } });
      const min = theme.highContrast ? 7 : 4.5;

      // 1. All 4 text roles across all 7 semantic surfaces at rest + auxiliary fills & capsule glass.
      const restReport = auditThemeContrast(theme, {
        surfaces: SURFACE_LEVELS,
        states: ['rest'],
      });
      assert.equal(
        restReport.pass,
        true,
        `${id} (${appearance}) rest failures: ${JSON.stringify([...restReport.failures, ...restReport.auxiliaryFailures])}`,
      );
      assert.equal(restReport.entries.length, 4 * 7);

      // 2. Primary & secondary text across all 7 surfaces x all 5 state layers (rest/quiet/hover/selected/press).
      const primaryStateReport = auditThemeContrast(theme, {
        foregrounds: ['text', 'secondary'],
        surfaces: SURFACE_LEVELS,
        states: ['rest', 'quiet', 'hover', 'selected', 'press'],
      });
      assert.equal(
        primaryStateReport.pass,
        true,
        `${id} (${appearance}) primary/secondary state failures: ${JSON.stringify(primaryStateReport.failures)}`,
      );

      // 3. Muted text across interactive surfaces under rest, quiet, hover, and selected overlays.
      const mutedInteractiveReport = auditThemeContrast(theme, {
        foregrounds: ['muted'],
        surfaces: interactiveSurfaces,
        states: ['rest', 'quiet', 'hover', 'selected'],
        minimum: min,
      });
      assert.equal(
        mutedInteractiveReport.pass,
        true,
        `${id} (${appearance}) muted interactive failures: ${JSON.stringify(mutedInteractiveReport.failures)}`,
      );
    }
  }
});

test('highContrast accessibility override enforces >= 7:1 across all 7 rest surfaces and capsule glass', () => {
  for (const id of lookIds) {
    const look = presetLooks[id];
    for (const appearance of ['light', 'dark']) {
      const report = auditLookContrast(
        look,
        appearance,
        { highContrast: true },
        { surfaces: SURFACE_LEVELS, states: ['rest'] },
      );
      assert.equal(report.minimum, 7);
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
