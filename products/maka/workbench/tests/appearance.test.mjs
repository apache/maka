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
import { registerHooks } from 'node:module';
import { setImmediate } from 'node:timers/promises';
import test from 'node:test';

const appRoot = new URL('../app/', import.meta.url);
let sequence = 0;
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
const look = await importApp('look.ts');
const palette = await importApp('colorPalette.ts');
async function importApp(file) {
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      if (context.parentURL?.startsWith(appRoot.href) && specifier === './colorPalette')
        return next('./colorPalette.ts', context);
      return next(specifier, context);
    },
  });
  try {
    return await import(new URL(file, appRoot));
  } finally {
    hooks.deregister();
  }
}
async function setup(t, storage, os = 'macos') {
  const id = ++sequence;
  const fixture = { storage, themes: [], sizes: [], weights: [], fonts: [] };
  globalThis.__appearanceFixture = fixture;
  delete globalThis[Symbol.for('maka.appearance')];
  const native = {
    nsh: `const fixture = globalThis.__appearanceFixture;
      // fixture ${id}
      export const signal = initial => {
        let value = initial;
        const read = () => value;
        read.set = next => { value = next; };
        return read;
      };
      export const Storage = fixture.storage;
      export const platform = {os: '${os}'};
      export const setColorScheme = value => fixture.themes.push(value);
      export const setTheme = value => fixture.fonts.push(value?.cssVars.theme['font-sans'] ?? null);
      export const host = {call: async (method, input) => {
        if (method === 'appearance.textSize') {
          fixture.sizes.push(input.scale);
          return;
        }
        if (method === 'appearance.fontWeight') {
          fixture.weights.push(input.offset);
          return;
        }
        throw Error(method);
      }};`,
    chrome: 'export const ownTitleBar = true;',
  };
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      const key =
        context.parentURL?.startsWith(appRoot.href) && specifier === './chrome'
          ? 'chrome'
          : specifier;
      if (key in native)
        return {
          url: `data:text/javascript,${encodeURIComponent(native[key])}`,
          shortCircuit: true,
        };
      if (
        context.parentURL?.startsWith(appRoot.href) &&
        (specifier === './colorPalette' || specifier === './look')
      )
        return next(`${specifier}.ts`, context);
      return next(specifier, context);
    },
  });
  t.after(() => {
    hooks.deregister();
    delete globalThis.__appearanceFixture;
    delete globalThis[Symbol.for('maka.appearance')];
  });
  const root = await import(new URL(`appearance.ts?fixture=${id}&bundle=root`, appRoot));
  const settings = await import(new URL(`appearance.ts?fixture=${id}&bundle=settings`, appRoot));
  return { root, settings, fixture };
}

test('independent UI bundles retain user choices and restore untouched startup preferences', async (t) => {
  const reads = new Map();
  const saved = new Map();
  const { root, settings, fixture } = await setup(t, {
    getItem(key) {
      const read = deferred();
      reads.set(key, read);
      return read.promise;
    },
    async setItem(key, value) {
      saved.set(key, value);
    },
  });
  root.initializeAppearance();
  settings.initializeAppearance();
  settings.appearance.chooseTheme('dark');
  settings.appearance.choosePreset('paper');
  reads.get('appearance-theme').resolve('light');
  reads.get('appearance-chat-line-spacing').resolve(null);
  reads.get('appearance-text-size').resolve('1.15');
  reads.get('appearance-font-weight').resolve('bold');
  reads.get('appearance-tray-icon').resolve('tile');
  reads.get('appearance-look').resolve(JSON.stringify(look.presetLooks.mono));
  await setImmediate();
  await root.appearance.whenIdle();
  assert.equal(root.appearance.theme(), 'dark');
  assert.equal(settings.appearance.textSize(), 1.15);
  assert.equal(root.appearance.trayIcon(), 'tile');
  assert.equal(root.appearance.look().base, 'paper');
  assert.equal(fixture.fonts.at(-1), look.fontFamilies.serif);
  assert.equal(fixture.themes.at(-1), 'dark');
  assert.equal(settings.appearance.fontWeightMode(), 'bold');
  assert.equal(root.appearance.fontWeight(), 500);
  assert.equal(root.appearance.fontWeightOffset(), 100);
  assert.equal(fixture.sizes.at(-1), 1.15);
  assert.equal(fixture.weights.at(-1), 100);
  assert.equal(saved.get('appearance-theme'), 'dark');
  assert.equal(JSON.parse(saved.get('appearance-look')).base, 'paper');
});

test('a palette from before looks becomes a look with the colors it showed', async (t) => {
  const saved = new Map([
    ['appearance-palette', 'custom'],
    ['appearance-custom-palette', JSON.stringify({ hue: 20, tint: 0.1, accent: '#00ff00' })],
  ]);
  const { root } = await setup(t, {
    getItem: async (key) => saved.get(key) ?? null,
    async setItem(key, value) {
      saved.set(key, value);
    },
    async removeItem(key) {
      saved.delete(key);
    },
  });
  await root.initializeAppearance();
  const shown = root.appearance.look();
  const before = palette.paletteTokens({ hue: 20, tint: 0.1, accent: '#00ff00' }, false);
  assert.equal(shown.cssVars.light.background, before.background);
  assert.equal(shown.cssVars.light.primary, before.accent);
  assert.deepEqual(JSON.parse(saved.get('appearance-look')), shown);
  assert.equal(saved.has('appearance-palette'), false);
  assert.equal(saved.has('appearance-custom-palette'), false);
});

test('saved changes to a look undo in order, and the default unchanged is no look', async (t) => {
  const { root } = await setup(t, { getItem: async () => null, async setItem() {} });
  const { appearance } = root;
  appearance.choosePreset('blueprint');
  const edited = structuredClone(appearance.shown());
  edited.cssVars.light.primary = '#ff0000';
  appearance.changeLook(edited, false);
  appearance.changeLook(edited, true);
  assert.equal(appearance.look().cssVars.light.primary, '#ff0000');
  appearance.undo();
  assert.equal(appearance.look().cssVars.light.primary, '#1f5fa8');
  appearance.undo();
  assert.equal(appearance.look(), null);
  assert.equal(appearance.canUndo(), false);
  appearance.choosePreset('default');
  assert.equal(appearance.look(), null);
});

test('a color made readable on a mid-gray background reaches the ratio', () => {
  for (const gray of ['#787878', '#808080'])
    assert.ok(look.contrast(look.readable(gray, gray, 4.5), gray) >= 4.5, gray);
});

test('a saved shape keeps the values in range, and the default radius draws corners as before', () => {
  const saved = structuredClone(look.presetLooks.brutalist);
  Object.assign(saved.cssVars.theme, { radius: 40, 'letter-spacing': 'wide' });
  const read = look.readLook(saved);
  assert.equal(read.cssVars.theme.radius, undefined);
  assert.equal(read.cssVars.theme['letter-spacing'], undefined);
  assert.equal(read.cssVars.theme['border-width'], 2);
  assert.equal(look.lookShadow(read, true), '4px 4px 0px 0px #55555eff');
  for (const n of [1, 4, 8, 12, 16, 20]) assert.equal(look.scaledRadius(n, 8), n);
  // A shadow at no opacity is none, and a left-out shadow color is black.
  const faded = structuredClone(look.presetLooks.default);
  Object.assign(faded.cssVars.theme, { 'shadow-x': 4, 'shadow-y': 4, 'shadow-opacity': 0 });
  faded.cssVars.dark['shadow-color'] = '#f0f1f3';
  assert.ok(look.unchanged(faded));
  const black = structuredClone(look.presetLooks.morandi);
  black.cssVars.light['shadow-color'] = '#000000';
  assert.ok(look.unchanged(black));
});

test("a theme block fills from its preset, and the skill's example reads whole", async () => {
  const block = look.readThemeBlock({
    base: 'bauhaus',
    cssVars: { light: { primary: '#0044CC', accent: '#ff0000' }, theme: { radius: 99 } },
  });
  assert.equal(block.look.cssVars.light.primary, '#0044cc');
  assert.equal(
    block.look.cssVars.light.background,
    look.presetLooks.bauhaus.cssVars.light.background,
  );
  assert.equal(block.look.cssVars.theme.radius, 0);
  assert.equal(block.ignored, 2);
  assert.equal(look.readThemeBlock({ base: 'nope', cssVars: {} }), null);
  const { readFile } = await import('node:fs/promises');
  const skill = await readFile(
    new URL('../../../../skills/maka-theme/SKILL.md', import.meta.url),
    'utf8',
  );
  const examples = [...skill.matchAll(/^```maka-theme\n([\s\S]*?)\n```$/gm)];
  assert.ok(examples.length > 0);
  for (const [, source] of examples) {
    const example = look.readThemeBlock(JSON.parse(source));
    assert.equal(example.ignored, 0);
    assert.equal(look.hardToRead(example.look), false);
  }
});

test('changed main colors derive optional colors for that appearance only', () => {
  const pale = look.readThemeBlock({
    base: 'default',
    cssVars: { light: { background: '#d8e6f3' }, dark: { primary: '#6CBCF0' } },
  }).look;
  const light = look.lookTokens(pale.cssVars.light);
  const dark = look.lookTokens(pale.cssVars.dark);
  assert.equal(look.hardToRead(pale), false);
  assert.ok(look.contrast(light.muted, '#d8e6f3') >= 4.5);
  assert.equal(light.sidebar, light.surface);
  assert.equal(light.line, `${light.text}17`);
  assert.equal(light.lineSoft, `${light.text}0f`);
  assert.equal(dark.muted, '#8e97a2');

  const terminal = look.readThemeBlock({
    base: 'terminal',
    cssVars: {
      light: {
        background: '#ffffff',
        foreground: '#000000',
        primary: '#000000',
        border: '#444444',
      },
    },
  }).look;
  assert.equal(look.lookTokens(terminal.cssVars.light).line, '#444444');
  assert.equal(look.lookShadow(terminal, false), '0px 0px 8px 0px #00000040');
  assert.equal(look.lookShadow(terminal, true), '0px 0px 8px 0px #7ce38b40');
});

test('a picked border keeps a solid soft line between the content and the border', () => {
  const lined = look.readThemeBlock({
    base: 'default',
    cssVars: { light: { background: '#ffffff', border: '#c0c0c0' } },
  }).look;
  const tokens = look.lookTokens(lined.cssVars.light);
  assert.equal(tokens.line, '#c0c0c0');
  const soft = look.contrast(tokens.lineSoft, '#ffffff');
  assert.ok(soft > 1 && soft < look.contrast('#c0c0c0', '#ffffff'));
});

test('theme blocks reject missing or malformed cssVars and malformed appearance sections', () => {
  for (const value of [
    { base: 'default', foo: 1 },
    ...['invalid', null, [], { light: [] }, { dark: null }, { theme: 'invalid' }].map(
      (cssVars) => ({
        base: 'paper',
        cssVars,
      }),
    ),
  ]) {
    assert.equal(look.readThemeBlock(value), null, JSON.stringify(value));
  }
});

test('copy and paste preserve the system font, automatic colors and a cleared preset shadow', () => {
  const edited = structuredClone(look.presetLooks.terminal);
  delete edited.cssVars.theme['font-sans'];
  delete edited.cssVars.light.border;
  delete edited.cssVars.light['shadow-color'];
  delete edited.cssVars.theme['shadow-opacity'];
  const pasted = look.readThemeBlock(JSON.parse(look.writeThemeBlock(edited)));
  assert.deepEqual(pasted.look, edited);
  assert.equal(pasted.ignored, 0);
});

test('every preset reads in both appearances', () => {
  for (const id of look.lookIds)
    for (const mode of ['light', 'dark']) {
      const colors = look.presetLooks[id].cssVars[mode];
      const tokens = look.lookTokens(colors);
      const content = colors.background;
      const at = `${id} ${mode}`;
      assert.ok(look.contrast(tokens.text, content) >= 4.5, `${at} text`);
      assert.ok(look.contrast(tokens.secondary, content) >= 4.5, `${at} secondary`);
      assert.ok(look.contrast(tokens.muted, content) >= 4.5, `${at} muted`);
      // Hovered rows and inline code sit a step or two up, whatever color the lines are.
      for (const step of ['raised', 'pressed'])
        assert.ok(look.contrast(tokens.text, tokens[step]) >= 4.5, `${at} text on ${step}`);
      assert.ok(look.contrast(tokens.accentText, content) >= 4.5, `${at} accent text`);
      assert.ok(look.contrast(tokens.onAccent, tokens.accent) >= 4.5, `${at} text on accent`);
      assert.ok(look.contrast(tokens.onAction, tokens.action) >= 4.5, `${at} action label`);
      assert.ok(look.contrast(tokens.onAction, tokens.actionHover) >= 4.5, `${at} hovered action`);
    }
});

test('an action button keeps its label readable at rest, hovered and focused in any look', () => {
  // A palette the editor accepts (foreground at 4.5:1 or more) must not fade the label when the
  // button is hovered or focused: the reported case was white on a mid blue at 4.54:1 falling
  // to 3.41:1 once the fill stepped toward the background.
  const palettes = [
    { background: '#ffffff', foreground: '#2f6fb0', primary: '#2f6fb0' },
    { background: '#ffffff', foreground: '#767676', primary: '#0a0a0a' },
    { background: '#f6f1e5', foreground: '#6b5a3c', primary: '#b5392a' },
    { background: '#121317', foreground: '#8c94a0', primary: '#8ab8f8' },
    { background: '#0c0f0a', foreground: '#b8f5b0', primary: '#ffb000' },
  ];
  for (const colors of palettes) {
    assert.ok(look.contrast(colors.foreground, colors.background) >= 4.5, colors.foreground);
    const tokens = look.lookTokens(colors);
    // The label is the best-reading of the background, white and near black on the ink.
    for (const candidate of [colors.background, '#ffffff', '#111111'])
      assert.ok(
        look.contrast(tokens.onAction, tokens.action) >= look.contrast(candidate, tokens.action),
      );
    for (const fill of ['action', 'actionHover'])
      assert.ok(
        look.contrast(tokens.onAction, tokens[fill]) >= 4.5,
        `${colors.foreground} on ${colors.background}: ${fill}`,
      );
  }
});

test('latest selections persist after a delayed failed write without blocking the owner', async (t) => {
  const firstWrite = deferred();
  const saved = new Map();
  const writes = [];
  const { root, settings } = await setup(t, {
    getItem: async () => null,
    async setItem(key, value) {
      writes.push([key, value]);
      if (writes.length === 1) await firstWrite.promise;
      saved.set(key, value);
    },
  });
  settings.appearance.chooseTheme('dark');
  root.initializeAppearance();
  await setImmediate();
  settings.appearance.chooseTheme('light');
  root.appearance.chooseTheme('system');
  settings.appearance.chooseTextSize(1.15);
  const idle = root.appearance.whenIdle();
  firstWrite.reject(new Error('storage unavailable'));
  await idle;
  assert.equal(saved.get('appearance-theme'), 'system');
  assert.equal(saved.get('appearance-text-size'), '1.15');
  assert.equal(settings.appearance.theme(), 'system');
  assert.equal(root.appearance.textSize(), 1.15);
  root.appearance.chooseTheme('light');
  await settings.appearance.whenIdle();
  assert.equal(saved.get('appearance-theme'), 'light');
  assert.equal(root.appearance.saving(), false);
});

test('text sizes step by a point between their limits, from saved ratios too', async (t) => {
  const saved = new Map([['appearance-text-size', '1.3']]);
  const { root, fixture } = await setup(t, {
    getItem: async (key) => saved.get(key) ?? null,
    async setItem(key, value) {
      saved.set(key, value);
    },
  });
  root.initializeAppearance();
  await setImmediate();
  const { appearance } = root;
  assert.equal(appearance.fontSize(), 18);
  appearance.stepTextSize(1);
  assert.equal(appearance.textSize(), 18 / 14);
  appearance.stepTextSize(-1);
  assert.equal(appearance.fontSize(), 17);
  appearance.chooseTextSize(0.9);
  appearance.stepTextSize(-1);
  appearance.stepTextSize(-1);
  assert.equal(appearance.fontSize(), 12);
  appearance.stepTextSize(0);
  assert.equal(appearance.textSize(), 1);
  const applied = fixture.sizes.length;
  appearance.stepTextSize(0);
  assert.equal(fixture.sizes.length, applied);
});

test('a hidden tray icon is restored only where the platform offers it', async (t) => {
  const storage = {
    getItem: async (key) => (key === 'appearance-tray-icon' ? 'none' : null),
    async setItem() {},
  };
  const mac = await setup(t, storage);
  assert.equal(mac.root.appearance.trayIconKnown(), false);
  mac.root.initializeAppearance();
  await setImmediate();
  assert.equal(mac.root.appearance.trayIconKnown(), true);
  assert.equal(mac.root.appearance.trayIcon(), 'none');
  const linux = await setup(t, storage, 'linux');
  assert.equal(linux.root.appearance.trayIconKnown(), true);
  linux.root.initializeAppearance();
  await setImmediate();
  assert.equal(linux.root.appearance.trayIcon(), 'bold');
});

test('chat spacing defaults to standard and restores the choice alongside text size', async (t) => {
  const saved = new Map();
  const storage = {
    getItem: async (key) => saved.get(key) ?? null,
    setItem: async (key, value) => saved.set(key, value),
  };
  const first = await setup(t, storage);
  await first.root.initializeAppearance();
  assert.equal(first.root.appearance.chatLineSpacing(), 'standard');
  first.settings.appearance.chooseChatLineSpacing('compact');
  first.settings.appearance.stepTextSize(1);
  await first.settings.appearance.whenIdle();
  const reopened = await setup(t, storage);
  await reopened.root.initializeAppearance();
  assert.equal(reopened.root.appearance.chatLineSpacing(), 'compact');
  assert.equal(reopened.root.appearance.fontSize(), 15);
  reopened.settings.appearance.chooseChatLineSpacing('standard');
  await reopened.settings.appearance.whenIdle();
  assert.equal(saved.get('appearance-chat-line-spacing'), 'standard');
});

test('font weight presets and custom values persist, clamp, restore, and stay independent of theme changes', async (t) => {
  const saved = new Map();
  const storage = {
    getItem: async (key) => saved.get(key) ?? null,
    setItem: async (key, value) => saved.set(key, value),
  };
  const first = await setup(t, storage);
  await first.root.initializeAppearance();
  assert.equal(first.root.appearance.fontWeightMode(), 'standard');
  assert.equal(first.root.appearance.fontWeight(), 400);
  assert.equal(first.root.appearance.fontWeightOffset(), 0);

  // Switching presets updates both bundles and forwards signed offsets to the host.
  first.settings.appearance.chooseFontWeightMode('light');
  assert.equal(first.root.appearance.fontWeightMode(), 'light');
  assert.equal(first.root.appearance.fontWeight(), 300);
  assert.equal(first.root.appearance.fontWeightOffset(), -100);
  assert.equal(first.fixture.weights.at(-1), -100);

  // Switching to custom keeps the current weight and steps by 100 within 200..600.
  first.settings.appearance.chooseFontWeightMode('custom');
  assert.equal(first.root.appearance.fontWeightMode(), 'custom');
  assert.equal(first.root.appearance.fontWeight(), 300);
  first.settings.appearance.stepFontWeight(-1);
  first.settings.appearance.stepFontWeight(-1);
  assert.equal(first.root.appearance.fontWeight(), 200);
  assert.equal(first.root.appearance.fontWeightOffset(), -200);
  assert.equal(first.fixture.weights.at(-1), -200);

  // Normalization rounds and clamps arbitrary custom inputs to 200..600 multiples of 100.
  first.settings.appearance.chooseCustomFontWeight(950);
  assert.equal(first.root.appearance.fontWeight(), 600);
  assert.equal(first.root.appearance.fontWeightOffset(), 200);
  first.settings.appearance.chooseCustomFontWeight(460);
  assert.equal(first.root.appearance.fontWeight(), 500);
  first.settings.appearance.chooseCustomFontWeight(Number.NaN);
  assert.equal(first.root.appearance.fontWeight(), 400);
  first.settings.appearance.chooseCustomFontWeight(600);

  // Changing theme or look never resets text weight.
  first.settings.appearance.chooseTheme('dark');
  first.settings.appearance.choosePreset('paper');
  first.settings.appearance.resetLook();
  assert.equal(first.root.appearance.fontWeightMode(), 'custom');
  assert.equal(first.root.appearance.fontWeight(), 600);
  await first.settings.appearance.whenIdle();
  assert.equal(saved.get('appearance-font-weight'), 'custom:600');

  // Reopening restores custom mode and applies +200 offset to the host.
  const reopened = await setup(t, storage);
  await reopened.root.initializeAppearance();
  assert.equal(reopened.root.appearance.fontWeightMode(), 'custom');
  assert.equal(reopened.root.appearance.fontWeight(), 600);
  assert.equal(reopened.root.appearance.fontWeightOffset(), 200);
  assert.equal(reopened.fixture.weights.at(-1), 200);

  // Stepping with 0 resets custom weight to default (400) while staying custom; no-op avoids extra host calls.
  reopened.settings.appearance.stepFontWeight(0);
  assert.equal(reopened.root.appearance.fontWeight(), 400);
  const countAfterReset = reopened.fixture.weights.length;
  reopened.settings.appearance.stepFontWeight(0);
  assert.equal(reopened.fixture.weights.length, countAfterReset);
});

test('invalid saved font weight values safely fall back to standard', async (t) => {
  for (const invalid of [
    '',
    'heavy',
    'custom:',
    'custom:abc',
    'custom:100',
    'custom:700',
    'custom:350',
  ]) {
    const saved = new Map([['appearance-font-weight', invalid]]);
    const { root, fixture } = await setup(t, {
      getItem: async (key) => saved.get(key) ?? null,
      setItem: async () => {},
    });
    await root.initializeAppearance();
    assert.equal(
      root.appearance.fontWeightMode(),
      'standard',
      `mode for ${JSON.stringify(invalid)}`,
    );
    assert.equal(root.appearance.fontWeight(), 400, `weight for ${JSON.stringify(invalid)}`);
    assert.equal(root.appearance.fontWeightOffset(), 0, `offset for ${JSON.stringify(invalid)}`);
    assert.deepEqual(fixture.weights, [], `no host call for ${JSON.stringify(invalid)}`);
  }
});
