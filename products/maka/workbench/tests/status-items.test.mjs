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
import { setImmediate } from 'node:timers/promises';
import test from 'node:test';
import {
  createPluginRegistryHarness,
  makeCatalog,
  makePluginInstance,
} from './helpers/plugin-harness.mjs';

function statusShellHandler(name, data) {
  if (name === 'statusItems.capabilities') {
    return {
      supported: true,
      platform: 'macos',
      maxItemsPerOwner: 16,
      maxSvgBytes: 65536,
      maxMenuItems: 64,
      maxMenuDepth: 4,
    };
  }
  if (name === 'statusItems.upsert') {
    return { supported: true, id: data.id, created: true };
  }
  if (name === 'statusItems.remove') {
    return { supported: true, removed: true };
  }
  if (name === 'statusItems.clear') {
    return { supported: true, removed: 1 };
  }
  return null;
}

function twoPluginCatalog() {
  return makeCatalog(1, [
    makePluginInstance({ name: 'plugin-a', packageId: 'demo.a', revisionChar: 'a', title: 'A' }),
    makePluginInstance({ name: 'plugin-b', packageId: 'demo.b', revisionChar: 'b', title: 'B' }),
  ]);
}

test('statusItems enforces per-plugin owner isolation and prevents owner spoofing', async (t) => {
  const { plugins, fixture, activateEntry } = await createPluginRegistryHarness(t, {
    prefix: 'status',
    initialCatalog: twoPluginCatalog(),
    onShellCall: statusShellHandler,
  });
  const [entryA, entryB] = plugins.entries();
  assert.ok(entryA && entryB);
  assert.notEqual(entryA.key, entryB.key);

  const disposeA = await activateEntry(entryA);
  const disposeB = await activateEntry(entryB);

  const ctxA = fixture.contexts.get('demo.a');
  const ctxB = fixture.contexts.get('demo.b');
  assert.equal('statusItems' in ctxA, false);
  assert.ok(ctxA.desktop?.statusItems);
  assert.ok(ctxB.desktop?.statusItems);

  // Plugin B tries to spoof owner = entryA.key; registry must overwrite with entryB.key.
  await ctxB.desktop.statusItems.upsert({
    id: 'metric',
    title: 'Spoof attempt',
    owner: entryA.key,
  });
  assert.equal(fixture.calls.length, 1);
  assert.equal(fixture.calls[0].name, 'statusItems.upsert');
  assert.equal(fixture.calls[0].data.owner, entryB.key);
  assert.equal(fixture.calls[0].data.id, 'metric');

  // Plugin A upsert/remove/clear always bind to entryA.key
  await ctxA.desktop.statusItems.upsert({ id: 'cpu', title: '12%' });
  await ctxA.desktop.statusItems.remove('cpu');
  await ctxA.desktop.statusItems.clear();
  assert.equal(fixture.calls[1].data.owner, entryA.key);
  assert.deepEqual(fixture.calls[2], {
    name: 'statusItems.remove',
    data: { owner: entryA.key, id: 'cpu' },
  });
  assert.deepEqual(fixture.calls[3], {
    name: 'statusItems.clear',
    data: { owner: entryA.key },
  });

  // Event isolation: plugin A only receives events owned by entryA.key, with owner stripped
  const clicksA = [];
  const clicksB = [];
  const menusA = [];
  const scrollsB = [];
  ctxA.desktop.statusItems.onClick((e) => clicksA.push(e));
  ctxB.desktop.statusItems.onClick((e) => clicksB.push(e));
  ctxA.desktop.statusItems.onMenuSelect((e) => menusA.push(e));
  ctxB.desktop.statusItems.onScroll((e) => scrollsB.push(e));

  fixture.shell.emit('statusItems.click', {
    owner: entryA.key,
    id: 'cpu',
    button: 'left',
    modifiers: { shift: false, control: false, option: false, command: false },
    bounds: { x: 100, y: 0, width: 40, height: 24 },
  });
  fixture.shell.emit('statusItems.menuSelect', {
    owner: entryB.key,
    id: 'metric',
    itemId: 'refresh',
  });
  fixture.shell.emit('statusItems.scroll', {
    owner: entryB.key,
    id: 'metric',
    deltaX: 0,
    deltaY: -4,
    precise: true,
    phase: 'changed',
    bounds: null,
  });

  assert.equal(clicksA.length, 1);
  assert.equal(clicksA[0].id, 'cpu');
  assert.equal('owner' in clicksA[0], false);
  assert.equal(clicksB.length, 0);
  assert.equal(menusA.length, 0);
  assert.equal(scrollsB.length, 1);
  assert.equal(scrollsB[0].deltaY, -4);
  assert.equal('owner' in scrollsB[0], false);

  // Deactivating plugin A via cleanup() sends statusItems.clear and unbinds listeners
  fixture.calls.length = 0;
  disposeA();
  assert.deepEqual(fixture.calls, [{ name: 'statusItems.clear', data: { owner: entryA.key } }]);
  fixture.shell.emit('statusItems.click', {
    owner: entryA.key,
    id: 'cpu',
    button: 'left',
    modifiers: { shift: false, control: false, option: false, command: false },
    bounds: null,
  });
  assert.equal(clicksA.length, 1, 'disposed listener must not fire');
  await assert.rejects(() => ctxA.desktop.statusItems.upsert({ id: 'late', title: 'no' }));

  // Retiring plugin B via registry disposal sends statusItems.clear and unbinds listeners
  fixture.calls.length = 0;
  fixture.dispose();
  assert.deepEqual(fixture.calls, [{ name: 'statusItems.clear', data: { owner: entryB.key } }]);
  assert.equal(fixture.listeners.get('statusItems.click')?.size ?? 0, 0);
  assert.equal(fixture.listeners.get('statusItems.menuSelect')?.size ?? 0, 0);
  assert.equal(fixture.listeners.get('statusItems.scroll')?.size ?? 0, 0);
  disposeB();
});

test('statusItems cleans up items and listeners when activate() throws or fails validation', async (t) => {
  let leakedCtx;
  const clicks = [];
  const throwingModule = {
    activate(ctx) {
      leakedCtx = ctx;
      void ctx.desktop.statusItems.upsert({ id: 'partial', title: 'Partial' });
      ctx.desktop.statusItems.onClick((e) => clicks.push(e));
      throw new Error('boom during activate');
    },
  };
  let invalidCtx;
  const invalidClicks = [];
  const invalidExportsModule = {
    activate(ctx) {
      invalidCtx = ctx;
      void ctx.desktop.statusItems.upsert({ id: 'bad-export', title: 'Bad' });
      ctx.desktop.statusItems.onClick((e) => invalidClicks.push(e));
      return { exports: {} };
    },
  };

  const { plugins, fixture } = await createPluginRegistryHarness(t, {
    prefix: 'status-fail',
    initialCatalog: twoPluginCatalog(),
    modules: {
      'demo.a': throwingModule,
      'demo.b': invalidExportsModule,
    },
    onShellCall: statusShellHandler,
  });

  const [entryA, entryB] = plugins.entries();

  // Case 1: activate() throws after registering status item & click listener
  const loadA = plugins.load(entryA);
  await setImmediate();
  await setImmediate();
  plugins.activate(entryA, throwingModule);
  await assert.rejects(loadA, /boom during activate/);

  assert.equal(entryA.state().kind, 'failed');
  assert.deepEqual(
    fixture.calls.filter((c) => c.name === 'statusItems.clear' && c.data.owner === entryA.key),
    [{ name: 'statusItems.clear', data: { owner: entryA.key } }],
  );
  fixture.shell.emit('statusItems.click', {
    owner: entryA.key,
    id: 'partial',
    button: 'left',
    modifiers: { shift: false, control: false, option: false, command: false },
    bounds: null,
  });
  assert.equal(clicks.length, 0, 'listeners registered before throw must be unbound');
  await assert.rejects(() =>
    leakedCtx.desktop.statusItems.upsert({ id: 'after-fail', title: 'no' }),
  );

  // Case 2: activate() returns invalid/missing declared exports
  const loadB = plugins.load(entryB);
  await setImmediate();
  await setImmediate();
  plugins.activate(entryB, invalidExportsModule);
  await assert.rejects(loadB);

  assert.equal(entryB.state().kind, 'failed');
  assert.deepEqual(
    fixture.calls.filter((c) => c.name === 'statusItems.clear' && c.data.owner === entryB.key),
    [{ name: 'statusItems.clear', data: { owner: entryB.key } }],
  );
  fixture.shell.emit('statusItems.click', {
    owner: entryB.key,
    id: 'bad-export',
    button: 'left',
    modifiers: { shift: false, control: false, option: false, command: false },
    bounds: null,
  });
  assert.equal(
    invalidClicks.length,
    0,
    'listeners registered before validation failure must be unbound',
  );
  await assert.rejects(() => invalidCtx.desktop.statusItems.remove('bad-export'));
  assert.equal(fixture.listeners.get('statusItems.click')?.size ?? 0, 0);
});

test('statusItems degrades gracefully when desktop host channel is unavailable', async (t) => {
  const { plugins, fixture, activateEntry } = await createPluginRegistryHarness(t, {
    prefix: 'status-offline',
    shellAvailable: false,
    initialCatalog: twoPluginCatalog(),
    onShellCall: statusShellHandler,
  });
  const [entryA] = plugins.entries();
  await activateEntry(entryA);

  const ctxA = fixture.contexts.get('demo.a');
  const caps = await ctxA.desktop.statusItems.capabilities();
  assert.equal(caps.supported, false);
  assert.deepEqual(await ctxA.desktop.statusItems.upsert({ id: 'x', title: 'hi' }), {
    supported: false,
    id: 'x',
  });
  assert.deepEqual(await ctxA.desktop.statusItems.remove('x'), {
    supported: false,
    removed: false,
  });
  assert.deepEqual(await ctxA.desktop.statusItems.clear(), {
    supported: false,
    removed: 0,
  });
  const off = ctxA.desktop.statusItems.onClick(() => {});
  off();
  assert.equal(fixture.calls.length, 0);
});
