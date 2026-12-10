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

test('desktopQuit syncs desktop.willQuit bidirectionally and rolls back on rejected desktop.quit', async () => {
  const { createSignal } = createReactiveRuntime();
  const listeners = new Map();
  const calls = [];
  let rejectQuit = false;
  let emitBeforeReject = false;
  const bridge = {
    on(event, listener) {
      listeners.set(event, listener);
      return () => {
        if (listeners.get(event) === listener) listeners.delete(event);
      };
    },
    async call(method, payload) {
      calls.push({ method, payload });
      if (method === 'desktop.quit') {
        if (rejectQuit) {
          if (emitBeforeReject) listeners.get(DESKTOP_WILL_QUIT_EVENT)?.(true);
          throw new Error('no desktop.quit handler');
        }
        listeners.get(DESKTOP_WILL_QUIT_EVENT)?.(true);
      }
      return null;
    },
  };

  const quit = createDesktopQuitStateWithSignal(bridge, true, createSignal);
  assert.equal(quit.willQuit(), false);

  const off = quit.init();
  assert.ok(listeners.has(DESKTOP_WILL_QUIT_EVENT));

  // Bidirectional event sync: true enables suppression, false explicitly resets it.
  listeners.get(DESKTOP_WILL_QUIT_EVENT)(true);
  assert.equal(quit.willQuit(), true);
  listeners.get(DESKTOP_WILL_QUIT_EVENT)(false);
  assert.equal(quit.willQuit(), false);

  // Rejected desktop.quit (e.g. nsh dev with no handler) never latches willQuit.
  rejectQuit = true;
  await quit.requestQuit();
  assert.equal(quit.willQuit(), false);

  // Even if desktop.willQuit fired before desktop.quit rejected, rejection resets willQuit.
  emitBeforeReject = true;
  await quit.requestQuit();
  assert.equal(quit.willQuit(), false);

  // Accepted desktop.quit with host-emitted desktop.willQuit enables suppression.
  rejectQuit = false;
  await quit.requestQuit();
  assert.equal(quit.willQuit(), true);
  assert.equal(calls.filter((c) => c.method === 'desktop.quit').length, 3);

  off();
  assert.equal(listeners.has(DESKTOP_WILL_QUIT_EVENT), false);
});

test('unsupported desktopQuit does not subscribe or mask unexpected disconnects', async () => {
  const { createSignal } = createReactiveRuntime();
  let subscribed = false;
  const called = [];
  const quit = createDesktopQuitStateWithSignal(
    {
      on() {
        subscribed = true;
        return () => {};
      },
      async call(method) {
        called.push(method);
        return null;
      },
    },
    false,
    createSignal,
  );

  quit.init();
  assert.equal(subscribed, false);
  await quit.requestQuit();
  assert.equal(quit.willQuit(), false);
  assert.deepEqual(called, ['desktop.quit']);
});

test('reactive state closure: installing and willQuit suppress disconnects and rollback immediately restores notice', async () => {
  const { createSignal, effect } = createReactiveRuntime();
  const listeners = new Map();
  let rejectQuit = false;
  const bridge = {
    async call(method) {
      if (method === 'updater.state') return makeSnapshot({ status: 'ready' });
      if (method === 'updater.installAndRestart') {
        throw new Error('Could not stop Host');
      }
      if (method === 'desktop.quit') {
        listeners.get(DESKTOP_WILL_QUIT_EVENT)?.(true);
        if (rejectQuit) throw new Error('quit failed');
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
  const rawRoomError = createSignal('');
  const rawTerminalError = createSignal('');
  const rawAutomationError = createSignal('');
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
  const visibleRoomError = () => (expected() ? '' : rawRoomError());
  const visibleTerminalError = () => (expected() ? '' : rawTerminalError());
  const visibleAutomationError = () => (expected() ? '' : rawAutomationError());

  // 1. Update starts installing -> Host stops -> all disconnect warnings suppressed
  listeners.get('updater.state')(makeSnapshot({ status: 'installing' }));
  updateError.set(new Error('Host stream closed'));
  rawGoalError.set('Goal updates disconnected. Reconnecting…');
  rawDiscoveryError.set('Discovery updates disconnected');
  rawRoomError.set('Room updates disconnected');
  rawTerminalError.set('Terminal list disconnected');
  rawAutomationError.set('Could not load automations.');

  assert.equal(toastVisible.at(-1), false);
  assert.equal(visibleGoalError(), '');
  assert.equal(visibleDiscoveryError(), '');
  assert.equal(visibleRoomError(), '');
  assert.equal(visibleTerminalError(), '');
  assert.equal(visibleAutomationError(), '');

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
    assert.equal(visibleRoomError(), 'Room updates disconnected');
    assert.equal(visibleTerminalError(), 'Terminal list disconnected');
    assert.equal(visibleAutomationError(), 'Could not load automations.');
  }

  // 3. RPC rejection during installAndRestart never leaves status stuck on installing
  listeners.get('updater.state')(
    makeSnapshot({ status: 'installing', error: 'Could not stop Host' }),
  );
  assert.equal(toastVisible.at(-1), false);
  await updater.installAndRestart();
  assert.equal(updater.snapshot()?.status, 'error');
  assert.equal(toastVisible.at(-1), true);

  // 4. desktop.willQuit=true suppresses disconnect; desktop.willQuit=false restores it immediately
  listeners.get(DESKTOP_WILL_QUIT_EVENT)(true);
  assert.equal(toastVisible.at(-1), false);
  assert.equal(visibleRoomError(), '');
  assert.equal(visibleTerminalError(), '');
  assert.equal(visibleAutomationError(), '');

  listeners.get(DESKTOP_WILL_QUIT_EVENT)(false);
  assert.equal(toastVisible.at(-1), true);
  assert.equal(visibleRoomError(), 'Room updates disconnected');
  assert.equal(visibleTerminalError(), 'Terminal list disconnected');
  assert.equal(visibleAutomationError(), 'Could not load automations.');

  // 5. Rejected desktop.quit rolls back willQuit and immediately restores disconnect notice
  rejectQuit = true;
  await quit.requestQuit();
  assert.equal(quit.willQuit(), false);
  assert.equal(toastVisible.at(-1), true);
  assert.equal(visibleGoalError(), 'Goal updates disconnected. Reconnecting…');
});
