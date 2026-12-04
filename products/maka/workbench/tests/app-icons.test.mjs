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
import test from 'node:test';

let sequence = 0;
async function setup(t, saved = null, platform = {}) {
  let storage = saved;
  const events = [];
  const fixture = {
    platform,
    async getItem() {
      return storage;
    },
    async setItem(key, value) {
      storage = value;
      events.push(['save', JSON.parse(value)]);
    },
    async applyAppIcon({ id }) {
      events.push(['apply', id]);
    },
    async removeAppIcon({ id }) {
      events.push(['remove', id]);
    },
  };
  globalThis.__iconFixture = fixture;
  const modules = {
    'maka/host': 'export const host = globalThis.__iconFixture;',
    nsh: 'export const platform = globalThis.__iconFixture.platform; export const Storage = globalThis.__iconFixture; export function signal(value) {const read=()=>value; read.set=n=>{value=n;}; return read;}',
  };
  const id = ++sequence;
  const hooks = registerHooks({
    resolve(name, context, next) {
      if (!(name in modules)) return next(name, context);
      return {
        url: 'data:text/javascript,' + encodeURIComponent(modules[name]) + '#' + id,
        shortCircuit: true,
      };
    },
  });
  const load = async () => {
    delete globalThis[Symbol.for('maka.appIcons')];
    return import(new URL('../app/appIcons.ts?test=' + ++sequence, import.meta.url));
  };
  t.after(() => {
    hooks.deregister();
    delete globalThis.__iconFixture;
    delete globalThis[Symbol.for('maka.appIcons')];
  });
  const { appIcons: icons, supportsAppIcon } = await load();
  return { icons, supportsAppIcon, restart: async () => (await load()).appIcons, events, fixture };
}

for (const [os, desktop, idiom, supported] of [
  ['windows', true, 'desktop', true],
  ['macos', true, 'desktop', true],
  ['linux', true, 'desktop', false],
  ['windows', true, 'terminal', false],
  ['macos', true, 'terminal', false],
  ['windows', false, 'desktop', false],
]) {
  test(`app icon availability: ${os}, desktop=${desktop}, ${idiom}`, async (t) => {
    const { supportsAppIcon } = await setup(t, null, { os, desktop, idiom });
    assert.equal(supportsAppIcon, supported);
  });
}

test('one icon survives restart and mode changes, split restores each slot independently', async (t) => {
  const { icons, restart, events } = await setup(t);
  await icons.follow('dark');
  await icons.choose('light', 'forest');
  await icons.follow('light');
  await icons.split(true);
  await icons.choose('dark', 'night');
  await icons.follow('dark');
  const reopened = await restart();
  await reopened.follow('dark');
  await reopened.follow('light');
  await reopened.split(false);
  await reopened.follow('dark');
  assert.deepEqual(
    events.filter(([kind]) => kind === 'apply').map(([, id]) => id),
    ['sky', 'forest', 'night', 'night', 'forest'],
  );
  assert.deepEqual(reopened.choices(), { light: 'forest' });
});

test('removal replaces both selected slots before deleting custom artwork', async (t) => {
  const { icons, events } = await setup(t, JSON.stringify({ light: 'custom:x', dark: 'custom:x' }));
  await icons.follow('dark');
  await icons.remove('custom:x');
  assert.deepEqual(events, [
    ['apply', 'custom:x'],
    ['apply', 'sky'],
    ['save', { light: 'sky' }],
    ['remove', 'custom:x'],
  ]);
});

test('failed persistence restores the active icon and keeps the custom file', async (t) => {
  const { icons, events, fixture } = await setup(t, JSON.stringify({ light: 'custom:x' }));
  await icons.follow('light');
  fixture.setItem = async () => {
    throw new Error('disk full');
  };
  await assert.rejects(icons.remove('custom:x'), /disk full/);
  assert.deepEqual(icons.choices(), { light: 'custom:x' });
  assert.deepEqual(events, [
    ['apply', 'custom:x'],
    ['apply', 'sky'],
    ['apply', 'custom:x'],
  ]);
});

test('theme changes during an in-flight apply settle on the latest native appearance', async (t) => {
  const { icons, fixture, events } = await setup(
    t,
    JSON.stringify({ light: 'forest', dark: 'ink' }),
  );
  const started = Promise.withResolvers();
  const applied = Promise.withResolvers();
  fixture.applyAppIcon = async ({ id }) => {
    events.push(id);
    started.resolve();
    await applied.promise;
  };
  const first = icons.follow('light');
  await started.promise;
  const second = icons.follow('dark');
  applied.resolve();
  await Promise.all([first, second]);
  assert.deepEqual(events, ['forest', 'ink']);
});

test('preview tracks the active app icon on Windows desktop across startup, choices, and removals', async (t) => {
  const { icons, fixture } = await setup(t, JSON.stringify({ light: 'ink' }), {
    os: 'windows',
    desktop: true,
    idiom: 'desktop',
  });
  const catalog = [
    { id: 'sky', preview: 'data:image/png;base64,sky' },
    { id: 'ink', preview: 'data:image/png;base64,ink' },
    { id: 'custom:1', preview: 'data:image/png;base64,custom1' },
  ];
  fixture.listAppIcons = async () => catalog;
  await icons.follow('light');
  assert.equal(icons.preview(), 'data:image/png;base64,ink');
  await icons.choose('light', 'custom:1');
  assert.equal(icons.preview(), 'data:image/png;base64,custom1');
  await icons.remove('custom:1');
  assert.equal(icons.preview(), 'data:image/png;base64,sky');
});

test('macOS desktop skips listAppIcons preview sync on startup and icon changes', async (t) => {
  const { icons, fixture } = await setup(t, JSON.stringify({ light: 'ink' }), {
    os: 'macos',
    desktop: true,
    idiom: 'desktop',
  });
  let listCalls = 0;
  fixture.listAppIcons = async () => {
    listCalls++;
    return [{ id: 'ink', preview: 'data:image/png;base64,ink' }];
  };
  await icons.follow('light');
  await icons.choose('light', 'forest');
  assert.equal(listCalls, 0);
  assert.equal(icons.preview(), null);
});

test('a selection replaces malformed saved JSON and survives restart', async (t) => {
  const { icons, restart, events } = await setup(t, '{');
  await icons.follow('dark');
  await icons.choose('light', 'forest');
  await (await restart()).follow('dark');
  assert.deepEqual(events, [
    ['apply', 'sky'],
    ['apply', 'forest'],
    ['save', { light: 'forest' }],
    ['apply', 'forest'],
  ]);
});

test('a startup failure is visible in settings and a later selection clears it', async (t) => {
  const { icons, fixture } = await setup(t);
  fixture.applyAppIcon = async ({ id }) => {
    if (id === 'sky') throw Error('unavailable');
  };
  await icons.follow('light');
  assert.match(icons.problem(), /unavailable/);
  await icons.choose('light', 'forest');
  assert.equal(icons.problem(), '');
});

test('missing custom icon falls back to sky across startup, mode switches, and split toggle', async (t) => {
  const { icons, fixture, events } = await setup(t, JSON.stringify({ light: 'custom:missing' }));
  fixture.applyAppIcon = async ({ id }) => {
    if (id === 'custom:missing') throw Error('No such file or directory');
    events.push(['apply', id]);
  };
  await icons.follow('light');
  assert.equal(icons.problem(), '');
  await icons.split(true);
  assert.equal(icons.problem(), '');
  assert.deepEqual(icons.choices(), { light: 'custom:missing', dark: 'ink' });
  await icons.follow('dark');
  await icons.follow('light');
  assert.deepEqual(
    events.filter(([kind]) => kind === 'apply').map(([, id]) => id),
    ['sky', 'ink', 'sky'],
  );
});
