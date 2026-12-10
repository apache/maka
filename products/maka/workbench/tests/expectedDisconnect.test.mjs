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
import { createAppUpdaterWithSignal, DEFAULT_UPDATER_PREFERENCES } from '../app/appUpdaterCore.ts';
import {
  createDesktopQuitStateWithSignal,
  DESKTOP_WILL_QUIT_EVENT,
  isExpectedDisconnect,
  isUnexpectedDisconnect,
} from '../app/expectedDisconnectCore.ts';

function createReactiveRuntime() {
  let currentObserver = null;
  const createSignal = (initial) => {
    let value = initial;
    const listeners = new Set();
    const accessor = () => {
      if (currentObserver) listeners.add(currentObserver);
      return value;
    };
    accessor.set = (next) => {
      value = next;
      for (const listener of [...listeners]) listener();
    };
    return accessor;
  };
  const effect = (fn) => {
    const run = () => {
      const prev = currentObserver;
      currentObserver = run;
      try {
        fn();
      } finally {
        currentObserver = prev;
      }
    };
    run();
  };
  return { createSignal, effect };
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

test('isExpectedDisconnect matches only installing updates or intentional quit', () => {
  const unexpectedStatuses = [
    undefined,
    null,
    'idle',
    'upToDate',
    'checking',
    'available',
    'downloading',
    'ready',
    'error',
  ];

  for (const updaterStatus of unexpectedStatuses) {
    assert.equal(
      isExpectedDisconnect({ updaterStatus, willQuit: false }),
      false,
      `status=${String(updaterStatus)} should not suppress disconnects`,
    );
    assert.equal(
      isUnexpectedDisconnect(new Error('host_disconnected'), { updaterStatus, willQuit: false }),
      true,
      `status=${String(updaterStatus)} should report real disconnects`,
    );
    assert.equal(
      isUnexpectedDisconnect(null, { updaterStatus, willQuit: false }),
      false,
      'null error never reports a disconnect',
    );
  }

  assert.equal(isExpectedDisconnect({ updaterStatus: 'installing', willQuit: false }), true);
  assert.equal(
    isUnexpectedDisconnect(new Error('host_disconnected'), {
      updaterStatus: 'installing',
      willQuit: false,
    }),
    false,
  );

  for (const updaterStatus of [...unexpectedStatuses, 'installing']) {
    assert.equal(isExpectedDisconnect({ updaterStatus, willQuit: true }), true);
    assert.equal(
      isUnexpectedDisconnect(new Error('host_disconnected'), { updaterStatus, willQuit: true }),
      false,
    );
  }
});

test('desktopQuit listens to desktop.willQuit and marks willQuit synchronously on requestQuit', () => {
  const { createSignal } = createReactiveRuntime();
  const listeners = new Map();
  const posted = [];
  const bridge = {
    on(event, listener) {
      listeners.set(event, listener);
      return () => {
        if (listeners.get(event) === listener) listeners.delete(event);
      };
    },
    post(method, payload) {
      posted.push({ method, payload });
    },
  };

  const quit = createDesktopQuitStateWithSignal(bridge, true, createSignal);
  assert.equal(quit.willQuit(), false);

  const off = quit.init();
  assert.ok(listeners.has(DESKTOP_WILL_QUIT_EVENT));

  listeners.get(DESKTOP_WILL_QUIT_EVENT)(false);
  assert.equal(quit.willQuit(), false);

  listeners.get(DESKTOP_WILL_QUIT_EVENT)(true);
  assert.equal(quit.willQuit(), true);

  off();
  assert.equal(listeners.has(DESKTOP_WILL_QUIT_EVENT), false);

  const quitByMenu = createDesktopQuitStateWithSignal(bridge, true, createSignal);
  quitByMenu.requestQuit();
  assert.equal(quitByMenu.willQuit(), true);
  assert.deepEqual(posted, [{ method: 'desktop.quit', payload: undefined }]);
});

test('unsupported desktopQuit does not subscribe or mask unexpected disconnects', () => {
  const { createSignal } = createReactiveRuntime();
  let subscribed = false;
  const posted = [];
  const quit = createDesktopQuitStateWithSignal(
    {
      on() {
        subscribed = true;
        return () => {};
      },
      post(method) {
        posted.push(method);
      },
    },
    false,
    createSignal,
  );

  quit.init();
  assert.equal(subscribed, false);
  quit.requestQuit();
  assert.equal(quit.willQuit(), false);
  assert.deepEqual(posted, ['desktop.quit']);
});

test('reactive state closure: installing suppresses disconnect and failed rollback immediately restores notice', async () => {
  const { createSignal, effect } = createReactiveRuntime();
  const listeners = new Map();
  const bridge = {
    async call(method) {
      if (method === 'updater.state') return makeSnapshot({ status: 'ready' });
      if (method === 'updater.installAndRestart') {
        throw new Error('Could not stop Host');
      }
      return null;
    },
    on(event, listener) {
      listeners.set(event, listener);
      return () => {
        if (listeners.get(event) === listener) listeners.delete(event);
      };
    },
    async openUrl() {},
  };

  const updater = createAppUpdaterWithSignal(bridge, true, createSignal);
  const quit = createDesktopQuitStateWithSignal(bridge, true, createSignal);
  updater.init();
  quit.init();
  await Promise.resolve();

  const updateError = createSignal(null);
  const rawGoalError = createSignal('');
  const rawDiscoveryError = createSignal('');
  const toastVisible = [];

  const expected = () => {
    const updaterStatus = updater.snapshot()?.status;
    const willQuit = quit.willQuit();
    return isExpectedDisconnect({ updaterStatus, willQuit });
  };

  effect(() => {
    const reason = updateError();
    toastVisible.push(reason != null && !expected());
  });

  const visibleGoalError = () => (expected() ? '' : rawGoalError());
  const visibleDiscoveryError = () => (expected() ? '' : rawDiscoveryError());

  // 1. Update starts installing -> Host stops -> all disconnect warnings suppressed
  listeners.get('updater.state')(makeSnapshot({ status: 'installing' }));
  updateError.set(new Error('Host stream closed'));
  rawGoalError.set('Goal updates disconnected. Reconnecting…');
  rawDiscoveryError.set('Discovery updates disconnected');

  assert.equal(toastVisible.at(-1), false);
  assert.equal(visibleGoalError(), '');
  assert.equal(visibleDiscoveryError(), '');

  // 2. Update fails and rolls back to ready / error / idle while still disconnected -> notice immediately restored
  for (const fallbackStatus of ['ready', 'error', 'idle']) {
    listeners.get('updater.state')(makeSnapshot({ status: 'installing' }));
    assert.equal(toastVisible.at(-1), false);

    listeners.get('updater.state')(
      makeSnapshot({
        status: fallbackStatus,
        error: fallbackStatus === 'error' ? 'swap failed' : null,
      }),
    );
    assert.equal(
      toastVisible.at(-1),
      true,
      `rollback to ${fallbackStatus} must restore disconnect toast`,
    );
    assert.equal(visibleGoalError(), 'Goal updates disconnected. Reconnecting…');
    assert.equal(visibleDiscoveryError(), 'Discovery updates disconnected');
  }

  // 3. RPC rejection during installAndRestart never leaves status stuck on installing
  listeners.get('updater.state')(
    makeSnapshot({ status: 'installing', error: 'Could not stop Host' }),
  );
  assert.equal(toastVisible.at(-1), false);
  await updater.installAndRestart();
  assert.equal(updater.snapshot()?.status, 'error');
  assert.equal(toastVisible.at(-1), true);

  // 4. Intentional quit suppresses disconnect notice
  listeners.get(DESKTOP_WILL_QUIT_EVENT)(true);
  assert.equal(toastVisible.at(-1), false);
  assert.equal(visibleGoalError(), '');
  assert.equal(visibleDiscoveryError(), '');
});
