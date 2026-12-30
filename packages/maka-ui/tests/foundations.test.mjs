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
import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_FONT_WEIGHT,
  FONT_SIZES,
  MAX_UI_SCALE,
  MIN_UI_SCALE,
  WINDOWS_DEFAULT_SANS_FONT,
  presetLooks,
  resolveNshThemePayload,
  resolveTheme,
} from '@maka-agent/ui/tokens';
import * as rootEntry from '@maka-agent/ui';

function collectTsFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...collectTsFiles(full));
    else if (entry.name.endsWith('.ts') || entry.name.endsWith('.tsx')) out.push(full);
  }
  return out;
}

test('@maka-agent/ui/tokens has zero NSH or workbench runtime imports', () => {
  const srcRoot = fileURLToPath(new URL('../src', import.meta.url));
  const files = collectTsFiles(srcRoot);
  assert.ok(files.length >= 6);
  const forbidden = /from\s+['"](?:nsh(?:\/[^'"]*)?|[^'"]*workbench\/app[^'"]*)['"]/;
  for (const file of files) {
    const text = readFileSync(file, 'utf8');
    assert.equal(forbidden.test(text), false, `Forbidden runtime import found in ${file}`);
  }
  assert.equal(typeof rootEntry.resolveTheme, 'function');
  assert.equal(typeof rootEntry.auditThemeContrast, 'function');
});

test('@maka-agent/ui passes standalone strict tsconfig (types: [], ES2023, erasableSyntaxOnly)', () => {
  const pkgRoot = fileURLToPath(new URL('..', import.meta.url));
  const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
  const tscBin = join(repoRoot, 'node_modules/typescript/bin/tsc');
  assert.ok(existsSync(tscBin), `Expected TypeScript binary at ${tscBin}`);
  execFileSync(process.execPath, [tscBin, '-p', join(pkgRoot, 'tsconfig.json')], {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: 'pipe',
  });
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

test('resolveTheme normalizes unchanged default look and honors color scheme preferences', () => {
  const defaultNull = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
  });
  const defaultPreset = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
  });
  assert.deepEqual(defaultNull, defaultPreset);
  assert.equal(defaultNull.isCustomLook, false);
  assert.equal(defaultNull.dark, true);
  assert.equal(defaultNull.nshTheme, null);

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
  assert.equal(terminalTheme.fontFamily, undefined);
  assert.equal(terminalTheme.nshTheme, null);
});

test('resolveTheme applies accessibility controls (highContrast, reducedMotion, uiScale, fontWeight)', () => {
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
  assert.equal(theme.motion.surface, 0);
  assert.equal(theme.motion.distanceEnter, 0);
  assert.equal(theme.motion.scaleDropdownIn, 1);
  assert.equal(theme.motion.scaleDropdownOut, 1);
  assert.equal(theme.typography.fontSizes.body, Math.round(FONT_SIZES.body * 1.25 * 100) / 100);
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
