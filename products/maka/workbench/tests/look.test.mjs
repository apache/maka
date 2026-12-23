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
import { existsSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

registerHooks({
  resolve(specifier, context, nextResolve) {
    if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
      const tsPath = `${fileURLToPath(new URL(specifier, context.parentURL))}.ts`;
      if (existsSync(tsPath)) return { url: pathToFileURL(tsPath).href, shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
});

const {
  PILL,
  contrast,
  lookIds,
  lookRadius,
  lookTokens,
  mix,
  presetLooks,
  readLook,
  readThemeBlock,
  sameLook,
  writeThemeBlock,
} = await import('../app/look.ts');

const withTheme = (look, theme) => ({
  ...look,
  cssVars: { ...look.cssVars, theme: { ...look.cssVars.theme, ...theme } },
});

test('dark sidebars are lighter than the panel and below sheets', () => {
  for (const id of lookIds) {
    if (id === 'contrast') continue;
    const look = presetLooks[id];
    const { background, sidebar, surface } = lookTokens(look.cssVars.dark, look);
    assert.ok(contrast(background, sidebar) >= 1.05, id);
    assert.ok(contrast(sidebar, '#000000') > contrast(background, '#000000'), id);
    assert.ok(contrast(surface, '#000000') > contrast(sidebar, '#000000'), id);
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
