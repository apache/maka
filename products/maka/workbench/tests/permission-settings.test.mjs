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

const modules = {
  nsh: 'export function signal(v){return Object.assign(()=>v,{set(n){v=n;}})}',
  './locale': 'export const tr=(key,args)=>args?key.replace("{permission}",args.permission):key',
};
const hook = registerHooks({
  resolve(specifier, context, next) {
    return Object.hasOwn(modules, specifier)
      ? {
          url: 'data:text/javascript,' + encodeURIComponent(modules[specifier]),
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { createNotificationPermissionRow, createPermissionSettings, statusLabel } = await import(
  '../app/permissionSettingsState.ts'
);
hook.deregister();
const flush = () => new Promise((resolve) => setImmediate(resolve));

function setup(local = true) {
  const calls = [];
  const client = {
    desktopPermissionSettings: async () => {
      calls.push('desktop');
      return {
        supported: true,
        microphone: 'denied',
        accessibility: 'missing',
        screen_recording: 'missing',
      };
    },
    hostPermissionSettings: async () => {
      calls.push('host');
      return { local, status: { supported: true, grants: [] } };
    },
    performPermissionSetting: async (...args) => {
      calls.push(args);
    },
  };
  return { owner: createPermissionSettings(client), calls, client };
}
test('opening and foreground refresh only read status, including after a request', async () => {
  const { owner, calls } = setup();
  owner.activate();
  await flush();
  await owner.refresh();
  assert.deepEqual(calls, ['desktop', 'host', 'desktop', 'host']);
  await owner.act('desktop', 'request', 'accessibility');
  assert.equal(owner.desktop().accessibility, 'missing');
  assert.deepEqual(calls.slice(-3), [['desktop', 'request', 'accessibility'], 'desktop', 'host']);
  await owner.act('desktop', 'open', 'microphone');
  assert.equal(owner.desktop().microphone, 'denied');
  assert.deepEqual(calls.slice(-3), [['desktop', 'open', 'microphone'], 'desktop', 'host']);
  owner.deactivate();
  await owner.refresh();
  assert.equal(owner.desktop(), null);
});
test('remote Host offers no local actions', async () => {
  const { owner, calls } = setup(false);
  owner.activate();
  await flush();
  await owner.reveal('host');
  for (const action of ['open', 'request']) await owner.act('host', action, 'accessibility');
  assert.deepEqual(calls, ['desktop', 'host']);
});
test('file rows are settings-only and failed links name the manual path', async () => {
  assert.deepEqual(
    ['unknown', 'denied', 'granted', 'restricted', 'notDetermined', true, false].map(statusLabel),
    [
      'Unknown',
      'Denied',
      'Allowed',
      'Restricted',
      'Not requested',
      'Allowed',
      'permissionSetup.notEnabled',
    ],
  );
  const { owner, client } = setup();
  client.performPermissionSetting = async () => {
    throw Error('open failed');
  };
  owner.activate();
  await flush();
  await owner.act('desktop', 'open', 'disk');
  assert.match(owner.actionError(), /Privacy & Security → Full disk access/);
});
test('late observations cannot restore an old Host after leaving', async () => {
  const { owner, client } = setup();
  let resolve;
  client.hostPermissionSettings = () =>
    new Promise((done) => {
      resolve = done;
    });
  owner.activate();
  owner.deactivate();
  resolve({ local: true });
  await flush();
  assert.equal(owner.host(), null);
});

test('only the selected grant is polled until effective or dismissed', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { owner, calls, client } = setup();
  let result = 'missing';
  client.observePermissionSetting = async (subject, grant) => {
    calls.push(['observe', subject, grant]);
    return result;
  };
  client.desktopPermissionSettings = async () => ({
    supported: true,
    accessibility: 'missing',
    screen_recording: 'missing',
    canRestart: true,
  });
  owner.activate();
  await flush();
  t.mock.timers.tick(2500);
  await owner.act('desktop', 'open', 'screen_recording');
  calls.length = 0;
  t.mock.timers.tick(1250);
  await flush();
  assert.deepEqual(calls, [['observe', 'desktop', 'screen_recording']]);
  // Missing grants must not trigger restart just because System Settings was opened.
  await owner.act('desktop', 'restart', 'screen_recording');
  assert.ok(!calls.some((c) => Array.isArray(c) && c[1] === 'restart'));
  // A live grant flips directly to effective and closes the guide without restarting.
  result = 'effective';
  t.mock.timers.tick(1250);
  await flush();
  assert.equal(owner.desktop().screen_recording, 'effective');
  calls.length = 0;
  t.mock.timers.tick(5000);
  assert.deepEqual(calls, []);
  await owner.act('desktop', 'open', 'accessibility');
  owner.deactivate();
  calls.length = 0;
  t.mock.timers.tick(5000);
  await flush();
  assert.deepEqual(calls, []);
});

test('desktop restart is allowed only when a grant is observed as pendingRestart', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { owner, calls, client } = setup();
  let state = 'missing';
  client.desktopPermissionSettings = async () => ({
    supported: true,
    accessibility: 'effective',
    screen_recording: state,
    canRestart: true,
  });
  client.observePermissionSetting = async () => state;
  owner.activate();
  await flush();
  await owner.act('desktop', 'open', 'screen_recording');
  state = 'pendingRestart';
  t.mock.timers.tick(1250);
  await flush();
  assert.equal(owner.desktop().screen_recording, 'pendingRestart');
  assert.deepEqual(calls.at(-1), ['desktop', 'end', 'screen_recording']);
  calls.length = 0;
  t.mock.timers.tick(5000);
  await flush();
  assert.deepEqual(calls, []);
  await owner.act('desktop', 'restart', 'screen_recording');
  assert.deepEqual(calls[0], ['desktop', 'restart', 'screen_recording']);
  owner.deactivate();
});

test('microphone and remote settings never start a local guide or offer a restart', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { owner, client, calls } = setup(false);
  client.observePermissionSetting = async () => assert.fail('unexpected preflight');
  owner.activate();
  await flush();
  await owner.act('desktop', 'open', 'microphone');
  calls.length = 0;
  await owner.act('host', 'open', 'screen_recording');
  await owner.act('host', 'restart', 'screen_recording');
  await owner.act('desktop', 'restart', 'microphone');
  t.mock.timers.tick(5000);
  await flush();
  assert.deepEqual(calls, []);
  owner.deactivate();
});

test('an already granted Settings guide survives foreground refresh and observation', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { owner, client, calls } = setup();
  client.desktopPermissionSettings = async () => ({
    supported: true,
    accessibility: 'effective',
    screen_recording: 'missing',
  });
  client.observePermissionSetting = async () => 'effective';
  owner.activate();
  await flush();
  await owner.act('desktop', 'open', 'accessibility');
  await owner.refresh();
  t.mock.timers.tick(1250);
  await flush();
  assert.deepEqual(calls.filter(Array.isArray), [['desktop', 'open', 'accessibility']]);
  owner.deactivate();
});
test('an unanswered request never opens settings and releases its guide on expiry', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { owner, client, calls } = setup();
  client.observePermissionSetting = async () => 'missing';
  owner.activate();
  await flush();
  await owner.act('desktop', 'request', 'accessibility');
  t.mock.timers.tick(1750);
  await flush();
  t.mock.timers.tick(1250);
  await flush();
  for (let i = 0; i < 32; i++) {
    t.mock.timers.tick(1250);
    await flush();
  }
  assert.deepEqual(calls.filter(Array.isArray), [
    ['desktop', 'request', 'accessibility'],
    ['desktop', 'end', 'accessibility'],
  ]);
  owner.deactivate();
});

test('Host pending propagation keeps the guide until the resident Host observes the grant', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { owner, client, calls } = setup();
  let effective = false;
  client.hostPermissionSettings = async () => ({
    local: true,
    status: {
      grants: [{ grant: 'accessibility', state: effective ? 'effective' : 'pendingHost' }],
    },
  });
  client.observePermissionSetting = async () => (effective ? 'effective' : 'pendingHost');
  owner.activate();
  await flush();
  await owner.act('host', 'open', 'accessibility');
  t.mock.timers.tick(1250);
  await flush();
  assert.deepEqual(calls.filter(Array.isArray), [['host', 'open', 'accessibility']]);
  effective = true;
  t.mock.timers.tick(1250);
  await flush();
  assert.deepEqual(calls.at(-1), ['host', 'end', 'accessibility']);
  owner.deactivate();
});

test('revealing the local Host never reads permission status', async () => {
  const { owner, client, calls } = setup();
  client.revealPermissionApplication = async (host) => calls.push(['reveal', host]);
  owner.activate();
  await flush();
  calls.length = 0;
  await owner.reveal('host');
  assert.deepEqual(calls, [['reveal', true]]);
  owner.deactivate();
});

test('leaving the page abandons an unanswered microphone request', async () => {
  const { owner, client, calls } = setup();
  let cancel;
  client.performPermissionSetting = () =>
    new Promise((_, reject) => {
      cancel = reject;
    });
  client.cancelMicrophoneRequest = () => cancel(Error('closed'));
  owner.activate();
  await flush();
  const request = owner.act('desktop', 'request', 'microphone');
  owner.deactivate();
  await request;
  assert.equal(owner.busy(), false);
  assert.equal(owner.actionError(), '');
  assert.deepEqual(calls, ['desktop', 'host']);
});

test('repeat Host requests give the manual next step without opening Settings', async () => {
  const { owner, calls } = setup();
  owner.activate();
  await flush();
  await owner.act('host', 'request', 'accessibility');
  await owner.act('host', 'request', 'accessibility');
  assert.equal(owner.nextStep(), 'accessibility');
  assert.ok(!calls.some((call) => Array.isArray(call) && call[1] === 'open'));
  owner.deactivate();
});

test('an old guide finishes closing before the same grant opens again', async () => {
  const { owner, client, calls } = setup();
  let finish;
  client.performPermissionSetting = async (...args) => {
    calls.push(args);
    if (args[1] === 'end')
      await new Promise((resolve) => {
        finish = resolve;
      });
  };
  owner.activate();
  await flush();
  await owner.act('desktop', 'open', 'accessibility');
  const again = owner.act('desktop', 'open', 'accessibility');
  assert.deepEqual(calls.at(-1), ['desktop', 'end', 'accessibility']);
  finish();
  await again;
  assert.deepEqual(
    calls.filter(Array.isArray).map((call) => call[1]),
    ['open', 'end', 'open'],
  );
  owner.deactivate();
  finish();
});

test('notification settings open calls desktop open without polling or optimistic grant, and falls back on error', async () => {
  const { owner, client, calls } = setup();
  let notificationStatus = 'denied';
  let permissionReads = 0;
  let requestCalls = 0;
  const row = createNotificationPermissionRow(owner, {
    permission: async () => {
      permissionReads += 1;
      return notificationStatus;
    },
    requestPermission: async () => {
      requestCalls += 1;
      return notificationStatus;
    },
  });

  owner.activate();
  await flush();
  await row.update();

  assert.equal(row.status(), 'denied');
  assert.equal(row.statusKey(), 'Denied');
  assert.equal(row.descriptionKey(), 'permissionSettings.notificationsDenied');
  assert.equal(row.requestable(), false);
  assert.equal(row.blocked(), true);
  assert.equal(row.canOpenSettings(), true);
  assert.equal(row.settingsTone(), 'primary');

  calls.length = 0;
  await row.openSettings();
  assert.deepEqual(calls, [['desktop', 'open', 'notifications'], 'desktop', 'host']);
  assert.equal(row.status(), 'denied');
  assert.equal(requestCalls, 0);
  assert.equal(owner.actionError(), '');

  // Ignore unsupported host/request actions for notifications.
  calls.length = 0;
  await owner.act('host', 'open', 'notifications');
  await owner.act('desktop', 'request', 'notifications');
  assert.deepEqual(calls, []);

  // Re-reading after the user grants notifications in System Settings updates the row.
  notificationStatus = 'granted';
  await row.update();
  assert.equal(permissionReads, 2);
  assert.equal(row.status(), 'granted');
  assert.equal(row.statusKey(), 'Allowed');
  assert.equal(row.descriptionKey(), 'permissionSettings.notificationsPurpose');
  assert.equal(row.settingsTone(), 'quiet');

  // Opening System Settings failure surfaces the Notifications manual path.
  client.performPermissionSetting = async () => {
    throw Error('open failed');
  };
  await row.openSettings();
  assert.equal(owner.actionError(), 'Open System Settings → Notifications.');
  owner.deactivate();
});

test('notification row states align button visibility and hide macOS Settings link when unsupported', async () => {
  const { owner, client, calls } = setup();
  let current = 'default';
  let requested = 0;
  const row = createNotificationPermissionRow(owner, {
    permission: async () => current,
    requestPermission: async () => {
      requested += 1;
      current = 'denied';
      return current;
    },
  });

  owner.activate();
  await flush();

  // Default (not requested): primary Allow in slot 1, quiet Settings in slot 2.
  await row.update();
  assert.equal(row.requestable(), true);
  assert.equal(row.blocked(), false);
  assert.equal(row.canOpenSettings(), true);
  assert.equal(row.settingsTone(), 'quiet');

  // Pressing Allow invokes Notifications.requestPermission and transitions to denied.
  await row.update(true);
  assert.equal(requested, 1);
  assert.equal(row.status(), 'denied');
  assert.equal(row.requestable(), false);
  assert.equal(row.blocked(), true);
  assert.equal(row.settingsTone(), 'primary');

  // Unavailable on macOS: status text + quiet Settings link.
  current = 'unavailable';
  await row.update();
  assert.equal(row.statusKey(), 'Unavailable');
  assert.equal(row.requestable(), false);
  assert.equal(row.canOpenSettings(), true);
  assert.equal(row.settingsTone(), 'quiet');

  // Non-macOS desktop (supported: false): hide Settings link and ignore openSettings().
  client.desktopPermissionSettings = async () => ({ supported: false });
  await owner.refresh();
  calls.length = 0;
  for (const state of ['default', 'denied', 'granted', 'unavailable']) {
    current = state;
    await row.update();
    assert.equal(row.canOpenSettings(), false);
    await row.openSettings();
  }
  assert.deepEqual(calls, []);
  owner.deactivate();
});
