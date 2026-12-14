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

test('running chats exclude only the owning computer’s bot, including deferred heads', async () => {
  const hosts = ['A', 'B'].map((rootId) => ({
    host: { rootId, hostName: rootId },
    connection: { generation: 1 },
  }));
  const catalog = new Map();
  let pendingList;
  let blocked = false;
  let runEffect;
  const shared = { id: 'same', activity: 'working' };
  const bridge = {
    hasAgentEndpoint: Boolean,
    onWatchAvailability() {},
    watchHost(rootId, _generation, _key, method, _input, receive) {
      if (method === 'catalog') catalog.set(rootId, receive);
      return Object.assign(() => {}, { setAvailable() {}, retry() {} });
    },
    async hostQuery(_endpoint, method, _input, rootId) {
      if (method === 'list') {
        if (blocked)
          return await new Promise((resolve) => {
            pendingList = resolve;
          });
        return { revision: '1', sessions: [shared] };
      }
      assert.equal(method, 'botOutbox');
      return { sessionId: rootId === 'A' ? shared.id : null };
    },
  };
  const store = load('sessions', {
    '../bridge': bridge,
    './sessionCatalog': load('sessionCatalog', { '../bridge': bridge }),
    './hostPool': {
      connectedHosts: () => hosts,
      savedHosts: () => hosts.map(({ host }) => host),
      activeHostInfo: (id) => hosts.find(({ host }) => host.rootId === id)?.connection,
      selectedScopeRootId: () => null,
    },
    nsh: {
      computed: (read) => read,
      effect: (run) => {
        runEffect = run;
        run();
      },
      untracked: (read) => read(),
      signal(value) {
        return Object.assign(() => value, {
          set(next) {
            value = next;
          },
          update(fn) {
            value = fn(value);
          },
        });
      },
    },
  });
  store.startSessionsStore();
  await setImmediate();
  const running = () => store.runningChats().map(({ rootId, session }) => [rootId, session.id]);
  assert.deepEqual(running(), [['B', 'same']]);
  blocked = true;
  const refresh = store.refreshHostSessions('B', 'B', 'mutation');
  assert.deepEqual(running(), [['B', 'same']], 'refresh keeps the current snapshot');
  pendingList({ revision: '1', sessions: [shared] });
  await refresh;
  hosts[1].connection = { generation: 2 };
  runEffect();
  assert.deepEqual(running(), [], 'a new connection does not expose the old snapshot');
  pendingList({ revision: '1', sessions: [shared] });
  await setImmediate();
  assert.deepEqual(running(), [['B', 'same']], 'fresh head restores the accessory');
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
