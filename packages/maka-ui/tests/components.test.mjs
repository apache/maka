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
  SURFACE_LEVELS,
  compositeOver,
  contrast,
  outerConcentricRadius,
  presetLooks,
  proportionalLineHeight,
  resolveTheme,
} from '@maka-agent/ui/tokens';
import {
  BADGE_ANCHOR_OFFSETS,
  MODAL_WIDTHS,
  createDelayedLoadingController,
  resolveBadgeAnchor,
  resolveButtonRecipe,
  resolveCalloutRecipe,
  resolveListRowDangerRecipe,
  resolveMenuItemRecipe,
  resolveOpaqueLayer,
  resolvePillRecipe,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSegmentedRecipe,
  resolveSheetStyle,
  resolveStatusDotColor,
  resolveSurfaceStatusForeground,
  resolveSurfaceStyle,
  resolveSwitchRecipe,
  resolveTextFieldRecipe,
  resolveTooltipBody,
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

test('orthogonal Button emphasis x tone matrix maintains WCAG contrast across all 36 built-in themes and 4 states', () => {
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
          if (tone === 'danger') {
            for (const bg of [
              theme.surfaces.panel.background,
              theme.surfaces.group.background,
              theme.surfaces.sheet.background,
            ]) {
              const ratio = contrast(recipe.foregroundColor, bg);
              assert.ok(
                ratio >= minRatio,
                `${label} bare+danger on ${bg} contrast below ${minRatio}: ${ratio.toFixed(2)}`,
              );
            }
          }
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

test('mixed dark-sidebar (Paper Light + #101010 / #333333 sidebar) maintains readable contrast on canvas controls, EmptyState, and Callout', () => {
  for (const sidebarHex of ['#101010', '#333333']) {
    const mixedPaperLook = {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: {
          ...presetLooks.paper.cssVars.light,
          card: sidebarHex,
        },
      },
    };

    for (const highContrast of [false, true]) {
      const minRatio = highContrast ? 7.0 : 4.5;
      const theme = resolveTheme({
        look: mixedPaperLook,
        environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
        accessibility: { highContrast },
      });
      const canvasBg = theme.surfaces.canvas.background;
      assert.equal(canvasBg, sidebarHex);

      for (const tone of ['neutral', 'info', 'warning', 'danger', 'success']) {
        const c = resolveCalloutRecipe(theme, { tone, surface: 'canvas' });
        assert.ok(
          contrast(c.titleColor, canvasBg) >= minRatio,
          `mixed canvas(${sidebarHex}) EmptyState title (${tone}) below ${minRatio}: ${contrast(c.titleColor, canvasBg).toFixed(2)}`,
        );
        assert.ok(
          contrast(c.detailColor, canvasBg) >= minRatio,
          `mixed canvas(${sidebarHex}) EmptyState detail (${tone}) below ${minRatio}: ${contrast(c.detailColor, canvasBg).toFixed(2)}`,
        );
        assert.ok(
          contrast(c.textColor, c.backgroundColor) >= minRatio,
          `mixed canvas(${sidebarHex}) Callout text (${tone}) below ${minRatio}: ${contrast(c.textColor, c.backgroundColor).toFixed(2)}`,
        );
      }

      for (const emphasis of ['primary', 'quiet', 'subtle', 'default', 'bare']) {
        for (const tone of ['neutral', 'danger']) {
          for (const selected of [false, true]) {
            const btn = resolveButtonRecipe(theme, {
              emphasis,
              tone,
              surface: 'canvas',
              selected,
            });
            const states =
              emphasis === 'default' && tone === 'neutral' && highContrast
                ? [
                    ['rest', btn.backgroundColor],
                    ['terminalFocus', btn.terminalFocusBackgroundColor],
                  ]
                : [
                    ['rest', btn.backgroundColor],
                    ['hover', btn.hoverBackgroundColor],
                    ['press', btn.pressBackgroundColor],
                    ['terminalFocus', btn.terminalFocusBackgroundColor],
                  ];
            for (const [stateName, layer] of states) {
              const bg = resolveOpaqueLayer(layer, canvasBg);
              const ratio = contrast(btn.foregroundColor, bg);
              assert.ok(
                ratio >= minRatio,
                `mixed canvas(${sidebarHex}) Button ${emphasis}+${tone} (selected=${selected}, ${stateName}) below ${minRatio}: ${ratio.toFixed(2)}`,
              );
            }
          }
        }
      }
    }
  }
});

test('terminal primary button focus/hover/press maintains WCAG contrast for neutral and danger tones', () => {
  const term = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'terminal' },
  });
  for (const tone of ['neutral', 'danger']) {
    const btn = resolveButtonRecipe(term, { emphasis: 'primary', tone });
    for (const [state, bg] of [
      ['rest', btn.backgroundColor],
      ['hover', btn.hoverBackgroundColor],
      ['press', btn.pressBackgroundColor],
      ['focus', btn.terminalFocusBackgroundColor],
    ]) {
      assert.ok(bg);
      const ratio = contrast(btn.foregroundColor, bg);
      assert.ok(
        ratio >= 4.5,
        `terminal primary+${tone} ${state} contrast below 4.5: ${ratio.toFixed(2)}`,
      );
    }
  }
});

test('Switch unchecked/checked, ListRow danger, MenuItem destructive, TextField error, and interactive Pill pass WCAG across all 36 themes', () => {
  for (const { label, theme } of allBuiltInThemes()) {
    const minRatio = theme.highContrast ? 7.0 : 4.5;

    for (const checked of [false, true]) {
      const sw = resolveSwitchRecipe(theme, { checked });
      for (const backdrop of [theme.surfaces.panel.background, theme.surfaces.group.background]) {
        const opaqueTrack = resolveOpaqueLayer(sw.trackBackgroundColor, backdrop);
        const ratio = contrast(sw.thumbBackgroundColor, opaqueTrack);
        assert.ok(
          ratio >= 3.0,
          `${label} Switch(checked=${checked}) on ${backdrop} below 3.0: ${ratio.toFixed(2)}`,
        );
      }
    }

    const listDanger = resolveListRowDangerRecipe(theme).foregroundColor;
    for (const bg of [
      theme.surfaces.panel.background,
      theme.surfaces.group.background,
      theme.surfaces.sheet.background,
      theme.surfaces.group.states.selected,
      theme.surfaces.group.states.hover,
      theme.surfaces.group.states.press,
      compositeOver(
        resolveButtonRecipe(theme, { emphasis: 'subtle', tone: 'danger' }).hoverBackgroundColor,
        theme.surfaces.group.background,
      ),
      compositeOver(
        resolveButtonRecipe(theme, { emphasis: 'subtle', tone: 'danger' }).pressBackgroundColor,
        theme.surfaces.group.background,
      ),
    ]) {
      const ratio = contrast(listDanger, bg);
      assert.ok(
        ratio >= minRatio,
        `${label} ListRow danger below ${minRatio}: ${ratio.toFixed(2)}`,
      );
    }
    assert.equal(
      listDanger,
      resolveButtonRecipe(theme, { emphasis: 'subtle', tone: 'danger' }).foregroundColor,
      `${label} ListRow danger must stay in sync with hosting subtle danger Button`,
    );

    // Callout: verify textColor, titleColor, and detailColor against the real tinted bg across all 360 combos.
    for (const surface of ['panel', 'canvas']) {
      for (const tone of ['info', 'warning', 'danger', 'success', 'neutral']) {
        const callout = resolveCalloutRecipe(theme, { tone, surface });
        for (const [role, fg] of [
          ['textColor', callout.textColor],
          ['titleColor', callout.titleColor],
          ['detailColor', callout.detailColor],
        ]) {
          const ratio = contrast(fg, callout.backgroundColor);
          assert.ok(
            ratio >= minRatio,
            `${label} Callout(${surface}/${tone}) ${role} below ${minRatio}: ${ratio.toFixed(2)}`,
          );
        }
      }
    }

    const menuDanger = resolveMenuItemRecipe(theme, { destructive: true });
    const floatingBg = theme.surfaces.floating.background;
    for (const layer of [
      undefined,
      menuDanger.hoverBackgroundColor,
      menuDanger.pressBackgroundColor,
    ]) {
      const bg = resolveOpaqueLayer(layer, floatingBg);
      const ratio = contrast(menuDanger.labelColor, bg);
      assert.ok(
        ratio >= minRatio,
        `${label} MenuItem destructive below ${minRatio}: ${ratio.toFixed(2)}`,
      );
    }

    const tf = resolveTextFieldRecipe(theme, { invalid: true });
    for (const bg of [
      theme.surfaces.panel.background,
      theme.surfaces.group.background,
      theme.surfaces.sheet.background,
    ]) {
      const ratio = contrast(tf.errorTextColor, bg);
      assert.ok(
        ratio >= minRatio,
        `${label} TextField error below ${minRatio}: ${ratio.toFixed(2)}`,
      );
    }

    for (const tone of ['neutral', 'accent', 'success', 'warning', 'danger']) {
      for (const selected of [false, true]) {
        const pill = resolvePillRecipe(theme, { tone, selected });
        for (const [stateName, bg] of [
          ['rest', pill.backgroundColor],
          ['hover', pill.hoverBackgroundColor],
          ['press', pill.pressBackgroundColor],
        ]) {
          const ratio = contrast(pill.foregroundColor, bg);
          assert.ok(
            ratio >= minRatio,
            `${label} Pill(${tone}, selected=${selected}) ${stateName} below ${minRatio}: ${ratio.toFixed(2)}`,
          );
        }
      }
    }
  }
});

test('Switch recipe translates thumb on toggle for LTR, RTL, and reducedMotion', () => {
  const std = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { reducedMotion: false },
  });
  const reduced = resolveTheme({
    look: presetLooks.default,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
    accessibility: { reducedMotion: true },
  });

  for (const theme of [std, reduced]) {
    const off = resolveSwitchRecipe(theme, { checked: false, rtl: false });
    const onLtr = resolveSwitchRecipe(theme, { checked: true, rtl: false });
    const onRtl = resolveSwitchRecipe(theme, { checked: true, rtl: true });
    assert.equal(off.thumbTranslateX, 0);
    assert.equal(onLtr.thumbTranslateX, 16);
    assert.equal(onRtl.thumbTranslateX, -16);
    assert.notEqual(off.thumbTranslateX, onLtr.thumbTranslateX);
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

  ctrl.setLoading(true);
  advance(200);
  assert.equal(ctrl.isVisible(), false);
  ctrl.setLoading(false);
  advance(500);
  assert.deepEqual(transitions, []);

  const start = clock;
  ctrl.setLoading(true);
  advance(299);
  assert.equal(ctrl.isVisible(), false);
  advance(1);
  assert.equal(ctrl.isVisible(), true);
  assert.deepEqual(transitions, [{ at: start + 300, visible: true }]);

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

test('StatusDot, BadgeAnchor, proportionalLineHeight, Surface, Callout, and Modal recipes hold invariants', () => {
  assert.equal(STATUS_DOT_SIZE, 6);
  assert.equal(STATUS_DOT_RADIUS, 3);
  assert.deepEqual(resolveBadgeAnchor('dot'), { top: 2, end: 2 });
  assert.deepEqual(resolveBadgeAnchor('count'), { top: -4, end: -4 });
  assert.deepEqual(BADGE_ANCHOR_OFFSETS.dot, { top: 2, end: 2 });
  assert.deepEqual(BADGE_ANCHOR_OFFSETS.count, { top: -4, end: -4 });

  assert.equal(proportionalLineHeight(14, false), 20);
  assert.equal(proportionalLineHeight(18, false), 25);
  assert.ok(proportionalLineHeight(18, false) > 18);

  const light = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const defaultLight = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const term = resolveTheme({
    look: presetLooks.paper,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'terminal' },
  });

  for (const level of ['canvas', 'panel', 'group', 'sheet', 'inline', 'floating', 'modal']) {
    assert.ok(resolveSurfaceStyle(light, { level }).backgroundColor.startsWith('#'));
  }
  assert.ok(resolveSurfaceStyle(defaultLight, { level: 'sheet', lifted: true }).boxShadow);
  assert.equal(resolveSurfaceStyle(light, { level: 'sheet', lifted: true }).boxShadow, undefined);
  assert.equal(resolveSurfaceStyle(term, { level: 'modal' }).borderRadius, 12);
  assert.equal(resolveSurfaceStyle(term, { level: 'sheet' }).borderRadius, 0);
  assert.deepEqual(MODAL_WIDTHS, { sm: 380, md: 480, lg: 640, xl: 780 });
  assert.equal(compositeOver('#00000080', '#ffffff').length, 7);
});

test('pure component recipes stay zero-NSH, em-dash free, and pilots enforce boundary invariants', () => {
  const recipesFile = fileURLToPath(new URL('../src/components/recipes.ts', import.meta.url));
  const recipesSrc = readFileSync(recipesFile, 'utf8');
  assert.equal(/from\s+['"]nsh(?:\/[^'"]*)?['"]/.test(recipesSrc), false);
  assert.equal(
    recipesSrc.includes('\u2014'),
    false,
    'recipes.ts should not contain em-dash characters',
  );

  const pilotFile = fileURLToPath(
    new URL('../../../plugins/application/stage-browser/ui/BrowserToolCard.tsx', import.meta.url),
  );
  const pilotSrc = readFileSync(pilotFile, 'utf8');
  assert.equal(/workbench\/app\//.test(pilotSrc), false);
  assert.equal(/as\s+UiRuntimeContract/.test(pilotSrc), false);
  assert.ok(/from\s+['"]@maka-agent\/ui['"]/.test(pilotSrc));

  const runtimeViewSrc = readFileSync(
    fileURLToPath(
      new URL('../../../products/maka/workbench/app/plugins/RuntimeView.tsx', import.meta.url),
    ),
    'utf8',
  );
  assert.equal(/as\s+UiRuntimeContract/.test(runtimeViewSrc), false);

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

test('resolveSurfaceStatusForeground meets WCAG AA (>=4.5:1) and HC AAA (>=7.0:1) across all 9 Looks x Light/Dark x all surfaces x success/warning/danger', () => {
  const tones = ['success', 'warning', 'danger'];
  for (const [lookId, look] of Object.entries(presetLooks)) {
    for (const scheme of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        const theme = resolveTheme({
          look,
          environment: {
            systemColorScheme: scheme,
            colorSchemePreference: scheme,
            os: 'macos',
            idiom: 'desktop',
          },
          accessibility: { highContrast },
        });
        const minContrast = theme.highContrast ? 7.0 : 4.5;
        for (const surface of SURFACE_LEVELS) {
          const bg = theme.surfaces[surface].background;
          for (const tone of tones) {
            const fg = resolveSurfaceStatusForeground(theme, surface, tone);
            const ratio = contrast(fg, bg);
            assert.ok(
              ratio >= minContrast,
              `${lookId}/${scheme}/hc=${theme.highContrast} surface=${surface} tone=${tone}: contrast ${ratio.toFixed(2)} < ${minContrast}`,
            );
          }
        }
      }
    }
  }

  // Also verify Paper Light with opposite-polarity dark sidebars (#333333 and #101010).
  for (const rail of ['#333333', '#101010']) {
    for (const highContrast of [false, true]) {
      const mixedLook = {
        ...presetLooks.paper,
        cssVars: {
          ...presetLooks.paper.cssVars,
          light: { ...presetLooks.paper.cssVars.light, card: rail },
        },
      };
      const theme = resolveTheme({
        look: mixedLook,
        environment: {
          systemColorScheme: 'light',
          colorSchemePreference: 'light',
          os: 'macos',
          idiom: 'desktop',
        },
        accessibility: { highContrast },
      });
      const minContrast = theme.highContrast ? 7.0 : 4.5;
      for (const tone of tones) {
        for (const surface of ['canvas', 'group']) {
          const bg = theme.surfaces[surface].background;
          const fg = resolveSurfaceStatusForeground(theme, surface, tone);
          const ratio = contrast(fg, bg);
          assert.ok(
            ratio >= minContrast,
            `paper-mixed(${rail})/hc=${theme.highContrast} surface=${surface} tone=${tone}: contrast ${ratio.toFixed(2)} < ${minContrast}`,
          );
        }
      }
    }
  }
});

test('PR 6 Wave 2 WCAG matrix: SettingsProblem (panel/group/modal) and QuickNoteCapturePanel selected chip meet AA/AAA across all 36 built-in themes', () => {
  for (const { label, theme } of allBuiltInThemes()) {
    const minRatio = theme.highContrast ? 7.0 : 4.5;

    // P1-4: SettingsProblem danger foreground solved for panel, group, and modal surfaces.
    for (const surface of ['panel', 'group', 'modal']) {
      const fg = resolveSurfaceStatusForeground(theme, surface, 'danger');
      const bg = theme.surfaces[surface].background;
      const ratio = contrast(fg, bg);
      assert.ok(
        ratio >= minRatio,
        `${label} SettingsProblem surface=${surface} contrast ${ratio.toFixed(2)} < ${minRatio}`,
      );
    }

    // P1-5: QuickNoteCapturePanel selected folder chip foreground solved over composited selected fills.
    const sheetSelectedBg = compositeOver(theme.states.selected, theme.surfaces.sheet.background);
    const panelSelectedBg = compositeOver(theme.states.selected, theme.surfaces.panel.background);
    const chipFg = resolveReadableToneAcross(
      theme.colors.accent,
      [sheetSelectedBg, panelSelectedBg],
      theme,
    );
    for (const [bgName, bg] of [
      ['sheet+selected', sheetSelectedBg],
      ['panel+selected', panelSelectedBg],
    ]) {
      const ratio = contrast(chipFg, bg);
      assert.ok(
        ratio >= minRatio,
        `${label} QuickNoteCapturePanel chip on ${bgName} contrast ${ratio.toFixed(2)} < ${minRatio}`,
      );
    }

    // P2-4: ComposerToolbarSettings Spacer overSpacer accent foreground over composited panel+selected.
    const spacerFg = resolveReadableToneForeground(theme.colors.accent, panelSelectedBg, theme);
    const spacerRatio = contrast(spacerFg, panelSelectedBg);
    assert.ok(
      spacerRatio >= minRatio,
      `${label} ComposerToolbarSettings overSpacer contrast ${spacerRatio.toFixed(2)} < ${minRatio}`,
    );
  }
});

test('PR 6 R1 Blocking 1-3: Button custom children skip wrapper View, undefined hoverStyle/activeStyle preserves recipe feedback, and SettingsButton iconOnly retains tooltip/pressScale/padding', () => {
  const buttonSource = readFileSync(
    fileURLToPath(new URL('../src/components/Button.tsx', import.meta.url)),
    'utf8',
  );
  // Blocking 1: custom children are rendered directly without forcing an extra horizontal View.
  assert.match(buttonSource, /own\.children !== undefined \? \(\s*spinnerVisible\(\) \?/);
  // Blocking 2: undefined hoverStyle/activeStyle props must not suppress recipe hover/press styles.
  assert.equal(/'hoverStyle' in props/.test(buttonSource), false);
  assert.equal(/'activeStyle' in props/.test(buttonSource), false);
  assert.match(buttonSource, /own\.hoverStyle !== undefined/);
  assert.match(buttonSource, /own\.activeStyle !== undefined/);

  // Blocking 2: SettingsButton & screenshot CardButton rely on recipe fill instead of conditional hoverStyle/activeStyle=undefined.
  const settingsPageSource = readFileSync(
    fileURLToPath(
      new URL('../../../products/maka/workbench/app/SettingsPage.tsx', import.meta.url),
    ),
    'utf8',
  );
  const settingsBtnBlock = settingsPageSource.slice(
    settingsPageSource.indexOf('export function SettingsButton('),
    settingsPageSource.indexOf('export function SettingsFormFooter('),
  );
  assert.equal(/hoverStyle=/.test(settingsBtnBlock), false);
  assert.equal(/activeStyle=/.test(settingsBtnBlock), false);
  assert.match(settingsBtnBlock, /fill=\{fillColor\(\)\}/);
  // Blocking 3: SettingsButton iconOnly restores tooltip fallback, pressScale="icon", and compact paddingHorizontal: 6.
  assert.match(settingsBtnBlock, /props\.iconOnly \? 'icon' : undefined/);
  assert.match(settingsBtnBlock, /props\.tooltip \?\? \(props\.iconOnly/);
  assert.match(settingsBtnBlock, /props\.iconOnly \? \{ paddingHorizontal: 6 \} : \{\}/);

  const screenshotUiSource = readFileSync(
    fileURLToPath(new URL('../../../plugins/application/screenshot/ui.tsx', import.meta.url)),
    'utf8',
  );
  const cardBtnBlock = screenshotUiSource.slice(
    screenshotUiSource.indexOf('function CardButton('),
    screenshotUiSource.indexOf('function ToolButton('),
  );
  assert.equal(/hoverStyle=/.test(cardBtnBlock), false);
  assert.equal(/activeStyle=/.test(cardBtnBlock), false);
  assert.match(cardBtnBlock, /fill=\{props\.primary \? undefined : raisedFill\(\)\}/);

  // Recipe verification: primary, default (+ custom fill), quiet, selected, and terminal all produce live hover & press backgrounds.
  const light = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
  });
  const term = resolveTheme({
    look: null,
    environment: { systemColorScheme: 'dark', os: 'macos', idiom: 'terminal' },
  });
  for (const [name, recipe] of [
    ['primary', resolveButtonRecipe(light, { emphasis: 'primary', surface: 'group' })],
    [
      'default+fill',
      resolveButtonRecipe(light, {
        emphasis: 'default',
        surface: 'group',
        fill: light.surfaces.sheet.background,
      }),
    ],
    ['quiet', resolveButtonRecipe(light, { emphasis: 'quiet', surface: 'group' })],
    [
      'selected-default',
      resolveButtonRecipe(light, { emphasis: 'default', surface: 'group', selected: true }),
    ],
    ['terminal-primary', resolveButtonRecipe(term, { emphasis: 'primary', surface: 'group' })],
    ['terminal-default', resolveButtonRecipe(term, { emphasis: 'default', surface: 'group' })],
    ['terminal-quiet', resolveButtonRecipe(term, { emphasis: 'quiet', surface: 'group' })],
  ]) {
    assert.ok(recipe.hoverBackgroundColor, `${name} must have hoverBackgroundColor`);
    assert.ok(recipe.pressBackgroundColor, `${name} must have pressBackgroundColor`);
  }
});

test('PR 7 Wave 3 R1 P1/P2: approval/form components solve status foregrounds against host surface (sheet/modal/panel) across all 36 built-in themes', () => {
  for (const { theme, label } of allBuiltInThemes()) {
    const minRatio = theme.highContrast ? 7.0 : 4.5;
    for (const surface of ['sheet', 'modal', 'panel']) {
      const bg = theme.surfaces[surface].background;
      for (const tone of ['danger', 'warning']) {
        const fg = resolveSurfaceStatusForeground(theme, surface, tone);
        const ratio = contrast(fg, bg);
        assert.ok(
          ratio >= minRatio,
          `${label} surface=${surface} tone=${tone} contrast ${ratio.toFixed(2)} < ${minRatio}`,
        );
      }
    }
  }

  for (const rel of [
    '../../../products/maka/workbench/app/CapabilityRequest.tsx',
    '../../../products/maka/workbench/app/SessionApprovalRequest.tsx',
    '../../../products/maka/workbench/app/FormRequest.tsx',
    '../../../products/maka/workbench/app/SystemPermissionRequest.tsx',
  ]) {
    const src = readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');
    assert.match(src, /surface\?: 'sheet' \| 'modal' \| 'panel'/, rel);
    assert.match(src, /const surface = \(\) => props\.surface \?\? 'sheet';/, rel);
    assert.equal(src.includes('surfaces.panel.foregrounds'), false, rel);
  }
});

test('PR 7 R1 Blocking 1: Tooltip wraps string children & content identically and disables empty strings', () => {
  assert.deepEqual(resolveTooltipBody({ content: 'Close · Esc' }), {
    kind: 'text',
    text: 'Close · Esc',
  });
  assert.deepEqual(resolveTooltipBody({ children: 'Close · Esc' }), {
    kind: 'text',
    text: 'Close · Esc',
  });
  assert.deepEqual(resolveTooltipBody({ content: '' }), { kind: 'empty' });
  assert.deepEqual(resolveTooltipBody({ children: '' }), { kind: 'empty' });
  assert.deepEqual(resolveTooltipBody({}), { kind: 'empty' });
  assert.deepEqual(resolveTooltipBody({ children: { type: 'view' } }), { kind: 'element' });
  assert.deepEqual(resolveTooltipBody({ content: { type: 'view' } }), { kind: 'element' });

  const tooltipSrc = readFileSync(
    fileURLToPath(new URL('../src/components/Tooltip.tsx', import.meta.url)),
    'utf8',
  );
  assert.match(tooltipSrc, /resolveTooltipBody/);
  assert.match(tooltipSrc, /resolvedBody\(\)\.kind === 'text'/);

  for (const rel of [
    '../../../products/maka/workbench/app/ModalDialog.tsx',
    '../../../products/maka/workbench/app/SidebarUpdateButton.tsx',
    '../../../products/maka/workbench/app/UsageLimits.tsx',
    '../../../plugins/application/stage-browser/ui/BrowserStageView.tsx',
  ]) {
    const src = readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');
    assert.match(src, /<Tooltip\s+content=/, rel);
    assert.equal(/<Tooltip>/.test(src), false, rel);
  }
});

test('PR 7 R1 Blocking 2 & P3: SidebarUpdateButton primary iconColor and BrowserStageView close-tab icon meet contrast across all 36 built-in themes and mixed dark sidebars', () => {
  const sidebarBtnSrc = readFileSync(
    fileURLToPath(
      new URL('../../../products/maka/workbench/app/SidebarUpdateButton.tsx', import.meta.url),
    ),
    'utf8',
  );
  assert.match(sidebarBtnSrc, /resolveButtonRecipe\(theme\(\),\s*\{[\s\S]*?surface:\s*'canvas'/);
  assert.match(
    sidebarBtnSrc,
    /<Icon name="download" size=\{15\} color=\{triggerIconColor\(\)\} \/>/,
  );
  assert.match(sidebarBtnSrc, /<LoadingIndicator[\s\S]*?color=\{triggerIconColor\(\)\}/);

  const browserStageSrc = readFileSync(
    fileURLToPath(
      new URL(
        '../../../plugins/application/stage-browser/ui/BrowserStageView.tsx',
        import.meta.url,
      ),
    ),
    'utf8',
  );
  assert.match(
    browserStageSrc,
    /surface=\{isSelected\(\) \? 'panel' : 'canvas'\}[\s\S]*?renderIcon\('close', 11, \(\) =>[\s\S]*?resolved\(\)\.surfaces\.panel\.foregrounds\.muted[\s\S]*?resolved\(\)\.surfaces\.canvas\.foregrounds\.muted/,
  );

  const themes = [...allBuiltInThemes()];
  for (const rail of ['#101010', '#333333']) {
    for (const highContrast of [false, true]) {
      const mixedLook = {
        ...presetLooks.paper,
        cssVars: {
          ...presetLooks.paper.cssVars,
          light: { ...presetLooks.paper.cssVars.light, card: rail },
        },
      };
      themes.push({
        label: `paper-mixed(${rail})/${highContrast ? 'hc' : 'std'}`,
        theme: resolveTheme({
          look: mixedLook,
          environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
          accessibility: { highContrast },
        }),
      });
    }
  }

  for (const { label, theme } of themes) {
    const minRatio = theme.highContrast ? 7.0 : 4.5;
    for (const disabled of [false, true]) {
      const recipe = resolveButtonRecipe(theme, {
        emphasis: 'primary',
        size: 'sm',
        surface: 'canvas',
        disabled,
      });
      assert.ok(recipe.backgroundColor, `${label} disabled=${disabled} must have backgroundColor`);
      const ratio = contrast(recipe.iconColor, recipe.backgroundColor);
      assert.ok(
        ratio >= minRatio,
        `${label} SidebarUpdateButton canvas primary (disabled=${disabled}) icon contrast ${ratio.toFixed(2)} < ${minRatio}`,
      );
    }
    const minIconRatio = theme.highContrast ? 7.0 : 4.5;
    for (const surface of ['canvas', 'panel']) {
      const fg = theme.surfaces[surface].foregrounds.muted;
      const bg = theme.surfaces[surface].background;
      const ratio = contrast(fg, bg);
      assert.ok(
        ratio >= minIconRatio,
        `${label} BrowserStageView close-tab ${surface} muted contrast ${ratio.toFixed(2)} < ${minIconRatio}`,
      );
    }
  }
});

test('PR 8 Wave 4 contrast matrix holds across all 36 themes + Paper Light dark sidebars (#101010 / #333333)', () => {
  const themes = [];
  for (const look of Object.values(presetLooks)) {
    for (const appearance of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        themes.push({
          label: `${look.name} ${appearance}${highContrast ? ' HC' : ''}`,
          theme: resolveTheme({
            look,
            environment: { systemColorScheme: appearance, os: 'macos', idiom: 'desktop' },
            accessibility: { highContrast },
          }),
        });
      }
    }
  }
  for (const sidebarHex of ['#101010', '#333333']) {
    const customPaper = {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: { ...presetLooks.paper.cssVars.light, card: sidebarHex },
      },
    };
    for (const highContrast of [false, true]) {
      const theme = resolveTheme({
        look: customPaper,
        environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
        accessibility: { highContrast },
      });
      assert.equal(theme.surfaces.canvas.background, sidebarHex);
      themes.push({
        label: `Paper Light dark-sidebar ${sidebarHex}${highContrast ? ' HC' : ''}`,
        theme,
      });
    }
  }

  for (const { label, theme } of themes) {
    const minTextRatio = theme.highContrast ? 7.0 : 4.5;
    const minUiRatio = theme.highContrast ? 4.5 : 3.0;

    // 1. SidebarFoldRow & SidebarSectionChevron on canvas (including Paper Light dark sidebars)
    const canvasBg = theme.surfaces.canvas.background;
    for (const role of ['text', 'muted']) {
      const ratio = contrast(theme.surfaces.canvas.foregrounds[role], canvasBg);
      assert.ok(
        ratio >= minTextRatio,
        `${label} SidebarFoldRow canvas ${role} contrast ${ratio.toFixed(2)} < ${minTextRatio}`,
      );
    }
    const canvasQuietIcon = resolveButtonRecipe(theme, {
      emphasis: 'quiet',
      surface: 'canvas',
    }).iconColor;
    assert.ok(
      contrast(canvasQuietIcon, canvasBg) >= minTextRatio,
      `${label} canvas quiet icon contrast < ${minTextRatio}`,
    );

    // 2. Floating surfaces (SelectionToolbar, TerminalFindBar, ConversationFindBar, RelayBar, SelectionAsk)
    const floatingBg = theme.surfaces.floating.background;
    for (const role of ['text', 'secondary', 'muted', 'accentText']) {
      const ratio = contrast(theme.surfaces.floating.foregrounds[role], floatingBg);
      assert.ok(
        ratio >= minTextRatio,
        `${label} floating ${role} contrast ${ratio.toFixed(2)} < ${minTextRatio}`,
      );
    }
    const floatingDanger = resolveSurfaceStatusForeground(theme, 'floating', 'danger');
    assert.ok(
      contrast(floatingDanger, floatingBg) >= minTextRatio,
      `${label} floating danger contrast < ${minTextRatio}`,
    );

    // 3. Viewers, Media, Startup & Terminal surfaces (panel, group, inline, sheet)
    for (const surface of ['panel', 'group', 'inline', 'sheet']) {
      const bg = theme.surfaces[surface].background;
      for (const tone of ['danger', 'warning']) {
        const fg = resolveSurfaceStatusForeground(theme, surface, tone);
        assert.ok(
          contrast(fg, bg) >= minTextRatio,
          `${label} ${surface} ${tone} contrast < ${minTextRatio}`,
        );
      }
    }

    // 4. Terminal exit status dot on panel
    const exitDot = resolveStatusDotColor(theme, 'danger', 'panel');
    assert.ok(
      contrast(exitDot, theme.surfaces.panel.background) >= minUiRatio,
      `${label} Terminal exit dot contrast < ${minUiRatio}`,
    );

    // 5. Floating bare button icon contrast (RelayBar Action & Confirm)
    const floatingBareIcon = resolveButtonRecipe(theme, {
      emphasis: 'bare',
      surface: 'floating',
    }).iconColor;
    assert.ok(
      contrast(floatingBareIcon, floatingBg) >= minTextRatio,
      `${label} floating bare icon contrast < ${minTextRatio}`,
    );
  }
});

test('PR 9 Wave 5 contrast matrix holds across all 36 themes + Paper Light dark sidebars (#101010 / #333333)', () => {
  const themes = [];
  for (const [id, look] of Object.entries(presetLooks)) {
    for (const appearance of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        themes.push({
          label: `${id} ${appearance}${highContrast ? ' HC' : ''}`,
          theme: resolveTheme({
            look,
            environment: { systemColorScheme: appearance, os: 'macos', idiom: 'desktop' },
            accessibility: { highContrast },
          }),
        });
      }
    }
  }
  for (const sidebarHex of ['#101010', '#333333']) {
    const customPaper = {
      ...presetLooks.paper,
      cssVars: {
        ...presetLooks.paper.cssVars,
        light: { ...presetLooks.paper.cssVars.light, card: sidebarHex },
      },
    };
    for (const highContrast of [false, true]) {
      themes.push({
        label: `Paper Light dark-sidebar ${sidebarHex}${highContrast ? ' HC' : ''}`,
        theme: resolveTheme({
          look: customPaper,
          environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
          accessibility: { highContrast },
        }),
      });
    }
  }

  for (const { label, theme } of themes) {
    const minText = theme.highContrast ? 7.0 : 4.5;

    // 1. resolveSheetStyle (NotesBubbleMenu, NotesStorageView)
    const sheet = resolveSheetStyle(theme, { radius: 12 });
    assert.equal(sheet.backgroundColor, theme.surfaces.sheet.background, label);
    assert.ok(
      contrast(theme.surfaces.sheet.foregrounds.text, sheet.backgroundColor) >= minText,
      `${label}: sheet text contrast below ${minText}`,
    );
    assert.ok(
      contrast(theme.surfaces.sheet.foregrounds.accentText, sheet.backgroundColor) >= minText,
      `${label}: sheet accentText contrast below ${minText}`,
    );

    // 2. Selected quiet button recipes across all migrated surfaces (NotesSidebar, NotesBubbleMenu, NotesTasksView, NotesStageView, NotesStorageView, Live Blocks)
    const canvasBg = theme.surfaces.canvas.background;
    assert.ok(
      contrast(theme.surfaces.canvas.foregrounds.text, canvasBg) >= minText,
      `${label}: canvas text contrast below ${minText}`,
    );
    for (const surface of ['canvas', 'panel', 'group', 'sheet', 'floating']) {
      const hostBg = theme.surfaces[surface].background;
      const selectedQuiet = resolveButtonRecipe(theme, {
        emphasis: 'quiet',
        size: 'sm',
        surface,
        selected: true,
      });
      const selectedBg = resolveOpaqueLayer(selectedQuiet.backgroundColor, hostBg);
      assert.ok(
        contrast(selectedQuiet.foregroundColor, selectedBg) >= minText,
        `${label}: ${surface} selected quiet button foreground contrast below ${minText}`,
      );
      assert.ok(
        contrast(selectedQuiet.iconColor, selectedBg) >= minText,
        `${label}: ${surface} selected quiet button icon contrast below ${minText}`,
      );
    }

    // 3. web-nsh App compact Back button (subtle on canvas) & authError danger text on group
    const backBtn = resolveButtonRecipe(theme, {
      emphasis: 'subtle',
      size: 'sm',
      surface: 'canvas',
    });
    const backBg = resolveOpaqueLayer(backBtn.backgroundColor, canvasBg);
    assert.ok(
      contrast(backBtn.foregroundColor, backBg) >= minText,
      `${label}: web-nsh canvas subtle button foreground contrast below ${minText}`,
    );
    assert.ok(
      contrast(backBtn.iconColor, backBg) >= minText,
      `${label}: web-nsh canvas subtle button icon contrast below ${minText}`,
    );

    // 4. NotesReviewBar Accept (primary on group) & NotesStageView Confirm Delete (danger on floating)
    const acceptBtn = resolveButtonRecipe(theme, {
      emphasis: 'primary',
      size: 'sm',
      surface: 'group',
    });
    assert.ok(
      contrast(acceptBtn.foregroundColor, acceptBtn.backgroundColor) >= 4.5,
      `${label}: NotesReviewBar Accept button contrast below 4.5`,
    );
    const deleteBtn = resolveButtonRecipe(theme, {
      emphasis: 'primary',
      tone: 'danger',
      size: 'sm',
      surface: 'floating',
    });
    assert.ok(
      contrast(deleteBtn.foregroundColor, deleteBtn.backgroundColor) >= 4.5,
      `${label}: NotesStageView Delete confirm button contrast below 4.5`,
    );

    // 5. Status foregrounds across all migrated surfaces (panel, group, sheet, floating, canvas)
    for (const surface of ['panel', 'group', 'sheet', 'floating', 'canvas']) {
      const bg = theme.surfaces[surface].background;
      for (const tone of ['success', 'warning', 'danger']) {
        const fg = resolveSurfaceStatusForeground(theme, surface, tone);
        assert.ok(
          contrast(fg, bg) >= minText,
          `${label}: status ${tone} on ${surface} contrast below ${minText}`,
        );
      }
    }

    // 6. R2 contrast regressions (all 40 themes including Paper Light #101010/#333333, Default Light, Paper Dark, Morandi Dark)
    // 6a. NotesSidebar selected high-priority note metadata (canvas & floating)
    for (const surface of ['canvas', 'floating']) {
      const selectedRowBg = resolveOpaqueLayer(
        theme.surfaces[surface].states.selected,
        theme.surfaces[surface].background,
      );
      for (const role of ['accentText', 'secondary', 'muted']) {
        const solvedFg = resolveReadableToneForeground(
          theme.surfaces[surface].foregrounds[role],
          selectedRowBg,
          theme,
        );
        assert.ok(
          contrast(solvedFg, selectedRowBg) >= minText,
          `${label}: NotesSidebar selected ${surface} ${role} contrast below ${minText}`,
        );
      }
    }

    // 6b. NotesTasksView in-progress & priority smallBadge foregrounds over group selected/hover layers
    for (const [isSelected, role] of [
      [true, 'accentText'],
      [false, 'secondary'],
    ]) {
      const badgeBg = resolveOpaqueLayer(
        isSelected ? theme.surfaces.group.states.selected : theme.surfaces.group.states.hover,
        theme.surfaces.group.background,
      );
      const badgeFg = resolveReadableToneForeground(
        theme.surfaces.group.foregrounds[role],
        badgeBg,
        theme,
      );
      assert.ok(
        contrast(badgeFg, badgeBg) >= minText,
        `${label}: NotesTasksView smallBadge (selected=${isSelected}) contrast below ${minText}`,
      );
    }

    // 6c. NotesBubbleMenu selected Slash/Wiki row title & subtitle over sheet selected row fill
    const sheetSelectedBtn = resolveButtonRecipe(theme, {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'sheet',
      selected: true,
    });
    const sheetSelectedRowBg = resolveOpaqueLayer(
      sheetSelectedBtn.backgroundColor,
      theme.surfaces.sheet.background,
    );
    for (const role of ['text', 'muted']) {
      const solvedRowFg = resolveReadableToneForeground(
        theme.surfaces.sheet.foregrounds[role],
        sheetSelectedRowBg,
        theme,
      );
      assert.ok(
        contrast(solvedRowFg, sheetSelectedRowBg) >= minText,
        `${label}: NotesBubbleMenu selected row ${role} contrast below ${minText}`,
      );
    }

    // 6d. NotesReviewBar Discard button (quiet danger on group) across rest, hover, and press backgrounds
    const discardBtn = resolveButtonRecipe(theme, {
      emphasis: 'quiet',
      tone: 'danger',
      size: 'sm',
      surface: 'group',
    });
    const groupBg = theme.surfaces.group.background;
    for (const [stateName, layer] of [
      ['rest', discardBtn.backgroundColor],
      ['hover', discardBtn.hoverBackgroundColor],
      ['press', discardBtn.pressBackgroundColor],
    ]) {
      const effectiveBg = resolveOpaqueLayer(layer, groupBg);
      assert.ok(
        contrast(discardBtn.foregroundColor, effectiveBg) >= minText,
        `${label}: NotesReviewBar Discard ${stateName} contrast below ${minText}`,
      );
    }

    // 6e. NotesStageView transparent bottom status bar (panel.foregrounds.muted directly over panel.background)
    assert.ok(
      contrast(theme.surfaces.panel.foregrounds.muted, theme.surfaces.panel.background) >= minText,
      `${label}: NotesStageView footer muted text on panel background contrast below ${minText}`,
    );
  }
});
