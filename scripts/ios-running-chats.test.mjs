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
  const hosts = rootIds.map((rootId) => ({ rootId, hostName: rootId }));
  const connectedHosts = nsh.signal([]);
  const catalog = new Map();
  const lists = new Map();
  const bridge = {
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
    catalog,
    lists,
    connect: (generation) =>
      connectedHosts.set(hosts.map((host) => ({ host, connection: { generation } }))),
    running: () => store.runningChats().map(({ rootId, session }) => [rootId, session.id]),
  };
}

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

test('iOS alerts require opt-in, diff complete inboxes and route only the original pairing', async () => {
  const nsh = reactive();
  const host = { rootId: 'root', pairingId: 'aa-bb' };
  const hosts = nsh.signal([host]);
  const inbox = nsh.signal({});
  const shown = [],
    closed = [],
    opened = [],
    badges = [];
  let asked = 0,
    press;
  const lifecycle = nsh.signal('active');
  const store = load('notifications', {
    nsh: {
      ...nsh,
      lifecycle,
      Storage: { getItem: async () => null, setItem: async () => {} },
      Notifications: {
        on: (_, callback) => {
          press = callback;
        },
        permission: async () => 'default',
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
    './notificationPolicy': load('notificationPolicy', {}),
    './hostPool': {
      savedHosts: hosts,
      hostById: () => hosts()[0],
      isBootstrapped: () => true,
      openNotification: (target) => opened.push(target),
    },
    './inbox': { inboxSnapshot: inbox, reliablePendingCount: () => inbox().root?.length },
  });
  store.startNotifications();
  await setImmediate();
  assert.equal(asked, 0);
  await store.setNotification('approvals', true);
  assert.equal(asked, 1);
  const request = (requestId, kind = 'permissions', sessionId = 'chat') => ({
    sessionId,
    summary: { kind, requestId },
    sessionTitle: 'secret',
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
  assert.doesNotMatch(JSON.stringify(shown), /secret/);
  press(shown[0]);
  inbox.set({ root: [] });
  await setImmediate();
  assert.deepEqual(closed, [shown[0].id]);
  await store.setNotification('failed', true);
  await store.notifyEnd(
    'root',
    'chat',
    true,
    async () => false,
    () => true,
  );
  await store.notifyEnd(
    'root',
    'chat',
    true,
    async () => true,
    () => true,
  );
  await setImmediate();
  assert.deepEqual(
    shown.map(({ title }) => title),
    ['Needs approval', 'Turn failed'],
  );
  assert.equal(asked, 1);
  hosts.set([{ ...host, pairingId: 'ee-ff' }]);
  press(shown[0]);
  assert.deepEqual(opened, [{ ...host, sessionId: 'chat' }]);
});

test('iOS turn alerts skip history, replay and unfenced watches', () => {
  const { watchEnd } = load('notificationPolicy', {});
  const end = watchEnd(5);
  const ended = (sequence) => ({ sequence, fact: { kind: 'ended', failed: false } });
  assert.equal(watchEnd(undefined)([ended(6)]), undefined);
  assert.equal(end([ended(5), { sequence: 6, fact: { kind: 'opened' } }]), undefined);
  assert.deepEqual(end([ended(7), ended(8)]), ended(8));
  assert.equal(end([ended(8)]), undefined);
});
