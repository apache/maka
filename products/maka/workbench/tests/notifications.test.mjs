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
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';

const appRoot = new URL('../app/', import.meta.url);
const session = (id, activity, title = id) => ({ id, activity, title, parentSessionId: null });

const bot = (through, readThrough, preview = 'Reply') => ({
  sessionId: 'bot',
  through,
  readThrough,
  preview,
  enabled: true,
  isBot: true,
});
async function setup(t, initialStatus = 'granted', desktop = true) {
  let status = initialStatus;
  const state = { sessions: null, viewed: [], bot: null };
  const effects = Object.fromEntries(Object.keys(state).map((key) => [key, new Set()]));
  let observer;
  function track(effect, run) {
    const previous = observer;
    observer = effect;
    try {
      return run();
    } finally {
      observer = previous;
    }
  }
  function read(key) {
    if (observer) effects[key].add(observer);
    return state[key];
  }
  function update(key, value) {
    state[key] = value;
    for (const effect of [...effects[key]]) effect();
  }
  const cleanups = [];
  const presses = new EventEmitter();
  const badges = [];
  const shown = [];
  const actions = [];
  const permission = t.mock.fn(async () => status);
  const requestPermission = t.mock.fn();
  globalThis.__notificationFixture = {
    cleanup: (fn) => cleanups.push(fn),
    effect(fn) {
      const run = () => {
        for (const deps of Object.values(effects)) deps.delete(run);
        track(run, fn);
      };
      run();
    },
    untracked: (read) => track(undefined, read),
    Notifications: {
      setBadge: async (count) => {
        badges.push(count);
      },
      permission,
      requestPermission,
      show: async (notice) => {
        shown.push(notice);
        return true;
      },
      on(event, listener) {
        presses.on(event, listener);
        return () => presses.off(event, listener);
      },
    },
    Window: { get: (id) => ({ focus: () => actions.push(['focus', id]) }) },
  };
  const native = {
    nsh: 'export const { cleanup, effect, Notifications, untracked } = globalThis.__notificationFixture;',
    'nsh/desktop': 'export const { Window } = globalThis.__notificationFixture;',
    './chrome': `export const ownTitleBar = ${desktop};`,
    './locale': 'export const tr = key => key;',
  };
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      if (context.parentURL?.startsWith(appRoot.href)) {
        if (specifier in native)
          return {
            url: `data:text/javascript,${encodeURIComponent(native[specifier])}#${encodeURIComponent(t.name)}`,
            shortCircuit: true,
          };
        if (specifier.startsWith('.')) return next(`${specifier}.ts`, context);
      }
      return next(specifier, context);
    },
  });
  const { watchNotifications } = await import(
    new URL(`notifications.ts?test=${encodeURIComponent(t.name)}`, appRoot)
  ).finally(() => {
    hooks.deregister();
    delete globalThis.__notificationFixture;
  });
  const owner = {
    mount: () =>
      watchNotifications({
        sessions: () => read('sessions'),
        viewing: (id) => read('viewed').includes(id),
        bot: () => read('bot'),
        open: (id) => actions.push(['open', id]),
      }),
    update: (...rows) => update('sessions', rows),
    view: (...ids) => update('viewed', ids),
    bot: (head) => update('bot', head),
    dispose() {
      for (const deps of Object.values(effects)) deps.clear();
      for (const cleanup of cleanups.splice(0).reverse()) cleanup();
    },
  };
  t.after(owner.dispose);
  owner.mount();
  return {
    owner,
    setStatus: (next) => {
      status = next;
    },
    permission,
    requestPermission,
    badges,
    shown,
    presses,
    actions,
  };
}

test('settled ordinary replies announce once outside visible panes, and reads clear the badge', async (t) => {
  const { owner, shown, badges, permission } = await setup(t);
  owner.bot(bot(0, 0));
  const row = (id, activity, tailMessageId, hasUnread) => ({
    ...session(id, activity),
    tailMessageId,
    hasUnread,
  });
  const rows = (activity, tail, unread) =>
    ['a', 'b', 'c'].map((id) => row(id, activity, tail, unread));
  owner.update(...rows('idle', 'old', true));
  owner.view('a', 'c');
  owner.update(...rows('working', 'token1', true));
  owner.update(...rows('working', 'token2', true));
  assert.equal(permission.mock.callCount(), 0);
  owner.update(...rows('idle', 'final', true));
  await setImmediate();
  owner.view(); // Leaving a window never replays the messages seen there.
  owner.update(...rows('idle', 'final', true));
  owner.update(row('b', 'idle', 'next', true)); // A short turn between catalog snapshots.
  await setImmediate();
  owner.update(row('b', 'idle', 'next', false));
  assert.deepEqual(shown, [
    { id: 'b', title: 'b', body: 'Turn finished', silent: false },
    { id: 'b', title: 'b', body: 'Turn finished', silent: false },
  ]);
  assert.deepEqual(badges, [3, 1, 0]);
});

test('SendUser outbox cursor owns Bot notices and contributes one unread conversation', async (t) => {
  const { owner, shown, badges, permission } = await setup(t);
  const catalog = (activity) =>
    owner.update(
      { ...session('bot', activity), tailMessageId: activity, hasUnread: true },
      { ...session('a', 'idle'), hasUnread: true },
    );
  catalog('working');
  owner.bot(bot(3, 2)); // Startup replay restores the badge.
  catalog('idle');
  owner.bot(bot(3, 2, 'Updated preview'));
  assert.equal(permission.mock.callCount(), 0);
  owner.bot(bot(4, 2, 'From SendUser'));
  await setImmediate();
  owner.bot(bot(3, 2));
  owner.bot(bot(4, 2));
  owner.view('bot');
  owner.bot(bot(5, 2));
  owner.bot(bot(5, 5));
  owner.view();
  owner.bot(bot(5, 2));
  owner.update();
  await setImmediate();
  assert.deepEqual(shown, [{ id: 'bot', title: 'Maka Bot', body: 'From SendUser', silent: false }]);
  assert.deepEqual(badges, [2, 1, 0]);
});

test('one in-flight permission check coalesces changes and cancels read, removed or viewed notices', async (t) => {
  const { owner, shown, permission } = await setup(t);
  const gate = Promise.withResolvers();
  permission.mock.mockImplementation(() => gate.promise);
  owner.bot(bot(0, 0));
  const rows = (activity) =>
    ['read', 'viewed', 'removed', 'kept'].map((id) => ({
      ...session(id, activity),
      hasUnread: true,
    }));
  owner.update(...rows('working'));
  owner.update(...rows('idle'));
  const [read, viewed, , kept] = rows('idle');
  owner.update({ ...read, hasUnread: false }, viewed, { ...kept, title: 'New title' });
  owner.view('viewed');
  owner.view();
  owner.bot(bot(1, 0));
  owner.bot(bot(1, 1));
  assert.equal(permission.mock.callCount(), 1);
  gate.resolve('granted');
  await setImmediate();
  assert.deepEqual(shown, [
    { id: 'kept', title: 'New title', body: 'Turn finished', silent: false },
  ]);
});

test('waiting side questions retain their notification and clicks route once after remount', async (t) => {
  const { owner, shown, presses, actions } = await setup(t);
  owner.bot(bot(0, 0));
  const side = (id) => ({ ...session(id, 'waiting'), branch: { side: true } });
  owner.update(session('a', 'idle'), side('old'));
  owner.update(session('a', 'idle'), side('old'), session('unrelated', 'waiting'), side('new'));
  await setImmediate();
  assert.deepEqual(shown, [{ id: 'new', title: 'new', body: 'Waiting for you', silent: false }]);
  owner.dispose();
  owner.mount();
  presses.emit('press', { id: 'new' });
  assert.deepEqual(actions, [
    ['focus', 'main'],
    ['open', 'new'],
  ]);
});

for (const status of ['default', 'denied', 'unavailable']) {
  test('background delivery respects ' + status + ' permission without a prompt', async (t) => {
    const { owner, shown, requestPermission, setStatus, badges } = await setup(t, status);
    owner.update();
    owner.bot(bot(0, 0));
    owner.bot(bot(1, 0));
    await setImmediate();
    assert.deepEqual(shown, []);
    assert.deepEqual(badges, [0, 1]);
    setStatus('granted');
    owner.bot(bot(2, 0));
    await setImmediate();
    assert.equal(shown.length, 1);
    assert.equal(requestPermission.mock.callCount(), 0);
  });
}

test('terminal never owns notifications or badges', async (t) => {
  const { owner, permission, presses, badges } = await setup(t, 'default', false);
  owner.bot(bot(1, 0));
  owner.update(session('a', 'working'));
  owner.update(session('a', 'idle'));
  assert.equal(permission.mock.callCount(), 0);
  assert.equal(presses.listenerCount('press'), 0);
  assert.deepEqual(badges, []);
});

test('a reply in the first new conversation after an empty catalog is delivered', async (t) => {
  const { owner, shown, badges } = await setup(t);
  owner.bot({ enabled: false, isBot: false, through: 0, readThrough: 0, preview: '' });
  owner.update();
  owner.update({ ...session('first', 'idle'), hasUnread: true, tailMessageId: 'final' });
  await setImmediate();
  assert.deepEqual(shown, [{ id: 'first', title: 'first', body: 'Turn finished', silent: false }]);
  assert.deepEqual(badges, [0, 1]);
});

test('reconnecting cancels pending Bot delivery and preserves the cursor across an older snapshot', async (t) => {
  const { owner, shown, permission } = await setup(t);
  const gate = Promise.withResolvers();
  permission.mock.mockImplementation(() => gate.promise);
  owner.update();
  owner.bot(bot(3, 3));
  owner.bot(bot(4, 3));
  owner.bot(null);
  gate.resolve('granted');
  await setImmediate();
  owner.bot(bot(2, 2));
  owner.bot(bot(4, 3));
  owner.bot(null);
  owner.bot(bot(9, 3));
  await setImmediate();
  assert.equal(permission.mock.callCount(), 1);
  assert.deepEqual(shown, []);
  owner.bot(bot(10, 3));
  await setImmediate();
  assert.equal(shown.length, 1);
});
