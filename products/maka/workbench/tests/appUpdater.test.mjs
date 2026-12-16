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
import {
  canConfigureScheduledRestart,
  createAppUpdaterWithSignal,
  DEFAULT_UPDATER_PREFERENCES,
  formatRestartTime,
  isValidRestartTime,
  normalizePreferences,
  normalizeSnapshot,
  remainingCountdownSeconds,
  RESTART_HOUR_CHOICES,
  RESTART_MINUTE_CHOICES,
  restartMinuteChoices,
  sameSnapshot,
  splitRestartTime,
} from '../app/appUpdaterCore.ts';

function makeSignal(initial) {
  let value = initial;
  const accessor = () => value;
  accessor.set = (next) => {
    value = next;
  };
  return accessor;
}

function makeSnapshot(overrides = {}) {
  return {
    channel: 'release',
    currentVersion: '0.3.0',
    canInstall: true,
    status: 'ready',
    available: {
      version: '0.4.0',
      url: 'https://example.invalid/maka-0.4.0.tar.gz',
      size: 1024,
    },
    progress: null,
    error: null,
    preferences: { ...DEFAULT_UPDATER_PREFERENCES },
    countdown: null,
    ...overrides,
  };
}

test('restart time validation, splitting, formatting and choices', () => {
  assert.equal(RESTART_HOUR_CHOICES.length, 24);
  assert.deepEqual(
    RESTART_MINUTE_CHOICES.map((c) => c.value),
    ['00', '15', '30', '45'],
  );
  assert.equal(RESTART_HOUR_CHOICES[0].value, '00');
  assert.equal(RESTART_HOUR_CHOICES[23].value, '23');
  assert.equal(restartMinuteChoices('15'), RESTART_MINUTE_CHOICES);
  assert.deepEqual(
    restartMinuteChoices('23').map((c) => c.value),
    ['00', '15', '23', '30', '45'],
  );

  for (const valid of ['00:00', '04:00', '23:45', '23:59']) {
    assert.equal(isValidRestartTime(valid), true);
  }
  for (const invalid of ['', '4:00', '24:00', '04:60', '04:00:00', 'ab:cd']) {
    assert.equal(isValidRestartTime(invalid), false);
  }

  assert.deepEqual(splitRestartTime('23:45'), { hour: '23', minute: '45' });
  assert.deepEqual(splitRestartTime('bad'), { hour: '04', minute: '00' });
  assert.equal(formatRestartTime('23', '45'), '23:45');
  assert.equal(formatRestartTime('25', '00'), '04:00');
});

test('normalizePreferences and normalizeSnapshot handle legacy snapshots safely', () => {
  assert.deepEqual(normalizePreferences(undefined), DEFAULT_UPDATER_PREFERENCES);
  assert.deepEqual(normalizePreferences({ autoCheckAndDownload: false }), {
    autoCheckAndDownload: false,
    scheduledRestartEnabled: false,
    scheduledRestartTime: '04:00',
  });
  assert.deepEqual(normalizePreferences({ scheduledRestartTime: '99:99' }), {
    autoCheckAndDownload: true,
    scheduledRestartEnabled: false,
    scheduledRestartTime: '04:00',
  });

  const legacy = normalizeSnapshot({
    channel: 'nightly',
    currentVersion: '0.3.0',
    canInstall: true,
    status: 'idle',
  });
  assert.deepEqual(legacy.preferences, DEFAULT_UPDATER_PREFERENCES);
  assert.equal(legacy.countdown, null);
});

test('sameSnapshot tracks preference and countdown changes', () => {
  const base = makeSnapshot();
  assert.equal(sameSnapshot(base, makeSnapshot()), true);
  assert.equal(
    sameSnapshot(
      base,
      makeSnapshot({
        preferences: { ...DEFAULT_UPDATER_PREFERENCES, scheduledRestartEnabled: true },
      }),
    ),
    false,
  );
  assert.equal(
    sameSnapshot(
      base,
      makeSnapshot({
        countdown: { version: '0.4.0', endsAtMs: 20_000 },
      }),
    ),
    false,
  );
});

test('remainingCountdownSeconds computes live ceiling and clamps at zero', () => {
  const cd = { version: '0.4.0', endsAtMs: 100_000 };
  assert.equal(remainingCountdownSeconds(cd, 40_000), 60);
  assert.equal(remainingCountdownSeconds(cd, 99_100), 1);
  assert.equal(remainingCountdownSeconds(cd, 100_000), 0);
  assert.equal(remainingCountdownSeconds(cd, 105_000), 0);
  assert.equal(remainingCountdownSeconds(null, 40_000), 0);
});

test('canConfigureScheduledRestart gates on channel, canInstall, and master switch', () => {
  assert.equal(canConfigureScheduledRestart(null), false);
  assert.equal(canConfigureScheduledRestart(makeSnapshot({ channel: 'dev' })), false);
  assert.equal(canConfigureScheduledRestart(makeSnapshot({ canInstall: false })), false);
  assert.equal(
    canConfigureScheduledRestart(
      makeSnapshot({
        preferences: { ...DEFAULT_UPDATER_PREFERENCES, autoCheckAndDownload: false },
      }),
    ),
    false,
  );
  assert.equal(canConfigureScheduledRestart(makeSnapshot()), true);
  assert.equal(canConfigureScheduledRestart(makeSnapshot({ channel: 'nightly' })), true);
});

test('createAppUpdaterWithSignal handles setPreferences, countdown, and cancelScheduledRestart', async () => {
  const calls = [];
  let listener = null;
  let currentServerState = makeSnapshot({
    countdown: { version: '0.4.0', endsAtMs: 500_000 },
  });

  const updater = createAppUpdaterWithSignal(
    {
      call: async (method, payload) => {
        calls.push({ method, payload });
        if (method === 'updater.state') return currentServerState;
        if (method === 'updater.setPreferences') {
          if (payload?.scheduledRestartTime === '99:99') {
            throw new Error('Scheduled restart time must be between 00:00 and 23:59.');
          }
          currentServerState = makeSnapshot({
            ...currentServerState,
            preferences: { ...currentServerState.preferences, ...payload },
          });
          return currentServerState;
        }
        if (method === 'updater.cancelScheduledRestart') {
          currentServerState = makeSnapshot({
            ...currentServerState,
            countdown: null,
          });
          return currentServerState;
        }
        return null;
      },
      on: (_event, cb) => {
        listener = cb;
        return () => {
          listener = null;
        };
      },
      openUrl: async () => {},
    },
    true,
    makeSignal,
  );

  const off = updater.init();
  await Promise.resolve();
  assert.equal(updater.countdown()?.version, '0.4.0');

  // Update preferences cleanly.
  const ok = await updater.setPreferences({
    scheduledRestartEnabled: true,
    scheduledRestartTime: '23:45',
  });
  assert.equal(ok, true);
  assert.equal(updater.preferences().scheduledRestartEnabled, true);
  assert.equal(updater.preferences().scheduledRestartTime, '23:45');
  assert.equal(updater.preferencesError(), null);

  // Invalid preference patch surfaces preferencesError without clobbering status.
  const bad = await updater.setPreferences({ scheduledRestartTime: '99:99' });
  assert.equal(bad, false);
  assert.match(updater.preferencesError() ?? '', /00:00 and 23:59/);
  assert.equal(updater.snapshot()?.status, 'ready');

  // Skip this time clears countdown and stays Ready.
  await updater.cancelScheduledRestart();
  assert.equal(updater.countdown(), null);
  assert.equal(updater.snapshot()?.status, 'ready');

  // Live push from desktop-shell updates countdown.
  listener?.(
    makeSnapshot({
      countdown: { version: '0.4.1', endsAtMs: 600_000 },
    }),
  );
  assert.equal(updater.countdown()?.version, '0.4.1');

  off();
  assert.ok(calls.some((c) => c.method === 'updater.setPreferences'));
  assert.ok(calls.some((c) => c.method === 'updater.cancelScheduledRestart'));
});

test('installAndRestart exits installing state on failure even if error message repeats', async () => {
  let listener = null;
  const serverState = makeSnapshot({ status: 'installing', error: 'swap failed' });

  const updater = createAppUpdaterWithSignal(
    {
      call: async (method) => {
        if (method === 'updater.state') return serverState;
        if (method === 'updater.installAndRestart') {
          throw new Error('swap failed');
        }
        return null;
      },
      on: (_event, cb) => {
        listener = cb;
        return () => {
          listener = null;
        };
      },
      openUrl: async () => {},
    },
    true,
    makeSignal,
  );

  const off = updater.init();
  await Promise.resolve();
  assert.equal(updater.isInstalling(), true);

  await updater.installAndRestart();
  assert.equal(updater.isInstalling(), false);
  assert.equal(updater.snapshot()?.status, 'error');
  assert.equal(updater.snapshot()?.error, 'swap failed');

  listener?.(makeSnapshot({ status: 'ready', error: null }));
  assert.equal(updater.isInstalling(), false);
  await updater.installAndRestart();
  assert.equal(updater.snapshot()?.status, 'ready');
  assert.equal(updater.snapshot()?.error, 'swap failed');

  off();
});

test('appUpdater shares one globalThis singleton across independent bundles', async () => {
  const key = Symbol.for('maka.appUpdater');
  const previousUpdater = globalThis[key];
  const previousNsh = globalThis.__makaAppUpdaterTestNsh;
  let listener = null;

  globalThis.__makaAppUpdaterTestNsh = {
    signal: makeSignal,
    openUrl: async () => {},
    platform: { idiom: 'desktop', os: 'macos' },
    host: {
      call: async (method) =>
        method === 'updater.state' ? makeSnapshot({ status: 'ready' }) : null,
      on: (_event, cb) => {
        listener = cb;
        return () => {
          listener = null;
        };
      },
    },
  };

  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier === 'nsh') return { url: 'maka-test:///nsh-updater', shortCircuit: true };
      if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
        try {
          return nextResolve(specifier, context);
        } catch {
          const base = new URL(specifier, context.parentURL);
          const tsPath = fileURLToPath(base) + '.ts';
          if (existsSync(tsPath)) return { url: pathToFileURL(tsPath).href, shortCircuit: true };
        }
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (url === 'maka-test:///nsh-updater') {
        return {
          format: 'module',
          shortCircuit: true,
          source:
            'const api = globalThis.__makaAppUpdaterTestNsh; export const { host, openUrl, platform, signal } = api;',
        };
      }
      return nextLoad(url, context);
    },
  });

  delete globalThis[key];
  try {
    const bundleA = await import('../app/appUpdater.ts?bundle=bootstrap');
    const bundleB = await import('../app/appUpdater.ts?bundle=workspace-files');

    assert.equal(bundleA.appUpdater, bundleB.appUpdater);
    assert.equal(globalThis[key], bundleA.appUpdater);

    const off = bundleA.appUpdater.init();
    await Promise.resolve();
    assert.equal(bundleB.appUpdater.isInstalling(), false);

    listener?.(makeSnapshot({ status: 'installing' }));
    assert.equal(bundleB.appUpdater.snapshot()?.status, 'installing');
    assert.equal(bundleB.appUpdater.isInstalling(), true);

    listener?.(makeSnapshot({ status: 'ready' }));
    assert.equal(bundleB.appUpdater.isInstalling(), false);
    off();
  } finally {
    hooks.deregister();
    if (previousUpdater === undefined) delete globalThis[key];
    else globalThis[key] = previousUpdater;
    if (previousNsh === undefined) delete globalThis.__makaAppUpdaterTestNsh;
    else globalThis.__makaAppUpdaterTestNsh = previousNsh;
  }
});

test('whatsNew snapshot tracks dismissWhatsNew and loadReleaseNotes via updater bridge', async () => {
  const calls = [];
  let serverState = makeSnapshot({
    currentVersion: '0.4.0',
    whatsNew: {
      currentVersion: '0.4.0',
      previousVersion: '0.3.0',
      shouldPresent: true,
      notes: null,
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0',
    },
  });

  const updater = createAppUpdaterWithSignal(
    {
      call: async (method) => {
        calls.push(method);
        if (method === 'updater.state') return serverState;
        if (method === 'updater.loadReleaseNotes') {
          serverState = {
            ...serverState,
            whatsNew: {
              ...serverState.whatsNew,
              notes: '## Highlights\n- Channels support',
            },
          };
          return serverState;
        }
        if (method === 'updater.dismissWhatsNew') {
          serverState = {
            ...serverState,
            whatsNew: {
              ...serverState.whatsNew,
              shouldPresent: false,
            },
          };
          return serverState;
        }
        return null;
      },
      on: () => () => {},
      openUrl: async () => {},
    },
    true,
    makeSignal,
  );

  const off = updater.init();
  await Promise.resolve();
  assert.equal(updater.whatsNew()?.shouldPresent, true);
  assert.equal(updater.whatsNew()?.notes, null);

  await updater.loadReleaseNotes();
  assert.equal(updater.whatsNew()?.notes, '## Highlights\n- Channels support');

  await updater.dismissWhatsNew();
  assert.equal(updater.whatsNew()?.shouldPresent, false);
  assert.deepEqual(calls, ['updater.state', 'updater.loadReleaseNotes', 'updater.dismissWhatsNew']);
  off();

  const devUpdater = createAppUpdaterWithSignal(
    {
      call: async () =>
        makeSnapshot({
          channel: 'dev',
          whatsNew: {
            currentVersion: '0.3.0',
            shouldPresent: true,
            notes: 'Ignored in dev',
            releaseUrl: 'https://github.com/apache/maka/releases',
          },
        }),
      on: () => () => {},
      openUrl: async () => {},
    },
    true,
    makeSignal,
  );
  const offDev = devUpdater.init();
  await Promise.resolve();
  assert.equal(devUpdater.whatsNew(), null);
  offDev();
});

test('sameSnapshot tracks available highlights and releaseUrl changes without regressing legacy payloads', () => {
  const base = makeSnapshot({
    status: 'available',
    available: {
      version: '0.4.0',
      url: 'https://example.invalid/maka-0.4.0.tar.gz',
      size: 1024,
      highlights: '- Faster startup',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
    },
  });
  assert.equal(sameSnapshot(base, makeSnapshot({ ...base })), true);

  const changedHighlights = makeSnapshot({
    ...base,
    available: { ...base.available, highlights: '- Faster startup\n- PDF preview' },
  });
  assert.equal(sameSnapshot(base, changedHighlights), false);

  const changedReleaseUrl = makeSnapshot({
    ...base,
    available: {
      ...base.available,
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.1-incubating',
    },
  });
  assert.equal(sameSnapshot(base, changedReleaseUrl), false);

  const withLocalized = makeSnapshot({
    ...base,
    available: {
      ...base.available,
      highlightsLocalized: { 'zh-CN': '- 启动更快' },
    },
  });
  assert.equal(sameSnapshot(base, withLocalized), false);
  assert.equal(
    sameSnapshot(
      withLocalized,
      makeSnapshot({
        ...base,
        available: {
          ...base.available,
          highlightsLocalized: { 'zh-CN': '- 启动更快' },
        },
      }),
    ),
    true,
  );

  // WhatsNew localized highlights are normalized and compared accurately.
  const normalizedLocalized = normalizeSnapshot(
    makeSnapshot({
      whatsNew: {
        currentVersion: '0.4.0',
        shouldPresent: true,
        notes: '- Faster startup',
        highlightsLocalized: {
          'zh-CN': '  - 启动更快  ',
          ja: '   ',
        },
        releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
      },
    }),
  );
  assert.deepEqual(normalizedLocalized.whatsNew?.highlightsLocalized, { 'zh-CN': '- 启动更快' });

  const changedWhatsNewLocalized = normalizeSnapshot(
    makeSnapshot({
      whatsNew: {
        currentVersion: '0.4.0',
        shouldPresent: true,
        notes: '- Faster startup',
        highlightsLocalized: { 'zh-CN': '- 启动更快\n- 侧边栏更新提示' },
        releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
      },
    }),
  );
  assert.equal(sameSnapshot(normalizedLocalized, changedWhatsNewLocalized), false);

  // Empty highlightsLocalized is consistently omitted on both available and whatsNew.
  const emptyLocalized = normalizeSnapshot(
    makeSnapshot({
      status: 'available',
      available: {
        version: '0.4.0',
        url: 'https://example.invalid/maka-0.4.0.tar.gz',
        highlightsLocalized: { 'zh-CN': '   ' },
      },
      whatsNew: {
        currentVersion: '0.4.0',
        shouldPresent: true,
        notes: '- English only',
        highlightsLocalized: {},
        releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
      },
    }),
  );
  assert.equal('highlightsLocalized' in emptyLocalized.available, false);
  assert.equal('highlightsLocalized' in emptyLocalized.whatsNew, false);

  // sameLocalizedMap uses Object.hasOwn so prototype property names cannot match falsely.
  const protoKeySnap = makeSnapshot({
    status: 'available',
    available: {
      version: '0.4.0',
      url: 'https://example.invalid/maka-0.4.0.tar.gz',
      highlightsLocalized: { toString: '- custom' },
    },
  });
  const normalKeySnap = makeSnapshot({
    status: 'available',
    available: {
      version: '0.4.0',
      url: 'https://example.invalid/maka-0.4.0.tar.gz',
      highlightsLocalized: { 'zh-CN': '- 中文' },
    },
  });
  assert.equal(sameSnapshot(protoKeySnap, normalKeySnap), false);

  // Legacy payload omitting highlights, highlightsLocalized, and releaseUrl remains equal to itself.
  const legacy = makeSnapshot({ status: 'available' });
  assert.equal(sameSnapshot(legacy, makeSnapshot({ status: 'available' })), true);
});
