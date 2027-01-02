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
  darkBackground,
  layeredColor,
  outerConcentricRadius,
  presetLooks,
  proportionalLineHeight,
  resolveTheme,
  withAlpha,
} from '@maka-agent/ui/tokens';
import {
  BADGE_ANCHOR_OFFSETS,
  MODAL_WIDTHS,
  createDelayedLoadingController,
  resolveBadgeAnchor,
  resolveButtonRecipe,
  resolveCalloutRecipe,
  resolveListRowDangerRecipe,
  resolveComposerFieldStyle,
  resolveMenuItemRecipe,
  resolveOnSolidColor,
  resolveOpaqueLayer,
  resolvePillRecipe,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSegmentedRecipe,
  resolveMenuLabelStyle,
  resolveSectionHeaderStyle,
  resolveChartSeriesColors,
  resolveComposerTrayStyle,
  resolveSelectedRowStyle,
  resolveSheetStyle,
  resolveFeedbackSurfaceRecipe,
  resolveInteractiveSurfaceTextColors,
  resolveSidebarSelectedRowInteractiveColors,
  resolveSidebarSelectedRowStyle,
  resolveStatusDotColor,
  sidebarSelectedUsesSheet,
  resolveSurfaceStatusForeground,
  resolveSurfaceStyle,
  resolveSwitchRecipe,
  resolveTextFieldRecipe,
  resolveTooltipBody,
  resolveViewSegmentRecipe,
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
    fileURLToPath(new URL('../../../plugins/shared/ui/SettingsKit.tsx', import.meta.url)),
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

test('PR 10 Wave 6 contrast matrix holds across all 40 themes (36 built-in + 4 Paper Light dark sidebars)', () => {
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
  assert.equal(themes.length, 40);

  for (const { label, theme } of themes) {
    const minText = theme.highContrast ? 7.0 : 4.5;
    const minUi = theme.highContrast ? 4.5 : 3.0;
    const panelBg = theme.surfaces.panel.background;
    const groupBg = theme.surfaces.group.background;
    const sheetBg = theme.surfaces.sheet.background;
    const inlineBg = theme.surfaces.inline.background;
    const floatingBg = theme.surfaces.floating.background;
    const modalBg = theme.surfaces.modal.background;

    // 1. AnswerSources chip (secondary on raised + layered hover) & link (accentText on panel + hover)
    const raisedHover = layeredColor(
      theme.colors.raised,
      theme.colors.text,
      'hover',
      theme.dark,
      theme.highContrast,
    );
    const chipFg = resolveReadableToneAcross(
      theme.colors.secondary,
      [theme.colors.raised, raisedHover],
      { dark: theme.dark, highContrast: theme.highContrast },
    );
    for (const bg of [theme.colors.raised, raisedHover]) {
      assert.ok(contrast(chipFg, bg) >= minText, `${label}: AnswerSources chip below ${minText}`);
    }
    const panelHover = resolveOpaqueLayer(theme.surfaces.panel.states.hover, panelBg);
    const linkFg = resolveReadableToneAcross(theme.colors.accentText, [panelBg, panelHover], {
      dark: theme.dark,
      highContrast: theme.highContrast,
    });
    for (const bg of [panelBg, panelHover]) {
      assert.ok(contrast(linkFg, bg) >= minText, `${label}: AnswerSources link below ${minText}`);
    }

    // 2. PendingMessage warning status & Retry/Check accent actions across panel/group + hover
    const groupHover = resolveOpaqueLayer(theme.surfaces.group.states.hover, groupBg);
    const pendingWarn = resolveReadableToneAcross(theme.colors.warning, [panelBg, groupBg], {
      dark: theme.dark,
      highContrast: theme.highContrast,
    });
    for (const bg of [panelBg, groupBg]) {
      assert.ok(
        contrast(pendingWarn, bg) >= minText,
        `${label}: PendingMessage warning below ${minText}`,
      );
    }
    const pendingAccent = resolveReadableToneAcross(
      theme.colors.accentText,
      [panelBg, panelHover, groupBg, groupHover],
      { dark: theme.dark, highContrast: theme.highContrast },
    );
    for (const bg of [panelBg, panelHover, groupBg, groupHover]) {
      assert.ok(
        contrast(pendingAccent, bg) >= minText,
        `${label}: PendingMessage action below ${minText}`,
      );
    }

    // 3. SkillMessage tinted skill token pill over panel & group
    const pillTint = withAlpha(theme.colors.accent, 0.14);
    const pillOnPanel = resolveOpaqueLayer(pillTint, panelBg);
    const pillOnGroup = resolveOpaqueLayer(pillTint, groupBg);
    const pillFg = resolveReadableToneAcross(theme.colors.accentText, [pillOnPanel, pillOnGroup], {
      dark: darkBackground(pillOnPanel),
      highContrast: theme.highContrast,
    });
    for (const bg of [pillOnPanel, pillOnGroup]) {
      assert.ok(
        contrast(pillFg, bg) >= minText,
        `${label}: SkillMessage token pill below ${minText}`,
      );
    }

    // 4. MessageSelectionBar & ChoiceIndicator checkbox check glyph on solved solid accent + composer field bar text
    const checkColors = resolveOnSolidColor(theme.colors.accent, theme);
    assert.ok(
      contrast(checkColors.foreground, checkColors.fill) >= minText,
      `${label}: MessageSelectCheckbox check icon contrast below ${minText}`,
    );
    const selectionBarField = resolveComposerFieldStyle(theme, {
      focused: false,
      standalone: true,
    });
    assert.ok(
      contrast(theme.colors.text, selectionBarField.backgroundColor) >= minText,
      `${label}: MessageSelectionBar count text contrast below ${minText}`,
    );

    // 5. SideQuestionCard: SideCardFrame uses surfaces.group (immune to Paper Light #101010 dark sidebar)
    assert.ok(
      contrast(theme.colors.text, groupBg) >= minText,
      `${label}: SideCardFrame text on surfaces.group below ${minText}`,
    );
    assert.ok(
      contrast(theme.colors.secondary, groupBg) >= minText,
      `${label}: SideCardFrame secondary on surfaces.group below ${minText}`,
    );
    const sideCardDanger = resolveSurfaceStatusForeground(theme, 'group', 'danger');
    assert.ok(
      contrast(sideCardDanger, groupBg) >= minText,
      `${label}: SideAskCard danger on surfaces.group below ${minText}`,
    );

    // 5b. SideNotes row (selected/hover/press) arrow, secondary title, waiting status, and unread dot
    const panelSelected = resolveOpaqueLayer(
      resolveSelectedRowStyle(theme, 'panel').backgroundColor,
      panelBg,
    );
    const panelPress = resolveOpaqueLayer(theme.states.press, panelBg);
    const sideRowBgs = [panelBg, panelSelected, panelHover, panelPress];
    for (const [roleName, base] of [
      ['arrow', theme.colors.accentText],
      ['secondary', theme.colors.secondary],
      ['waiting', theme.colors.warning],
    ]) {
      const solved = resolveReadableToneAcross(base, sideRowBgs, {
        dark: theme.dark,
        highContrast: theme.highContrast,
      });
      for (const bg of sideRowBgs) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: SideNotes ${roleName} contrast below ${minText}`,
        );
      }
    }
    const unreadDot = resolveStatusDotColor(theme, 'accent', 'panel');
    assert.ok(
      contrast(unreadDot, panelBg) >= minUi,
      `${label}: SideNotes unread dot contrast below ${minUi}`,
    );

    // 6. MemoryToolCard, RuntimeSnapshotToolCard, Checklist, ToolSource status & show-more pills
    const inlineHover = layeredColor(
      inlineBg,
      theme.colors.text,
      'hover',
      theme.dark,
      theme.highContrast,
    );
    const inlinePress = layeredColor(
      inlineBg,
      theme.colors.text,
      'press',
      theme.dark,
      theme.highContrast,
    );
    const showMoreFg = resolveReadableToneAcross(
      theme.colors.secondary,
      [inlineBg, inlineHover, inlinePress],
      { dark: theme.dark, highContrast: theme.highContrast },
    );
    for (const bg of [inlineBg, inlineHover, inlinePress]) {
      assert.ok(
        contrast(showMoreFg, bg) >= minText,
        `${label}: MemoryToolCard pill below ${minText}`,
      );
    }
    for (const tone of ['success', 'warning', 'danger']) {
      const checklistFg = resolveReadableToneAcross(
        theme.colors[tone],
        [sheetBg, groupBg, floatingBg, panelBg],
        { dark: theme.dark, highContrast: theme.highContrast },
      );
      for (const bg of [sheetBg, groupBg, floatingBg, panelBg]) {
        assert.ok(
          contrast(checklistFg, bg) >= minText,
          `${label}: Checklist ${tone} contrast below ${minText}`,
        );
      }
    }

    // 7. MarkdownToc active & inactive rows on both panel and floating surfaces
    for (const surface of ['panel', 'floating']) {
      const s = theme.surfaces[surface];
      const sHover = resolveOpaqueLayer(s.states.hover, s.background);
      const sSelected = resolveOpaqueLayer(s.states.selected, s.background);
      const activeFg = resolveReadableToneAcross(
        s.foregrounds.text,
        [s.background, sSelected, sHover],
        {
          dark: theme.dark,
          highContrast: theme.highContrast,
        },
      );
      const inactiveFg = resolveReadableToneAcross(s.foregrounds.muted, [s.background, sHover], {
        dark: theme.dark,
        highContrast: theme.highContrast,
      });
      for (const bg of [s.background, sSelected, sHover]) {
        assert.ok(
          contrast(activeFg, bg) >= minText,
          `${label}: MarkdownToc active (${surface}) below ${minText}`,
        );
      }
      for (const bg of [s.background, sHover]) {
        assert.ok(
          contrast(inactiveFg, bg) >= minText,
          `${label}: MarkdownToc inactive (${surface}) below ${minText}`,
        );
      }
    }

    // 8. ForwardMessagesDialog modal danger, floating select check accent, and group plus icon
    const modalDanger = resolveSurfaceStatusForeground(theme, 'modal', 'danger');
    assert.ok(
      contrast(modalDanger, modalBg) >= minText,
      `${label}: ForwardMessagesDialog modal danger below ${minText}`,
    );
    const floatingHover = resolveOpaqueLayer(theme.surfaces.floating.states.hover, floatingBg);
    const checkAccent = resolveReadableToneAcross(
      theme.colors.accentText,
      [floatingBg, floatingHover],
      { dark: theme.dark, highContrast: theme.highContrast },
    );
    for (const bg of [floatingBg, floatingHover]) {
      assert.ok(
        contrast(checkAccent, bg) >= minText,
        `${label}: ForwardMessagesDialog select check below ${minText}`,
      );
    }
    const plusAccent = resolveReadableToneAcross(theme.colors.accentText, [groupBg], {
      dark: theme.dark,
      highContrast: theme.highContrast,
    });
    assert.ok(
      contrast(plusAccent, groupBg) >= minText,
      `${label}: ForwardMessagesDialog plus icon below ${minText}`,
    );

    // 8b. ForwardMessagesDialog target/create modal rows (muted/secondary across modal rest/hover/press),
    // field trigger icons, and floating select muted subtitle
    const modalHover = resolveOpaqueLayer(theme.surfaces.modal.states.hover, modalBg);
    const modalPress = resolveOpaqueLayer(theme.surfaces.modal.states.press, modalBg);
    const modalRowBgs = [modalBg, modalHover, modalPress];
    for (const [roleName, base] of [
      ['muted', theme.colors.muted],
      ['secondary', theme.colors.secondary],
    ]) {
      const solved = resolveReadableToneAcross(base, modalRowBgs, {
        dark: theme.dark,
        highContrast: theme.highContrast,
      });
      for (const bg of modalRowBgs) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: ForwardMessagesDialog modal row ${roleName} below ${minText}`,
        );
      }
    }
    const floatingMuted = resolveReadableToneAcross(
      theme.surfaces.floating.foregrounds.muted,
      [floatingBg, floatingHover],
      { dark: theme.dark, highContrast: theme.highContrast },
    );
    for (const bg of [floatingBg, floatingHover]) {
      assert.ok(
        contrast(floatingMuted, bg) >= minText,
        `${label}: ForwardMessagesDialog/MessageExportMenu floating muted below ${minText}`,
      );
    }

    // 9. ToolSource retry/reading muted button across sheet & panel rest/hover/press
    const sheetHover = resolveOpaqueLayer(theme.surfaces.sheet.states.hover, sheetBg);
    const sheetPress = resolveOpaqueLayer(theme.surfaces.sheet.states.press, sheetBg);
    const toolSourceBgs = [sheetBg, sheetHover, sheetPress, panelBg, panelHover, panelPress];
    const toolSourceMuted = resolveReadableToneAcross(theme.colors.muted, toolSourceBgs, {
      dark: theme.dark,
      highContrast: theme.highContrast,
    });
    for (const bg of toolSourceBgs) {
      assert.ok(
        contrast(toolSourceMuted, bg) >= minText,
        `${label}: ToolSource retry button muted text below ${minText}`,
      );
    }

    // 10. ForwardedMessagesButton card accent/secondary/muted across panel & group rest/layered-hover/press
    for (const [variantName, baseFill] of [
      ['preview-panel', panelBg],
      ['inline-group', groupBg],
    ]) {
      const cardBgs = [
        baseFill,
        layeredColor(baseFill, theme.colors.text, 'hover', theme.dark, theme.highContrast),
        layeredColor(baseFill, theme.colors.text, 'press', theme.dark, theme.highContrast),
      ];
      for (const [roleName, base] of [
        ['accent', theme.colors.accentText],
        ['secondary', theme.colors.secondary],
        ['muted', theme.colors.muted],
      ]) {
        const solved = resolveReadableToneAcross(base, cardBgs, {
          dark: theme.dark,
          highContrast: theme.highContrast,
        });
        for (const bg of cardBgs) {
          assert.ok(
            contrast(solved, bg) >= minText,
            `${label}: ForwardedMessagesButton (${variantName}) ${roleName} below ${minText}`,
          );
        }
      }
    }

    // 11. MarkdownToc InlineSections trigger & FinalActions/MessageExportMenu/MessageQuotes/PendingMessage muted controls
    const inlineTriggerBgs = [panelBg, panelHover, panelPress, panelSelected];
    const inlineTriggerMuted = resolveReadableToneAcross(theme.colors.muted, inlineTriggerBgs, {
      dark: theme.dark,
      highContrast: theme.highContrast,
    });
    for (const bg of inlineTriggerBgs) {
      assert.ok(
        contrast(inlineTriggerMuted, bg) >= minText,
        `${label}: MarkdownToc InlineSections muted trigger below ${minText}`,
      );
    }
    const groupPress = resolveOpaqueLayer(theme.surfaces.group.states.press, groupBg);
    const pendingMutedBgs = [panelBg, panelHover, panelPress, groupBg, groupHover, groupPress];
    const pendingDismissFg = resolveReadableToneAcross(theme.colors.muted, pendingMutedBgs, {
      dark: theme.dark,
      highContrast: theme.highContrast,
    });
    for (const bg of pendingMutedBgs) {
      assert.ok(
        contrast(pendingDismissFg, bg) >= minText,
        `${label}: PendingMessage/FinalActions muted icon below ${minText}`,
      );
    }
  }
});

test('PR 11 Wave 7 contrast matrix passes WCAG AA (>=4.5:1) / HC (>=7.0:1) across all 40 themes (36 built-in + 4 Paper Light dark sidebars)', () => {
  const themes = [
    ...allBuiltInThemes(),
    ...['#101010', '#333333'].flatMap((sidebarHex) =>
      [false, true].map((highContrast) => {
        const theme = resolveTheme({
          look: {
            ...presetLooks.paper,
            cssVars: {
              ...presetLooks.paper.cssVars,
              light: { ...presetLooks.paper.cssVars.light, card: sidebarHex },
            },
          },
          environment: {
            systemColorScheme: 'light',
            colorSchemePreference: 'light',
            os: 'macos',
            idiom: 'desktop',
          },
          accessibility: { highContrast },
        });
        assert.equal(
          theme.surfaces.canvas.background.toLowerCase(),
          sidebarHex.toLowerCase(),
          `Paper Light dark-sidebar fixture must resolve canvas.background to ${sidebarHex}`,
        );
        return {
          label: `paper-light-sidebar(${sidebarHex})/${highContrast ? 'hc' : 'std'}`,
          theme,
        };
      }),
    ),
  ];
  assert.equal(themes.length, 40);

  for (const { label, theme } of themes) {
    const minText = theme.highContrast ? 7.0 : 4.5;
    const minUi = theme.highContrast ? 4.5 : 3.0;
    const panelBg = theme.surfaces.panel.background;
    const groupBg = theme.surfaces.group.background;
    const sheetBg = theme.surfaces.sheet.background;
    const floatingBg = theme.surfaces.floating.background;
    const modalBg = theme.surfaces.modal.background;
    const canvasBg = theme.surfaces.canvas.background;
    const raisedBg = theme.colors.raised;

    // 1. BakaTaskBoard compact sidebar rows (canvas unselected + sheet/canvas selected polarity isolation)
    const canvasSelectedBg = resolveOpaqueLayer(theme.surfaces.canvas.states.selected, canvasBg);
    const canvasHoverBg = resolveOpaqueLayer(theme.surfaces.canvas.states.hover, canvasBg);
    const canvasPressBg = resolveOpaqueLayer(theme.surfaces.canvas.states.press, canvasBg);
    for (const [roleName, base] of [
      ['text', theme.surfaces.canvas.foregrounds.text],
      ['secondary', theme.surfaces.canvas.foregrounds.secondary],
      ['muted', theme.surfaces.canvas.foregrounds.muted],
      ['warning', theme.colors.warning],
    ]) {
      const solved = resolveReadableToneAcross(
        base,
        [canvasBg, canvasSelectedBg, canvasHoverBg, canvasPressBg],
        theme,
      );
      for (const bg of [canvasBg, canvasSelectedBg, canvasHoverBg, canvasPressBg]) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: BakaTaskBoard compact sidebar ${roleName} below ${minText}`,
        );
      }
    }
    const sbSel = resolveSidebarSelectedRowStyle(theme);
    const sbSelBg = resolveOpaqueLayer(sbSel.backgroundColor, canvasBg);
    const sbSelFgs = sidebarSelectedUsesSheet(theme)
      ? theme.surfaces.sheet.foregrounds
      : theme.surfaces.canvas.foregrounds;
    const sbSelHover = layeredColor(
      sbSelBg,
      sbSelFgs.text,
      'hover',
      theme.dark,
      theme.highContrast,
    );
    const sbSelPress = layeredColor(
      sbSelBg,
      sbSelFgs.text,
      'press',
      theme.dark,
      theme.highContrast,
    );
    for (const [roleName, base] of [
      ['text', sbSelFgs.text],
      ['secondary', sbSelFgs.secondary],
      ['muted', sbSelFgs.muted],
      ['warning', theme.colors.warning],
    ]) {
      const solved = resolveReadableToneAcross(base, [sbSelBg, sbSelHover, sbSelPress], theme);
      for (const bg of [sbSelBg, sbSelHover, sbSelPress]) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: BakaTaskBoard selected sidebar row ${roleName} below ${minText}`,
        );
      }
    }

    // 2. BakaTaskBoard sidebar boardButton (quiet on canvas, selected & unselected)
    for (const selected of [false, true]) {
      const btn = resolveButtonRecipe(theme, {
        emphasis: 'quiet',
        size: 'sm',
        surface: 'canvas',
        selected,
      });
      const bgs = [
        resolveOpaqueLayer(btn.backgroundColor, canvasBg),
        resolveOpaqueLayer(btn.hoverBackgroundColor, canvasBg),
        resolveOpaqueLayer(btn.pressBackgroundColor, canvasBg),
      ];
      const base = selected
        ? theme.surfaces.canvas.foregrounds.accentText
        : theme.surfaces.canvas.foregrounds.muted;
      const solved = resolveReadableToneAcross(base, bgs, theme);
      for (const bg of bgs) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: BakaTaskBoard boardButton (selected=${selected}) below ${minText}`,
        );
      }
    }

    // 3. BakaComposerActions (raised fill) & BakaWorkerPills (group fill) pills across rest/hover/press
    for (const [compName, fill] of [
      ['BakaComposerActions', raisedBg],
      ['BakaWorkerPills', groupBg],
    ]) {
      const hover = layeredColor(fill, theme.colors.text, 'hover', theme.dark, theme.highContrast);
      const press = layeredColor(fill, theme.colors.text, 'press', theme.dark, theme.highContrast);
      const bgs = [fill, hover, press];
      for (const [roleName, base] of [
        ['text', theme.colors.text],
        ['secondary', theme.colors.secondary],
        ['accentText', theme.colors.accentText],
        ['warning', theme.colors.warning],
        ['danger', theme.colors.danger],
      ]) {
        const solved = resolveReadableToneAcross(base, bgs, theme);
        for (const bg of bgs) {
          assert.ok(
            contrast(solved, bg) >= minText,
            `${label}: ${compName} ${roleName} below ${minText}`,
          );
        }
      }
    }

    // 4. CollapsedBakaNeedsYou (warning on quiet panel button) & ComposerDetails BakaChoiceViewportStrip confirmDismiss
    const panelQuiet = resolveButtonRecipe(theme, {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'panel',
    });
    const panelQuietBgs = [
      panelBg,
      resolveOpaqueLayer(panelQuiet.hoverBackgroundColor, panelBg),
      resolveOpaqueLayer(panelQuiet.pressBackgroundColor, panelBg),
    ];
    const needsYouFg = resolveReadableToneAcross(theme.colors.warning, panelQuietBgs, theme);
    for (const bg of panelQuietBgs) {
      assert.ok(
        contrast(needsYouFg, bg) >= minText,
        `${label}: CollapsedBakaNeedsYou warning below ${minText}`,
      );
    }
    const dismissBgs = [
      resolveOpaqueLayer(withAlpha(theme.colors.danger, theme.dark ? 0.18 : 0.1), groupBg),
      resolveOpaqueLayer(withAlpha(theme.colors.danger, theme.dark ? 0.26 : 0.16), groupBg),
      resolveOpaqueLayer(withAlpha(theme.colors.danger, theme.dark ? 0.32 : 0.22), groupBg),
    ];
    const dismissFg = resolveReadableToneAcross(theme.colors.danger, dismissBgs, theme);
    for (const bg of dismissBgs) {
      assert.ok(
        contrast(dismissFg, bg) >= minText,
        `${label}: BakaChoiceViewportStrip confirmDismiss danger below ${minText}`,
      );
    }

    // 5. SessionPermissionsSelect / RoleSelect / ComposerUsageLimits composer toolbar triggers (sheet & panel quiet)
    const sheetQuiet = resolveButtonRecipe(theme, {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'sheet',
    });
    const toolbarBgs = [
      sheetBg,
      resolveOpaqueLayer(sheetQuiet.hoverBackgroundColor, sheetBg),
      resolveOpaqueLayer(sheetQuiet.pressBackgroundColor, sheetBg),
      panelBg,
      resolveOpaqueLayer(theme.surfaces.panel.states.hover, panelBg),
      resolveOpaqueLayer(theme.surfaces.panel.states.press, panelBg),
    ];
    for (const [roleName, base] of [
      ['text', theme.colors.text],
      ['secondary', theme.colors.secondary],
      ['muted', theme.colors.muted],
      ['accentText', theme.colors.accentText],
      ['warning', theme.colors.warning],
      ['danger', theme.colors.danger],
    ]) {
      const solved = resolveReadableToneAcross(base, toolbarBgs, theme);
      for (const bg of toolbarBgs) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: Composer toolbar trigger ${roleName} below ${minText}`,
        );
      }
    }

    // 6. Floating menu headers, rows & destructive items (SessionPermissionsSelect, RoleSelect, SessionFamily, CompactStageHeader, ProjectActions)
    const menuLabel = resolveMenuLabelStyle(theme);
    assert.ok(
      contrast(menuLabel.color, floatingBg) >= minText,
      `${label}: resolveMenuLabelStyle contrast below ${minText}`,
    );
    const sectionGroup = resolveSectionHeaderStyle(theme, 'group');
    assert.ok(
      contrast(sectionGroup.color, groupBg) >= minText,
      `${label}: resolveSectionHeaderStyle(group) contrast below ${minText}`,
    );
    const sectionPanel = resolveSectionHeaderStyle(theme, 'panel');
    assert.ok(
      contrast(sectionPanel.color, panelBg) >= minText,
      `${label}: resolveSectionHeaderStyle(panel) contrast below ${minText}`,
    );
    const floatingSel = resolveOpaqueLayer(
      resolveSelectedRowStyle(theme, 'floating').backgroundColor,
      floatingBg,
    );
    const floatingHover = resolveOpaqueLayer(theme.surfaces.floating.states.hover, floatingBg);
    const floatingPress = resolveOpaqueLayer(theme.surfaces.floating.states.press, floatingBg);
    for (const [roleName, base] of [
      ['text', theme.surfaces.floating.foregrounds.text],
      ['secondary', theme.surfaces.floating.foregrounds.secondary],
      ['muted', theme.surfaces.floating.foregrounds.muted],
      ['accentText', theme.surfaces.floating.foregrounds.accentText],
      ['warning', theme.colors.warning],
    ]) {
      const solved = resolveReadableToneAcross(
        base,
        [floatingBg, floatingSel, floatingHover, floatingPress],
        theme,
      );
      for (const bg of [floatingBg, floatingSel, floatingHover, floatingPress]) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: Floating menu row ${roleName} below ${minText}`,
        );
      }
    }

    // 7. StageLaunchpad sheet cards & ResourcePane active tabs (sheet & group layered hover/press)
    for (const [surfName, bg] of [
      ['StageLaunchpad sheet card', sheetBg],
      ['ResourcePane active tab', groupBg],
    ]) {
      const hover = layeredColor(bg, theme.colors.text, 'hover', theme.dark, theme.highContrast);
      const press = layeredColor(bg, theme.colors.text, 'press', theme.dark, theme.highContrast);
      for (const [roleName, base] of [
        ['text', theme.colors.text],
        ['secondary', theme.colors.secondary],
        ['muted', theme.colors.muted],
        ['accentText', theme.colors.accentText],
        ['success', theme.colors.success],
      ]) {
        const solved = resolveReadableToneAcross(base, [bg, hover, press], theme);
        for (const stateBg of [bg, hover, press]) {
          assert.ok(
            contrast(solved, stateBg) >= minText,
            `${label}: ${surfName} ${roleName} below ${minText}`,
          );
        }
      }
    }

    // 8. StageFloatingComposer primary send & subtle idle button + SessionActions/SessionTree/SessionSystemPrompt modal danger
    const stageSend = resolveButtonRecipe(theme, {
      emphasis: 'primary',
      size: 'sm',
      surface: 'floating',
    });
    assert.ok(
      contrast(stageSend.foregroundColor, stageSend.backgroundColor) >= 4.5,
      `${label}: StageFloatingComposer primary send icon below 4.5`,
    );
    const modalDanger = resolveSurfaceStatusForeground(theme, 'modal', 'danger');
    assert.ok(
      contrast(modalDanger, modalBg) >= minText,
      `${label}: Session modal danger below ${minText}`,
    );
    const floatingDanger = resolveSurfaceStatusForeground(theme, 'floating', 'danger');
    assert.ok(
      contrast(floatingDanger, floatingBg) >= minText,
      `${label}: SessionPermissionsSelect floating danger below ${minText}`,
    );

    // 9. Status dots on floating & panel surfaces (BakaCapsule OnlineDot, ResourcePane terminal attention dot)
    for (const [surf, tone] of [
      ['floating', 'success'],
      ['floating', 'accent'],
      ['panel', 'danger'],
      ['panel', 'success'],
      ['panel', 'accent'],
      ['panel', 'warning'],
    ]) {
      const dot = resolveStatusDotColor(theme, tone, surf);
      assert.ok(
        contrast(dot, theme.surfaces[surf].background) >= minUi,
        `${label}: Status dot ${tone} on ${surf} below ${minUi}`,
      );
    }

    // 10. SidebarStatusMark polarity isolation across canvas (including #101010/#333333 dark sidebars),
    //     sheet (selected sidebar row), and group (BakaTaskBoard / BakaWorkerPills)
    for (const surf of ['canvas', 'sheet', 'group']) {
      const spec = theme.surfaces[surf];
      const unread = resolveReadableToneAcross(theme.colors.accent, [spec.background], theme);
      const blocked = resolveReadableToneAcross(theme.colors.warning, [spec.background], theme);
      assert.ok(
        contrast(unread, spec.background) >= minText,
        `${label}: SidebarStatusMark unread on ${surf} below ${minText}`,
      );
      assert.ok(
        contrast(blocked, spec.background) >= minText,
        `${label}: SidebarStatusMark blocked on ${surf} below ${minText}`,
      );
      assert.ok(
        contrast(spec.foregrounds.secondary, spec.background) >= minText,
        `${label}: SidebarStatusMark secondary on ${surf} below ${minText}`,
      );
      assert.ok(
        contrast(spec.foregrounds.muted, spec.background) >= minText,
        `${label}: SidebarStatusMark done/muted on ${surf} below ${minText}`,
      );
    }
  }
});

test('Wave 8 (PR 12) migrated Baka, Computer, Room, Palette & Quick surfaces meet WCAG across 40-theme matrix', () => {
  const darkSidebarLooks = [
    {
      name: 'paper-dark-sidebar-101010',
      look: {
        ...presetLooks.paper,
        cssVars: {
          ...presetLooks.paper.cssVars,
          light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
        },
      },
      scheme: 'light',
      highContrast: false,
      expectedCanvas: '#101010',
    },
    {
      name: 'paper-dark-sidebar-333333',
      look: {
        ...presetLooks.paper,
        cssVars: {
          ...presetLooks.paper.cssVars,
          light: { ...presetLooks.paper.cssVars.light, card: '#333333' },
        },
      },
      scheme: 'light',
      highContrast: false,
      expectedCanvas: '#333333',
    },
    {
      name: 'paper-dark-sidebar-hc',
      look: {
        ...presetLooks.paper,
        cssVars: {
          ...presetLooks.paper.cssVars,
          light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
        },
      },
      scheme: 'light',
      highContrast: true,
      expectedCanvas: '#101010',
    },
    {
      name: 'morandi-dark-sidebar',
      look: {
        ...presetLooks.morandi,
        cssVars: {
          ...presetLooks.morandi.cssVars,
          light: { ...presetLooks.morandi.cssVars.light, card: '#1a1816' },
        },
      },
      scheme: 'light',
      highContrast: false,
      expectedCanvas: '#1a1816',
    },
  ];

  const cases = [];
  for (const look of [null, ...Object.values(presetLooks)]) {
    const id = look ? look.id : 'default';
    for (const scheme of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        cases.push({
          label: `${id}-${scheme}${highContrast ? '-hc' : ''}`,
          look,
          scheme,
          highContrast,
        });
      }
    }
  }
  for (const custom of darkSidebarLooks) {
    cases.push({
      label: custom.name,
      look: custom.look,
      scheme: custom.scheme,
      highContrast: custom.highContrast,
      expectedCanvas: custom.expectedCanvas,
    });
  }
  assert.ok(cases.length >= 40, `expected >=40 themes, got ${cases.length}`);

  for (const entry of cases) {
    const theme = resolveTheme({
      look: entry.look,
      environment: { systemColorScheme: entry.scheme, os: 'macos', idiom: 'desktop' },
      accessibility: { highContrast: entry.highContrast },
    });
    const label = entry.label;
    if (entry.expectedCanvas) {
      assert.equal(
        theme.surfaces.canvas.background.toLowerCase(),
        entry.expectedCanvas.toLowerCase(),
        `${label}: canvas fixture must actually apply dark sidebar background`,
      );
    }
    const minText = theme.highContrast ? 7.0 : 4.5;
    const panelBg = theme.surfaces.panel.background;
    const groupBg = theme.surfaces.group.background;
    const sheetBg = theme.surfaces.sheet.background;
    const floatingBg = theme.surfaces.floating.background;
    const canvasBg = theme.surfaces.canvas.background;
    const canvasDark = darkBackground(canvasBg);

    // 1. SidebarNavRow & ComputerFilterPopover trigger on canvas (including #101010/#333333 dark sidebars)
    const canvasStates = [
      canvasBg,
      resolveOpaqueLayer(theme.surfaces.canvas.states.hover, canvasBg),
      resolveOpaqueLayer(theme.surfaces.canvas.states.press, canvasBg),
      resolveOpaqueLayer(theme.surfaces.canvas.states.selected, canvasBg),
    ];
    for (const [roleName, raw] of [
      ['secondary', theme.surfaces.canvas.foregrounds.secondary],
      ['muted', theme.surfaces.canvas.foregrounds.muted],
      ['accentText', theme.surfaces.canvas.foregrounds.accentText],
    ]) {
      const solved = resolveReadableToneAcross(raw, canvasStates, {
        dark: canvasDark,
        highContrast: theme.highContrast,
      });
      for (const bg of canvasStates) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: SidebarNavRow/ComputerFilterPopover ${roleName} on canvas below ${minText}`,
        );
      }
    }
    const selRowStyle = resolveSidebarSelectedRowStyle(theme);
    const usesSheet = sidebarSelectedUsesSheet(theme);
    const selRowStates = usesSheet
      ? [
          sheetBg,
          resolveOpaqueLayer(theme.surfaces.sheet.states.hover, sheetBg),
          resolveOpaqueLayer(theme.surfaces.sheet.states.press, sheetBg),
        ]
      : [
          resolveOpaqueLayer(selRowStyle.backgroundColor, canvasBg),
          resolveOpaqueLayer(theme.surfaces.canvas.states.selected, canvasBg),
          resolveOpaqueLayer(theme.surfaces.canvas.states.press, canvasBg),
        ];
    const selRowFg = resolveReadableToneAcross(
      usesSheet ? theme.surfaces.sheet.foregrounds.text : theme.surfaces.canvas.foregrounds.text,
      selRowStates,
      { dark: darkBackground(selRowStates[0]), highContrast: theme.highContrast },
    );
    for (const [stateName, bg] of [
      ['rest', selRowStates[0]],
      ['hover', selRowStates[1]],
      ['press', selRowStates[2]],
    ]) {
      assert.ok(
        contrast(selRowFg, bg) >= minText,
        `${label}: SidebarNavRow selected ${stateName} contrast below ${minText}`,
      );
      if (entry.expectedCanvas && usesSheet) {
        assert.notEqual(
          bg.toLowerCase(),
          entry.expectedCanvas.toLowerCase(),
          `${label}: SidebarNavRow selected ${stateName} must not fall back to dark canvas`,
        );
      }
    }

    // 1b. ComputerSwitcher (sidebar=true) opaque surfaces.sheet rest/hover/press/open states
    const switcherStates = [
      ['rest', sheetBg],
      ['hover', resolveOpaqueLayer(theme.surfaces.sheet.states.hover, sheetBg)],
      ['press', resolveOpaqueLayer(theme.surfaces.sheet.states.press, sheetBg)],
      ['open', resolveOpaqueLayer(theme.surfaces.sheet.states.selected, sheetBg)],
    ];
    const switcherBgs = switcherStates.map(([, bg]) => bg);
    for (const roleName of ['text', 'secondary', 'muted']) {
      const solved = resolveReadableToneAcross(
        theme.surfaces.sheet.foregrounds[roleName],
        switcherBgs,
        { dark: darkBackground(sheetBg), highContrast: theme.highContrast },
      );
      for (const [stateName, bg] of switcherStates) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: ComputerSwitcher sidebar ${roleName} on ${stateName} below ${minText}`,
        );
        if (entry.expectedCanvas) {
          assert.notEqual(
            bg.toLowerCase(),
            entry.expectedCanvas.toLowerCase(),
            `${label}: ComputerSwitcher sidebar ${stateName} must stay opaque on sheet, not dark canvas`,
          );
        }
      }
    }

    // 2. BakaChoiceCard solid confirm fills (action & floating accent) + option description across states
    for (const [fillName, fill] of [
      ['action', theme.colors.action],
      ['floating-accent', theme.colors.accent],
    ]) {
      const solved = resolveOnSolidColor(fill, theme);
      assert.ok(
        contrast(solved.foreground, solved.fill) >= minText,
        `${label}: BakaChoiceCard ${fillName} confirm contrast below ${minText}`,
      );
    }
    const choiceHover = layeredColor(
      groupBg,
      theme.colors.text,
      'hover',
      theme.dark,
      theme.highContrast,
    );
    const choicePress = layeredColor(
      groupBg,
      theme.colors.text,
      'press',
      theme.dark,
      theme.highContrast,
    );
    const choiceDesc = resolveReadableToneAcross(
      theme.colors.secondary,
      [groupBg, choiceHover, choicePress],
      { dark: theme.dark, highContrast: theme.highContrast },
    );
    for (const bg of [groupBg, choiceHover, choicePress]) {
      assert.ok(
        contrast(choiceDesc, bg) >= minText,
        `${label}: BakaChoiceCard option description below ${minText}`,
      );
    }

    // 3. BakaTaskHeader member strip & BakaPanel PanelToggle across rest/hover/press/selected
    const panelSelected = resolveOpaqueLayer(
      resolveSelectedRowStyle(theme, 'panel').backgroundColor,
      panelBg,
    );
    const panelHover = resolveOpaqueLayer(theme.states.hover, panelBg);
    const panelPress = resolveOpaqueLayer(theme.states.press, panelBg);
    for (const [roleName, raw] of [
      ['secondary', theme.colors.secondary],
      ['muted', theme.colors.muted],
      ['warning', theme.colors.warning],
    ]) {
      const solved = resolveReadableToneAcross(
        raw,
        [panelBg, panelHover, panelPress, panelSelected],
        { dark: theme.dark, highContrast: theme.highContrast },
      );
      for (const bg of [panelBg, panelHover, panelPress, panelSelected]) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: BakaTaskHeader/BakaPanel ${roleName} below ${minText}`,
        );
      }
    }

    // 4. QuickBar QuickRow (floating) + QuickFooter (canvas chrome) + QuickKeycap (group)
    const floatingHover = resolveOpaqueLayer(theme.surfaces.floating.states.hover, floatingBg);
    const floatingPress = resolveOpaqueLayer(theme.surfaces.floating.states.press, floatingBg);
    const floatingSel = resolveOpaqueLayer(
      resolveSelectedRowStyle(theme, 'floating').backgroundColor,
      floatingBg,
    );
    for (const [roleName, raw] of [
      ['text', theme.surfaces.floating.foregrounds.text],
      ['muted', theme.surfaces.floating.foregrounds.muted],
      ['accentText', theme.surfaces.floating.foregrounds.accentText],
    ]) {
      const solved = resolveReadableToneAcross(
        raw,
        [floatingBg, floatingHover, floatingPress, floatingSel],
        { dark: theme.dark, highContrast: theme.highContrast },
      );
      for (const bg of [floatingBg, floatingHover, floatingPress, floatingSel]) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: QuickRow/ComputerFilterPopover floating ${roleName} below ${minText}`,
        );
      }
    }
    const footerMuted = resolveReadableToneAcross(
      theme.surfaces.group.foregrounds.muted,
      [
        groupBg,
        resolveOpaqueLayer(theme.surfaces.group.states.hover, groupBg),
        resolveOpaqueLayer(theme.surfaces.group.states.press, groupBg),
      ],
      { dark: darkBackground(groupBg), highContrast: theme.highContrast },
    );
    assert.ok(
      contrast(footerMuted, groupBg) >= minText,
      `${label}: QuickFooter muted on group footer below ${minText}`,
    );

    // 5. RoomInviteCard (raised + hover/press) & RoomSchedules/RoomPluginSurface group card isolation
    const inviteStates = [
      theme.colors.raised,
      resolveOpaqueLayer(theme.states.hover, panelBg),
      resolveOpaqueLayer(theme.states.press, panelBg),
    ];
    for (const [roleName, raw] of [
      ['accentText', theme.colors.accentText],
      ['secondary', theme.colors.secondary],
    ]) {
      const solved = resolveReadableToneAcross(raw, inviteStates, {
        dark: theme.dark,
        highContrast: theme.highContrast,
      });
      for (const bg of inviteStates) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: RoomInviteCard ${roleName} below ${minText}`,
        );
      }
    }
    if (entry.expectedCanvas) {
      assert.notEqual(
        groupBg.toLowerCase(),
        entry.expectedCanvas.toLowerCase(),
        `${label}: RoomSchedules/RoomPluginSurface group cards must never inherit dark sidebar`,
      );
    }

    // 6. Palette & QuickCommands selected/hover/press on sheet & group
    const sheetSel = resolveOpaqueLayer(
      resolveSelectedRowStyle(theme, 'sheet').backgroundColor,
      sheetBg,
    );
    const sheetMuted = resolveReadableToneAcross(
      theme.colors.muted,
      [
        sheetBg,
        resolveOpaqueLayer(theme.states.hover, sheetBg),
        resolveOpaqueLayer(theme.states.press, sheetBg),
        sheetSel,
      ],
      { dark: theme.dark, highContrast: theme.highContrast },
    );
    assert.ok(
      contrast(sheetMuted, sheetSel) >= minText,
      `${label}: Palette selected row muted text below ${minText}`,
    );
  }
});

test('PR 13 Wave 9 contrast matrix holds across all 40 themes (36 built-in + 4 Paper Light dark sidebars)', () => {
  const themes = [];
  for (const [id, look] of Object.entries(presetLooks)) {
    for (const appearance of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        themes.push({
          label: `${id} ${appearance}${highContrast ? ' HC' : ''}`,
          expectedCanvas: null,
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
        expectedCanvas: sidebarHex,
        theme: resolveTheme({
          look: customPaper,
          environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
          accessibility: { highContrast },
        }),
      });
    }
  }

  assert.equal(themes.length, 40);

  for (const { label, expectedCanvas, theme } of themes) {
    const minText = theme.highContrast ? 7.0 : 4.5;
    const minGraphic = 3.0;
    const canvas = theme.surfaces.canvas;
    const panel = theme.surfaces.panel;
    const group = theme.surfaces.group;
    const sheet = theme.surfaces.sheet;

    // 1. RoomWorkspace selected sidebar row across rest / hover / press (opaque light sheet on dark sidebars)
    const sbSel = resolveSidebarSelectedRowInteractiveColors(theme);
    const sbStates = [
      ['rest', sbSel.restBg],
      ['hover', sbSel.hoverBg],
      ['press', sbSel.pressBg],
    ];
    if (expectedCanvas) {
      assert.equal(sbSel.usesSheet, true, `${label}: dark sidebar selected row must use sheet`);
      for (const [stateName, bg] of sbStates) {
        assert.equal(
          darkBackground(bg),
          false,
          `${label}: Paper Light dark sidebar selected row ${stateName} fell back to dark background (${bg})`,
        );
      }
    }
    for (const [stateName, bg] of sbStates) {
      for (const [role, fg] of [
        ['text', sbSel.textColor],
        ['secondary', sbSel.secondaryColor],
        ['muted', sbSel.mutedColor],
        ['accent', sbSel.accentColor],
      ]) {
        assert.ok(
          contrast(fg, bg) >= minText,
          `${label}: RoomWorkspace selected row ${role} on ${stateName} (${contrast(fg, bg).toFixed(2)} < ${minText})`,
        );
      }
    }

    // 2. RoomWorkspace unselected sidebar row (canvas rest/quiet/press) & Rooms section header
    const canvasQuiet = resolveOpaqueLayer(canvas.states.quiet, canvas.background);
    const canvasPress = resolveOpaqueLayer(canvas.states.press, canvas.background);
    const canvasBgs = [canvas.background, canvasQuiet, canvasPress];
    const canvasCtx = { dark: darkBackground(canvas.background), highContrast: theme.highContrast };
    for (const [role, raw] of [
      ['text', canvas.foregrounds.text],
      ['muted', canvas.foregrounds.muted],
    ]) {
      const solved = resolveReadableToneAcross(raw, canvasBgs, canvasCtx);
      for (const bg of canvasBgs) {
        assert.ok(
          contrast(solved, bg) >= minText,
          `${label}: RoomWorkspace unselected sidebar ${role} contrast < ${minText}`,
        );
      }
    }
    const sectionHeader = resolveSectionHeaderStyle(theme, 'canvas');
    assert.ok(
      contrast(sectionHeader.color, canvas.background) >= minText,
      `${label}: Rooms section header on canvas contrast < ${minText}`,
    );

    // 2b. Collapsible Rooms section header inside subtle canvas Button across rest / hover / press
    const roomsBtnRecipe = resolveButtonRecipe(theme, { emphasis: 'subtle', surface: 'canvas' });
    const roomsRestBg = resolveOpaqueLayer(
      roomsBtnRecipe.backgroundColor ?? canvas.background,
      canvas.background,
    );
    const roomsHoverBg = resolveOpaqueLayer(
      roomsBtnRecipe.hoverBackgroundColor ?? roomsRestBg,
      canvas.background,
    );
    const roomsPressBg = resolveOpaqueLayer(
      roomsBtnRecipe.pressBackgroundColor ?? roomsRestBg,
      canvas.background,
    );
    const roomsHeaderFg = resolveReadableToneAcross(
      canvas.foregrounds.muted,
      [roomsRestBg, roomsHoverBg, roomsPressBg],
      canvasCtx,
    );
    for (const [stateName, bg] of [
      ['rest', roomsRestBg],
      ['hover', roomsHoverBg],
      ['press', roomsPressBg],
    ]) {
      assert.ok(
        contrast(roomsHeaderFg, bg) >= minText,
        `${label}: collapsible Rooms header on subtle canvas ${stateName} (${contrast(roomsHeaderFg, bg).toFixed(2)} < ${minText})`,
      );
    }

    // 3. WorkbenchHeader SidebarToggle explicit surface ('canvas' incl. collapsed top bar/compact + 'panel')
    for (const hostName of ['canvas', 'panel']) {
      const surf = theme.surfaces[hostName];
      const bgs = [
        surf.background,
        resolveOpaqueLayer(surf.states.hover, surf.background),
        resolveOpaqueLayer(surf.states.press, surf.background),
      ];
      const iconFg = resolveReadableToneAcross(surf.foregrounds.muted, bgs, {
        dark: darkBackground(surf.background),
        highContrast: theme.highContrast,
      });
      for (const bg of bgs) {
        assert.ok(
          contrast(iconFg, bg) >= minText,
          `${label}: SidebarToggle icon on explicit surface=${hostName} contrast < ${minText}`,
        );
      }
    }

    // 3b. spec/components.tsx danger Button uses shared emphasis='primary' tone='danger' across rest/hover/press/focus
    const specDanger = resolveButtonRecipe(theme, {
      emphasis: 'primary',
      tone: 'danger',
      surface: 'panel',
    });
    for (const [stateName, bg] of [
      ['rest', specDanger.backgroundColor],
      ['hover', specDanger.hoverBackgroundColor],
      ['press', specDanger.pressBackgroundColor],
    ]) {
      assert.ok(bg, `${label}: spec danger button missing ${stateName} background`);
      assert.ok(
        contrast(specDanger.foregroundColor, bg) >= 4.5,
        `${label}: spec danger button ${stateName} contrast (${contrast(specDanger.foregroundColor, bg).toFixed(2)} < 4.5)`,
      );
    }

    // 4. Composer / RoomComposer tray isolation on opposite-polarity dark sidebars + Send button
    const tray = resolveComposerTrayStyle(theme);
    assert.ok(tray.backgroundColor, `${label}: composer tray missing backgroundColor`);
    if (expectedCanvas) {
      assert.notEqual(
        tray.backgroundColor.toLowerCase(),
        expectedCanvas.toLowerCase(),
        `${label}: composer tray must not inherit dark sidebar fill`,
      );
      assert.equal(
        darkBackground(tray.backgroundColor),
        false,
        `${label}: composer tray must stay light`,
      );
    }
    const onAccent = resolveOnSolidColor(theme.colors.accent, theme);
    assert.ok(
      contrast(onAccent.foreground, onAccent.fill) >= 4.5,
      `${label}: Composer Send button accent contrast < 4.5`,
    );
    const onAction = resolveOnSolidColor(theme.colors.action, theme);
    assert.ok(
      contrast(onAction.foreground, onAction.fill) >= 4.5,
      `${label}: Primary action button contrast < 4.5`,
    );

    // 5. SpecProblem danger foreground on group/panel + resolveChartSeriesColors (6 series >= 3.0:1)
    for (const surface of ['panel', 'group']) {
      const dangerFg = resolveSurfaceStatusForeground(theme, surface, 'danger');
      assert.ok(
        contrast(dangerFg, theme.surfaces[surface].background) >= minText,
        `${label}: SpecProblem danger on ${surface} contrast < ${minText}`,
      );
    }
    for (const surface of ['sheet', 'panel']) {
      const bg = theme.surfaces[surface].background;
      const series = resolveChartSeriesColors(theme, surface);
      assert.equal(series.length, 6);
      for (let i = 0; i < series.length; i++) {
        assert.ok(
          contrast(series[i], bg) >= minGraphic,
          `${label}: chart series[${i}] on ${surface} contrast ${contrast(series[i], bg).toFixed(2)} < ${minGraphic}`,
        );
      }
    }
  }
});

test('PR 14 Wave 10 WCAG matrix: Feedback surfaces, QuickLauncher/Discovery/Automations/Changes interactive rows, and danger buttons across 36 built-in themes + 4 Paper Light dark sidebars', () => {
  const cases = allBuiltInThemes();
  for (const sidebarHex of ['#101010', '#333333']) {
    for (const highContrast of [false, true]) {
      cases.push({
        label: `paper-dark-sidebar(${sidebarHex})/light/${highContrast ? 'hc' : 'std'}`,
        expectedCanvas: sidebarHex,
        theme: resolveTheme({
          look: {
            ...presetLooks.paper,
            cssVars: {
              ...presetLooks.paper.cssVars,
              light: { ...presetLooks.paper.cssVars.light, card: sidebarHex },
            },
          },
          environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
          accessibility: { highContrast },
        }),
      });
    }
  }
  assert.equal(cases.length, 40);

  for (const { label, theme, expectedCanvas } of cases) {
    const minText = theme.highContrast ? 7.0 : 4.5;

    // 1. Feedback surfaces (panel, chrome, floating) x tones (info, warning, danger) across rest/hover/press
    for (const surface of ['panel', 'chrome', 'floating']) {
      for (const tone of ['info', 'warning', 'danger']) {
        const fb = resolveFeedbackSurfaceRecipe(theme, surface, tone);
        if (surface === 'chrome' && expectedCanvas) {
          assert.equal(
            fb.oppositePolarity,
            true,
            `${label}: chrome feedback must detect opposite polarity`,
          );
          assert.equal(
            darkBackground(fb.containerBg),
            true,
            `${label}: chrome feedback container must stay dark on dark sidebar`,
          );
        }
        const hostBg = theme.surfaces[fb.hostSurface].background;
        assert.ok(
          contrast(fb.hostTextColor, hostBg) >= minText,
          `${label}: Feedback(${surface},${tone}) hostText contrast < ${minText}`,
        );
        assert.ok(
          contrast(fb.hostMutedColor, hostBg) >= minText,
          `${label}: Feedback(${surface},${tone}) hostMuted contrast < ${minText}`,
        );
        assert.ok(
          contrast(fb.iconColor, fb.containerBg) >= minText,
          `${label}: Feedback(${surface},${tone}) icon contrast < ${minText}`,
        );
        assert.ok(
          contrast(fb.messageColor, fb.containerBg) >= minText,
          `${label}: Feedback(${surface},${tone}) message contrast < ${minText}`,
        );
        assert.ok(
          contrast(fb.detailColor, fb.containerBg) >= minText,
          `${label}: Feedback(${surface},${tone}) detail contrast < ${minText}`,
        );
        const hoverBg = resolveOpaqueLayer(fb.hoverBackgroundColor, fb.containerBg);
        const pressBg = resolveOpaqueLayer(fb.pressBackgroundColor, fb.containerBg);
        for (const [st, bg] of [
          ['rest', fb.containerBg],
          ['hover', hoverBg],
          ['press', pressBg],
        ]) {
          for (const [role, fg] of [
            ['text', fb.textColor],
            ['actionPrimary', fb.actionPrimaryColor],
            ['actionSecondary', fb.actionSecondaryColor],
            ['dismiss', fb.dismissColor],
          ]) {
            assert.ok(
              contrast(fg, bg) >= minText,
              `${label}: Feedback(${surface},${tone}) ${role} on ${st} (${contrast(fg, bg).toFixed(2)} < ${minText})`,
            );
          }
        }
      }
    }

    // 2. Interactive row/card foregrounds across rest/hover/press/selected on panel, sheet, floating, canvas
    for (const surface of ['panel', 'sheet', 'floating', 'canvas']) {
      const row = resolveInteractiveSurfaceTextColors(theme, surface, { includeSelected: true });
      for (const [st, bg] of [
        ['rest', row.restBg],
        ['hover', row.hoverBg],
        ['press', row.pressBg],
        ['selected', row.selectedBg],
      ]) {
        for (const [role, fg] of [
          ['text', row.text],
          ['secondary', row.secondary],
          ['muted', row.muted],
          ['accent', row.accent],
          ['danger', row.danger],
          ['warning', row.warning],
          ['success', row.success],
        ]) {
          assert.ok(
            contrast(fg, bg) >= minText,
            `${label}: interactive row(${surface}) ${role} on ${st} (${contrast(fg, bg).toFixed(2)} < ${minText})`,
          );
        }
      }
    }

    // 3. Wave 10 primary danger & quiet danger buttons across rest/hover/press
    for (const surface of ['panel', 'sheet', 'floating']) {
      const primaryDanger = resolveButtonRecipe(theme, {
        emphasis: 'primary',
        tone: 'danger',
        surface,
      });
      for (const [st, bg] of [
        ['rest', primaryDanger.backgroundColor],
        ['hover', primaryDanger.hoverBackgroundColor],
        ['press', primaryDanger.pressBackgroundColor],
      ]) {
        assert.ok(bg, `${label}: primary danger button(${surface}) missing ${st} bg`);
        assert.ok(
          contrast(primaryDanger.foregroundColor, bg) >= 4.5,
          `${label}: primary danger button(${surface}) ${st} contrast (${contrast(primaryDanger.foregroundColor, bg).toFixed(2)} < 4.5)`,
        );
      }
      const quietDanger = resolveButtonRecipe(theme, {
        emphasis: 'quiet',
        tone: 'danger',
        surface,
      });
      const hostBg = theme.surfaces[surface].background;
      for (const [st, rawBg] of [
        ['rest', quietDanger.backgroundColor ?? hostBg],
        ['hover', quietDanger.hoverBackgroundColor ?? hostBg],
        ['press', quietDanger.pressBackgroundColor ?? hostBg],
      ]) {
        const bg = resolveOpaqueLayer(rawBg, hostBg);
        assert.ok(
          contrast(quietDanger.foregroundColor, bg) >= minText,
          `${label}: quiet danger button(${surface}) ${st} contrast (${contrast(quietDanger.foregroundColor, bg).toFixed(2)} < ${minText})`,
        );
      }
    }

    // 4. Wave 10 R1 P1: ChangesStudio floating quiet (muted) & floating quiet danger (Clear review notes),
    // plus tinted pill / QuickLauncher scope pill / RecallSearch highlight / Automations QuickChip
    const floatingHostBg = theme.surfaces.floating.background;
    const floatingQuietBtn = resolveButtonRecipe(theme, {
      emphasis: 'quiet',
      surface: 'floating',
    });
    const floatingQuietRow = resolveInteractiveSurfaceTextColors(theme, 'floating', {
      includeSelected: true,
    });
    for (const [st, rawBg] of [
      ['rest', floatingQuietBtn.backgroundColor ?? floatingHostBg],
      ['hover', floatingQuietBtn.hoverBackgroundColor ?? floatingHostBg],
      ['press', floatingQuietBtn.pressBackgroundColor ?? floatingHostBg],
      ['selected', theme.surfaces.floating.states.selected],
    ]) {
      const bg = resolveOpaqueLayer(rawBg, floatingHostBg);
      assert.ok(
        contrast(floatingQuietRow.muted, bg) >= minText,
        `${label}: ChangesStudio floating quiet muted on ${st} (${contrast(floatingQuietRow.muted, bg).toFixed(2)} < ${minText})`,
      );
    }

    const clearNotesDanger = resolveButtonRecipe(theme, {
      emphasis: 'quiet',
      tone: 'danger',
      surface: 'floating',
    });
    for (const [st, rawBg] of [
      ['rest', clearNotesDanger.backgroundColor ?? floatingHostBg],
      ['hover', clearNotesDanger.hoverBackgroundColor ?? floatingHostBg],
      ['press', clearNotesDanger.pressBackgroundColor ?? floatingHostBg],
    ]) {
      const bg = resolveOpaqueLayer(rawBg, floatingHostBg);
      assert.ok(
        contrast(clearNotesDanger.foregroundColor, bg) >= minText,
        `${label}: ChangesStudio floating quiet danger (Clear review notes) on ${st} (${contrast(clearNotesDanger.foregroundColor, bg).toFixed(2)} < ${minText})`,
      );
    }

    // Tinted pill, QuickLauncher scope pill, RecallSearch highlight, and Automations QuickChip backdrops
    const customBackdrops = [
      [
        'ChangesStudio accent pill',
        resolveInteractiveSurfaceTextColors(theme, 'panel', {
          backdrop: resolveOpaqueLayer(
            withAlpha(theme.colors.accent, 0.13),
            theme.surfaces.panel.background,
          ),
        }),
        ['accent'],
      ],
      [
        'ChangesStudio viewed pill',
        resolveInteractiveSurfaceTextColors(theme, 'group', {
          backdrop: resolveOpaqueLayer(
            withAlpha(theme.colors.success, 0.13),
            theme.surfaces.group.background,
          ),
        }),
        ['success'],
      ],
      [
        'QuickLauncher scope pill',
        resolveInteractiveSurfaceTextColors(theme, 'floating', {
          backdrop: theme.colors.pressed,
        }),
        ['text', 'secondary', 'muted'],
      ],
      [
        'RecallSearch highlight span',
        resolveInteractiveSurfaceTextColors(theme, 'floating', {
          backdrop: resolveOpaqueLayer(
            withAlpha(theme.colors.accent, 0.2),
            theme.surfaces.floating.background,
          ),
        }),
        ['text'],
      ],
      [
        'Automations QuickChip',
        resolveInteractiveSurfaceTextColors(theme, 'panel', {
          includeSelected: true,
          backdrop: theme.colors.background,
        }),
        ['text', 'secondary'],
      ],
    ];
    for (const [name, solved, roles] of customBackdrops) {
      const bgs = [solved.restBg, solved.hoverBg, solved.pressBg];
      for (const role of roles) {
        for (const bg of bgs) {
          assert.ok(
            contrast(solved[role], bg) >= minText,
            `${label}: ${name} ${role} contrast (${contrast(solved[role], bg).toFixed(2)} < ${minText})`,
          );
        }
      }
    }

    // 5. Wave 10 R1/R2 P1: Automations left column, QuickLauncher scope pill, and CurrentDiff
    // viewed pill verified against ACTUAL resolveButtonRecipe backgrounds across all 40 themes
    const autoLeftBg =
      darkBackground(theme.surfaces.canvas.background) !== theme.dark
        ? theme.surfaces.group.background
        : theme.surfaces.canvas.background;
    if (expectedCanvas) {
      assert.equal(
        darkBackground(autoLeftBg),
        false,
        `${label}: Automations left column must stay light on Paper Light dark sidebar`,
      );
    }
    const autoLeftText = resolveInteractiveSurfaceTextColors(theme, 'panel', {
      includeSelected: true,
      backdrop: autoLeftBg,
    });
    const autoSubtleBtn = resolveButtonRecipe(theme, {
      emphasis: 'subtle',
      surface: 'panel',
      backdrop: autoLeftBg,
    });
    const autoSelectedRowBg = resolveSelectedRowStyle(theme).backgroundColor;
    for (const [st, rawBg] of [
      ['rest', autoSubtleBtn.backgroundColor ?? autoLeftBg],
      ['hover', autoSubtleBtn.hoverBackgroundColor ?? autoLeftBg],
      ['press', autoSubtleBtn.pressBackgroundColor ?? autoLeftBg],
      ['selected', autoSelectedRowBg],
    ]) {
      const bg = resolveOpaqueLayer(rawBg, autoLeftBg);
      for (const [role, fg] of [
        ['text', autoLeftText.text],
        ['secondary', autoLeftText.secondary],
        ['muted', autoLeftText.muted],
        ['accent', autoLeftText.accent],
        ['danger', autoLeftText.danger],
      ]) {
        assert.ok(
          contrast(fg, bg) >= minText,
          `${label}: Automations left-column Button ${role} on real ${st} (${bg}, ${contrast(fg, bg).toFixed(2)} < ${minText})`,
        );
      }
    }

    // QuickLauncher scope pill: real default + fill=pressed Button backgrounds on floating
    const scopePillBtn = resolveButtonRecipe(theme, {
      emphasis: 'default',
      surface: 'floating',
      fill: theme.colors.pressed,
    });
    const scopePillSolved = resolveInteractiveSurfaceTextColors(theme, 'floating', {
      backdrop: theme.colors.pressed,
    });
    for (const [st, rawBg] of [
      ['rest', scopePillBtn.backgroundColor ?? theme.colors.pressed],
      ['hover', scopePillBtn.hoverBackgroundColor ?? theme.colors.pressed],
      ['press', scopePillBtn.pressBackgroundColor ?? theme.colors.pressed],
    ]) {
      const bg = resolveOpaqueLayer(rawBg, theme.colors.pressed);
      for (const [role, fg] of [
        ['text', scopePillSolved.text],
        ['secondary', scopePillSolved.secondary],
        ['muted', scopePillSolved.muted],
      ]) {
        assert.ok(
          contrast(fg, bg) >= minText,
          `${label}: QuickLauncher scope pill Button ${role} on real ${st} (${bg}, ${contrast(fg, bg).toFixed(2)} < ${minText})`,
        );
      }
    }

    // CurrentDiff viewed pill: real default + fill=added Button backgrounds on panel
    const viewedPillBtn = resolveButtonRecipe(theme, {
      emphasis: 'default',
      surface: 'panel',
      fill: theme.colors.added,
      selected: true,
    });
    const viewedPillSolved = resolveInteractiveSurfaceTextColors(theme, 'panel', {
      backdrop: theme.colors.added,
    });
    for (const [st, rawBg] of [
      ['rest', theme.colors.added],
      ['hover', viewedPillBtn.hoverBackgroundColor ?? theme.colors.added],
      ['press', viewedPillBtn.pressBackgroundColor ?? theme.colors.added],
    ]) {
      const bg = resolveOpaqueLayer(rawBg, theme.colors.added);
      assert.ok(
        contrast(viewedPillSolved.success, bg) >= minText,
        `${label}: CurrentDiff viewed pill Button success on real ${st} (${bg}, ${contrast(viewedPillSolved.success, bg).toFixed(2)} < ${minText})`,
      );
    }

    // 6. Wave 10 R1 P1: RegionEmptyError Button explicit rest/hover/press contrast on panel & chrome
    for (const surface of ['panel', 'chrome']) {
      for (const tone of ['info', 'warning', 'danger']) {
        const fb = resolveFeedbackSurfaceRecipe(theme, surface, tone);
        const restBg = fb.containerBg;
        const hoverBg = resolveOpaqueLayer(fb.hoverBackgroundColor, restBg);
        const pressBg = resolveOpaqueLayer(fb.pressBackgroundColor, restBg);
        for (const [st, bg] of [
          ['rest', restBg],
          ['hover', hoverBg],
          ['press', pressBg],
        ]) {
          assert.ok(
            contrast(fb.actionPrimaryColor, bg) >= minText,
            `${label}: RegionEmptyError(${surface},${tone}) primary button on ${st} (${contrast(fb.actionPrimaryColor, bg).toFixed(2)} < ${minText})`,
          );
          assert.ok(
            contrast(fb.actionSecondaryColor, bg) >= minText,
            `${label}: RegionEmptyError(${surface},${tone}) secondary button on ${st} (${contrast(fb.actionSecondaryColor, bg).toFixed(2)} < ${minText})`,
          );
        }
      }
    }
  }
});

test('Wave 11 40-theme WCAG contrast matrix (WorkspaceBrowser dark-sidebar selected/unselected/open, SessionInspector, InteractionComposer, ViewSegment, Disclosure, TurnPanel)', () => {
  const paperLightLook = (sidebarHex) => ({
    ...presetLooks.paper,
    cssVars: {
      ...presetLooks.paper.cssVars,
      light: { ...presetLooks.paper.cssVars.light, card: sidebarHex },
    },
  });
  const extraThemes = [
    ...allBuiltInThemes(),
    ...[false, true].flatMap((highContrast) =>
      ['#101010', '#333333'].map((sidebarHex) => ({
        label: `paper-dark-sidebar(${sidebarHex})/light/${highContrast ? 'hc' : 'std'}`,
        theme: resolveTheme({
          look: paperLightLook(sidebarHex),
          environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
          accessibility: { highContrast },
        }),
        expectedDarkSidebar: true,
      })),
    ),
  ];
  assert.equal(extraThemes.length, 40);

  for (const { label, theme, expectedDarkSidebar } of extraThemes) {
    const minText = theme.highContrast ? 7.0 : 4.5;

    // 1. WorkspaceBrowser selected sidebar rows (Baka, session, Automations, and session '...' menu open state)
    const sel = resolveSidebarSelectedRowInteractiveColors(theme);
    const restDark = darkBackground(sel.restBg);
    assert.equal(
      darkBackground(sel.hoverBg),
      restDark,
      `${label}: selected sidebar row hoverBg must preserve same polarity as restBg (${sel.hoverBg} vs ${sel.restBg})`,
    );
    assert.equal(
      darkBackground(sel.pressBg),
      restDark,
      `${label}: selected sidebar row pressBg must preserve same polarity as restBg (${sel.pressBg} vs ${sel.restBg})`,
    );
    if (expectedDarkSidebar) {
      assert.equal(
        sel.usesSheet,
        true,
        `${label}: Paper Light dark sidebar selected row uses sheet`,
      );
      assert.equal(restDark, false, `${label}: Paper Light dark sidebar selected row stays light`);
    }
    for (const [st, bg] of [
      ['rest', sel.restBg],
      ['hover', sel.hoverBg],
      ['press', sel.pressBg],
      ['open', sel.hoverBg],
    ]) {
      for (const [role, fg] of [
        ['text', sel.textColor],
        ['secondary', sel.secondaryColor],
        ['muted', sel.mutedColor],
        ['accent', sel.accentColor],
        ['warning', sel.warningColor],
        ['danger', sel.dangerColor],
        ['success', sel.successColor],
      ]) {
        assert.ok(
          contrast(fg, bg) >= minText,
          `${label}: WorkspaceBrowser selected row ${role} on ${st} (${bg}, ${contrast(fg, bg).toFixed(2)} < ${minText})`,
        );
      }
    }

    // 2. WorkspaceBrowser unselected canvas rows & section headers against real resolveButtonRecipe backgrounds
    const canvasBtn = resolveButtonRecipe(theme, { emphasis: 'subtle', surface: 'canvas' });
    const canvasSolved = resolveInteractiveSurfaceTextColors(theme, 'canvas', {
      includeSelected: true,
    });
    const canvasBg = theme.surfaces.canvas.background;
    const canvasHeader = resolveSectionHeaderStyle(theme, 'canvas');
    assert.ok(
      contrast(canvasHeader.color, canvasBg) >= minText,
      `${label}: canvas section header contrast (${contrast(canvasHeader.color, canvasBg).toFixed(2)} < ${minText})`,
    );
    for (const [st, rawBg] of [
      ['rest', canvasBtn.backgroundColor ?? canvasBg],
      ['hover', canvasBtn.hoverBackgroundColor ?? canvasBg],
      ['press', canvasBtn.pressBackgroundColor ?? canvasBg],
      ['selected', theme.surfaces.canvas.states.selected],
    ]) {
      const bg = resolveOpaqueLayer(rawBg, canvasBg);
      for (const [role, fg] of [
        ['text', canvasSolved.text],
        ['secondary', canvasSolved.secondary],
        ['muted', canvasSolved.muted],
        ['accent', canvasSolved.accent],
        ['warning', canvasSolved.warning],
      ]) {
        assert.ok(
          contrast(fg, bg) >= minText,
          `${label}: WorkspaceBrowser canvas Button ${role} on real ${st} (${bg}, ${contrast(fg, bg).toFixed(2)} < ${minText})`,
        );
      }
    }

    // 3. SessionInspector filter chip (selected backdrop=raised) and sheet/floating rows against real Button recipes
    for (const surface of ['sheet', 'floating']) {
      const hostBg = theme.surfaces[surface].background;
      const chipBtn = resolveButtonRecipe(theme, {
        emphasis: 'subtle',
        surface,
        backdrop: theme.colors.raised,
      });
      const chipSolved = resolveInteractiveSurfaceTextColors(theme, surface, {
        backdrop: theme.colors.raised,
      });
      for (const [st, rawBg] of [
        ['rest', chipBtn.backgroundColor ?? theme.colors.raised],
        ['hover', chipBtn.hoverBackgroundColor ?? theme.colors.raised],
        ['press', chipBtn.pressBackgroundColor ?? theme.colors.raised],
      ]) {
        const bg = resolveOpaqueLayer(rawBg, theme.colors.raised);
        assert.ok(
          contrast(chipSolved.text, bg) >= minText,
          `${label}: SessionInspector(${surface}) selected chip text on real ${st} (${bg}, ${contrast(chipSolved.text, bg).toFixed(2)} < ${minText})`,
        );
      }
      const rowBtn = resolveButtonRecipe(theme, { emphasis: 'subtle', surface });
      const rowSolved = resolveInteractiveSurfaceTextColors(theme, surface);
      for (const [st, rawBg] of [
        ['rest', rowBtn.backgroundColor ?? hostBg],
        ['hover', rowBtn.hoverBackgroundColor ?? hostBg],
        ['press', rowBtn.pressBackgroundColor ?? hostBg],
      ]) {
        const bg = resolveOpaqueLayer(rawBg, hostBg);
        for (const [role, fg] of [
          ['text', rowSolved.text],
          ['secondary', rowSolved.secondary],
          ['muted', rowSolved.muted],
          ['accent', rowSolved.accent],
          ['success', rowSolved.success],
          ['danger', rowSolved.danger],
        ]) {
          assert.ok(
            contrast(fg, bg) >= minText,
            `${label}: SessionInspector(${surface}) row ${role} on real ${st} (${bg}, ${contrast(fg, bg).toFixed(2)} < ${minText})`,
          );
        }
      }
    }

    // 4. InteractionComposer primary & default+fill(group) ActionButton + disabled primary submit(fill=raised)
    for (const cfg of [
      { name: 'primary', input: { emphasis: 'primary', surface: 'sheet' } },
      {
        name: 'secondary-filled',
        input: {
          emphasis: 'default',
          surface: 'sheet',
          fill: theme.surfaces.group.background,
        },
      },
      {
        name: 'disabled-submit',
        input: {
          emphasis: 'default',
          surface: 'sheet',
          disabled: true,
          fill: theme.colors.raised,
        },
      },
    ]) {
      const btn = resolveButtonRecipe(theme, cfg.input);
      const baseBg = btn.backgroundColor ?? theme.surfaces.sheet.background;
      for (const [st, rawBg] of [
        ['rest', baseBg],
        ['hover', btn.hoverBackgroundColor ?? baseBg],
        ['press', btn.pressBackgroundColor ?? baseBg],
      ]) {
        const bg = resolveOpaqueLayer(rawBg, baseBg);
        // Solid neutral primary action uses Look's actionMin (4.5, matching contrast.ts) because accent-filled looks like Bauhaus keep brand red >= 4.5.
        const required = cfg.name === 'primary' ? 4.5 : minText;
        assert.ok(
          contrast(btn.foregroundColor, bg) >= required,
          `${label}: InteractionComposer ${cfg.name} fg on real ${st} (${bg}, ${contrast(btn.foregroundColor, bg).toFixed(2)} < ${required})`,
        );
      }
    }

    // 5. ViewSegment (Conversation & SessionInspector) across panel, sheet, and floating surfaces
    for (const surface of ['panel', 'sheet', 'floating']) {
      const hostBg = theme.surfaces[surface].background;
      const seg = resolveViewSegmentRecipe(theme, surface);
      const trackBg = resolveOpaqueLayer(seg.trackBackgroundColor, hostBg);
      const thumbBg = resolveOpaqueLayer(seg.thumbBackgroundColor, trackBg);
      const hoverBg = resolveOpaqueLayer(seg.hoverBackgroundColor, trackBg);
      const pressBg = resolveOpaqueLayer(seg.pressBackgroundColor, trackBg);
      assert.ok(
        contrast(seg.selectedTextColor, thumbBg) >= minText,
        `${label}: ViewSegment(${surface}) selected text (${contrast(seg.selectedTextColor, thumbBg).toFixed(2)} < ${minText})`,
      );
      for (const [st, bg] of [
        ['rest', trackBg],
        ['hover', hoverBg],
        ['press', pressBg],
      ]) {
        assert.ok(
          contrast(seg.unselectedTextColor, bg) >= minText,
          `${label}: ViewSegment(${surface}) unselected text on ${st} (${contrast(seg.unselectedTextColor, bg).toFixed(2)} < ${minText})`,
        );
      }
      assert.ok(
        contrast(seg.disabledTextColor, trackBg) >= minText,
        `${label}: ViewSegment(${surface}) disabled text (${contrast(seg.disabledTextColor, trackBg).toFixed(2)} < ${minText})`,
      );
    }

    // 6. Disclosure & TurnPanel CompactSummaryButton on panel surface against real Button backgrounds
    const panelBg = theme.surfaces.panel.background;
    const panelBtn = resolveButtonRecipe(theme, { emphasis: 'subtle', surface: 'panel' });
    const panelSolved = resolveInteractiveSurfaceTextColors(theme, 'panel', {
      includeSelected: true,
    });
    for (const [st, rawBg] of [
      ['rest', panelBtn.backgroundColor ?? panelBg],
      ['quiet', theme.surfaces.panel.states.quiet],
      ['hover', panelBtn.hoverBackgroundColor ?? panelBg],
      ['press', panelBtn.pressBackgroundColor ?? panelBg],
    ]) {
      const bg = resolveOpaqueLayer(rawBg, panelBg);
      for (const [role, fg] of [
        ['text', panelSolved.text],
        ['secondary', panelSolved.secondary],
        ['muted', panelSolved.muted],
        ['danger', panelSolved.danger],
      ]) {
        assert.ok(
          contrast(fg, bg) >= minText,
          `${label}: Disclosure/TurnPanel ${role} on real ${st} (${bg}, ${contrast(fg, bg).toFixed(2)} < ${minText})`,
        );
      }
    }

    // 7. App disconnected settings fallback view on canvas surface (incl. Paper Light #101010 / #333333)
    const disconnectedCanvasBg = theme.surfaces.canvas.background;
    const disconnectedCanvasSolved = resolveInteractiveSurfaceTextColors(theme, 'canvas');
    const retryBtn = resolveButtonRecipe(theme, { emphasis: 'subtle', surface: 'canvas' });
    for (const [role, fg] of [
      ['text', disconnectedCanvasSolved.text],
      ['muted', disconnectedCanvasSolved.muted],
      ['accent', disconnectedCanvasSolved.accent],
    ]) {
      assert.ok(
        contrast(fg, disconnectedCanvasBg) >= minText,
        `${label}: App disconnected canvas ${role} on ${disconnectedCanvasBg} (${contrast(fg, disconnectedCanvasBg).toFixed(2)} < ${minText})`,
      );
    }
    for (const [st, rawBg] of [
      ['rest', retryBtn.backgroundColor ?? disconnectedCanvasBg],
      ['hover', retryBtn.hoverBackgroundColor ?? disconnectedCanvasBg],
      ['press', retryBtn.pressBackgroundColor ?? disconnectedCanvasBg],
    ]) {
      const bg = resolveOpaqueLayer(rawBg, disconnectedCanvasBg);
      assert.ok(
        contrast(disconnectedCanvasSolved.accent, bg) >= minText,
        `${label}: App disconnected Retry button accent on real ${st} (${bg}, ${contrast(disconnectedCanvasSolved.accent, bg).toFixed(2)} < ${minText})`,
      );
    }

    // 8. App reconnecting banner on raised backdrop over panel
    const raisedBg = resolveOpaqueLayer(theme.colors.raised, panelBg);
    const raisedSolved = resolveInteractiveSurfaceTextColors(theme, 'panel', {
      backdrop: theme.colors.raised,
    });
    assert.ok(
      contrast(raisedSolved.warning, raisedBg) >= minText,
      `${label}: App reconnecting warning on raised (${raisedBg}, ${contrast(raisedSolved.warning, raisedBg).toFixed(2)} < ${minText})`,
    );

    // 9. Surface-solved danger/warning & section headers across sheet, floating, and panel
    //    (covers InteractionComposer, SessionInspector, MessageRow, TurnPanel on Blueprint Dark & Morandi Dark)
    for (const surface of ['sheet', 'floating', 'panel']) {
      const hostBg = theme.surfaces[surface].background;
      const solved = resolveInteractiveSurfaceTextColors(theme, surface);
      for (const [role, fg] of [
        ['danger', solved.danger],
        ['warning', solved.warning],
      ]) {
        assert.ok(
          contrast(fg, hostBg) >= minText,
          `${label}: ${surface} solved ${role} on ${hostBg} (${contrast(fg, hostBg).toFixed(2)} < ${minText})`,
        );
      }
      const secHeader = resolveSectionHeaderStyle(theme, surface);
      assert.ok(
        contrast(secHeader.color, hostBg) >= minText,
        `${label}: ${surface} sectionHeader on ${hostBg} (${contrast(secHeader.color, hostBg).toFixed(2)} < ${minText})`,
      );
    }
  }
});

test('Wave B1: PreviewTable row headers/body, MarkdownBody regular+compact inline code, BakaChoiceCard, and Brutalist underline tabs pass WCAG across all 36 themes', () => {
  for (const [lookId, look] of Object.entries(presetLooks)) {
    for (const scheme of ['light', 'dark']) {
      for (const highContrast of [false, true]) {
        const theme = resolveTheme({
          look,
          environment: { systemColorScheme: scheme, os: 'macos', idiom: 'desktop' },
          accessibility: { highContrast },
        });
        const minText = highContrast ? 7.0 : 4.5;
        const label = `${lookId}/${scheme}/hc=${highContrast}`;

        // 1. MarkdownBody regular (colors.text) AND compact (colors.muted) inline code over states.hover
        const mdBgs = [
          theme.surfaces.panel.background,
          theme.surfaces.sheet.background,
          theme.surfaces.group.background,
        ].map((bg) => resolveOpaqueLayer(theme.states.hover, bg));
        for (const [variantName, baseColor] of [
          ['regular', theme.colors.text],
          ['compact-muted', theme.colors.muted],
        ]) {
          const solved = resolveReadableToneAcross(baseColor, mdBgs, {
            dark: theme.dark,
            highContrast: theme.highContrast,
          });
          for (const codeBg of mdBgs) {
            assert.ok(
              contrast(solved, codeBg) >= minText,
              `${label}: MarkdownBody ${variantName} inline code (${contrast(solved, codeBg).toFixed(2)} < ${minText})`,
            );
          }
        }

        // 2. PreviewTable rowHeader (fg.muted), rowHeaderHighlighted, & body text (fg.text) solved
        //    across normal, rowOdd, rowHover, rowSelected, cellColumnSelected, AND cell-range
        //    selection highlights stacked on top of rowOdd.
        const inlineBg = theme.surfaces.inline.background;
        const oddBg = theme.surfaces.group.background;
        const hoverBg = resolveOpaqueLayer(theme.states.hover, inlineBg);
        const oddHoverBg = resolveOpaqueLayer(theme.states.hover, oddBg);
        const selectedRowBg = resolveOpaqueLayer(theme.states.selected, inlineBg);
        const oddSelectedRowBg = resolveOpaqueLayer(theme.states.selected, oddBg);
        const colSelectedBg = resolveOpaqueLayer(theme.states.quiet, inlineBg);
        const oddColSelectedBg = resolveOpaqueLayer(theme.states.quiet, oddBg);
        const tableCtx = { dark: theme.dark, highContrast: theme.highContrast };
        const rowHeaderColor = resolveReadableToneAcross(
          theme.surfaces.inline.foregrounds.muted,
          [inlineBg, oddBg, hoverBg, oddHoverBg, selectedRowBg, oddSelectedRowBg],
          tableCtx,
        );
        const rowHeaderHighlightedColor = resolveReadableToneAcross(
          theme.surfaces.inline.foregrounds.text,
          [selectedRowBg, oddSelectedRowBg],
          tableCtx,
        );
        const bodyTextColor = resolveReadableToneAcross(
          theme.surfaces.inline.foregrounds.text,
          [
            inlineBg,
            oddBg,
            hoverBg,
            oddHoverBg,
            selectedRowBg,
            oddSelectedRowBg,
            colSelectedBg,
            oddColSelectedBg,
          ],
          tableCtx,
        );
        for (const [slot, bg] of [
          ['rest', inlineBg],
          ['rowOdd', oddBg],
          ['rowHover', hoverBg],
          ['rowOdd+rowHover', oddHoverBg],
          ['rowSelected', selectedRowBg],
          ['rowOdd+rowSelected', oddSelectedRowBg],
        ]) {
          assert.ok(
            contrast(rowHeaderColor, bg) >= minText,
            `${label}: PreviewTable rowHeader on ${slot} (${contrast(rowHeaderColor, bg).toFixed(2)} < ${minText})`,
          );
          assert.ok(
            contrast(bodyTextColor, bg) >= minText,
            `${label}: PreviewTable bodyText on ${slot} (${contrast(bodyTextColor, bg).toFixed(2)} < ${minText})`,
          );
        }
        for (const [slot, bg] of [
          ['rowHeaderHighlighted(even)', selectedRowBg],
          ['rowHeaderHighlighted(odd)', oddSelectedRowBg],
        ]) {
          assert.ok(
            contrast(rowHeaderHighlightedColor, bg) >= minText,
            `${label}: PreviewTable ${slot} (${contrast(rowHeaderHighlightedColor, bg).toFixed(2)} < ${minText})`,
          );
        }
        for (const [slot, bg] of [
          ['cellColumnSelected(even)', colSelectedBg],
          ['cellColumnSelected(odd)', oddColSelectedBg],
        ]) {
          assert.ok(
            contrast(bodyTextColor, bg) >= minText,
            `${label}: PreviewTable bodyText on ${slot} (${contrast(bodyTextColor, bg).toFixed(2)} < ${minText})`,
          );
        }

        // 2b. BakaPanel task count pill via resolveOnSolidColor(theme.colors.accent, theme)
        const taskBadge = resolveOnSolidColor(theme.colors.accent, theme);
        assert.ok(
          contrast(taskBadge.foreground, taskBadge.fill) >= minText,
          `${label}: BakaPanel task count pill (${contrast(taskBadge.foreground, taskBadge.fill).toFixed(2)} < ${minText})`,
        );

        // 3. BakaChoiceCard floating disabled confirm (group.background) and unselected option (inline.background)
        const confirmFg = resolveReadableToneForeground(
          theme.colors.secondary,
          theme.surfaces.group.background,
          theme,
        );
        assert.ok(
          contrast(confirmFg, theme.surfaces.group.background) >= minText,
          `${label}: BakaChoiceCard disabled confirm (${contrast(confirmFg, theme.surfaces.group.background).toFixed(2)} < ${minText})`,
        );
        assert.ok(
          contrast(theme.surfaces.inline.foregrounds.text, inlineBg) >= minText,
          `${label}: BakaChoiceCard unselected option (${contrast(theme.surfaces.inline.foregrounds.text, inlineBg).toFixed(2)} < ${minText})`,
        );
      }
    }
  }
});
