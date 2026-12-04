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
import { registerHooks } from 'node:module';
import test from 'node:test';

const appRoot = new URL('../app/', import.meta.url);

// Minimal real reactive runtime so createRootCatalog effects & computeds execute authentically.
let currentObserver = null;
function createReactive() {
  const cleanups = [];
  function signal(initial) {
    let value = initial;
    const subs = new Set();
    const read = () => {
      if (currentObserver) subs.add(currentObserver);
      return value;
    };
    read.set = (next) => {
      if (Object.is(next, value)) return;
      value = next;
      for (const fn of [...subs]) fn();
    };
    read.update = (fn) => read.set(fn(value));
    return read;
  }
  function computed(fn) {
    return () => fn();
  }
  function effect(fn) {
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
  }
  function cleanup(fn) {
    cleanups.push(fn);
  }
  return {
    signal,
    computed,
    effect,
    cleanup,
    dispose() {
      for (const fn of cleanups.splice(0)) fn();
    },
  };
}

const reactive = createReactive();
globalThis.__testReactive = reactive;

const clientHandlers = new Map();
globalThis.__testRootClient = (rootId) => {
  const handler = clientHandlers.get(rootId);
  if (!handler) throw new Error(`unexpected rootClient(${rootId})`);
  return handler;
};
let mirrorHandler = async () => ({ kind: 'unavailable' });
globalThis.__testReadMirror = (req) => mirrorHandler(req);

const stubs = {
  nsh: `const r = globalThis.__testReactive;
    export const signal = r.signal;
    export const computed = r.computed;
    export const effect = r.effect;
    export const cleanup = r.cleanup;
    export const platform = { idiom: 'desktop' };`,
  rootClient: `export const readMirror = (req) => globalThis.__testReadMirror(req);
    export const rootClient = (id) => globalThis.__testRootClient(id);`,
  makaServer: `export const mirrorPage = async (read, req) => ({ reply: await read(req), restarted: false });`,
  locale: `export const tr = (key) => key;`,
};

const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'nsh') {
      return { url: `data:text/javascript,${encodeURIComponent(stubs.nsh)}`, shortCircuit: true };
    }
    if (context.parentURL?.startsWith(appRoot.href)) {
      if (specifier === './rootClient') {
        return {
          url: `data:text/javascript,${encodeURIComponent(stubs.rootClient)}`,
          shortCircuit: true,
        };
      }
      if (specifier === './locale') {
        return {
          url: `data:text/javascript,${encodeURIComponent(stubs.locale)}`,
          shortCircuit: true,
        };
      }
      if (specifier.endsWith('/plugins/shared/makaServer')) {
        return {
          url: `data:text/javascript,${encodeURIComponent(stubs.makaServer)}`,
          shortCircuit: true,
        };
      }
      if (specifier.startsWith('.') && !/\.\w+$/.test(specifier)) {
        return next(`${specifier}.ts`, context);
      }
    }
    return next(specifier, context);
  },
});

const { createRootCatalog } = await import(new URL('rootCatalog.ts', appRoot));
hooks.deregister();

async function flush() {
  for (let i = 0; i < 40; i++) await Promise.resolve();
}

const session = (id, updatedAt = 1) => ({
  id,
  kind: 'agent',
  title: id,
  updatedAt,
  pinned: false,
  activity: 'idle',
  workspace: { path: '/repo' },
});

function makeStream() {
  let pending = null;
  const queued = [];
  const stream = {
    closed: false,
    push(page) {
      if (pending) {
        const { resolve } = pending;
        pending = null;
        resolve(page);
      } else {
        queued.push(page);
      }
    },
    next() {
      if (queued.length) return Promise.resolve(queued.shift());
      if (stream.closed) return Promise.resolve(null);
      return new Promise((resolve) => {
        pending = { resolve };
      });
    },
    async close() {
      stream.closed = true;
      if (pending) {
        const { resolve } = pending;
        pending = null;
        resolve(null);
      }
    },
  };
  return stream;
}

test('createRootCatalog assembles multi-page live updates atomically on one revision without dropping shifted rows or shrinking', async () => {
  clientHandlers.clear();
  const stream = makeStream();
  let listResolver = null;
  const listCalls = [];

  clientHandlers.set('root-a', {
    subscribe: async () => stream,
    query: async (_endpoint, method, input) => {
      if (method === 'projects') {
        return { kind: 'projects', revision: 'p1', projects: [], next: null };
      }
      if (method === 'gitRevisions') {
        return { remotes: [], worktrees: [] };
      }
      if (method === 'list') {
        listCalls.push(input.position);
        return new Promise((resolve, reject) => {
          listResolver = { resolve, reject };
        });
      }
      throw new Error(`unexpected query ${method}`);
    },
  });

  const active = reactive.signal(true);
  const roots = reactive.signal([
    {
      rootId: 'root-a',
      kind: 'local',
      name: 'Host A',
      connected: true,
      endpoints: ['agent'],
      admission: 'a1',
    },
  ]);

  const catalog = createRootCatalog(active, roots, () => {});
  await flush();

  // Page 1 (32 sessions: s1..s32)
  const page1Sessions = Array.from({ length: 32 }, (_, i) => session(`s${i + 1}`, 1000 - i));
  stream.push({
    revision: 'rev-1',
    sessions: page1Sessions,
    needsYouCount: 0,
    before: null,
    after: 'c1',
  });
  await flush();
  assert.equal(catalog.merged().rows.length, 32);

  // User loads Page 2 (s33..s64)
  catalog.more();
  await flush();
  assert.equal(listCalls.length, 1);
  const page2Sessions = Array.from({ length: 32 }, (_, i) => session(`s${i + 33}`, 900 - i));
  listResolver.resolve({
    revision: 'rev-1',
    sessions: page2Sessions,
    needsYouCount: 0,
    before: 'c1',
    after: 'c2',
  });
  listResolver = null;
  await flush();
  assert.equal(catalog.merged().rows.length, 64);

  // Live rev-2 arrives with brand-new X at #1 (shifting s32 onto Page 2, and deleting s64).
  // While rev-2 Page 2 is still in flight, the previous complete 64-row rev-1 window MUST stay mounted!
  const rev2Page1 = [session('X', 2000), ...page1Sessions.slice(0, 31)];
  stream.push({
    revision: 'rev-2',
    sessions: rev2Page1,
    needsYouCount: 0,
    before: null,
    after: 'c1-r2',
  });
  await flush();
  assert.equal(catalog.merged().rows.length, 64, 'window must not shrink while rev-2 assembles');
  assert.equal(
    catalog.merged().rows[0].session.id,
    's1',
    'previous revision stays mounted until atomic swap',
  );
  assert.equal(listCalls.length, 2);
  assert.equal(listCalls[1].revision, 'rev-2');

  // If rev-2 Page 2 conflicts (agent_catalog_changed), old complete window STILL stays intact!
  listResolver.reject(new Error('agent_catalog_changed'));
  listResolver = null;
  await flush();
  assert.equal(catalog.merged().rows.length, 64);
  assert.equal(catalog.merged().rows[0].session.id, 's1');

  // rev-3 arrives and completes cleanly -> s32 is preserved at index 32 and deleted s64 is gone!
  const rev3Page1 = [session('X', 2001), ...page1Sessions.slice(0, 31)];
  stream.push({
    revision: 'rev-3',
    sessions: rev3Page1,
    needsYouCount: 0,
    before: null,
    after: 'c1-r3',
  });
  await flush();
  const rev3Page2 = [page1Sessions[31], ...page2Sessions.slice(0, 31)]; // s32..s63 (s64 deleted)
  listResolver.resolve({
    revision: 'rev-3',
    sessions: rev3Page2,
    needsYouCount: 0,
    before: 'c1-r3',
    after: null,
  });
  listResolver = null;
  await flush();

  const ids = catalog.merged().rows.map((r) => r.session.id);
  assert.equal(ids.length, 64);
  assert.equal(ids[0], 'X');
  assert.equal(ids[32], 's32', 'shifted row s32 must NOT disappear');
  assert.equal(ids.includes('s64'), false, 'deleted tail row s64 must NOT linger');
  reactive.dispose();
});

test('createRootCatalog reconciles root topology incrementally without restarting untouched roots', async () => {
  clientHandlers.clear();
  const streamsA = [];
  const streamsB = [];
  let projectsReadsA = 0;

  clientHandlers.set('root-a', {
    subscribe: async () => {
      const s = makeStream();
      streamsA.push(s);
      return s;
    },
    query: async (_endpoint, method) => {
      if (method === 'projects') {
        projectsReadsA += 1;
        return { kind: 'projects', revision: 'p1', projects: [], next: null };
      }
      return { remotes: [], worktrees: [] };
    },
  });
  clientHandlers.set('root-b', {
    subscribe: async () => {
      const s = makeStream();
      streamsB.push(s);
      return s;
    },
    query: async (_endpoint, method) => {
      if (method === 'projects') {
        return { kind: 'projects', revision: 'p1', projects: [], next: null };
      }
      return { remotes: [], worktrees: [] };
    },
  });

  const active = reactive.signal(true);
  const rootA = {
    rootId: 'root-a',
    kind: 'local',
    name: 'Host A',
    connected: true,
    endpoints: ['agent'],
    admission: 'a1',
  };
  const rootB = {
    rootId: 'root-b',
    kind: 'remote',
    name: 'Host B',
    connected: true,
    endpoints: ['agent'],
    admission: 'b1',
  };
  const roots = reactive.signal([rootA]);

  createRootCatalog(active, roots, () => {});
  await flush();
  assert.equal(streamsA.length, 1);
  assert.equal(projectsReadsA, 1);

  // Adding root-b must NOT close or restart root-a!
  roots.set([rootA, rootB]);
  await flush();
  assert.equal(streamsA.length, 1, 'root-a stream must not be restarted');
  assert.equal(streamsA[0].closed, false);
  assert.equal(projectsReadsA, 1, 'root-a projects must not be refetched');
  assert.equal(streamsB.length, 1);

  // Removing root-b closes only root-b, leaving root-a untouched.
  roots.set([rootA]);
  await flush();
  assert.equal(streamsB[0].closed, true);
  assert.equal(streamsA.length, 1);
  assert.equal(streamsA[0].closed, false);
  reactive.dispose();
});

test('createRootCatalog does not shrink when an in-flight old-revision extend finishes while a new revision is assembling', async () => {
  clientHandlers.clear();
  const stream = makeStream();
  const pendingQueries = [];

  clientHandlers.set('root-1', {
    subscribe: async () => stream,
    query: async (_endpoint, method, input) => {
      if (method === 'projects') {
        return { kind: 'projects', revision: 'p1', projects: [], next: null };
      }
      if (method === 'list') {
        return new Promise((resolve, reject) => {
          pendingQueries.push({
            revision: input.position?.revision,
            cursor: input.position?.cursor,
            resolve,
            reject,
          });
        });
      }
      return { remotes: [], worktrees: [] };
    },
  });

  const active = reactive.signal(true);
  const roots = reactive.signal([
    { rootId: 'root-1', kind: 'local', name: 'Host 1', connected: true, endpoints: ['agent'] },
  ]);
  const catalog = createRootCatalog(active, roots, () => {});
  await flush();

  const p1 = Array.from({ length: 32 }, (_, i) => session(`s${i + 1}`, 1000 - i));
  const p2 = Array.from({ length: 32 }, (_, i) => session(`s${i + 33}`, 900 - i));
  const p3 = Array.from({ length: 32 }, (_, i) => session(`s${i + 65}`, 800 - i));

  // Page 1 -> Page 2 (64 rows)
  stream.push({ revision: 'rev-1', sessions: p1, needsYouCount: 0, before: null, after: 'c1' });
  await flush();
  catalog.more();
  await flush();
  pendingQueries
    .shift()
    .resolve({ revision: 'rev-1', sessions: p2, needsYouCount: 0, before: 'c1', after: 'c2' });
  await flush();
  assert.equal(catalog.merged().rows.length, 64);

  // User requests Page 3 on rev-1 (in flight) AND rev-2 starts assembling Page 2 concurrently!
  catalog.more();
  await flush();
  assert.equal(pendingQueries.length, 1);
  assert.equal(pendingQueries[0].revision, 'rev-1');

  stream.push({
    revision: 'rev-2',
    sessions: [session('X', 2000), ...p1.slice(0, 31)],
    needsYouCount: 0,
    before: null,
    after: 'r2-c1',
  });
  await flush();
  assert.equal(pendingQueries.length, 2);
  assert.equal(pendingQueries[1].revision, 'rev-2');

  // Old rev-1 Page 3 completes FIRST -> visible window grows to 96 rows!
  pendingQueries[0].resolve({
    revision: 'rev-1',
    sessions: p3,
    needsYouCount: 0,
    before: 'c2',
    after: 'c3',
  });
  await flush();
  assert.equal(catalog.merged().rows.length, 96);

  // Now rev-2 Page 2 completes -> MUST NOT shrink 96 -> 64; must request rev-2 Page 3 before swapping!
  pendingQueries[1].resolve({
    revision: 'rev-2',
    sessions: [p1[31], ...p2.slice(0, 31)],
    needsYouCount: 0,
    before: 'r2-c1',
    after: 'r2-c2',
  });
  await flush();
  assert.equal(catalog.merged().rows.length, 96, 'must not shrink from 96 back to 64');
  assert.equal(pendingQueries.length, 3);
  assert.equal(pendingQueries[2].revision, 'rev-2');

  // rev-2 Page 3 completes -> atomic swap at 96 rows!
  pendingQueries[2].resolve({
    revision: 'rev-2',
    sessions: [p2[31], ...p3.slice(0, 31)],
    needsYouCount: 0,
    before: 'r2-c2',
    after: null,
  });
  await flush();
  assert.equal(catalog.merged().rows.length, 96);
  assert.equal(catalog.merged().rows[0].session.id, 'X');
  reactive.dispose();
});

test('createRootCatalog shares one mirror projects query across multiple offline roots in the same topology batch', async () => {
  clientHandlers.clear();
  let projectsQueries = 0;
  let sessionQueries = 0;
  mirrorHandler = async (req) => {
    if (req.kind === 'projects') {
      projectsQueries += 1;
      return { kind: 'ready', value: { projects: [] } };
    }
    sessionQueries += 1;
    return { kind: 'ready', value: { sessions: [], coverage: [], nextCursor: null } };
  };

  const active = reactive.signal(true);
  const roots = reactive.signal([
    {
      rootId: 'off-1',
      kind: 'remote',
      name: 'Off 1',
      connected: false,
      mirrored: true,
      endpoints: [],
    },
    {
      rootId: 'off-2',
      kind: 'remote',
      name: 'Off 2',
      connected: false,
      mirrored: true,
      endpoints: [],
    },
    {
      rootId: 'off-3',
      kind: 'remote',
      name: 'Off 3',
      connected: false,
      mirrored: true,
      endpoints: [],
    },
  ]);
  createRootCatalog(active, roots, () => {});
  await flush();
  assert.equal(
    projectsQueries,
    1,
    '3 offline roots in one batch must share 1 mirror projects query',
  );
  assert.equal(sessionQueries, 3, 'each offline root still reads its own sessions');
  reactive.dispose();
});
