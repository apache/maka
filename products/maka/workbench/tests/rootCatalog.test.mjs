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
import { fileURLToPath } from 'node:url';
import esbuild from 'esbuild';

const nshShim = `
export function signal(value, options) {
  let current = value;
  const read = () => current;
  read.set = (next) => {
    if (options?.equals === false || next !== current) current = next;
  };
  read.update = (fn) => read.set(fn(current));
  return read;
}
export const computed = (fn) => () => fn();
export const effect = (fn) => {
  fn();
};
export const cleanup = (fn) => {
  (globalThis.__makaCleanups ??= []).push(fn);
};
`;

const hostShim = `
function impl() {
  if (!globalThis.__rootHost) throw new Error('root host is not installed');
  return globalThis.__rootHost;
}
export const host = {
  rootSubscribe: (...args) => impl().rootSubscribe(...args),
  rootQuery: (...args) => impl().rootQuery(...args),
  listRoots: () => impl().listRoots(),
  refreshDirectory: () => impl().refreshDirectory(),
};
`;

const bundled = await esbuild.build({
  entryPoints: [fileURLToPath(new URL('../app/rootCatalog.ts', import.meta.url))],
  bundle: true,
  write: false,
  format: 'esm',
  platform: 'node',
  loader: { '.json': 'json' },
  logLevel: 'silent',
  plugins: [
    {
      name: 'workbench-test-shims',
      setup(build) {
        build.onResolve({ filter: /^nsh$/ }, () => ({ path: 'nsh', namespace: 'shim' }));
        build.onResolve({ filter: /^maka\/host$/ }, () => ({ path: 'host', namespace: 'shim' }));
        build.onLoad({ filter: /.*/, namespace: 'shim' }, (args) => ({
          contents: args.path === 'nsh' ? nshShim : hostShim,
          loader: 'js',
        }));
      },
    },
  ],
});

const { createRootCatalog } = await import(
  'data:text/javascript;base64,' + Buffer.from(bundled.outputFiles[0].contents).toString('base64')
);

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitFor(predicate, timeoutMs = 1200) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await sleep(10);
  }
  assert.ok(predicate(), 'condition was not reached before timeout');
}

function dispose() {
  const cleanups = globalThis.__makaCleanups ?? [];
  globalThis.__makaCleanups = [];
  for (const cleanup of cleanups) cleanup();
}

function rootInfo() {
  return {
    rootId: 'root-1',
    kind: 'remote',
    name: 'Remote',
    connected: true,
    connecting: false,
    state: 'connected',
    rttMs: null,
    lastError: null,
    admission: '1',
    endpoints: ['agent'],
    mirrored: false,
    hostFs: false,
  };
}

function fakeRootHost(catalog) {
  const subscriptions = [];
  globalThis.__rootHost = {
    async rootSubscribe(rootId, endpoint, method, input) {
      subscriptions.push({ rootId, endpoint, method, input });
      if (method === 'catalog' && input.scope.kind === 'all') {
        const entry = catalog.shift();
        if (entry instanceof Error) throw entry;
        const frames = Array.isArray(entry) ? [...entry] : [entry];
        return {
          async next() {
            if (frames.length === 0) return new Promise(() => {});
            const next = frames.shift();
            if (next instanceof Error) throw next;
            return next;
          },
          async close() {},
        };
      }
      return { next: () => new Promise(() => {}), close: async () => {} };
    },
    async rootQuery(rootId, endpoint, method) {
      if (method === 'projects') {
        return { kind: 'projects', revision: 'projects-1', projects: [], next: null };
      }
      throw new Error(`Unexpected query: ${rootId}.${endpoint}.${method}`);
    },
    listRoots: async () => [rootInfo()],
    refreshDirectory: async () => null,
  };
  return subscriptions;
}

const catalogSubscriptions = (subscriptions) =>
  subscriptions.filter((entry) => entry.method === 'catalog' && entry.input.scope.kind === 'all');

function snapshot(revision) {
  return { revision, sessions: [], needsYouCount: 0, after: null };
}

test('root catalog retries a transient failure, clears the error, and recovers', async (t) => {
  t.mock.method(console, 'warn', () => {});
  globalThis.__makaCleanups = [];
  t.after(dispose);
  const subscriptions = fakeRootHost([
    new Error(
      'Host rejected call or control request: original Host registration is no longer available',
    ),
    snapshot('rev-1'),
  ]);
  const catalog = createRootCatalog(
    () => true,
    () => [rootInfo()],
    () => assert.fail('checkConnections should not run for a transient failure'),
  );
  await waitFor(() => catalog.errors().length === 1);
  assert.match(String(catalog.errors()[0].reason), /original Host registration/);
  await waitFor(() => catalogSubscriptions(subscriptions).length === 2);
  await waitFor(() => catalog.errors().length === 0);
});

test('root catalog clears the error when a reconnect repeats the mounted revision', async (t) => {
  t.mock.method(console, 'warn', () => {});
  globalThis.__makaCleanups = [];
  t.after(dispose);
  const subscriptions = fakeRootHost([
    [snapshot('rev-1'), new Error('Host admission is paused')],
    snapshot('rev-1'),
  ]);
  const catalog = createRootCatalog(
    () => true,
    () => [rootInfo()],
    () => assert.fail('checkConnections should not run for a transient failure'),
  );
  await waitFor(() => catalog.errors().length === 1);
  await waitFor(() => catalogSubscriptions(subscriptions).length === 2);
  await waitFor(() => catalog.errors().length === 0);
});

test('root catalog keeps deterministic failures terminal', async (t) => {
  t.mock.method(console, 'warn', () => {});
  globalThis.__makaCleanups = [];
  t.after(dispose);
  const subscriptions = fakeRootHost([new Error('Invalid conversation scope')]);
  let checks = 0;
  const catalog = createRootCatalog(
    () => true,
    () => [rootInfo()],
    () => {
      checks += 1;
    },
  );
  await waitFor(() => catalog.errors().length === 1);
  await sleep(350);
  assert.equal(catalogSubscriptions(subscriptions).length, 1);
  assert.equal(checks, 1);
  assert.match(String(catalog.errors()[0].reason), /Invalid conversation scope/);
});

test('disposing the root catalog cancels a pending reconnect', async (t) => {
  t.mock.method(console, 'warn', () => {});
  globalThis.__makaCleanups = [];
  t.after(dispose);
  const subscriptions = fakeRootHost([new Error('Host admission is paused')]);
  const catalog = createRootCatalog(
    () => true,
    () => [rootInfo()],
    () => {},
  );
  await waitFor(() => catalog.errors().length === 1);
  dispose();
  await sleep(350);
  assert.equal(catalogSubscriptions(subscriptions).length, 1);
});
