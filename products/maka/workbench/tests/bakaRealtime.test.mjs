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
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { build } from 'esbuild';

const bundle = await build({
  entryPoints: [fileURLToPath(new URL('../app/bakaRealtime.ts', import.meta.url))],
  format: 'cjs',
  tsconfigRaw: {},
  write: false,
});

async function desktop(open = async () => 'baka') {
  const starts = [];
  const release = Promise.withResolvers();
  const ended = Promise.withResolvers();
  const restarted = Promise.withResolvers();
  const host = {
    realtimeCapabilities: () => ({
      mini: { vision: true },
      openai: { vision: false },
      gemini: { vision: true },
    }),
    startRealtime(input) {
      starts.push(input);
      if (starts.length === 2) restarted.resolve(input);
    },
    muteRealtime() {},
    nextRealtime: () => ended.promise,
    stopRealtime: () => release.promise,
  };
  const signal = (value) =>
    Object.assign(() => value, {
      set: (next) => {
        value = next;
      },
    });
  const modules = {
    'maka/host': { host },
    nsh: {
      signal,
      batch: (f) => f(),
      Storage: { getItem: async () => null, setItem: async () => {} },
    },
    './quick-commands': {},
    './locale': {},
    './toastStore': {},
  };
  const module = {};
  runInNewContext(bundle.outputFiles[0].text, { module, require: (name) => modules[name] });
  const live = module.exports.realtime;
  await live.initialize(open);
  live.change({ enabled: true, screen: true });
  live.start(false);
  await new Promise(setImmediate);
  return { live, starts, release, ended, restarted: restarted.promise };
}

test('changing destination while opening Baka never starts the new microphone session', async () => {
  const opening = Promise.withResolvers();
  const { live, starts } = await desktop(() => opening.promise);
  live.change({ backend: 'openai', screen: false });
  opening.resolve('baka');
  await live.stop();
  assert.equal(starts.length, 0);
});

test('switching backend, changing URL or disabling realtime always requires a fresh user start', async () => {
  for (const patch of [
    { backend: 'openai', screen: false },
    { backend: 'gemini', screen: false },
    { url: 'ws://localhost:9000' },
    { enabled: false },
  ]) {
    const { live, starts, release, ended } = await desktop();
    live.change(patch);
    assert.equal(live.stopping(), true);
    ended.resolve({ phase: 'idle' });
    release.resolve();
    await new Promise(setImmediate);
    assert.equal(live.session(), null);
    assert.equal(starts.length, 1);
  }
});

test('same-destination screen change starts the device already muted', async () => {
  const { live, ended, release, restarted } = await desktop();
  live.mute();
  live.change({ screen: false });
  ended.resolve({ phase: 'idle' });
  release.resolve();
  const { config, muted } = await restarted;
  assert.equal(config.backend, 'mini');
  assert.equal(config.screen, false);
  assert.equal(muted, true);
});

test('reload waits for the native stop and cancels a pending screen restart', async () => {
  const { live, starts, ended, release } = await desktop();
  live.change({ screen: false });
  ended.resolve({ phase: 'idle' });
  await new Promise(setImmediate);
  let done = false;
  const reload = live.stop().then(() => {
    done = true;
  });
  await new Promise(setImmediate);
  assert.equal(done, false);
  release.resolve();
  await reload;
  assert.equal(starts.length, 1);
});

test('a destination change during screen shutdown cancels the restart', async () => {
  const { live, starts, ended, release } = await desktop();
  live.change({ screen: false });
  live.change({ backend: 'gemini' });
  ended.resolve({ phase: 'idle' });
  release.resolve();
  await new Promise(setImmediate);
  assert.equal(live.session(), null);
  assert.equal(starts.length, 1);
});
