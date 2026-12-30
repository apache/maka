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
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  contrast,
  outerConcentricRadius,
  presetLooks,
  resolveTheme,
} from '@maka-agent/ui/tokens';
import {
  BADGE_ANCHOR_OFFSETS,
  MODAL_WIDTHS,
  createDelayedLoadingController,
  resolveBadgeAnchor,
  resolveButtonRecipe,
  resolveOpaqueLayer,
  resolveCalloutRecipe,
  resolvePillRecipe,
  resolveSegmentedRecipe,
  resolveSurfaceStyle,
  resolveSwitchRecipe,
  resolveTextFieldRecipe,
} from '../src/components/recipes.ts';

function allBuiltInThemes() {
  const themes = [];
  for (const [id, look] of Object.entries(presetLooks)) {
    for (const systemColorScheme of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        themes.push({
          label: `${id}/${systemColorScheme}/${highContrast ? 'hc' : 'std'}`,
          theme: resolveTheme({
            look: id === 'default' ? null : look,
            environment: { systemColorScheme, os: 'macos', idiom: 'desktop' },
            accessibility: { highContrast },
          }),
        });
      }
    }
  }
  return themes;
}

test('orthogonal Button emphasis x tone matrix maintains WCAG contrast across all 36 built-in themes', () => {
  const emphases = ['primary', 'default', 'subtle', 'quiet', 'bare'];
  const tones = ['neutral', 'danger'];

  for (const { label, theme } of allBuiltInThemes()) {
    const minRatio = theme.highContrast ? 7.0 : 4.5;

    for (const emphasis of emphases) {
      for (const tone of tones) {
        const recipe = resolveButtonRecipe(theme, { emphasis, tone });
        assert.equal(recipe.emphasis, emphasis);
        assert.equal(recipe.tone, tone);

        if (emphasis === 'primary' && tone === 'danger') {
          assert.ok(recipe.backgroundColor, `${label} primary+danger needs solid fill`);
          assert.ok(recipe.hoverBackgroundColor, `${label} primary+danger needs hover fill`);
          assert.ok(recipe.pressBackgroundColor, `${label} primary+danger needs press fill`);
          assert.ok(
            contrast(recipe.foregroundColor, recipe.backgroundColor) >= minRatio,
            `${label} primary+danger rest contrast below ${minRatio}: ${contrast(recipe.foregroundColor, recipe.backgroundColor).toFixed(2)}`,
          );
          assert.ok(
            contrast(recipe.foregroundColor, recipe.hoverBackgroundColor) >= minRatio,
            `${label} primary+danger hover contrast below ${minRatio}: ${contrast(recipe.foregroundColor, recipe.hoverBackgroundColor).toFixed(2)}`,
          );
          assert.ok(
            contrast(recipe.foregroundColor, recipe.pressBackgroundColor) >= minRatio,
            `${label} primary+danger press contrast below ${minRatio}: ${contrast(recipe.foregroundColor, recipe.pressBackgroundColor).toFixed(2)}`,
          );
        }

        if (emphasis === 'primary' && tone === 'neutral') {
          assert.equal(recipe.backgroundColor, theme.colors.action);
          assert.equal(recipe.hoverBackgroundColor, theme.colors.actionHover);
          assert.equal(recipe.pressBackgroundColor, theme.colors.actionPress);
          assert.equal(recipe.foregroundColor, theme.colors.onAction);
        }

        if (emphasis === 'default' && tone === 'danger') {
          const selectedRecipe = resolveButtonRecipe(theme, {
            emphasis,
            tone,
            selected: true,
          });
          for (const [stateName, bg] of [
            ['rest', recipe.backgroundColor],
            ['selected', selectedRecipe.backgroundColor],
            ['hover', recipe.hoverBackgroundColor],
            ['press', recipe.pressBackgroundColor],
          ]) {
            assert.ok(bg, `${label} default+danger ${stateName} needs fill`);
            const ratio = contrast(recipe.foregroundColor, bg);
            assert.ok(
              ratio >= minRatio,
              `${label} default+danger ${stateName} contrast below ${minRatio}: ${ratio.toFixed(2)}`,
            );
          }
        }

        if ((emphasis === 'subtle' || emphasis === 'quiet') && tone === 'danger') {
          const selectedRecipe = resolveButtonRecipe(theme, {
            emphasis,
            tone,
            selected: true,
          });
          for (const backdrop of [
            theme.surfaces.panel.background,
            theme.surfaces.group.background,
          ]) {
            for (const [stateName, layer] of [
              ['rest', recipe.backgroundColor],
              ['selected', selectedRecipe.backgroundColor],
              ['hover', recipe.hoverBackgroundColor],
              ['press', recipe.pressBackgroundColor],
            ]) {
              const opaqueBg = resolveOpaqueLayer(layer, backdrop);
              const ratio = contrast(recipe.foregroundColor, opaqueBg);
              assert.ok(
                ratio >= minRatio,
                `${label} ${emphasis}+danger ${stateName} on ${backdrop} contrast below ${minRatio}: ${ratio.toFixed(2)}`,
              );
            }
          }
        }

        if (emphasis === 'bare') {
          assert.equal(recipe.backgroundColor, undefined);
          assert.equal(recipe.hoverBackgroundColor, undefined);
          assert.equal(recipe.pressBackgroundColor, undefined);
          assert.equal(recipe.pressScale, 'none');
        }
      }
    }

    const loadingPrimary = resolveButtonRecipe(theme, {
      emphasis: 'primary',
      tone: 'neutral',
      loading: true,
    });
    assert.equal(loadingPrimary.pressScale, 'none');
  }
});

test('createDelayedLoadingController enforces 300ms reveal delay and 500ms minimum hold', () => {
  let clock = 0;
  let nextId = 1;
  const timers = new Map();
  const transitions = [];

  const advance = (ms) => {
    const target = clock + ms;
    while (true) {
      let earliest = null;
      for (const entry of timers.values()) {
        if (entry.at <= target && (!earliest || entry.at < earliest.at)) {
          earliest = entry;
        }
      }
      if (!earliest) break;
      clock = earliest.at;
      timers.delete(earliest.id);
      earliest.fn();
    }
    clock = target;
  };

  const ctrl = createDelayedLoadingController({
    delay: 300,
    minHold: 500,
    now: () => clock,
    schedule: (fn, ms) => {
      const id = nextId++;
      timers.set(id, { id, at: clock + ms, fn });
      return id;
    },
    cancel: (id) => timers.delete(id),
    onChange: (visible) => transitions.push({ at: clock, visible }),
  });

  // 1. Fast task (< 300ms): never flashes spinner.
  ctrl.setLoading(true);
  advance(200);
  assert.equal(ctrl.isVisible(), false);
  ctrl.setLoading(false);
  advance(500);
  assert.deepEqual(transitions, []);

  // 2. Slow task (> 300ms): shows at +300ms, holds at least 500ms after reveal.
  const start = clock;
  ctrl.setLoading(true);
  advance(299);
  assert.equal(ctrl.isVisible(), false);
  advance(1);
  assert.equal(ctrl.isVisible(), true);
  assert.deepEqual(transitions, [{ at: start + 300, visible: true }]);

  // Loading ends 50ms after reveal -> must remain visible for 450ms more.
  advance(50);
  ctrl.setLoading(false);
  assert.equal(ctrl.isVisible(), true);
  advance(449);
  assert.equal(ctrl.isVisible(), true);
  advance(1);
  assert.equal(ctrl.isVisible(), false);
  assert.deepEqual(transitions, [
    { at: start + 300, visible: true },
    { at: start + 800, visible: false },
  ]);

  // 3. Re-entering loading before minHold elapses keeps spinner steady.
  ctrl.setLoading(true);
  advance(300);
  assert.equal(ctrl.isVisible(), true);
  advance(100);
  ctrl.setLoading(false);
  advance(100);
  ctrl.setLoading(true);
  advance(400);
  assert.equal(ctrl.isVisible(), true);
  ctrl.dispose();
  assert.equal(timers.size, 0);
});

test('SegmentedControl uses dedicated selected surface distinct from hover across all 36 themes', () => {
  for (const { label, theme } of allBuiltInThemes()) {
    const seg = resolveSegmentedRecipe(theme);
    assert.notEqual(
      seg.selectedBackgroundColor,
      seg.hoverBackgroundColor,
      `${label} SegmentedControl selected must never reuse hover fill`,
    );
    assert.equal(seg.wellRadius, outerConcentricRadius(seg.segmentRadius, seg.wellPadding));
    assert.ok(
      seg.selectedBoxShadow,
      `${label} SegmentedControl selected thumb needs elevation/ring`,
    );
  }
});

test('StatusDot and BadgeAnchor enforce canonical 6pt dot and uniform corner offsets', () => {
  assert.equal(STATUS_DOT_SIZE, 6);
  assert.equal(STATUS_DOT_RADIUS, 3);
  assert.deepEqual(resolveBadgeAnchor('dot'), { top: 2, end: 2 });
  assert.deepEqual(resolveBadgeAnchor('count'), { top: -4, end: -4 });
  assert.deepEqual(BADGE_ANCHOR_OFFSETS.dot, { top: 2, end: 2 });
  assert.deepEqual(BADGE_ANCHOR_OFFSETS.count, { top: -4, end: -4 });
});

test('Surface, Pill, TextField, Switch, Callout, and Modal recipes respect theme and contrast contracts', () => {
  const light = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const darkHc = resolveTheme({
    look: presetLooks.blueprint,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'desktop' },
    accessibility: { highContrast: true },
  });
  const term = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'terminal' },
  });

  // 7 surface levels
  for (const level of ['canvas', 'panel', 'group', 'sheet', 'inline', 'floating', 'modal']) {
    const style = resolveSurfaceStyle(light, { level });
    assert.ok(style.backgroundColor.startsWith('#'));
  }
  const defaultLight = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const liftedSheet = resolveSurfaceStyle(defaultLight, { level: 'sheet', lifted: true });
  assert.ok(liftedSheet.boxShadow);
  // Flat editorial look (paper) stays shadowless even when lifted is requested.
  assert.equal(resolveSurfaceStyle(light, { level: 'sheet', lifted: true }).boxShadow, undefined);
  assert.equal(resolveSurfaceStyle(term, { level: 'modal' }).borderRadius, 12);
  assert.equal(resolveSurfaceStyle(term, { level: 'sheet' }).borderRadius, 0);

  // Switch concentric capsule math
  const sw = resolveSwitchRecipe(light, { checked: true });
  assert.equal(sw.trackRadius, 8);
  assert.equal(sw.thumbSize, 10);
  assert.equal(sw.thumbRadius, 5);
  assert.equal(sw.trackBackgroundColor, light.colors.accent);

  // TextField states
  assert.equal(resolveTextFieldRecipe(light, { focused: true }).borderColor, light.colors.accent);
  assert.equal(resolveTextFieldRecipe(light, { invalid: true }).borderColor, light.colors.danger);

  // Pill and Callout contrast across standard & highContrast
  for (const t of [light, darkHc]) {
    const min = t.highContrast ? 7.0 : 4.5;
    for (const tone of ['info', 'warning', 'danger', 'success', 'neutral']) {
      const c = resolveCalloutRecipe(t, { tone });
      assert.ok(
        contrast(c.textColor, c.backgroundColor) >= min,
        `Callout ${tone} contrast below ${min}`,
      );
    }
    for (const tone of ['accent', 'success', 'warning', 'danger']) {
      const p = resolvePillRecipe(t, { tone });
      assert.ok(
        contrast(p.foregroundColor, p.backgroundColor) >= min,
        `Pill ${tone} contrast below ${min}`,
      );
    }
  }

  assert.deepEqual(MODAL_WIDTHS, { sm: 380, md: 480, lg: 640, xl: 780 });
});

test('pure component recipes stay zero-NSH and pilot plugin BrowserToolCard has zero workbench/app imports', () => {
  const recipesFile = fileURLToPath(new URL('../src/components/recipes.ts', import.meta.url));
  const recipesSrc = readFileSync(recipesFile, 'utf8');
  assert.equal(/from\s+['"]nsh(?:\/[^'"]*)?['"]/.test(recipesSrc), false);

  const pilotFile = fileURLToPath(
    new URL('../../../plugins/application/stage-browser/ui/BrowserToolCard.tsx', import.meta.url),
  );
  const pilotSrc = readFileSync(pilotFile, 'utf8');
  assert.equal(/workbench\/app\//.test(pilotSrc), false);
  assert.ok(/from\s+['"]@maka-agent\/ui['"]/.test(pilotSrc));

  // Verify interactive ListRow stretches Button inner wrapper to full width so trailing aligns to end.
  const layoutSrc = readFileSync(
    fileURLToPath(new URL('../src/components/Layout.tsx', import.meta.url)),
    'utf8',
  );
  const buttonSrc = readFileSync(
    fileURLToPath(new URL('../src/components/Button.tsx', import.meta.url)),
    'utf8',
  );
  assert.ok(/fullWidth/.test(layoutSrc));
  assert.ok(/own\.fullWidth \? \{ flexGrow: 1, width: '100%' \}/.test(buttonSrc));
});
