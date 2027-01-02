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
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_FONT_WEIGHT,
  FONT_SIZES,
  MAX_UI_SCALE,
  MIN_UI_SCALE,
  MOTION_TOKENS,
  WINDOWS_DEFAULT_SANS_FONT,
  presetLooks,
  resolveNshThemePayload,
  resolveTheme,
} from '@maka-agent/ui/tokens';

function collectTsFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...collectTsFiles(full));
    else if (entry.name.endsWith('.ts') || entry.name.endsWith('.tsx')) out.push(full);
  }
  return out;
}

test('@maka-agent/ui/tokens (src/tokens) has zero NSH or workbench runtime imports', () => {
  const tokensRoot = fileURLToPath(new URL('../src/tokens', import.meta.url));
  const files = collectTsFiles(tokensRoot);
  assert.ok(files.length >= 6);
  const forbidden = /from\s+['"](?:nsh(?:\/[^'"]*)?|[^'"]*workbench\/app[^'"]*)['"]/;
  for (const file of files) {
    const text = readFileSync(file, 'utf8');
    assert.equal(forbidden.test(text), false, `Forbidden runtime import found in ${file}`);
  }
});

test('resolveTheme is pure and deterministic across repeated invocations', () => {
  const input = {
    look: presetLooks.morandi,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: false, reducedMotion: false, uiScale: 1.1, fontWeight: 500 },
  };
  const first = resolveTheme(input);
  const second = resolveTheme(input);
  assert.deepEqual(first, second);
  assert.notEqual(first, second);
});

test('resolveTheme normalizes unchanged default look and keeps colors identical when only geometry changes', () => {
  for (const systemColorScheme of ['light', 'dark']) {
    const defaultNull = resolveTheme({
      look: null,
      environment: { systemColorScheme, os: 'macos', idiom: 'desktop' },
    });
    const defaultPreset = resolveTheme({
      look: presetLooks.default,
      environment: { systemColorScheme, os: 'macos', idiom: 'desktop' },
    });
    assert.deepEqual(defaultNull, defaultPreset);
    assert.equal(defaultNull.isCustomLook, false);
    assert.equal(defaultNull.nshTheme, null);

    // Geometry-only edits on default must not switch palette derivation and jump colors.
    const radiusOnly = {
      ...presetLooks.default,
      cssVars: {
        ...presetLooks.default.cssVars,
        theme: { ...presetLooks.default.cssVars.theme, radius: 14, 'border-width': 2 },
      },
    };
    const resolvedRadiusOnly = resolveTheme({
      look: radiusOnly,
      environment: { systemColorScheme, os: 'macos', idiom: 'desktop' },
    });
    assert.deepEqual(resolvedRadiusOnly.colors, defaultNull.colors);
    assert.equal(resolvedRadiusOnly.geometry.controlRadius, 14);
    assert.equal(resolvedRadiusOnly.geometry.lineWidth, 2);
    assert.equal(resolveNshThemePayload(radiusOnly, { os: 'macos', idiom: 'desktop' }), null);
    assert.equal(resolvedRadiusOnly.nshTheme, null);
  }

  const forcedLight = resolveTheme({
    look: presetLooks.paper,
    environment: {
      systemColorScheme: 'dark',
      colorSchemePreference: 'light',
      os: 'macos',
      idiom: 'desktop',
    },
  });
  assert.equal(forcedLight.appearance, 'light');
  assert.equal(forcedLight.dark, false);
  assert.equal(forcedLight.isCustomLook, true);
  assert.ok(forcedLight.nshTheme !== null);
});

test('resolveTheme handles platform os/idiom differences for Windows fonts and terminal idiom', () => {
  const winDefault = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'windows', idiom: 'desktop' },
  });
  assert.equal(winDefault.fontFamily, WINDOWS_DEFAULT_SANS_FONT);
  assert.equal(winDefault.nshTheme?.cssVars.theme?.['font-sans'], WINDOWS_DEFAULT_SANS_FONT);

  const terminalTheme = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'windows', idiom: 'terminal' },
    accessibility: { highContrast: true },
  });
  assert.equal(terminalTheme.terminal, true);
  assert.equal(terminalTheme.dark, true);
  assert.equal(terminalTheme.geometry.elevation, 'flat');
  assert.equal(terminalTheme.geometry.lineWidth, 1);
  assert.equal(terminalTheme.geometry.modalRadius, 12);
  assert.equal(terminalTheme.fontFamily, undefined);
  assert.equal(terminalTheme.nshTheme, null);
});

test('resolveTheme applies accessibility controls and matches live workbench MOTION_TOKENS', () => {
  assert.equal(MOTION_TOKENS.overlayEnter, 250);
  assert.equal(MOTION_TOKENS.overlayExit, 150);
  assert.equal(MOTION_TOKENS.scaleDropdownIn, 0.97);
  assert.equal(MOTION_TOKENS.scaleDropdownOut, 0.99);

  const theme = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: {
      highContrast: true,
      reducedMotion: true,
      uiScale: 1.25,
      fontWeight: 540,
    },
  });
  assert.equal(theme.highContrast, true);
  assert.equal(theme.reducedMotion, true);
  assert.equal(theme.motion.overlayEnter, 0);
  assert.equal(theme.motion.overlayExit, 0);
  assert.equal(theme.motion.panelEnter, 0);
  assert.equal(theme.motion.distanceEnter, 0);
  assert.equal(theme.motion.scaleDropdownIn, 1);
  assert.equal(theme.motion.scaleDropdownOut, 1);
  // Base fontSizes stay unscaled so NSH windows using set_font_scale() never double-scale.
  assert.equal(theme.typography.fontSizes.body, FONT_SIZES.body);
  assert.equal(
    theme.typography.scaledFontSizes.body,
    Math.round(FONT_SIZES.body * 1.25 * 100) / 100,
  );
  assert.equal(theme.typography.baseFontWeight, 500);
  assert.equal(theme.states.focusRing, theme.colors.accent);

  const clampedLow = resolveTheme({
    accessibility: { uiScale: 0.1, fontWeight: 50 },
  });
  assert.equal(clampedLow.uiScale, MIN_UI_SCALE);
  assert.equal(clampedLow.fontWeight, 200);

  const clampedHigh = resolveTheme({
    accessibility: { uiScale: 99, fontWeight: 900 },
  });
  assert.equal(clampedHigh.uiScale, MAX_UI_SCALE);
  assert.equal(clampedHigh.fontWeight, 600);

  const invalidNumbers = resolveTheme({
    accessibility: { uiScale: Number.NaN, fontWeight: Number.POSITIVE_INFINITY },
  });
  assert.equal(invalidNumbers.uiScale, 1);
  assert.equal(invalidNumbers.fontWeight, DEFAULT_FONT_WEIGHT);
});

test('resolveNshThemePayload omits default macOS payload and emits overrides for custom looks or high contrast', () => {
  assert.equal(resolveNshThemePayload(null, { os: 'macos', idiom: 'desktop' }), null);
  assert.equal(
    resolveNshThemePayload(presetLooks.default, { os: 'macos', idiom: 'desktop' }),
    null,
  );
  const forcedHigh = resolveNshThemePayload(
    null,
    { os: 'macos', idiom: 'desktop' },
    { highContrast: true },
  );
  assert.ok(forcedHigh !== null);
  assert.equal(typeof forcedHigh.cssVars.light['muted-foreground'], 'string');
  assert.equal(typeof forcedHigh.cssVars.dark['muted-foreground'], 'string');
});
