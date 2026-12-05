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

// Matches real SessionReadOutput wire shape (pendingInteractions omitted when empty).
const agentDetail = ({ run = null, pendingInteractions, items = [] } = {}) => ({
  run,
  ...(pendingInteractions?.length ? { pendingInteractions } : {}),
  transcript: { kind: 'agent', items },
});
const completed = (items) =>
  agentDetail({ run: { runId: 'r', state: 'completed', stopped: false }, items });
const pending = (request) => agentDetail({ pendingInteractions: [{ outcome: null, request }] });
const summary = (shown) => shown.map(({ id, title, body }) => [id, title, body]);

async function setup(
  t,
  { initialStatus = 'granted', desktop = true, readSession = async () => null } = {},
) {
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
        readSession,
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

const msg = (role, text, extra) => ({ role, turnId: 't1', ...extra, text });
const failed = (error, items = []) =>
  agentDetail({ run: { runId: 'r', state: 'failed', stopped: false, error }, items });

test('settled replies skip trailing citations, fall back on sliced tails, and never replay prior turns', async (t) => {
  const details = [
    completed([
      msg('user', 'Refactor auth', { messageId: 'u1' }),
      msg('assistant', 'Moved token refresh\n  into AuthService.', { messageId: 'm1' }),
      msg('assistant', '[[RFC 9110] Docs](https://example.com/auth)', { messageId: 'c1' }),
      msg('assistant', 'https://example.com/ref', { messageId: 'c2' }),
    ]),
    // Compaction emits zero items in view:'turns'; tail stays m1 (previousTailMessageId).
    completed([msg('assistant', 'Moved token refresh into AuthService.', { messageId: 'm1' })]),
    // Tool-only turn must not leak prior turn's reply.
    completed([
      msg('assistant', 'Old reply', { messageId: 'm1' }),
      msg('tool', 'ran tests', { turnId: 't3' }),
    ]),
    // Long reply (>32KiB) tail slice with offset > 0 falls back instead of showing a fragment.
    completed([
      msg('assistant', '  layer migrated.', { turnId: 't4', messageId: 'm4', offset: 32768 }),
    ]),
  ];
  let idx = 0;
  const { owner, shown, badges, permission } = await setup(t, {
    readSession: async () => details[idx++] ?? null,
  });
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
  owner.update(...rows('working', 'm1', true));
  assert.equal(permission.mock.callCount(), 0);
  owner.update(...rows('idle', 'm1', true));
  await setImmediate();
  owner.view(); // Leaving a window never replays messages seen there.
  owner.update(...rows('idle', 'm1', true));
  for (const [act, tail] of [
    ['working', 'm1'],
    ['idle', 'compact'],
    ['idle', 't3'],
    ['idle', 'm4'],
  ]) {
    owner.update(row('b', act, tail, true));
    if (act === 'idle') await setImmediate();
  }
  owner.update(row('b', 'idle', 'm4', false));
  assert.deepEqual(summary(shown), [
    ['b', 'b', 'Moved token refresh into AuthService.'],
    ['b', 'b', 'Turn finished'],
    ['b', 'b', 'Turn finished'],
    ['b', 'b', 'Turn finished'],
  ]);
  assert.deepEqual(badges, [3, 1, 0]);
});

test('failed runs prefer failure entries over raw JSON errors and suppress cancelled runs', async (t) => {
  const details = {
    'fail-entry': failed('{"kind":"operation_unknown"}', [
      msg('assistant', 'Checking...'),
      msg('failure', 'Shell command outcome is unknown'),
    ]),
    'fail-json': failed('{"kind":"cleanup_unconfirmed"}', [msg('assistant', 'Pre-tool text')]),
    'fail-text': failed('Rate limit exceeded (429)'),
    cancelled: agentDetail({ run: { runId: 'r', state: 'cancelled', stopped: true } }),
    running: agentDetail({ run: { runId: 'r', state: 'running', stopped: false } }),
  };
  const { owner, shown } = await setup(t, { readSession: async (id) => details[id] ?? null });
  const ids = Object.keys(details);
  owner.bot(bot(0, 0));
  owner.update(...ids.map((id) => session(id, 'working')));
  owner.update(...ids.map((id) => session(id, 'idle')));
  await setImmediate();
  assert.deepEqual(summary(shown), [
    ['fail-entry', 'fail-entry · Failed', 'Shell command outcome is unknown'],
    ['fail-json', 'fail-json · Failed', 'Delivery failed'],
    ['fail-text', 'fail-text · Failed', 'Rate limit exceeded (429)'],
  ]);
});

test('waiting sessions describe pending actions, skip resolved ones, truncate, and prefix parent titles', async (t) => {
  const details = {
    q: pending({ kind: 'question', questions: [{ question: 'Keep /v1/login?', options: [] }] }),
    perm: pending({
      kind: 'permissions',
      request: { command: { command: 'echo ' + 'x'.repeat(200) } },
    }),
    svc: pending({
      kind: 'service_approval',
      toolName: 'github.create_issue',
      service: 'github',
      method: 'create_issue',
    }),
    sys: pending({
      kind: 'system_permission',
      grants: ['accessibility', 'screen_recording'],
      application: 'Maka',
    }),
    resolved: agentDetail(),
  };
  const views = [];
  const { owner, shown } = await setup(t, {
    readSession: async (id, view) => {
      views.push(view);
      if (id === 'err') throw new Error('boom');
      return details[id] ?? null;
    },
  });
  const ids = [...Object.keys(details), 'err'];
  owner.bot(bot(0, 0));
  owner.update(session('root', 'idle', 'Auth'), ...ids.map((id) => session(id, 'working')));
  owner.update(
    session('root', 'idle', 'Auth'),
    ...ids.map((id) => ({
      ...session(id, 'waiting'),
      ...(id === 'perm' ? { branch: { side: true, sessionId: 'root' } } : {}),
      ...(id === 'svc'
        ? { parentTitle: 'Explicit', branch: { side: true, sessionId: 'root' } }
        : {}),
    })),
  );
  await setImmediate();
  assert.ok(views.every((view) => view === 'status_only'));
  const perm = shown.find((item) => item.id === 'perm');
  assert.equal(perm.title, 'Auth › perm');
  assert.ok(perm.body.startsWith('Awaiting permission: echo x') && perm.body.endsWith('…'));
  assert.ok([...perm.body].length <= 'Awaiting permission: '.length + 160);
  assert.deepEqual(summary(shown.filter((item) => item.id !== 'perm')), [
    ['q', 'q', 'Keep /v1/login?'],
    ['svc', 'Explicit › svc', 'Waiting for approval: github.create_issue'],
    ['sys', 'sys', 'Awaiting permission: Accessibility, Screen & System Audio Recording'],
    ['err', 'err', 'Waiting for you'],
  ]);
});

test('in-flight reads stay non-blocking, supersede on newer transitions, and cancel on view/read/archive/resume/dispose', async (t) => {
  const gates = {};
  let slowCalls = 0;
  const { owner, shown } = await setup(t, {
    readSession: async (id) => {
      if (id === 'fast') return completed([msg('assistant', 'Fast reply')]);
      if (id === 'slow' && ++slowCalls > 1)
        return pending({ kind: 'question', questions: [{ question: 'Fresh?', options: [] }] });
      return await (gates[id] ??= Promise.withResolvers()).promise;
    },
  });
  owner.bot(bot(0, 0));
  const cancelIds = ['viewed', 'read', 'archived', 'resumed'];
  owner.update(
    session('slow', 'working'),
    session('fast', 'working'),
    ...cancelIds.map((id) => ({ ...session(id, 'working'), hasUnread: true })),
  );
  owner.update(
    session('slow', 'waiting'),
    session('fast', 'idle'),
    ...cancelIds.map((id) => ({ ...session(id, 'idle'), hasUnread: true })),
  );
  owner.bot(bot(1, 0, 'Bot ping'));
  await setImmediate();
  assert.deepEqual(summary(shown), [
    ['bot', 'Maka Bot', 'Bot ping'],
    ['fast', 'fast', 'Fast reply'],
  ]);

  owner.view('viewed');
  owner.view();
  owner.update(
    session('slow', 'working'),
    { ...session('viewed', 'idle'), hasUnread: true },
    { ...session('read', 'idle'), hasUnread: false },
    { ...session('archived', 'idle'), archived: true, hasUnread: true },
    { ...session('resumed', 'working'), hasUnread: true },
  );
  owner.update(session('slow', 'waiting'), { ...session('archived', 'idle'), archived: false });
  gates.slow.resolve(
    pending({ kind: 'question', questions: [{ question: 'Stale?', options: [] }] }),
  );
  for (const id of cancelIds) gates[id].resolve(completed([msg('assistant', id)]));
  await setImmediate();
  assert.deepEqual(summary(shown.slice(2)), [['slow', 'slow', 'Fresh?']]);

  owner.update(session('afterDispose', 'working'));
  owner.update(session('afterDispose', 'idle'));
  await setImmediate();
  owner.dispose();
  gates.afterDispose.resolve(completed([msg('assistant', 'Dropped')]));
  await setImmediate();
  assert.equal(shown.length, 3);
});

test('timed-out sessionRead falls back to default caption and cancelled reads clear timers', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { owner, shown } = await setup(t, { readSession: () => new Promise(() => {}) });
  owner.bot(bot(0, 0));
  owner.update(session('hung', 'working', 'SlowTask'), session('cancelled', 'working', 'SeenTask'));
  owner.update(session('hung', 'idle', 'SlowTask'), session('cancelled', 'idle', 'SeenTask'));
  await setImmediate();
  owner.view('cancelled');
  owner.view();
  assert.deepEqual(shown, []);
  t.mock.timers.tick(2000);
  await setImmediate();
  assert.deepEqual(summary(shown), [['hung', 'SlowTask', 'Turn finished']]);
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

test('waiting side questions resolve parent title from branch.sessionId and clicks route once after remount', async (t) => {
  const { owner, shown, presses, actions } = await setup(t);
  owner.bot(bot(0, 0));
  const side = (id) => ({ ...session(id, 'waiting'), branch: { side: true, sessionId: 'a' } });
  owner.update(session('a', 'idle', 'Main'), side('old'));
  owner.update(
    session('a', 'idle', 'Main'),
    side('old'),
    session('unrelated', 'waiting'),
    side('new'),
  );
  await setImmediate();
  assert.deepEqual(shown, [
    { id: 'new', title: 'Main › new', body: 'Waiting for you', silent: false },
  ]);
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
    const readSession = t.mock.fn(async () => null);
    const { owner, shown, requestPermission, setStatus, badges } = await setup(t, {
      initialStatus: status,
      readSession,
    });
    owner.update(session('w', 'working'));
    owner.bot(bot(0, 0));
    owner.update(session('w', 'waiting'));
    owner.bot(bot(1, 0));
    await setImmediate();
    assert.deepEqual(shown, []);
    assert.deepEqual(badges, [0, 1]);
    assert.equal(readSession.mock.callCount(), 0);
    setStatus('granted');
    owner.bot(bot(2, 0));
    await setImmediate();
    assert.equal(shown.length, 1);
    assert.equal(requestPermission.mock.callCount(), 0);
  });
}

test('terminal never owns notifications or badges', async (t) => {
  const { owner, permission, presses, badges } = await setup(t, {
    initialStatus: 'default',
    desktop: false,
  });
  owner.bot(bot(1, 0));
  owner.update(session('a', 'working'));
  owner.update(session('a', 'idle'));
  assert.equal(permission.mock.callCount(), 0);
  assert.equal(presses.listenerCount('press'), 0);
  assert.deepEqual(badges, []);
});

test('a reply in the first new conversation after an empty catalog is delivered', async (t) => {
  const { owner, shown, badges } = await setup(t, {
    readSession: async () =>
      agentDetail({
        run: { runId: 'r1', state: 'completed', stopped: false },
        items: [{ role: 'assistant', turnId: 't1', text: 'Hello there' }],
      }),
  });
  owner.bot({ enabled: false, isBot: false, through: 0, readThrough: 0, preview: '' });
  owner.update();
  owner.update({ ...session('first', 'idle'), hasUnread: true, tailMessageId: 'final' });
  await setImmediate();
  assert.deepEqual(shown, [{ id: 'first', title: 'first', body: 'Hello there', silent: false }]);
  assert.deepEqual(badges, [0, 1]);
});

test('reconnecting cancels pending Bot and in-flight session reads and preserves cursor', async (t) => {
  const readGate = Promise.withResolvers();
  const readSession = t.mock.fn(async () => await readGate.promise);
  const { owner, shown, permission } = await setup(t, { readSession });
  owner.update(session('s', 'working'));
  owner.bot(bot(3, 3));
  owner.update(session('s', 'idle'));
  await setImmediate();
  assert.equal(readSession.mock.callCount(), 1);
  const gate = Promise.withResolvers();
  permission.mock.mockImplementation(() => gate.promise);
  owner.bot(bot(4, 3));
  owner.bot(null);
  gate.resolve('granted');
  readGate.resolve(agentDetail({ items: [{ role: 'assistant', turnId: 't', text: 'Dropped' }] }));
  await setImmediate();
  owner.bot(bot(2, 2));
  owner.bot(bot(4, 3));
  owner.bot(null);
  owner.bot(bot(9, 3));
  await setImmediate();
  assert.equal(permission.mock.callCount(), 2);
  assert.deepEqual(shown, []);
  owner.bot(bot(10, 3));
  await setImmediate();
  assert.equal(shown.length, 1);
});
