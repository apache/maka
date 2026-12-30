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
  CONTRAST_SURFACE_STATES,
  SURFACE_LEVELS,
  auditLookContrast,
  auditThemeContrast,
  compositeOver,
  compositeStack,
  contrast,
  defaultRuntimePalette,
  fixPickedColor,
  hardToRead,
  lookChoice,
  lookIds,
  lookTokens,
  pickedColorContrast,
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

test('defaultRuntimePalette keeps original brand blue and muted ink hierarchy intact', () => {
  assert.equal(defaultRuntimePalette.light.accent, '#2563eb');
  assert.equal(defaultRuntimePalette.light.accentText, '#2563eb');
  assert.equal(defaultRuntimePalette.light.muted, '#57606f');
  assert.equal(defaultRuntimePalette.dark.muted, '#939eb0');
  assert.equal(defaultRuntimePalette.dark.accentText, '#60a5fa');
});

test('all built-in Looks keep static muted and accentText >= 4.5:1 on C.surface and C.raised', () => {
  for (const id of lookIds) {
    const look = presetLooks[id];
    const min = lookChoice(look, 'contrast') === 'high' ? 7 : 4.5;
    for (const mode of ['light', 'dark']) {
      const tokens = lookTokens(look.cssVars[mode], look);
      for (const layer of ['background', 'surface', 'raised']) {
        const mutedRatio = contrast(tokens.muted, tokens[layer]);
        const accentRatio = contrast(tokens.accentText, tokens[layer]);
        assert.ok(
          mutedRatio >= min,
          `${id} (${mode}) muted (${tokens.muted}) on ${layer} (${tokens[layer]}) = ${mutedRatio.toFixed(2)} < ${min}`,
        );
        assert.ok(
          accentRatio >= min,
          `${id} (${mode}) accentText (${tokens.accentText}) on ${layer} (${tokens[layer]}) = ${accentRatio.toFixed(2)} < ${min}`,
        );
      }
    }
  }
});

test('all built-in Looks pass static surfaces, transparent sRGB states, OKLab filled buttons, and actionPress (standard & highContrast)', () => {
  for (const forceHigh of [false, true]) {
    for (const id of lookIds) {
      const look = presetLooks[id];
      for (const appearance of ['light', 'dark']) {
        const theme = resolveTheme({
          look,
          environment: { systemColorScheme: appearance },
          accessibility: { highContrast: forceHigh },
        });
        const min = theme.highContrast ? 7 : 4.5;

        // 1. All 4 text roles on all 7 static surfaces + OKLab filled buttons (surface & raised) + actionPress.
        const restAndControls = auditThemeContrast(theme, {
          surfaces: SURFACE_LEVELS,
          states: ['rest'],
          tolerance: 0,
        });
        assert.equal(restAndControls.minimum, min);
        assert.equal(
          restAndControls.pass,
          true,
          `${id} (${appearance}, hc=${forceHigh}) rest/controls failures: ${JSON.stringify([...restAndControls.failures, ...restAndControls.auxiliaryFailures])}`,
        );

        // 2. Primary & secondary text across all 7 surfaces x all 5 sRGB transparent state layers.
        const interactive = auditThemeContrast(theme, {
          foregrounds: ['text', 'secondary'],
          surfaces: SURFACE_LEVELS,
          states: CONTRAST_SURFACE_STATES,
          tolerance: 0,
        });
        assert.equal(
          interactive.pass,
          true,
          `${id} (${appearance}, hc=${forceHigh}) interactive failures: ${JSON.stringify(interactive.failures)}`,
        );
      }
    }
  }
});

test('Blueprint light with button-fill: accent keeps actionPress readable >= 4.5:1', () => {
  const blueprintAccent = {
    ...presetLooks.blueprint,
    cssVars: {
      ...presetLooks.blueprint.cssVars,
      theme: { ...presetLooks.blueprint.cssVars.theme, 'button-fill': 'accent' },
    },
  };
  const report = auditLookContrast(blueprintAccent, 'light', undefined, {
    states: ['rest'],
    tolerance: 0,
  });
  assert.equal(report.pass, true, JSON.stringify(report.auxiliaryFailures));
  const actionPress = report.auxiliary.find((entry) => entry.label === 'onAction/actionPress');
  assert.ok(actionPress && actionPress.ratio >= 4.5, `actionPress ratio = ${actionPress?.ratio}`);
});

test('mixed-polarity custom sidebar (Paper light + #101010 sidebar) never collapses main-panel contrast', () => {
  const mixedSidebar = {
    ...presetLooks.paper,
    cssVars: {
      ...presetLooks.paper.cssVars,
      light: {
        ...presetLooks.paper.cssVars.light,
        card: '#101010',
      },
    },
  };
  assert.equal(hardToRead(mixedSidebar), false);

  for (const highContrast of [false, true]) {
    const theme = resolveTheme({
      look: mixedSidebar,
      environment: { systemColorScheme: 'light' },
      accessibility: { highContrast },
    });
    const min = highContrast ? 7 : 4.5;

    // Main panel text must stay ~14.39:1, not collapse to #ffffff (1.13:1).
    assert.ok(
      contrast(theme.colors.text, theme.colors.background) >= 14,
      `hc=${highContrast} main panel text collapsed to ${theme.colors.text}`,
    );
    assert.ok(contrast(theme.colors.secondary, theme.colors.background) >= 8);
    assert.ok(contrast(theme.colors.muted, theme.colors.surface) >= min);
    assert.ok(contrast(theme.colors.accentText, theme.colors.surface) >= min);

    // Independent dark sidebar resolves its own bright chrome foregrounds.
    assert.ok(contrast(theme.surfaces.canvas.foregrounds.text, '#101010') >= 14);
    assert.ok(contrast(theme.surfaces.canvas.foregrounds.muted, '#101010') >= min);
    assert.ok(contrast(theme.surfaces.canvas.foregrounds.accentText, '#101010') >= min);

    const restReport = auditThemeContrast(theme, { states: ['rest'], tolerance: 0 });
    assert.equal(
      restReport.pass,
      true,
      `mixed sidebar hc=${highContrast} failures: ${JSON.stringify([...restReport.failures, ...restReport.auxiliaryFailures])}`,
    );
  }
});

test('hardToRead, pickedColorContrast, and fixPickedColor agree across both background and surface', () => {
  // Borderline muted color that passes on background (~4.52:1) but fails on surface (~4.18:1).
  const surfaceFailing = {
    ...presetLooks.paper,
    cssVars: {
      ...presetLooks.paper.cssVars,
      light: {
        ...presetLooks.paper.cssVars.light,
        'muted-foreground': '#726e66',
      },
    },
  };
  assert.equal(hardToRead(surfaceFailing), true);
  const check = pickedColorContrast(surfaceFailing, 'light', 'muted-foreground');
  assert.ok(check.ratio < 4.5, `expected < 4.5 on surface, got ${check.ratio}`);

  const fixed = fixPickedColor(surfaceFailing, 'light', 'muted-foreground', 4.5);
  const repaired = {
    ...surfaceFailing,
    cssVars: {
      ...surfaceFailing.cssVars,
      light: { ...surfaceFailing.cssVars.light, 'muted-foreground': fixed },
    },
  };
  assert.equal(hardToRead(repaired), false);
  assert.ok(pickedColorContrast(repaired, 'light', 'muted-foreground').ratio >= 4.5);
});
