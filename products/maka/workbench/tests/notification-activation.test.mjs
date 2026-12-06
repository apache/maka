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
import { setTimeout as delay } from 'node:timers/promises';
import {
  createNotificationOpenController,
  createNotificationPressCoordinator,
  resolveKnownSessionKind,
  resolveSessionWindowTitle,
} from '../app/notificationActivation.ts';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('notification press commits open before focusing main window', async () => {
  const events = [];
  const opening = deferred();
  const coordinator = createNotificationPressCoordinator({
    open(id) {
      events.push('open:' + id);
      return opening.promise.then(() => {
        events.push('committed:' + id);
      });
    },
    focus() {
      events.push('focus');
    },
    timeoutMs: 200,
  });

  const done = coordinator.press('s1');
  assert.deepEqual(events, ['open:s1']);

  opening.resolve(true);
  await done;
  assert.deepEqual(events, ['open:s1', 'committed:s1', 'focus']);
  coordinator.dispose();
});

test('notification press still focuses main window on open rejection, sync throw, or false result', async () => {
  for (const mode of ['reject', 'throw', 'false']) {
    let focusCount = 0;
    const coordinator = createNotificationPressCoordinator({
      open() {
        if (mode === 'throw') throw new Error('boom');
        if (mode === 'reject') return Promise.reject(new Error('fail'));
        return Promise.resolve(false);
      },
      focus() {
        focusCount += 1;
      },
      timeoutMs: 200,
    });

    await coordinator.press('s1');
    assert.equal(focusCount, 1, 'expected focus once for mode=' + mode);
    coordinator.dispose();
  }
});

test('notification press focuses via bounded timeout when open hangs and never double-focuses', async () => {
  let focusCount = 0;
  const hanging = deferred();
  const coordinator = createNotificationPressCoordinator({
    open: () => hanging.promise,
    focus() {
      focusCount += 1;
    },
    timeoutMs: 25,
  });

  const done = coordinator.press('s-slow');
  assert.equal(focusCount, 0);

  await delay(50);
  assert.equal(focusCount, 1);

  hanging.resolve(true);
  await done;
  assert.equal(focusCount, 1, 'late settlement after timeout must not focus twice');
  coordinator.dispose();
});

test('rapid notification clicks suppress stale focus and stale open completion', async () => {
  const events = [];
  const openA = deferred();
  const openB = deferred();
  const openedIds = [];

  const controller = createNotificationOpenController({
    isAlive: () => true,
    readySurface: () => 'surface',
    withLeaveGuard: (after) => {
      after();
      return true;
    },
    openSession(_surface, id) {
      events.push('start:' + id);
      return id === 'a' ? openA.promise : openB.promise;
    },
    onOpened(id) {
      openedIds.push(id);
      events.push('opened:' + id);
    },
    onError(reason) {
      events.push('error:' + String(reason));
    },
  });

  const coordinator = createNotificationPressCoordinator({
    open: (id) => controller.open(id),
    focus() {
      events.push('focus');
    },
    timeoutMs: 200,
  });

  const pressA = coordinator.press('a');
  const pressB = coordinator.press('b');

  // Even if older request A resolves first as true, it must neither mutate UI nor focus early.
  openA.resolve(true);
  await pressA;
  assert.deepEqual(openedIds, []);
  assert.equal(events.includes('focus'), false);

  openB.resolve(true);
  await pressB;
  assert.deepEqual(openedIds, ['b']);
  assert.deepEqual(events, ['start:a', 'start:b', 'opened:b', 'focus']);

  coordinator.dispose();
  controller.dispose();
});

test('queued notification during reload keeps only latest click and focuses after flush', async () => {
  let ready = false;
  const opened = [];
  const focused = [];
  let pendingFlag = false;

  const controller = createNotificationOpenController({
    isAlive: () => true,
    readySurface: () => (ready ? 'surface' : null),
    withLeaveGuard: (after) => {
      after();
      return true;
    },
    async openSession(_surface, id) {
      opened.push(id);
      return true;
    },
    onOpened() {},
    onError() {},
    onPendingChange: (pending) => {
      pendingFlag = pending;
    },
  });

  const coordinator = createNotificationPressCoordinator({
    open: (id) => controller.open(id),
    focus: () => focused.push('focus'),
    timeoutMs: 200,
  });

  const p1 = coordinator.press('old');
  assert.equal(pendingFlag, true);
  const p2 = coordinator.press('new');
  await p1;
  assert.deepEqual(focused, []);

  ready = true;
  controller.flush();
  await p2;
  assert.equal(pendingFlag, false);
  assert.deepEqual(opened, ['new']);
  assert.deepEqual(focused, ['focus']);

  coordinator.dispose();
  controller.dispose();
});

test('dirty automations leave guard focuses window immediately and ignores superseded confirmation', async () => {
  const callbacks = [];
  const opened = [];
  const focused = [];

  const controller = createNotificationOpenController({
    isAlive: () => true,
    readySurface: () => 'surface',
    withLeaveGuard(after) {
      callbacks.push(after);
      return false;
    },
    async openSession(_surface, id) {
      opened.push(id);
      return true;
    },
    onOpened() {},
    onError() {},
  });

  const coordinator = createNotificationPressCoordinator({
    open: (id) => controller.open(id),
    focus: () => focused.push('focus'),
    timeoutMs: 200,
  });

  await coordinator.press('first');
  assert.deepEqual(focused, ['focus']);
  assert.deepEqual(opened, []);

  // Second click supersedes the first pending leave-guard confirmation.
  await coordinator.press('second');
  callbacks[0]();
  assert.deepEqual(opened, [], 'stale leave-guard callback must not open superseded session');

  callbacks[1]();
  await Promise.resolve();
  assert.deepEqual(opened, ['second']);

  coordinator.dispose();
  controller.dispose();
});

test('dispose cancels pending focus timer cleanly', async () => {
  let focusCount = 0;
  const pending = deferred();
  const coordinator = createNotificationPressCoordinator({
    open: () => pending.promise,
    focus: () => {
      focusCount += 1;
    },
    timeoutMs: 20,
  });

  const done = coordinator.press('s1');
  coordinator.dispose();
  await delay(40);
  pending.resolve(true);
  await done;
  assert.equal(focusCount, 0);
});

test('resolveKnownSessionKind hits local catalogs, bot metadata, and open session before falling back', () => {
  const sources = {
    catalogs: [
      [{ id: 'browsed-1', kind: 'agent', title: 'Browsed' }],
      [{ id: 'notif-room', kind: 'room', title: 'Team Room' }],
      [{ id: 'waiting-child', kind: 'agent', title: 'Child' }],
    ],
    botSessionId: 'bot-1',
    botHead: { sessionId: 'bot-head-2', isBot: true },
    openSessionId: 'open-3',
  };

  assert.equal(resolveKnownSessionKind('browsed-1', sources), 'agent');
  assert.equal(resolveKnownSessionKind('notif-room', sources), 'room');
  assert.equal(resolveKnownSessionKind('waiting-child', sources), 'agent');
  assert.equal(resolveKnownSessionKind('bot-1', sources), 'agent');
  assert.equal(resolveKnownSessionKind('bot-head-2', sources), 'agent');
  assert.equal(resolveKnownSessionKind('open-3', sources), 'agent');
  assert.equal(resolveKnownSessionKind('unknown-id', sources), null);
});

test('resolveSessionWindowTitle preserves known title during conversation switch without affecting empty state', () => {
  const titles = new Map([
    ['s1', 'First chat'],
    ['s2', 'Second chat'],
  ]);
  const knownTitle = (id) => titles.get(id) ?? null;

  assert.equal(
    resolveSessionWindowTitle({
      automationsOpen: true,
      automationsTitle: 'Automations',
      selectedSessionId: 's1',
      activeHandle: { sessionId: 's1', title: () => 'First chat' },
      knownTitle,
    }),
    'Automations',
  );

  assert.equal(
    resolveSessionWindowTitle({
      automationsOpen: false,
      automationsTitle: 'Automations',
      selectedSessionId: null,
      activeHandle: null,
      knownTitle,
    }),
    null,
  );

  assert.equal(
    resolveSessionWindowTitle({
      automationsOpen: false,
      automationsTitle: 'Automations',
      selectedSessionId: 's2',
      activeHandle: null,
      knownTitle,
    }),
    'Second chat',
  );

  assert.equal(
    resolveSessionWindowTitle({
      automationsOpen: false,
      automationsTitle: 'Automations',
      selectedSessionId: 's2',
      activeHandle: { sessionId: 's1', title: () => 'First chat' },
      knownTitle,
    }),
    'Second chat',
  );

  assert.equal(
    resolveSessionWindowTitle({
      automationsOpen: false,
      automationsTitle: 'Automations',
      selectedSessionId: 's2',
      activeHandle: { sessionId: 's2', title: () => null },
      knownTitle,
    }),
    'Second chat',
  );

  assert.equal(
    resolveSessionWindowTitle({
      automationsOpen: false,
      automationsTitle: 'Automations',
      selectedSessionId: 's2',
      activeHandle: { sessionId: 's2', title: () => 'Renamed chat' },
      knownTitle,
    }),
    'Renamed chat',
  );

  assert.equal(
    resolveSessionWindowTitle({
      automationsOpen: false,
      automationsTitle: 'Automations',
      selectedSessionId: 'unknown',
      activeHandle: null,
      knownTitle,
    }),
    null,
  );
});
