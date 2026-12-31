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
import * as quickCommands from '../app/quick-commands.ts';

const bundle = await build({
  entryPoints: [fileURLToPath(new URL('../app/bakaRealtime.ts', import.meta.url))],
  format: 'cjs',
  tsconfigRaw: {},
  write: false,
});

async function createDesktopRuntime({
  open = async () => 'baka',
  stored = null,
  os = 'macos',
  startSession = true,
} = {}) {
  const starts = [];
  const saved = [];
  const toasts = [];
  const release = Promise.withResolvers();
  const ended = Promise.withResolvers();
  const restarted = Promise.withResolvers();
  let currentStored = stored;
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
      platform: { os, desktop: true, idiom: 'desktop' },
      Storage: {
        getItem: async () => currentStored,
        setItem: async (_key, value) => {
          currentStored = value;
          saved.push(JSON.parse(value));
        },
      },
    },
    './quick-commands': quickCommands,
    './locale': { tr: (text) => text },
    './toastStore': {
      toast: {
        show: (item) => toasts.push(item),
      },
    },
  };
  const module = {};
  runInNewContext(bundle.outputFiles[0].text, {
    module,
    require: (name) => modules[name],
    console,
  });
  const live = module.exports.realtime;
  await live.initialize(open);
  if (startSession) {
    live.change({ enabled: true, screen: true });
    live.start(false);
    await new Promise(setImmediate);
  }
  return {
    live,
    desktopControl: module.exports.desktopControl,
    starts,
    saved,
    toasts,
    readStored: () => (currentStored === null ? null : JSON.parse(currentStored)),
    release,
    ended,
    restarted: restarted.promise,
  };
}

const desktop = (open = async () => 'baka') => createDesktopRuntime({ open });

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

test('quick typing shortcut defaults to mod+alt+shift+b and migrates legacy preferences in place', async () => {
  const fresh = await createDesktopRuntime({ startSession: false });
  assert.equal(fresh.live.preferences().typing, quickCommands.typingShortcut);
  assert.equal(fresh.saved.length, 0);

  const legacy = JSON.stringify({
    enabled: true,
    backend: 'mini',
    url: 'http://127.0.0.1:19095',
    screen: false,
    hold: 'f6',
    call: 'cmd+shift+c',
  });
  const upgraded = await createDesktopRuntime({ stored: legacy, startSession: false });
  await new Promise(setImmediate);
  assert.equal(upgraded.live.ready(), true);
  assert.equal(upgraded.live.preferences().typing, quickCommands.typingShortcut);
  assert.equal(upgraded.readStored()?.typing, quickCommands.typingShortcut);
  assert.equal(upgraded.saved.length, 1);

  const windowsLegacy = await createDesktopRuntime({
    stored: JSON.stringify({
      enabled: false,
      backend: 'mini',
      url: 'http://127.0.0.1:19095',
      screen: false,
      hold: null,
      call: null,
    }),
    os: 'windows',
    startSession: false,
  });
  await new Promise(setImmediate);
  assert.equal(windowsLegacy.live.ready(), true);
  assert.equal(windowsLegacy.live.preferences().typing, quickCommands.typingShortcut);
});

test('quick typing shortcut persists custom bindings, explicit clear, and rejects invalid stored values', async () => {
  const runtime = await createDesktopRuntime({ startSession: false });
  runtime.live.change({ typing: 'cmd+shift+k' });
  await new Promise(setImmediate);
  assert.equal(runtime.live.preferences().typing, 'cmd+shift+k');
  assert.equal(runtime.readStored()?.typing, 'cmd+shift+k');

  const reloadedCustom = await createDesktopRuntime({
    stored: JSON.stringify(runtime.readStored()),
    startSession: false,
  });
  assert.equal(reloadedCustom.live.preferences().typing, 'cmd+shift+k');

  runtime.live.change({ typing: null });
  await new Promise(setImmediate);
  assert.equal(runtime.live.preferences().typing, null);
  assert.equal(runtime.readStored()?.typing, null);

  const reloadedCleared = await createDesktopRuntime({
    stored: JSON.stringify(runtime.readStored()),
    startSession: false,
  });
  assert.equal(reloadedCleared.live.preferences().typing, null);

  assert.equal(
    quickCommands.canonicalTypingShortcut('cmd+alt+shift+b', true),
    quickCommands.typingShortcut,
  );
  assert.equal(
    quickCommands.canonicalTypingShortcut('ctrl+alt+shift+b', false),
    quickCommands.typingShortcut,
  );
  assert.equal(quickCommands.canonicalTypingShortcut('cmd+shift+k', true), 'cmd+shift+k');
  assert.equal(quickCommands.canonicalTypingShortcut(null, true), null);

  const broken = await createDesktopRuntime({
    stored: JSON.stringify({
      enabled: false,
      backend: 'mini',
      url: 'http://127.0.0.1:19095',
      screen: false,
      typing: 'cmd+q',
      hold: null,
      call: null,
    }),
    startSession: false,
  });
  assert.equal(broken.live.ready(), false);
  assert.match(broken.live.error(), /Invalid Baka realtime preferences/);
});

test('quick typing shortcut hot-updates global registration and reports availability without stale races', async () => {
  const { live, starts } = await desktop();
  const events = [];
  const handlers = new Map();
  let nextResult = () => Promise.resolve(true);
  const adapter = {
    register(shortcut, onPress) {
      events.push(['register', shortcut]);
      handlers.set(shortcut, onPress);
      return nextResult(shortcut);
    },
    unregister(shortcut) {
      events.push(['unregister', shortcut]);
      handlers.delete(shortcut);
    },
  };

  let presses = 0;
  let dispose = live.bindTypingShortcut(adapter, live.preferences().typing, () => {
    presses += 1;
  });
  await new Promise(setImmediate);
  assert.deepEqual(events, [['register', 'mod+alt+shift+b']]);
  assert.equal(live.typingProblem(), null);

  // Hot-update to custom shortcut without disrupting an active live call.
  live.change({ typing: 'cmd+shift+k' });
  dispose();
  dispose = live.bindTypingShortcut(adapter, live.preferences().typing, () => {
    presses += 1;
  });
  await new Promise(setImmediate);
  assert.equal(starts.length, 1);
  assert.equal(live.stopping(), false);
  assert.deepEqual(events, [
    ['register', 'mod+alt+shift+b'],
    ['unregister', 'mod+alt+shift+b'],
    ['register', 'cmd+shift+k'],
  ]);
  handlers.get('cmd+shift+k')?.();
  assert.equal(presses, 1);

  // Stale rejection from an old registration is ignored after rebinding.
  const stale = Promise.withResolvers();
  nextResult = () => stale.promise;
  dispose();
  dispose = live.bindTypingShortcut(adapter, 'cmd+shift+j', () => {});
  dispose();
  nextResult = () => Promise.resolve(true);
  dispose = live.bindTypingShortcut(adapter, 'cmd+shift+m', () => {});
  stale.resolve(false);
  await new Promise(setImmediate);
  assert.equal(live.typingProblem(), null);

  // Active OS conflict surfaces immediately, and clearing unregisters and clears status.
  nextResult = () => Promise.resolve(false);
  dispose();
  dispose = live.bindTypingShortcut(adapter, 'cmd+shift+p', () => {});
  await new Promise(setImmediate);
  assert.equal(live.typingProblem(), 'Taken by another app');

  // While a shortcut recorder is active, firing the registered typing global shortcut routes to it instead of triggering quick reply.
  nextResult = () => Promise.resolve(true);
  dispose();
  dispose = live.bindTypingShortcut(adapter, quickCommands.typingShortcut, () => {
    presses += 1;
  });
  await new Promise(setImmediate);
  const intercepted = [];
  const releaseRecorder = quickCommands.claimShortcutRecording((key) => intercepted.push(key));
  try {
    handlers.get(quickCommands.typingShortcut)?.();
    assert.deepEqual(intercepted, [quickCommands.typingShortcut]);
    assert.equal(presses, 1);
  } finally {
    releaseRecorder();
  }
  handlers.get(quickCommands.typingShortcut)?.();
  assert.equal(presses, 2);

  dispose();
  dispose = live.bindTypingShortcut(adapter, null, () => {});
  assert.equal(live.typingProblem(), null);
  assert.equal(handlers.size, 0);
});

test('quick typing shortcut intercepts conflicts with call, hold, launcher, and commands in both directions', () => {
  const base = {
    apple: true,
    launcher: 'alt+space',
    realtime: {
      typing: quickCommands.typingShortcut,
      hold: 'f6',
      call: 'cmd+shift+c',
    },
    commands: [{ key: 'notes/new', shortcut: 'cmd+shift+n' }],
    reserved: (key) => quickCommands.sameShortcut(key, 'cmd+shift+d', true),
  };

  // Assigning typing cannot collide with launcher, hold, call, enabled or disabled commands.
  assert.deepEqual(
    quickCommands.findShortcutConflict('alt+space', { ...base, excludeRealtime: 'typing' }),
    { kind: 'launcher' },
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict('f6', { ...base, excludeRealtime: 'typing' }),
    { kind: 'realtime', field: 'hold' },
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict('cmd+shift+c', { ...base, excludeRealtime: 'typing' }),
    { kind: 'realtime', field: 'call' },
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict('cmd+shift+n', { ...base, excludeRealtime: 'typing' }),
    { kind: 'command', key: 'notes/new' },
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict('cmd+shift+d', { ...base, excludeRealtime: 'typing' }),
    { kind: 'disabled' },
  );
  // Re-recording its own current platform chord is allowed.
  assert.equal(
    quickCommands.findShortcutConflict('cmd+alt+shift+b', { ...base, excludeRealtime: 'typing' }),
    null,
  );

  // Other shortcuts cannot collide with default typing (platform-normalized) or custom typing.
  assert.deepEqual(
    quickCommands.findShortcutConflict('cmd+alt+shift+b', { ...base, excludeRealtime: 'call' }),
    { kind: 'realtime', field: 'typing' },
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict('ctrl+alt+shift+b', {
      ...base,
      apple: false,
      excludeLauncher: true,
    }),
    { kind: 'realtime', field: 'typing' },
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict('cmd+shift+k', {
      ...base,
      realtime: { ...base.realtime, typing: 'cmd+shift+k' },
      excludeRealtime: 'call',
    }),
    { kind: 'realtime', field: 'typing' },
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict('f7', {
      ...base,
      realtime: { ...base.realtime, typing: 'f7' },
      excludeRealtime: 'hold',
    }),
    { kind: 'realtime', field: 'typing' },
  );

  // Clearing typing frees the default chord; resetting typing is blocked if call or launcher took it.
  const clearedTakenByCall = {
    ...base,
    realtime: { typing: null, hold: 'f6', call: 'cmd+alt+shift+b' },
  };
  assert.equal(
    quickCommands.findShortcutConflict('cmd+alt+shift+b', {
      ...clearedTakenByCall,
      realtime: { typing: null, hold: 'f6', call: null },
      excludeRealtime: 'call',
    }),
    null,
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict(quickCommands.typingShortcut, {
      ...clearedTakenByCall,
      excludeRealtime: 'typing',
    }),
    { kind: 'realtime', field: 'call' },
  );
  assert.deepEqual(
    quickCommands.findShortcutConflict(quickCommands.typingShortcut, {
      ...base,
      launcher: 'cmd+alt+shift+b',
      realtime: { typing: null, hold: null, call: null },
      excludeRealtime: 'typing',
    }),
    { kind: 'launcher' },
  );
});

test('desktop control follows the Baka session capability and explains each restriction', async () => {
  const { desktopControl, live, saved } = await createDesktopRuntime({ startSession: false });
  const session = {
    backend: { kind: 'executor', selection: { executor: 'external', settings: {} } },
    permissions: { access: 'workspace_write' },
    hostCapabilities: { desktop: false, browser: true },
  };
  assert.equal(desktopControl(false, session).reason, 'Turn on screen access first.');
  assert.equal(desktopControl(true, null).disabled, true);
  assert.equal(desktopControl(true, session).disabled, false);
  assert.equal(desktopControl(true, session).checked, false);
  session.hostCapabilities.desktop = true;
  assert.equal(desktopControl(true, session).checked, true);
  assert.equal(desktopControl(false, session).disabled, true);
  const readOnly = desktopControl(true, { ...session, permissions: { access: 'read_only' } });
  assert.equal(readOnly.disabled, true);
  assert.equal(readOnly.reason, 'Desktop control is unavailable in read-only mode.');
  const limited = desktopControl(true, { ...session, hostCapabilityCeiling: { desktop: false } });
  assert.equal(limited.disabled, true);
  assert.equal(limited.reason, 'This session does not allow desktop control.');
  live.change({ enabled: true, screen: true });
  await new Promise(setImmediate);
  assert.equal(Object.hasOwn(saved.at(-1), 'desktop'), false);
});
