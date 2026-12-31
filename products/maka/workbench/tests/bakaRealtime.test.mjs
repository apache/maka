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
  cascadeSupported = os === 'macos',
  locale = 'en',
  ttsVoices = [
    { id: 'com.apple.voice.compact.en-US.Samantha', name: 'Samantha', language: 'en-US' },
    { id: 'com.apple.voice.compact.zh-CN.Tingting', name: 'Tingting', language: 'zh-CN' },
  ],
  startSession = true,
  connections = [],
  realtimeConnections = [{ connectionId: 'local', name: 'MiniCPM' }],
  createResult = { kind: 'committed', connection: { connectionId: 'migrated' } },
} = {}) {
  const starts = [];
  const resolvedPayloads = [];
  const storedAtStart = [];
  const imports = [];
  const saved = [];
  const toasts = [];
  const sentTexts = [];
  const snapshotQueue = [];
  let waitingSnapshot = null;
  const release = Promise.withResolvers();
  const ended = Promise.withResolvers();
  const restarted = Promise.withResolvers();
  let currentStored = stored;
  const pushSnapshot = (snapshot) => {
    if (waitingSnapshot) {
      const resolve = waitingSnapshot;
      waitingSnapshot = null;
      resolve(snapshot);
      return;
    }
    snapshotQueue.push(snapshot);
  };
  const host = {
    resolveRealtimeEndpoint: (payload) => {
      resolvedPayloads.push(payload);
      if (payload.endpoint === '//evil.example/backend') {
        throw new Error('Expected a relative path or full HTTP(S)/WS(S) realtime endpoint');
      }
      return `ws://resolved/${payload.backend}${payload.endpoint ?? ''}`;
    },
    ...(cascadeSupported === null ? {} : { realtimeCascadeSupported: () => cascadeSupported }),
    ...(ttsVoices === null ? {} : { realtimeTtsVoices: () => ttsVoices }),
    realtimeCapabilities: () => ({
      minicpm: { vision: true, tools: true, userText: true, defaultModel: 'MiniCPM-o-5.5' },
      openai_live: { vision: false, tools: false, userText: false, defaultModel: 'gpt-live-1.2' },
      openai_realtime: { vision: false, tools: true, userText: true, defaultModel: 'gpt-realtime' },
      gemini_live: {
        vision: true,
        tools: true,
        userText: false,
        defaultModel: 'gemini-live-duplex-1',
      },
    }),
    startRealtime(input) {
      starts.push(input);
      storedAtStart.push(currentStored && JSON.parse(currentStored));
      if (starts.length === 2) restarted.resolve(input);
    },
    muteRealtime() {},
    sendRealtimeText: async (text) => {
      sentTexts.push(text);
    },
    nextRealtime: () => {
      if (snapshotQueue.length > 0) return Promise.resolve(snapshotQueue.shift());
      return new Promise((resolve) => {
        waitingSnapshot = resolve;
        void ended.promise.then((value) => {
          if (waitingSnapshot === resolve) {
            waitingSnapshot = null;
            resolve(value);
          }
        });
      });
    },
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
    './host': {
      createHost: () => ({
        query: async (endpoint, method, request) => {
          if (endpoint === 'agent' && method === 'realtimeConnections') return realtimeConnections;
          assert.equal(endpoint, 'settings');
          if (method === 'connections')
            return {
              kind: 'ready',
              revision: 4,
              next: null,
              defaultTarget: { connectionId: 'relay' },
              connections: connections.map(({ id, provider, enabled = true }) => ({
                enabled,
                slug: id,
                basis: { connectionId: id, revision: 1 },
                provider: { packageId: 'maka.providers', name: provider },
              })),
            };
          if (method === 'connection')
            return {
              kind: 'ready',
              target: {
                configuration: {
                  baseUrl: connections.find((c) => c.id === request.connectionId).baseUrl,
                },
              },
            };
          assert.equal(method, 'credentialStatus');
          return {
            kind: 'status',
            status: {
              configured: connections.find((c) => c.id === request.locator.connectionId).configured,
            },
          };
        },
        settingsMutation: async (endpoint, method, input) => {
          imports.push({ endpoint, method, input });
          return { reply: createResult };
        },
      }),
    },
    './settingsReply': { settingsValue: (reply) => reply },
    './quick-commands': quickCommands,
    './locale': {
      currentLocale: () => locale,
      tr: (text, args) => (args ? text.replace('{reason}', args.reason) : text),
    },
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
    URL,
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
    isCallTextActive: module.exports.isCallTextActive,
    desktopControl: module.exports.desktopControl,
    previewRealtimeEndpoint: module.exports.previewRealtimeEndpoint,
    supportsCascade: module.exports.supportsCascade,
    listSystemTtsVoices: module.exports.listSystemTtsVoices,
    resolvedPayloads,
    starts,
    sentTexts,
    pushSnapshot,
    storedAtStart,
    imports,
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
  live.change({ backend: 'openai_live', screen: false });
  opening.resolve('baka');
  await live.stop();
  assert.equal(starts.length, 0);
});

test('switching backend, changing connection or model or disabling realtime always requires a fresh user start', async () => {
  for (const patch of [
    { backend: 'openai_live', screen: false },
    { backend: 'gemini_live', screen: false },
    { connectionId: 'other' },
    { model: 'custom' },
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
  assert.equal(config.backend, 'minicpm');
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
  live.change({ backend: 'gemini_live' });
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

test('legacy realtime destinations upgrade in place and only send a connection reference', async () => {
  for (const [old, backend] of [
    ['mini', 'minicpm'],
    ['openai', 'openai_live'],
    ['gemini', 'gemini_live'],
  ]) {
    const stored = JSON.stringify({
      enabled: true,
      backend: old,
      url: old === 'mini' ? 'ws://localhost:9010/backend' : 'http://127.0.0.1:19095',
      screen: false,
      hold: 'f6',
      call: null,
    });
    const provider = old === 'openai' ? 'openai' : 'google';
    const baseUrl =
      old === 'openai'
        ? 'https://api.openai.com/v1/'
        : 'https://generativelanguage.googleapis.com/v1beta/';
    const { starts, imports, readStored } = await createDesktopRuntime({
      stored,
      connections: [
        {
          id: 'relay',
          provider: 'openai-compatible',
          baseUrl: 'https://proxy.example/v1',
          configured: true,
        },
        { id: 'custom', provider, baseUrl: 'https://other.example/v1', configured: true },
        { id: 'disabled', provider, baseUrl, enabled: false, configured: true },
        { id: 'missing', provider, baseUrl, configured: false },
        { id: 'official', provider, baseUrl, configured: true },
      ],
    });
    assert.equal(readStored().backend, backend);
    assert.equal(readStored().hold, 'f6');
    assert.equal('url' in readStored(), false);
    assert.equal('url' in starts[0].config, false);
    if (old === 'mini') {
      assert.equal(
        imports[0].input.connection.configuration.baseUrl,
        'http://localhost:9010/backend',
      );
      assert.equal(starts[0].config.connectionId, 'migrated');
    } else {
      assert.equal(imports.length, 0);
      assert.equal(readStored().connectionId, 'official');
      assert.equal(starts[0].config.connectionId, 'official');
    }
  }
});

test('switching protocols clears the previous target and trims the new model ID', async () => {
  const { live, starts } = await createDesktopRuntime({ startSession: false });
  live.change({ enabled: true, connectionId: 'old', model: 'old-model', screen: true });
  live.change({ backend: 'openai_realtime' });
  assert.equal(live.preferences().connectionId, undefined);
  assert.equal(live.preferences().model, undefined);
  live.change({ connectionId: 'gateway', model: '  voice  ' });
  live.start(true);
  assert.deepEqual(
    { ...starts[0].config },
    {
      backend: 'openai_realtime',
      connectionId: 'gateway',
      model: 'voice',
      screen: false,
      test: true,
    },
  );
});

test('legacy cloud calls without the original endpoint require a choice even after restart', async () => {
  for (const backend of ['openai', 'gemini']) {
    const stored = JSON.stringify({ enabled: true, backend, screen: true, hold: null, call: 'f6' });
    const connections = [
      {
        id: 'relay',
        provider: 'openai-compatible',
        baseUrl: 'https://relay.example/v1',
        configured: true,
      },
      {
        id: 'custom',
        provider: backend === 'openai' ? 'openai' : 'google',
        baseUrl: 'https://proxy.example/v1',
        configured: true,
      },
    ];
    const runtime = await createDesktopRuntime({ stored, connections });
    assert.equal(runtime.readStored().connectionId, null);
    assert.equal(runtime.starts.length, 0);
    const reload = await createDesktopRuntime({
      stored: JSON.stringify(runtime.readStored()),
      connections,
    });
    assert.equal(reload.starts.length, 0);
    assert.equal(reload.live.error(), 'Choose a model connection');
    reload.live.change({ connectionId: 'custom' });
    reload.live.start(true);
    assert.equal(reload.starts[0].config.connectionId, 'custom');
  }
});

test('MiniCPM migration reuses the normalized saved URL', async () => {
  const stored = JSON.stringify({
    enabled: true,
    backend: 'mini',
    url: 'ws://127.0.0.1:19095',
    screen: true,
    hold: null,
    call: null,
  });
  const { imports, starts, readStored } = await createDesktopRuntime({
    stored,
    connections: [{ id: 'existing', provider: 'modelbest', baseUrl: 'http://127.0.0.1:19095/' }],
  });
  assert.equal(imports.length, 0);
  assert.equal(readStored().connectionId, 'existing');
  assert.equal(starts[0].config.connectionId, 'existing');
});

test('MiniCPM import errors leave settings editable and cannot start an unrelated connection', async () => {
  for (const [url, kind] of [
    ['http://localhost:19095', 'revision_conflict'],
    ['https://gateway.test/?token=private', 'rejected'],
  ]) {
    const stored = JSON.stringify({
      enabled: true,
      backend: 'mini',
      url,
      screen: true,
      hold: 'f6',
      call: null,
    });
    const { live, starts, readStored } = await createDesktopRuntime({
      stored,
      startSession: false,
      createResult: { kind },
    });
    assert.equal(live.ready(), true);
    assert.match(live.error(), new RegExp(kind));
    assert.equal(live.preferences().hold, 'f6');
    assert.equal(live.preferences().backend, 'minicpm');
    assert.equal(readStored().connectionId, null);
    live.start(true);
    assert.equal(starts.length, 0);
    live.change({ connectionId: 'fixed' });
    live.start(true);
    assert.equal(starts[0].config.connectionId, 'fixed');
  }
});

test('the only realtime connection stays bound across deletion, restart and hotkey start', async () => {
  const local = await createDesktopRuntime({ startSession: false });
  local.live.change({ enabled: true, screen: true });
  await local.live.connections('minicpm');
  await new Promise(setImmediate);
  assert.equal(local.readStored().connectionId, 'local');
  const remote = await createDesktopRuntime({
    stored: JSON.stringify(local.readStored()),
    startSession: false,
    realtimeConnections: [{ connectionId: 'cloud', name: 'Remote MiniCPM' }],
  });
  await remote.live.connections('minicpm');
  remote.live.toggle();
  await new Promise(setImmediate);
  assert.equal(remote.starts[0].config.connectionId, 'local');
  assert.equal(remote.readStored().connectionId, 'local');
});

test('a first hotkey start pins the single connection before opening the microphone', async () => {
  const runtime = await createDesktopRuntime({ startSession: false });
  runtime.live.change({ enabled: true, screen: true });
  runtime.live.toggle();
  await new Promise(setImmediate);
  assert.equal(runtime.starts[0].config.connectionId, 'local');
  assert.equal(runtime.storedAtStart[0].connectionId, 'local');
});

test('endpoint override persists, clears on connection or backend switch, and delegates preview to host single source', async () => {
  const runtime = await createDesktopRuntime({ startSession: false });
  runtime.live.change({
    enabled: true,
    connectionId: 'local',
    model: 'MiniCPM-o-5.5',
    endpoint: '  /backend  ',
  });
  await new Promise(setImmediate);
  assert.equal(runtime.readStored().endpoint, '  /backend  ');
  runtime.live.start(true);
  await new Promise(setImmediate);
  assert.equal(runtime.starts[0].config.endpoint, '/backend');

  // Switching to another connection on the same backend clears stale endpoint override.
  runtime.live.change({ connectionId: 'other-conn' });
  await new Promise(setImmediate);
  assert.equal(runtime.readStored().connectionId, 'other-conn');
  assert.equal(runtime.readStored().endpoint, undefined);

  // Switching backend also clears endpoint override.
  runtime.live.change({ endpoint: '/custom' });
  await new Promise(setImmediate);
  assert.equal(runtime.readStored().endpoint, '/custom');
  runtime.live.change({ backend: 'openai_realtime' });
  await new Promise(setImmediate);
  assert.equal(runtime.readStored().endpoint, undefined);

  const ok = runtime.previewRealtimeEndpoint({
    baseUrl: 'http://127.0.0.1:19095/v1',
    backend: 'minicpm',
    model: '  MiniCPM-o-5.5  ',
    screen: true,
    endpoint: '  /backend  ',
  });
  assert.equal(ok?.kind, 'ok');
  assert.equal(ok?.url, 'ws://resolved/minicpm/backend');
  assert.equal(runtime.resolvedPayloads.length, 1);
  assert.equal(runtime.resolvedPayloads[0].baseUrl, 'http://127.0.0.1:19095/v1');
  assert.equal(runtime.resolvedPayloads[0].backend, 'minicpm');
  assert.equal(runtime.resolvedPayloads[0].model, 'MiniCPM-o-5.5');
  assert.equal(runtime.resolvedPayloads[0].screen, true);
  assert.equal(runtime.resolvedPayloads[0].endpoint, '/backend');

  const bad = runtime.previewRealtimeEndpoint({
    baseUrl: 'http://127.0.0.1:19095',
    backend: 'minicpm',
    screen: false,
    endpoint: '//evil.example/backend',
  });
  assert.equal(bad?.kind, 'error');
});

test('sendText gates on active call and userText capability and trims input', async () => {
  const runtime = await createDesktopRuntime({
    startSession: false,
    stored: JSON.stringify({
      enabled: true,
      backend: 'openai_realtime',
      connectionId: 'conn-1',
      screen: false,
      typing: null,
      hold: null,
      call: null,
    }),
  });

  assert.equal(await runtime.live.sendText('before call'), false);
  assert.deepEqual(runtime.sentTexts, []);

  runtime.live.start(false);
  await new Promise(setImmediate);
  assert.equal(await runtime.live.sendText('while connecting'), false);

  runtime.pushSnapshot({
    phase: 'listening',
    level: 0,
    latencyMs: 32,
    screen: false,
    userText: true,
    caption: '',
    error: null,
  });
  await new Promise(setImmediate);
  assert.equal(runtime.isCallTextActive(runtime.live.session(), runtime.live.state()), true);
  assert.equal(await runtime.live.sendText('   '), false);
  assert.equal(await runtime.live.sendText('  check build status  '), true);
  assert.deepEqual(runtime.sentTexts, ['check build status']);

  runtime.pushSnapshot({
    phase: 'listening',
    level: 0,
    latencyMs: 32,
    screen: false,
    userText: false,
    caption: '',
    error: null,
  });
  await new Promise(setImmediate);
  assert.equal(runtime.isCallTextActive(runtime.live.session(), runtime.live.state()), false);
  assert.equal(await runtime.live.sendText('blocked when unsupported'), false);
  assert.deepEqual(runtime.sentTexts, ['check build status']);

  runtime.ended.resolve({
    phase: 'idle',
    level: 0,
    latencyMs: null,
    screen: false,
    userText: false,
    caption: '',
    error: null,
  });
  await new Promise(setImmediate);
});

test('local voice pipeline mode preserves realtime config, persists settings, and passes mode/voice/locale on start', async () => {
  const { live, starts, saved, toasts, readStored, listSystemTtsVoices } =
    await createDesktopRuntime({
      startSession: false,
      locale: 'zh-CN',
      realtimeConnections: [],
    });

  // Default callMode is realtime for backward compatibility.
  assert.equal(live.preferences().callMode, 'realtime');
  assert.equal(listSystemTtsVoices().length, 2);

  live.change({
    enabled: true,
    connectionId: 'rt-conn',
    model: 'MiniCPM-o-5.5',
    callMode: 'cascade',
  });
  assert.equal(live.preferences().callMode, 'cascade');
  assert.equal(live.preferences().connectionId, 'rt-conn');

  // Missing explicit text connection & model blocks call start cleanly.
  live.start(false);
  await new Promise(setImmediate);
  assert.equal(starts.length, 0);
  assert.equal(toasts.at(-1)?.message, 'Choose a text model');

  // Selecting text model + OS TTS voice starts with mode=cascade, voice, locale, screen=false.
  live.change({
    cascadeConnectionId: 'openai-main',
    cascadeModel: '  gpt-4.1  ',
    cascadeVoice: 'com.apple.voice.compact.zh-CN.Tingting',
    screen: true,
  });
  live.start(false);
  await new Promise(setImmediate);
  assert.equal(starts.length, 1);
  assert.deepEqual(
    { ...starts[0].config },
    {
      mode: 'cascade',
      connectionId: 'openai-main',
      model: 'gpt-4.1',
      voice: 'com.apple.voice.compact.zh-CN.Tingting',
      locale: 'zh-CN',
      screen: false,
      test: false,
    },
  );

  // Reloading persisted preferences restores cascade fields cleanly.
  const persisted = readStored();
  assert.equal(persisted.callMode, 'cascade');
  assert.equal(persisted.cascadeConnectionId, 'openai-main');
  assert.equal(persisted.cascadeVoice, 'com.apple.voice.compact.zh-CN.Tingting');
  assert.ok(saved.length >= 2);

  const reloaded = await createDesktopRuntime({
    startSession: false,
    stored: JSON.stringify(persisted),
    locale: 'zh-TW',
  });
  assert.equal(reloaded.live.preferences().callMode, 'cascade');
  assert.equal(reloaded.live.preferences().cascadeConnectionId, 'openai-main');
  assert.equal(reloaded.live.preferences().cascadeVoice, 'com.apple.voice.compact.zh-CN.Tingting');

  // Clearing voice falls back to omitting voice (system default), and passes zh-TW locale.
  reloaded.live.change({ cascadeVoice: null });
  reloaded.live.start(false);
  await new Promise(setImmediate);
  assert.deepEqual(
    { ...reloaded.starts[0].config },
    {
      mode: 'cascade',
      connectionId: 'openai-main',
      model: 'gpt-4.1',
      locale: 'zh-TW',
      screen: false,
      test: false,
    },
  );
});

test('listSystemTtsVoices degrades gracefully when host binding is unavailable', async () => {
  const { listSystemTtsVoices } = await createDesktopRuntime({
    startSession: false,
    ttsVoices: null,
  });
  assert.deepEqual([...listSystemTtsVoices()], []);
});

test('non-macOS platforms gate cascade mode and safely fall back stored cascade prefs to realtime', async () => {
  const stored = JSON.stringify({
    enabled: true,
    callMode: 'cascade',
    backend: 'minicpm',
    connectionId: 'local',
    cascadeConnectionId: 'openai-main',
    cascadeModel: 'gpt-4.1',
    screen: false,
    typing: quickCommands.typingShortcut,
    hold: null,
    call: null,
  });
  const winRuntime = await createDesktopRuntime({
    startSession: false,
    os: 'windows',
    cascadeSupported: false,
    stored,
  });
  assert.equal(winRuntime.supportsCascade(), false);
  assert.equal(winRuntime.live.callMode(), 'realtime');
  winRuntime.live.start(false);
  await new Promise(setImmediate);
  assert.equal(winRuntime.starts.length, 1);
  assert.equal(winRuntime.starts[0].config.mode, undefined);
  assert.equal(winRuntime.starts[0].config.backend, 'minicpm');
  assert.equal(winRuntime.starts[0].config.connectionId, 'local');
});
