/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { compileFunction } from 'node:vm';
import { transformSync } from 'esbuild';

function load(name: string, modules: Record<string, unknown>) {
  const file = new URL('../app/state/' + name + '.ts', import.meta.url);
  const { code } = transformSync(readFileSync(file, 'utf8'), { loader: 'ts', format: 'cjs' });
  const mod = { exports: {} };
  compileFunction(code, ['module', 'require'])(mod, (id: string) => modules[id]);
  return mod.exports as Record<string, (...args: any[]) => any>;
}

function fixture(enabled = true) {
  const effects: (() => void)[] = [];
  const calls: any[] = [];
  const watches = new Map<
    string,
    { receive: (page: any) => void; fail: (cause: unknown) => void }
  >();
  const pages = new Map<string, any>();
  let saved = ['a', 'b'];
  let connected = ['a', 'b'];
  let denied = false;
  const pool = {
    savedHosts: () => saved.map((rootId) => ({ rootId })),
    connectedHosts: () =>
      connected.map((rootId) => ({ host: { rootId }, connection: { generation: 1 } })),
    hostConnectionState: () =>
      denied ? { status: 'error', serverConnectFailure: 'accessDenied' } : { status: 'connected' },
    isBootstrapped: () => true,
  };
  const bridge = {
    liveActivityAvailable: () => enabled,
    hostSnapshot: () => ({ server: null }),
    hasAgentEndpoint: () => true,
    liveActivity: async (input: unknown) => {
      calls.push(input);
    },
    onWatchAvailability: () => {},
    watchHost(
      rootId: string,
      _generation: number,
      _id: string,
      _method: string,
      input: any,
      receive: any,
      fail: any,
    ) {
      assert.equal(input.filter, 'active');
      assert.equal(input.rootsOnly, false);
      watches.set(rootId, { receive, fail });
      return Object.assign(() => watches.delete(rootId), { setAvailable() {}, retry() {} });
    },
    async hostQuery(_endpoint: string, _method: string, input: any, rootId: string) {
      return await pages.get(rootId + ':' + input.position.cursor);
    },
  };
  const catalog = load('sessionCatalog', { '../bridge': bridge });
  const store = load('liveActivity', {
    nsh: {
      effect: (run: () => void) => {
        effects.push(run);
        run();
      },
      untracked: (fn: () => unknown) => fn(),
    },
    '../bridge': bridge,
    './hostPool': pool,
    './sessionCatalog': catalog,
  });
  store.startLiveActivityStore();
  return {
    calls,
    watches,
    pages,
    change(next: { saved?: string[]; connected?: string[]; denied?: boolean }) {
      saved = next.saved ?? saved;
      connected = next.connected ?? connected;
      denied = next.denied ?? denied;
      effects.forEach((effect) => effect());
    },
  };
}

const page = (revision: string, sessions: any[], after: string | null = null) => ({
  revision,
  sessions,
  after,
});
const row = (id: string, activity: string, extra = {}) => ({ id, activity, ...extra });
const flush = () => setImmediate();

test('ordinary app without an extension opens no active catalog watches', () => {
  const f = fixture(false);
  assert.equal(f.watches.size, 0);
  assert.deepEqual(f.calls, []);
});

test('complete pages count working and waiting by Host without leaking incognito', async () => {
  const f = fixture();
  f.pages.set(
    'a:next',
    page('1', [row('child', 'waiting'), row('secret', 'working', { incognito: true })]),
  );
  f.watches.get('a')!.receive(page('1', [row('same', 'working')], 'next'));
  f.watches.get('b')!.receive(page('1', [row('same', 'waiting')]));
  await flush();
  assert.equal(f.calls.length, 1);
  assert.deepEqual(
    { ...f.calls[0], observedAt: 0 },
    { kind: 'update', running: 1, waiting: 2, partial: false, observedAt: 0 },
  );
  f.change({ connected: ['a'] });
  f.watches.get('a')!.receive(page('2', []));
  await flush();
  assert.ok(
    f.calls.slice(1).every((call) => call.kind !== 'update' || call.running + call.waiting > 0),
    'disconnect must not manufacture an all-clear',
  );
  assert.equal(f.calls.at(-1).partial, true);
  f.change({ saved: ['a'] });
  await flush();
  assert.ok(
    f.calls.some((call) => call.kind === 'clear'),
    'unpair clears the prior private snapshot',
  );
});

test('an obsolete in-flight page cannot overwrite a newer complete revision', async () => {
  const f = fixture();
  const pending = Promise.withResolvers<any>();
  f.pages.set('a:next', pending.promise);
  const old = f.watches.get('a')!;
  old.receive(page('1', [row('old', 'waiting')], 'next'));
  old.receive(page('2', [row('new', 'working')]));
  f.watches.get('b')!.receive(page('1', []));
  await flush();
  pending.resolve(page('1', [row('late', 'waiting')]));
  await flush();
  assert.equal(f.calls.length, 1);
  assert.equal(f.calls[0].running, 1);
  assert.equal(f.calls[0].waiting, 0);
  f.change({ denied: true });
  await flush();
  assert.ok(
    f.calls.some((call) => call.kind === 'clear'),
    'revocation clears the activity',
  );
});
