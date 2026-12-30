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
import { bakaCapsuleColors } from '../app/bakaCapsuleLayout.ts';
import {
  PILL,
  contrast,
  controlWellRadius,
  defaultRuntimePalette,
  lookChoice,
  lookIds,
  lookRadius,
  lookTokens,
  mix,
  presetLooks,
  readLook,
  readThemeBlock,
  sameLook,
  sideMarkPalette,
  writeThemeBlock,
} from '../app/look.ts';

const withTheme = (look, theme) => ({
  ...look,
  cssVars: { ...look.cssVars, theme: { ...look.cssVars.theme, ...theme } },
});

test('dark sidebars sit below panels and sheets', () => {
  for (const id of lookIds) {
    if (id === 'contrast') continue;
    const look = presetLooks[id];
    const { background, sidebar, surface } = lookTokens(look.cssVars.dark, look);
    assert.ok(contrast(background, sidebar) >= 1.05, id);
    assert.ok(contrast(sidebar, '#000000') < contrast(background, '#000000'), id);
    assert.ok(contrast(surface, '#000000') > contrast(background, '#000000'), id);
  }
});

test('high contrast strengthens the lines and secondary text a preset picks', () => {
  for (const id of lookIds) {
    const look = withTheme(presetLooks[id], { contrast: 'high' });
    for (const mode of ['light', 'dark']) {
      const colors = look.cssVars[mode];
      const tokens = lookTokens(colors, look);
      const content = colors.background;
      const derivedLine = contrast(mix(content, colors.foreground, 0.55), content);
      assert.ok(contrast(tokens.muted, content) >= 7, `${id} ${mode} muted`);
      assert.ok(contrast(tokens.line, content) >= derivedLine - 0.01, `${id} ${mode} line`);
    }
  }
});

test('a pill stays a pill at no corner radius, and a rounded look draws its radius', () => {
  const square = withTheme(presetLooks.bauhaus, { radius: 0 });
  assert.equal(lookRadius(withTheme(square, { 'control-shape': 'pill' }), PILL), PILL);
  assert.equal(lookRadius(withTheme(square, { 'control-shape': 'rounded' }), PILL), 0);
});

test('a choice reset with null in a theme block survives a restart', () => {
  const block = readThemeBlock({
    base: 'bauhaus',
    cssVars: { theme: { depth: null, 'control-shape': null, 'button-fill': null } },
  });
  assert.equal(block.ignored, 0);
  const restored = readLook(JSON.parse(JSON.stringify(block.look)));
  assert.ok(sameLook(block.look, restored));
  const copied = readThemeBlock(JSON.parse(writeThemeBlock(restored)));
  assert.ok(sameLook(block.look, copied.look));
});

test('default runtime and derived palettes keep AA contrast across all surface layers and distinct sidebar chrome', () => {
  for (const mode of ['light', 'dark']) {
    const runtime = defaultRuntimePalette[mode];
    const colors = presetLooks.default.cssVars[mode];
    const derived = lookTokens(colors, presetLooks.default);

    for (const [label, palette] of [
      ['runtime', runtime],
      ['derived', derived],
    ]) {
      assert.notEqual(
        palette.sidebar,
        palette.background,
        `${mode} ${label} sidebar differs from background`,
      );
      const sheet = mode === 'dark' ? palette.surface : palette.background;
      assert.ok(
        contrast(sheet, palette.sidebar) >= 1.07,
        `${mode} ${label} selected sheet contrasts with sidebar chrome`,
      );
      assert.ok(contrast(palette.text, palette.background) >= 10, `${mode} ${label} body contrast`);
      for (const layer of ['background', 'surface', 'raised', 'sidebar']) {
        assert.ok(
          contrast(palette.muted, palette[layer]) >= 4.5,
          `${mode} ${label} muted contrast on ${layer} (${palette[layer]})`,
        );
      }
      for (const layer of ['background', 'surface']) {
        assert.ok(
          contrast(palette.accentText, palette[layer]) >= 4.5,
          `${mode} ${label} accentText contrast on ${layer}`,
        );
      }
    }
  }
});

test('rounded control-shape is scoped to default preset without flipping pill presets', () => {
  assert.equal(lookChoice(presetLooks.default, 'control-shape'), 'rounded');
  assert.equal(lookRadius(presetLooks.default, PILL), 8);
  for (const id of ['mono', 'morandi', 'contrast']) {
    assert.equal(lookChoice(presetLooks[id], 'control-shape'), 'pill', `${id} preserves pill`);
    assert.equal(lookRadius(presetLooks[id], PILL), PILL, `${id} radius stays pill`);
  }
});

test('controlWellRadius keeps segmented wells concentric across rounded, pill, and sharp looks', () => {
  const defaultControl = lookRadius(presetLooks.default, PILL);
  assert.equal(controlWellRadius(defaultControl, 2), 10);
  assert.equal(controlWellRadius(defaultControl, 3), 11);

  for (const id of ['paper', 'blueprint']) {
    assert.equal(controlWellRadius(lookRadius(presetLooks[id], PILL), 2), 4, id);
  }
  assert.equal(controlWellRadius(lookRadius(presetLooks.brutalist, PILL), 2), 8);

  for (const id of ['bauhaus', 'terminal']) {
    const sharpControl = lookRadius(presetLooks[id], PILL);
    assert.equal(sharpControl, 0, id);
    assert.equal(controlWellRadius(sharpControl, 2), 0, id);
  }

  const maxRounded = lookRadius(
    withTheme(presetLooks.default, { radius: 20, 'control-shape': 'rounded' }),
    PILL,
  );
  assert.equal(controlWellRadius(maxRounded, 2), 22);

  for (const id of ['mono', 'morandi', 'contrast']) {
    const pillControl = lookRadius(presetLooks[id], PILL);
    assert.equal(controlWellRadius(pillControl, 2), PILL, `${id} well stays pill`);
  }
});

function compositeOver(rgbaHex, background) {
  const fg = rgbaHex.slice(1);
  const bg = background.slice(1);
  const alpha = fg.length === 8 ? Number.parseInt(fg.slice(6, 8), 16) / 255 : 1;
  const blend = (offset) => {
    const f = Number.parseInt(fg.slice(offset, offset + 2), 16);
    const b = Number.parseInt(bg.slice(offset, offset + 2), 16);
    return Math.round(f * alpha + b * (1 - alpha))
      .toString(16)
      .padStart(2, '0');
  };
  return `#${blend(0)}${blend(2)}${blend(4)}`;
}

test('Baka capsule single-layer glass tint stays readable across all preset looks', () => {
  for (const id of lookIds) {
    const look = presetLooks[id];
    for (const mode of ['light', 'dark']) {
      const dark = mode === 'dark';
      const tokens = lookTokens(look.cssVars[mode], look);
      const colors = bakaCapsuleColors(dark);
      assert.equal('labelBackground' in colors, false, 'no inner label pill background');
      const states = [
        ['rest', colors.tint],
        ['hover', colors.hoverTint],
        ['active', colors.activeTint],
      ];
      for (const [state, tint] of states) {
        for (const [layer, underlying] of [
          ['background', tokens.background],
          ['surface', tokens.surface],
          ['blurredText', compositeOver(`${tokens.text}80`, tokens.background)],
        ]) {
          const glass = compositeOver(tint, underlying);
          const ratio = contrast(compositeOver(colors.text, glass), glass);
          assert.ok(
            ratio >= 4.5,
            `${id} ${mode} ${state} over ${layer} (${underlying}) has contrast ${ratio.toFixed(2)}`,
          );
        }
        for (const [layer, underlying] of [
          ['text', tokens.text],
          ['extreme', dark ? '#ffffff' : '#000000'],
        ]) {
          const overWorst = compositeOver(tint, underlying);
          const ratio = contrast(compositeOver(colors.text, overWorst), overWorst);
          assert.ok(
            ratio >= 4.5,
            `${id} ${mode} ${state} over ${layer} (${underlying}) has contrast ${ratio.toFixed(2)}`,
          );
        }
      }
    }
  }
});

test('sideMarkPalette preserves composited contrast across all preset looks and avoids yellow link collisions', () => {
  for (const id of lookIds) {
    const look = presetLooks[id];
    const high = lookChoice(look, 'contrast') === 'high';
    const minRatio = high ? 7 : 4.5;
    for (const mode of ['light', 'dark']) {
      const colors = look.cssVars[mode];
      const tokens = lookTokens(colors, look);
      const palette = sideMarkPalette(colors, look);
      const idleBg = compositeOver(palette.tint, tokens.background);
      const activeBg = compositeOver(palette.activeTint, tokens.background);
      assert.ok(
        contrast(palette.activeUnderline, activeBg) >= minRatio - 0.01,
        `${id} ${mode} activeUnderline over activeTint (${contrast(palette.activeUnderline, activeBg).toFixed(2)})`,
      );
      assert.ok(
        contrast(tokens.text, activeBg) >= minRatio - 0.01,
        `${id} ${mode} text over activeTint (${contrast(tokens.text, activeBg).toFixed(2)})`,
      );
      const baseLinkContrast = contrast(tokens.accentText, tokens.background);
      const linkFloor = high ? 7 : baseLinkContrast >= 5 ? 4.5 : 4;
      assert.ok(
        contrast(tokens.accentText, idleBg) >= linkFloor - 0.01,
        `${id} ${mode} accentText over idleTint (${contrast(tokens.accentText, idleBg).toFixed(2)})`,
      );
      assert.ok(
        contrast(tokens.accentText, activeBg) >= linkFloor - 0.01,
        `${id} ${mode} accentText over activeTint (${contrast(tokens.accentText, activeBg).toFixed(2)})`,
      );
    }
  }
  assert.equal(
    sideMarkPalette(presetLooks.mono.cssVars.light, presetLooks.mono).activeUnderline,
    '#0a0a0a',
  );
  for (const [id, mode] of [
    ['terminal', 'light'],
    ['terminal', 'dark'],
    ['brutalist', 'light'],
    ['brutalist', 'dark'],
    ['bauhaus', 'dark'],
  ]) {
    const look = presetLooks[id];
    const palette = sideMarkPalette(look.cssVars[mode], look);
    assert.ok(
      palette.tint.startsWith('#99f6e4') || palette.tint.startsWith('#115e59'),
      `${id} ${mode} shifts to teal (${palette.tint})`,
    );
  }
});
