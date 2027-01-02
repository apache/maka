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
  auditThemeContrast,
  compositeOver,
  contrast,
  resolveTheme,
  type ResolvedTheme,
  type SurfaceRecipe,
} from '../../../../packages/maka-ui/src/tokens/index.ts';
import { themeColors } from '../app/theme/colors.ts';
import { status } from '../app/ui/status.ts';

test('opaque floating controls stand apart from the canvas in either appearance', () => {
  for (const mode of ['solid', 'contrast'] as const) {
    for (const colors of Object.values(themeColors(mode).cssVars)) {
      assert.match(colors['glass-bg'], /^#[0-9a-f]{6}$/i);
      assert.notEqual(colors['glass-bg'], colors.canvas);
      assert.notEqual(colors['glass-bg'], colors['glass-pressed-bg']);
      if (mode === 'contrast') assert.equal(colors['glass-border'], colors.border);
    }
  }
});

test('unread remains a dot, distinct from a running chat even without color', () => {
  assert.equal(status.unread.glyph, undefined);
  assert.ok(status.working.glyph);
  assert.equal(status.unread.color, status.working.color);
  assert.equal(status.error.color, 'destructive');
  assert.equal(status.waiting.color, 'warning');
});

function resolveColorOver(color: string, background: string): string {
  if (color.startsWith('#')) return color;
  const match = color.match(/^rgba?\((\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\)$/);
  assert.ok(match, `Unsupported CSS color format: ${color}`);
  const hex =
    '#' +
    [match[1], match[2], match[3]]
      .map((channel) => Number(channel).toString(16).padStart(2, '0'))
      .join('');
  const alpha = match[4] === undefined ? 1 : Number(match[4]);
  if (alpha >= 1) return hex;
  const alphaHex = Math.round(alpha * 255)
    .toString(16)
    .padStart(2, '0');
  return compositeOver(hex + alphaHex, background);
}

function mobileSurfaceRecipe(
  base: SurfaceRecipe,
  background: string,
  colors: Record<string, string>,
  accentKey: 'success' | 'warning',
): SurfaceRecipe {
  const bg = resolveColorOver(background, '#000000');
  return {
    ...base,
    background: bg,
    foregrounds: {
      text: resolveColorOver(colors.foreground!, bg),
      secondary: resolveColorOver(colors['muted-foreground']!, bg),
      muted: resolveColorOver(colors['tertiary-foreground']!, bg),
      accentText: resolveColorOver(colors[accentKey]!, bg),
    },
    states: {
      rest: bg,
      quiet: bg,
      hover: bg,
      selected: bg,
      press: bg,
    },
    filledStates: {
      rest: bg,
      hover: bg,
      press: bg,
    },
  };
}

test('mobile theme tertiary-foreground, success, and warning meet WCAG AA 4.5:1 via auditThemeContrast', () => {
  for (const mode of ['glass', 'solid', 'contrast'] as const) {
    const palette = themeColors(mode).cssVars;
    for (const appearance of ['light', 'dark'] as const) {
      const colors = palette[appearance];
      const base = resolveTheme({ environment: { systemColorScheme: appearance } });
      for (const accentKey of ['success', 'warning'] as const) {
        const theme: ResolvedTheme = {
          ...base,
          surfaces: {
            ...base.surfaces,
            panel: mobileSurfaceRecipe(base.surfaces.panel, colors.background, colors, accentKey),
            sheet: mobileSurfaceRecipe(base.surfaces.sheet, colors.surface, colors, accentKey),
          },
        };
        const report = auditThemeContrast(theme, {
          surfaces: ['panel', 'sheet'],
          foregrounds: ['text', 'secondary', 'muted', 'accentText'],
          states: ['rest'],
          minimum: 4.5,
        });
        assert.equal(
          report.pass,
          true,
          `${mode}/${appearance} (${accentKey}) contrast failures: ${JSON.stringify(report.failures)}`,
        );
      }
      // Filled controls in light mode also draw white glyphs over success/warning fills.
      if (appearance === 'light') {
        assert.ok(contrast('#ffffff', colors.success) >= 4.5);
        assert.ok(contrast('#ffffff', colors.warning) >= 4.5);
      }
    }
  }
});
