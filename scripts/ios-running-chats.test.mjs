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
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { compileFunction } from 'node:vm';
import { transformSync } from 'esbuild';

function load(name, modules) {
  const file = new URL('../products/maka/ios-shell/app/state/' + name + '.ts', import.meta.url);
  const { code } = transformSync(readFileSync(file, 'utf8'), { loader: 'ts', format: 'cjs' });
  const mod = { exports: {} };
  compileFunction(code, ['module', 'require'])(mod, (id) => modules[id]);
  return mod.exports;
}

function reactive() {
  const updates = new Set();
  const effects = new Set();
  let listener;
  let flushing = false;

  function flush() {
    if (flushing) return;
    flushing = true;
    try {
      while (updates.size || effects.size) {
        for (const memo of updates) {
          updates.delete(memo);
          run(memo);
        }
        const round = [...effects];
        effects.clear();
        for (const effect of round) run(effect);
      }
    } finally {
      flushing = false;
    }
  }

  function track(next, read) {
    const previous = listener;
    listener = next;
    try {
      return read();
    } finally {
      listener = previous;
    }
  }

  function run(node) {
    for (const source of node.sources) source.delete(node);
    node.sources.clear();
    track(node, node.read);
  }

  function observe(queue, read) {
    queue.add({ queue, read, sources: new Set() });
    flush();
  }

  function signal(value) {
    const observers = new Set();
    const read = () => {
      if (listener) {
        observers.add(listener);
        listener.sources.add(observers);
      }
      return value;
    };
    read.set = (next) => {
      if (value === next) return;
      value = next;
      for (const node of observers) node.queue.add(node);
      flush();
    };
    read.update = (fn) => read.set(track(undefined, () => fn(value)));
    return read;
  }

  return {
    signal,
    computed(read) {
      const memo = signal();
      observe(updates, () => memo.set(read()));
      return memo;
    },
    effect: (run) => observe(effects, run),
    untracked: (read) => track(undefined, read),
  };
}

const shared = { id: 'same', activity: 'working' };
const head = { revision: '1', sessions: [shared] };

function sessions(...rootIds) {
  const nsh = reactive();
  nsh.lifecycle = nsh.signal('active');
  const hosts = rootIds.map((rootId) => ({ rootId, hostName: rootId, peerId: rootId }));
  const connectedHosts = nsh.signal([]);
  const catalog = new Map();
  const lists = new Map();
  const bridge = {
    takeSessionHead: async () => [],
    hasAgentEndpoint: Boolean,
    onWatchAvailability() {},
    watchHost(rootId, _generation, _key, method, _input, receive) {
      if (method === 'catalog') catalog.set(rootId, receive);
      return Object.assign(() => {}, { setAvailable() {}, retry() {} });
    },
    async hostQuery(_endpoint, method, _input, rootId) {
      if (method === 'list') {
        const { promise, resolve } = Promise.withResolvers();
        lists.set(rootId, resolve);
        return promise;
      }
      assert.equal(method, 'botOutbox');
      return { sessionId: rootId === 'A' ? shared.id : null };
    },
  };
  const store = load('sessions', {
    '../bridge': bridge,
    './sessionCatalog': load('sessionCatalog', { '../bridge': bridge }),
    './hostPool': {
      isBootstrapped: () => true,
      connectedHosts,
      savedHosts: () => hosts,
      scopedHosts: () => hosts,
      hostById: (id) => hosts.find((host) => host.rootId === id),
      activeHostInfo: (id) => connectedHosts().find(({ host }) => host.rootId === id)?.connection,
      selectedScopeRootId: () => null,
    },
    nsh,
  });
  store.startSessionsStore();
  return {
    store,
    bridge,
    resume(sample) {
      nsh.lifecycle.set('background');
      bridge.takeSessionHead = async () => (Array.isArray(sample) ? sample : [sample]);
      nsh.lifecycle.set('active');
    },
    catalog,
    lists,
    connect: (generation) =>
      connectedHosts.set(hosts.map((host) => ({ host, connection: { generation } }))),
    running: () => store.runningChats().map(({ rootId, session }) => [rootId, session.id]),
  };
}

test('reading a chat acknowledges only the visible tail, including in a frozen catalog', async () => {
  const { connect, catalog, store, bridge } = sessions('B');
  connect(1);
  const unread = { ...shared, hasUnread: true, tailMessageId: 'm1' };
  catalog.get('B')({ revision: '1', sessions: [unread] });
  store.setCatalogBrowsing(true);
  const receipt = Promise.withResolvers();
  bridge.hostMutate = async (endpoint, method, input, target) => {
    assert.deepEqual(
      [endpoint, method, input, target],
      [
        'agent',
        'markRead',
        { sessionId: shared.id, messageId: 'm1' },
        { rootId: 'B', generation: 1 },
      ],
    );
    return receipt.promise;
  };
  const read = store.markSessionRead('B', 1, shared.id, 'm1');
  const current = () => store.findScopedSession('B', shared.id).session;
  assert.equal(current().hasUnread, true);
  catalog.get('B')({ revision: '2', sessions: [{ ...unread, tailMessageId: 'm2' }] });
  receipt.resolve({
    kind: 'observed',
    session: { ...unread, hasUnread: false, lastReadMessageId: 'm1' },
  });
  await read;
  assert.equal(current().hasUnread, false);
  store.setCatalogBrowsing(false);
  assert.equal(current().tailMessageId, 'm2');
  assert.equal(current().hasUnread, true);
  await store.markSessionRead('B', 1, shared.id, 'm1');
  assert.equal(current().hasUnread, true);
});

test('running chats react to the first catalog head on connect and reconnect', async () => {
  const { connect, running, lists, catalog, store } = sessions('B');
  connect(1);
  assert.deepEqual(running(), []);
  lists.get('B')(head);
  await setImmediate();
  assert.deepEqual(running(), [['B', 'same']], 'initial list wakes the memo');

  connect(2);
  assert.deepEqual(running(), [], 'a new connection does not expose the old snapshot');
  catalog.get('B')(head);
  assert.deepEqual(running(), [['B', 'same']], 'same-revision watch confirms the cached snapshot');

  store.setCatalogBrowsing(true);
  const newer = { revision: '2', sessions: [{ id: 'new', activity: 'working' }] };
  catalog.get('B')(newer);
  assert.deepEqual(running(), [['B', 'new']]);
  connect(3);
  assert.deepEqual(running(), [], 'deferred heads also belong to a connection');
  store.setCatalogBrowsing(false);
  assert.deepEqual(running(), [], 'publishing a stale deferred head does not make it fresh');
  lists.get('B')(newer);
  await setImmediate();
  assert.deepEqual(running(), [['B', 'new']]);
});

test('running chats exclude only the owning computer’s bot, including deferred heads', async () => {
  const { connect, running, lists, catalog, store } = sessions('A', 'B');
  connect(1);
  lists.get('A')(head);
  lists.get('B')(head);
  await setImmediate();
  assert.deepEqual(running(), [['B', 'same']]);
  const refresh = store.refreshHostSessions('B', 'B', 'mutation');
  assert.deepEqual(running(), [['B', 'same']], 'refresh keeps the current snapshot');
  lists.get('B')(head);
  await refresh;
  store.setCatalogBrowsing(true);
  catalog.get('A')({ revision: '2', sessions: [shared, { id: 'new', activity: 'working' }] });
  catalog.get('B')({ revision: '2', sessions: [{ ...shared, activity: 'idle' }] });
  assert.deepEqual(
    store.hostSessions('A').map(({ session }) => session.id),
    ['same'],
  );
  assert.deepEqual(running(), [['A', 'new']]);
  catalog.get('B')({
    revision: '3',
    sessions: [{ id: 'recent', activity: 'working', updatedAt: 42 }],
  });
  assert.deepEqual(running(), [
    ['B', 'recent'],
    ['A', 'new'],
  ]);
});

test('an empty catalog is conclusive only after the first page arrives', async () => {
  const { connect, lists, store } = sessions('B');
  assert.equal(store.scopedCatalogComplete(), false, 'offline without a snapshot');
  connect(1);
  assert.equal(store.scopedCatalogComplete(), false, 'first page pending');
  lists.get('B')({ revision: '1', sessions: [] });
  await setImmediate();
  assert.equal(store.scopedCatalogComplete(), true);
});

test('a failed next page keeps the catalog readable and can be retried on its host', async () => {
  const { connect, lists, store } = sessions('B');
  connect(1);
  const first = { ...head, after: 'next' };
  lists.get('B')(first);
  await setImmediate();
  assert.equal(store.scopedCatalogComplete(), false);
  assert.equal(store.canLoadMoreSessions(), true);

  const loading = store.loadMoreSessions();
  lists.get('B')(Promise.reject(new Error('Page unavailable')));
  await loading;
  assert.equal(store.scopedSessionLoad().failed, true);
  assert.deepEqual(store.hostSessionSync('B'), { kind: 'failed', error: 'Page unavailable' });
  assert.deepEqual(
    store.catalogSessions().map((row) => row.session.id),
    ['same'],
  );

  store.retryHostSessions('B');
  lists.get('B')(first);
  await setImmediate();
  lists.get('B')({ revision: '1', sessions: [{ id: 'older' }] });
  await setImmediate();
  assert.equal(store.scopedCatalogComplete(), true);
  assert.equal(store.scopedSessionLoad().failed, false);
  assert.deepEqual(
    store.catalogSessions().map((row) => row.session.id),
    ['same', 'older'],
  );
});

test('a background catalog seeds a cold scene without replacing a newer live delivery', async () => {
  const { store, resume, connect, catalog, running } = sessions('B');
  const sample = { rootId: 'B', peerId: 'B', generation: null, page: head };
  resume(sample);
  await setImmediate();
  assert.deepEqual(
    store.catalogSessions().map(({ session }) => session.id),
    ['same'],
  );
  connect(1);
  catalog.get('B')(head);
  resume({ ...sample, generation: 1, page: { revision: 'older', sessions: [] } });
  catalog.get('B')({ revision: 'live', sessions: [{ id: 'fresh', activity: 'working' }] });
  await setImmediate();
  assert.deepEqual(running(), [['B', 'fresh']]);
  resume({ ...sample, generation: 2 });
  await setImmediate();
  assert.deepEqual(running(), [['B', 'fresh']]);
  resume({ ...sample, generation: 1 });
  await setImmediate();
  assert.deepEqual(running(), [['B', 'same']]);
});

test('each background head races only its own Host, retaining waiting activity', async () => {
  const { connect, catalog, lists, resume, store } = sessions('A', 'B');
  connect(1);
  lists.get('A')(head);
  lists.get('B')(head);
  await setImmediate();
  resume([
    {
      rootId: 'A',
      peerId: 'A',
      generation: 1,
      page: { revision: 'old', sessions: [{ id: 'old', activity: 'working' }] },
    },
    {
      rootId: 'B',
      peerId: 'B',
      generation: 1,
      page: { revision: 'waiting', sessions: [{ id: 'approval', activity: 'waiting' }] },
    },
  ]);
  catalog.get('A')({ revision: 'new', sessions: [{ id: 'new', activity: 'working' }] });
  await setImmediate();
  assert.deepEqual(
    store
      .catalogSessions()
      .map(({ rootId, session }) => [rootId, session.id, session.activity])
      .sort(),
    [
      ['A', 'new', 'working'],
      ['B', 'approval', 'waiting'],
    ],
  );
});

test('completed background head stays visible while foreground refresh is pending', async () => {
  const { connect, resume, store, lists } = sessions('B');
  connect(1);
  resume({
    rootId: 'B',
    peerId: 'B',
    generation: 1,
    page: { revision: 'background', sessions: [{ id: 'waiting', activity: 'waiting' }] },
  });
  await setImmediate();
  assert.deepEqual(
    store.catalogSessions().map(({ session }) => session.id),
    ['waiting'],
  );
  lists.get('B')({ revision: 'foreground', sessions: [{ id: 'current', activity: 'working' }] });
  await setImmediate();
  assert.deepEqual(
    store.catalogSessions().map(({ session }) => session.id),
    ['current'],
  );
});

test('a background head cannot truncate a paginated window during reconnect', async () => {
  const { connect, resume, store, lists } = sessions('B');
  const first = {
    revision: '1',
    sessions: Array.from({ length: 32 }, (_, i) => ({ id: String(i) })),
    after: 'next',
  };
  connect(1);
  lists.get('B')(first);
  await setImmediate();
  const loading = store.loadMoreSessions();
  lists.get('B')({ revision: '1', sessions: [{ id: 'older' }], after: null });
  await loading;
  connect(2);
  resume({ rootId: 'B', peerId: 'B', generation: 2, page: first });
  await setImmediate();
  assert.equal(store.catalogSessions().length, 33);
  lists.get('B')(first);
  await setImmediate();
  assert.equal(store.catalogSessions().length, 33);
});

function alerts(host, executionState = () => 'failed', interaction) {
  const nsh = reactive();
  const server = nsh.signal({ sync: 'ready' });
  const hosts = nsh.signal([host]);
  const inbox = nsh.signal({});
  const shown = [],
    closed = [],
    opened = [],
    badges = [];
  let asked = 0,
    press;
  const lifecycle = nsh.signal('active');
  const events = {};
  let subscriptionId;
  const stopped = [];
  const runtime = {
    ...nsh,
    lifecycle,
    network: () => ({ online: true }),
    host: {
      on: (name, dispatch) => {
        events[name] = dispatch;
      },
      call: async (method, input) => {
        if (method === 'ios.notificationActions') return;
        if (method === 'ios.unsubscribe') return stopped.push(input.subscriptionId);
        if (method === 'ios.hostQuery') {
          if (input.method === 'interaction') return { value: await interaction(input) };
          assert.equal(input.method, 'execution');
          return {
            value: {
              kind: 'found',
              execution: { ...input.input, state: { kind: executionState(input.input.runId) } },
            },
          };
        }
        assert.equal(method, 'ios.subscribe');
        subscriptionId = input.subscriptionId;
        return { ...input, generation: 9 };
      },
    },
  };
  const bridge = load('../bridge', { nsh: runtime });
  bridge.hostSnapshot.set({
    connections: { root: { status: 'connected', connection: { generation: 2 } } },
  });
  const store = load('notifications', {
    nsh: {
      ...nsh,
      lifecycle,
      Storage: { getItem: async () => null, setItem: async () => {} },
      Notifications: {
        on: (_, callback) => {
          press = callback;
        },
        permission: async () => (asked ? 'granted' : 'default'),
        requestPermission: async () => {
          asked++;
          return 'granted';
        },
        closeAll: async () => {},
        close: async (id) => closed.push(id),
        show: async (note) => {
          shown.push(note);
          return true;
        },
        setBadge: async (count) => badges.push(count),
      },
    },
    '../locale': { tr: (key) => key },
    '../bridge': bridge,
    './notificationPolicy': load('notificationPolicy', {}),
    './hostPool': {
      savedHosts: hosts,
      joinedServer: server,
      activeHostInfo: () => ({ generation: 2 }),
      hostById: () => hosts()[0],
      isBootstrapped: () => true,
      openNotification: (target) => opened.push(target),
      showToast: () => {},
    },
    './inbox': { inboxSnapshot: inbox, reliablePendingCount: () => inbox().root?.length },
  });
  store.startNotifications();
  return {
    nsh,
    server,
    hosts,
    inbox,
    shown,
    closed,
    opened,
    badges,
    lifecycle,
    store,
    bridge,
    events,
    stopped,
    subscription: () => subscriptionId,
    asked: () => asked,
    press: (note) => press(note),
  };
}

test('iOS alerts require opt-in, diff complete inboxes and route only the original pairing', async () => {
  const host = { rootId: 'root', hostName: 'MacBook Air', pairingId: 'aa-bb' };
  const { hosts, inbox, shown, closed, opened, badges, store, asked, press } = alerts(host, (id) =>
    id === 'cancel' ? 'cancelled' : 'failed',
  );
  await setImmediate();
  assert.equal(asked(), 0);
  await store.setNotification('approvals', true);
  assert.equal(asked(), 1);
  const request = (requestId, kind = 'permissions', sessionId = 'chat') => ({
    sessionId,
    summary: { kind, requestId },
    sessionTitle: 'secret',
    generation: 2,
    incognito: true,
  });
  const first = request('old');
  inbox.set({ root: [first] });
  inbox.set({ root: [first, request('q', 'question')] });
  await setImmediate();
  assert.deepEqual(shown, []);
  assert.equal(badges.at(-1), 2);
  store.viewingSession({ rootId: 'root', sessionId: 'visible' });
  const items = [request('a'), request('b'), request('c', 'permissions', 'visible')];
  inbox.set({ root: items });
  inbox.set({ root: items.toReversed() });
  await setImmediate();
  assert.equal(shown.length, 1);
  assert.equal(shown[0].title, 'Needs approval');
  assert.equal(shown[0].body, 'MacBook Air');
  assert.doesNotMatch(JSON.stringify(shown), /secret/);
  press(shown[0]);
  inbox.set({ root: [] });
  await setImmediate();
  assert.deepEqual(closed, [shown[0].id]);
  await store.setNotification('failed', true);
  await store.notifyEnd(
    'root',
    { sessionId: 'chat', generation: 2, sessionTitle: 'Release' },
    [{ sequence: 3, runId: 'cancel', fact: { kind: 'ended', failed: true } }],
    () => true,
  );
  await store.notifyEnd(
    'root',
    { sessionId: 'chat', generation: 2, sessionTitle: 'Release' },
    [{ sequence: 4, runId: 'failure', fact: { kind: 'ended', failed: true } }],
    () => true,
  );
  await setImmediate();
  assert.deepEqual(
    shown.map(({ title }) => title),
    ['Needs approval', 'Turn failed'],
  );
  assert.equal(shown[1].body, 'MacBook Air · Release');
  assert.equal(asked(), 1);
  hosts.set([{ ...host, pairingId: 'ee-ff' }]);
  press(shown[0]);
  assert.deepEqual(opened, [{ rootId: 'root', binding: host.pairingId, sessionId: 'chat' }]);
});

test('iOS inbox alerts show names only from the current connection and never request text', async () => {
  const { inbox, shown, store } = alerts({
    rootId: 'root',
    hostName: 'MacBook Air',
    pairingId: 'aa-bb',
  });
  await setImmediate();
  await store.setNotification('approvals', true);
  await store.setNotification('questions', true);
  inbox.set({ root: [] });
  const item = (kind, generation, sessionTitle) => ({
    sessionId: kind,
    generation,
    sessionTitle,
    incognito: false,
    summary: { kind, requestId: kind, text: 'secret' },
  });
  inbox.set({
    root: [
      item('permissions', 2, 'Release'),
      item('question', 2, 'Review'),
      item('form', 1, 'secret'),
    ],
  });
  await setImmediate();
  assert.deepEqual(
    shown.map(({ title, body }) => [title, body]),
    [
      ['Needs approval', 'MacBook Air · Release'],
      ['Question waiting for answer', 'MacBook Air · Review'],
      ['Question waiting for answer', 'MacBook Air'],
    ],
  );
  assert.doesNotMatch(JSON.stringify(shown), /secret/);
});

test('disconnect preserves pending alerts until a complete inbox resolves them', async () => {
  const { inbox, shown, closed, store } = alerts({
    rootId: 'root',
    pairingId: 'aa-bb',
    hostName: 'Mac',
  });
  await setImmediate();
  await store.setNotification('approvals', true);
  const pending = {
    sessionId: 'chat',
    generation: 2,
    sessionTitle: 'Chat',
    summary: { kind: 'permissions', requestId: 'a' },
  };
  inbox.set({ root: [] });
  inbox.set({ root: [pending] });
  await setImmediate();
  assert.equal(shown.length, 1);
  inbox.set({});
  await setImmediate();
  assert.deepEqual(closed, []);
  inbox.set({ root: [{ ...pending, generation: 3 }] });
  await setImmediate();
  assert.equal(shown.length, 1);
  assert.deepEqual(closed, []);
  inbox.set({});
  inbox.set({ root: [] });
  await setImmediate();
  assert.deepEqual(closed, [shown[0].id]);
});

test('a later success in the same page does not suppress an opted-in failure', async () => {
  const { events, subscription, shown, store } = alerts({
    rootId: 'root',
    pairingId: 'aa-bb',
    hostName: 'Mac',
  });
  await setImmediate();
  await store.setNotification('failed', true);
  const watch = store.watchConversation(
    'root',
    2,
    { sessionId: 'chat', after: 2 },
    2,
    undefined,
    () => {},
  );
  await setImmediate();
  events['ios.subscriptionItem']({
    rootId: 'root',
    subscriptionId: subscription(),
    generation: 9,
    item: {
      kind: 'events',
      nextAfter: 4,
      events: [
        { sequence: 3, runId: 'first', fact: { kind: 'ended', failed: true } },
        { sequence: 4, runId: 'second', fact: { kind: 'ended', failed: false } },
      ],
    },
  });
  await setImmediate();
  assert.deepEqual(
    shown.map((n) => n.title),
    ['Turn failed'],
  );
  watch();
});

test('a replayed end behind the alert fence releases the watch even after leave', async () => {
  for (const leaveFirst of [false, true]) {
    const { events, subscription, shown, stopped, store } = alerts({
      rootId: 'root',
      pairingId: 'aa-bb',
      hostName: 'Mac',
    });
    await setImmediate();
    await store.setNotification('completed', true);
    const watch = store.watchConversation(
      'root',
      2,
      { sessionId: 'chat', after: 2 },
      3,
      'A',
      () => {},
      undefined,
      2,
    );
    await setImmediate();
    if (leaveFirst) watch.leave();
    events['ios.subscriptionItem']({
      rootId: 'root',
      subscriptionId: subscription(),
      generation: 9,
      item: {
        kind: 'events',
        nextAfter: 3,
        events: [{ sequence: 3, runId: 'A', fact: { kind: 'ended', failed: false } }],
      },
    });
    if (!leaveFirst) watch.leave();
    await setImmediate();
    assert.deepEqual(stopped, [subscription()]);
    assert.deepEqual(shown, []);
  }
});

test('a cancellation does not mask a failure or duplicate its alert on overlapping watches', async () => {
  const checked = [];
  const { events, subscription, shown, store } = alerts(
    { rootId: 'root', pairingId: 'aa-bb', hostName: 'Mac' },
    (id) => {
      checked.push(id);
      return id === 'cancel' ? 'cancelled' : 'failed';
    },
  );
  await setImmediate();
  await store.setNotification('failed', true);
  const start = () =>
    store.watchConversation('root', 2, { sessionId: 'chat', after: 2 }, 2, 'failure', () => {});
  const first = start();
  await setImmediate();
  const id = subscription();
  const second = start();
  await setImmediate();
  const emit = (subscriptionId) =>
    events['ios.subscriptionItem']({
      rootId: 'root',
      subscriptionId,
      generation: 9,
      item: {
        kind: 'events',
        nextAfter: 4,
        events: [
          { sequence: 3, runId: 'failure', fact: { kind: 'ended', failed: true } },
          { sequence: 4, runId: 'cancel', fact: { kind: 'ended', failed: true } },
        ],
      },
    });
  emit(id);
  await setImmediate();
  assert.deepEqual(checked, ['cancel', 'failure']);
  assert.equal(shown.length, 1);
  second.leave();
  emit(subscription());
  await setImmediate();
  assert.deepEqual(
    shown.map((n) => n.title),
    ['Turn failed'],
  );
  first();
});

test('iOS turn alerts skip history, replay and unfenced watches', () => {
  const { trackTurns } = load('notificationPolicy', {});
  const { end } = trackTurns(5);
  const ended = (sequence) => ({ sequence, fact: { kind: 'ended', failed: false } });
  assert.deepEqual(trackTurns(undefined).end([ended(6)]), []);
  assert.deepEqual(end([ended(5), { sequence: 6, fact: { kind: 'opened' } }]), []);
  assert.deepEqual(end([ended(7), ended(8)]), [ended(8)]);
  assert.deepEqual(end([ended(8)]), []);
});

test('Server watch survives switching tabs and background; clicks cannot cross a grant change', async () => {
  const host = {
    rootId: 'root',
    hostName: 'MacBook Air',
    mirrored: true,
    serverBinding: 'server-' + 'a'.repeat(64),
  };
  const {
    nsh,
    server,
    hosts,
    inbox,
    shown,
    closed,
    opened,
    lifecycle,
    store,
    press,
    bridge,
    events,
    stopped,
    subscription,
  } = alerts(host);
  const chatVisible = nsh.signal(true);
  await setImmediate();
  await store.setNotification('completed', true);
  await store.setNotification('questions', true);
  inbox.set({ root: [] });
  const target = { rootId: 'root', sessionId: 'chat' };
  nsh.effect(() =>
    store.viewingSession(lifecycle() === 'active' && chatVisible() ? target : undefined),
  );
  const start = (session) =>
    store.watchConversation(
      'root',
      2,
      { sessionId: 'chat', after: 2 },
      2,
      undefined,
      () => {
        assert.ok(chatVisible());
      },
      session,
    );
  const watch = start({ id: 'chat', title: 'Review', incognito: false });
  bridge.onWatchAvailability((available) => watch.setAvailable(available), chatVisible);
  await setImmediate();
  const emit = (sequence, kind = 'ended', runId = 'run') =>
    events['ios.subscriptionItem']({
      rootId: 'root',
      subscriptionId: subscription(),
      generation: 9,
      item: { kind: 'events', events: [{ sequence, runId, fact: { kind, failed: false } }] },
    });
  emit(3);
  emit(5, 'opened');
  chatVisible.set(false);
  watch.leave();
  emit(6, 'ended', 'other');
  assert.deepEqual(stopped, []);
  emit(7);
  emit(7);
  await setImmediate();
  assert.deepEqual(
    shown.map((note) => note.title),
    ['Turn completed'],
  );
  assert.equal(shown[0].body, 'MacBook Air · Review');
  assert.deepEqual(stopped, [subscription()]);
  server.set({ sync: 'loading' });
  press(shown[0]);
  assert.equal(opened.length, 0);
  server.set({ sync: 'ready' });
  assert.deepEqual(opened, [{ ...target, binding: host.serverBinding }]);
  chatVisible.set(true);
  const active = start({ id: 'other', title: 'secret', incognito: false });
  await setImmediate();
  lifecycle.set('background');
  emit(8);
  inbox.set({
    root: [
      {
        sessionId: 'chat',
        sessionTitle: 'secret',
        generation: 2,
        incognito: true,
        summary: { kind: 'question', requestId: 'q' },
      },
    ],
  });
  await setImmediate();
  assert.deepEqual(
    shown.slice(1).map((note) => note.title),
    ['Turn completed', 'Question waiting for answer'],
  );
  assert.equal(shown[1].body, 'MacBook Air');
  assert.doesNotMatch(JSON.stringify(shown), /secret/);
  emit(9, 'opened');
  active.leave();
  const replacement = { ...host, serverBinding: 'server-' + 'b'.repeat(64) };
  hosts.set([replacement]);
  await setImmediate();
  assert.deepEqual(
    closed,
    shown.map((note) => note.id),
  );
  press(shown[1]);
  assert.equal(stopped.at(-1), subscription());
  start();
  await setImmediate();
  emit(9);
  await setImmediate();
  assert.notEqual(shown[3].id, shown[1].id);
  hosts.set([]);
  press(shown[3]);
  await setImmediate();
  assert.equal(closed.at(-1), shown[3].id);
  hosts.set([{ ...host, serverBinding: null }]);
  emit(10);
  hosts.set([{ ...host, ephemeral: true }]);
  emit(11);
  press(shown[1]);
  await setImmediate();
  assert.equal(shown.length, 4);
  assert.equal(opened.length, 1);
});

test('request actions verify the exact new request, and retire a reminder independently', async () => {
  const host = { rootId: 'root', pairingId: 'aa-bb', hostName: 'Mac' };
  const row = (requestId) => ({
    rootId: 'root',
    sessionId: 'chat',
    sessionTitle: 'Review',
    generation: 2,
    requestId,
    summary: { kind: 'permissions', requestId },
  });
  const old = row('old');
  const next = row('new:2');
  const reads = [];
  const { inbox, shown, closed, opened, store, press } = alerts(host, undefined, (query) => {
    reads.push([query.rootId, query.generation, query.input]);
    return {
      requestId: next.requestId,
      execution: { sessionId: 'chat' },
      request: { kind: 'permissions' },
      outcome: null,
    };
  });
  await setImmediate();
  await store.setNotification('approvals', true);
  inbox.set({ root: [old] });
  inbox.set({ root: [old, next] });
  await setImmediate();
  press({ id: shown[0].id + ':action:remind' });
  await setImmediate();
  assert.deepEqual(reads, [['root', 2, { sessionId: 'chat', requestId: 'new:2' }]]);
  assert.equal(shown[1].id, shown[0].id + ':later');
  assert.deepEqual(opened, []);
  press({ id: shown[1].id + ':action:view' });
  await setImmediate();
  assert.equal(store.requestedReview().item.requestId, next.requestId);
  store.requestedReview.set(undefined);
  inbox.set({ root: [old] });
  await setImmediate();
  assert.deepEqual(
    closed,
    shown.map((note) => note.id),
  );
  press({ id: shown[0].id + ':action:view' });
  await setImmediate();
  assert.equal(store.requestedReview(), undefined);
  assert.equal(reads.length, 2);
});

test('resolved requests and pairing replacement during the Host read invalidate actions', async () => {
  const host = { rootId: 'root', pairingId: 'aa-bb', hostName: 'Mac' };
  const record = {
    requestId: 'q',
    execution: { sessionId: 'chat' },
    request: { kind: 'question' },
    outcome: { kind: 'answered' },
  };
  let reads = 0;
  const { inbox, hosts, shown, opened, store, press } = alerts(host, undefined, () => {
    reads++;
    return record;
  });
  await setImmediate();
  await store.setNotification('questions', true);
  inbox.set({ root: [] });
  inbox.set({
    root: [
      {
        sessionId: 'chat',
        sessionTitle: '',
        generation: 2,
        summary: { kind: 'question', requestId: 'q' },
      },
    ],
  });
  await setImmediate();
  const action = (name) => press({ id: shown[0].id + ':action:' + name });
  action('remind');
  await setImmediate();
  assert.equal(shown.length, 1);
  record.outcome = null;
  action('view');
  hosts.set([{ ...host, pairingId: 'cc-dd' }]);
  await setImmediate();
  action('remind');
  await setImmediate();
  assert.equal(reads, 2);
  assert.equal(store.requestedReview(), undefined);
  assert.deepEqual(opened, []);
  assert.equal(shown.length, 1);
});
