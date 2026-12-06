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
  isKnownBotSession,
  resolveKnownSessionKind,
  resolveKnownSessionTitle,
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

test('re-entrant dispose or press inside options.open leaves no orphan timer or duplicate focus', async () => {
  let focusAfterDispose = 0;
  let coordinatorA;
  coordinatorA = createNotificationPressCoordinator({
    open() {
      coordinatorA.dispose();
      return Promise.reject(new Error('ignored after dispose'));
    },
    focus() {
      focusAfterDispose += 1;
    },
    timeoutMs: 20,
  });
  await coordinatorA.press('a');
  await delay(40);
  assert.equal(focusAfterDispose, 0);

  let focusEvents = 0;
  const openB = deferred();
  let coordinatorB;
  coordinatorB = createNotificationPressCoordinator({
    open(id) {
      if (id === 'a') {
        void coordinatorB.press('b');
        return Promise.reject(new Error('superseded'));
      }
      return openB.promise;
    },
    focus() {
      focusEvents += 1;
    },
    timeoutMs: 25,
  });
  await coordinatorB.press('a');
  assert.equal(focusEvents, 0);
  openB.resolve(true);
  await Promise.resolve();
  await delay(45);
  assert.equal(focusEvents, 1);
  coordinatorB.dispose();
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

test('queued notification during reload keeps only latest click without pending jitter and focuses after flush', async () => {
  let ready = false;
  const opened = [];
  const focused = [];
  const pendingTransitions = [];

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
      pendingTransitions.push(pending);
    },
  });

  const coordinator = createNotificationPressCoordinator({
    open: (id) => controller.open(id),
    focus: () => focused.push('focus'),
    timeoutMs: 200,
  });

  const p1 = coordinator.press('old');
  assert.deepEqual(pendingTransitions, [true]);
  const p2 = coordinator.press('new');
  await p1;
  // Replacing pending request during reload must not jitter false -> true.
  assert.deepEqual(pendingTransitions, [true]);
  assert.deepEqual(focused, []);

  ready = true;
  controller.flush();
  await p2;
  assert.deepEqual(pendingTransitions, [true, false]);
  assert.deepEqual(opened, ['new']);
  assert.deepEqual(focused, ['focus']);

  coordinator.dispose();
  controller.dispose();
});

test('synchronous throw in withLeaveGuard during flush is caught, reported, and resolves pending open', async () => {
  let ready = false;
  const errors = [];
  const controller = createNotificationOpenController({
    isAlive: () => true,
    readySurface: () => (ready ? 'surface' : null),
    withLeaveGuard() {
      throw new Error('guard boom');
    },
    openSession: async () => true,
    onOpened() {},
    onError(reason) {
      errors.push(reason instanceof Error ? reason.message : String(reason));
    },
  });

  const opening = controller.open('s1');
  ready = true;
  assert.doesNotThrow(() => controller.flush());
  assert.equal(await opening, false);
  assert.deepEqual(errors, ['guard boom']);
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
  assert.equal(isKnownBotSession('', '', null), false);
});

test('resolveKnownSessionTitle prioritizes non-empty title, then Bot fallback, then untitled fallback', () => {
  const labels = { botTitle: 'Maka Bot', untitledTitle: 'Untitled conversation' };
  const sources = {
    catalogs: [
      [
        { id: 'bot-named', kind: 'agent', title: 'Custom Bot' },
        { id: 'bot-empty', kind: 'agent', title: '' },
        { id: 'chat-empty', kind: 'agent', title: '' },
      ],
    ],
    botSessionId: 'bot-empty',
    botHead: { sessionId: 'bot-unlisted', isBot: true },
  };

  assert.equal(resolveKnownSessionTitle('bot-named', sources, labels), 'Custom Bot');
  assert.equal(resolveKnownSessionTitle('bot-empty', sources, labels), 'Maka Bot');
  assert.equal(resolveKnownSessionTitle('bot-unlisted', sources, labels), 'Maka Bot');
  assert.equal(resolveKnownSessionTitle('chat-empty', sources, labels), 'Untitled conversation');
  assert.equal(resolveKnownSessionTitle('unknown', sources, labels), null);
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
