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
    node.dispose?.();
    node.dispose = undefined;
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
    cleanup(dispose) {
      listener.dispose = dispose;
    },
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
    signal: nsh.signal,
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

test('returning to a parent keeps its child card until the resumed catalog replies', async () => {
  const { connect, catalog, store, signal } = sessions('B');
  connect(1);
  const visible = signal(true);
  const children = store.watchRelatedSessions('B', 'parent', visible, 'children');
  catalog.get('B')(head);
  await setImmediate();
  assert.deepEqual(children.sessions(), [shared]);
  visible.set(false);
  visible.set(true);
  assert.deepEqual(children.sessions(), [shared], 'no empty frame on back navigation');
  catalog.get('B')({ revision: '2', sessions: [] });
  await setImmediate();
  assert.deepEqual(children.sessions(), [], 'an empty reply is authoritative');
  connect(2);
  assert.equal(children.sessions(), null, 'do not reuse a previous connection');
});
