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
export const batch = (fn) => fn();
export const cleanup = (fn) => {
  (globalThis.__makaCleanups ??= []).push(fn);
};
export const platform = { idiom: 'desktop' };
`;

const hostShim = `export const host = { systemLocale: 'en-US' };`;

const bundled = await esbuild.build({
  entryPoints: [fileURLToPath(new URL('../app/browsing.ts', import.meta.url))],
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

const { createBrowsing } = await import(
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

function snapshot(revision) {
  return { revision, sessions: [], needsYouCount: 0, after: null };
}

function fakeHost(catalog) {
  const subscriptions = [];
  const host = {
    subscriptions,
    async subscribe(endpoint, method, input) {
      subscriptions.push({ endpoint, method, input });
      if (method === 'watchSessionGroups') {
        return { next: () => new Promise(() => {}), close: async () => {} };
      }
      if (method === 'catalog' && input.scope.kind !== 'all') {
        return { next: () => new Promise(() => {}), close: async () => {} };
      }
      const next = catalog.shift();
      if (next instanceof Error) throw next;
      let delivered = false;
      return {
        async next() {
          if (delivered) return new Promise(() => {});
          delivered = true;
          return next;
        },
        async close() {},
      };
    },
    async query(endpoint, method) {
      if (method === 'projects') {
        return { kind: 'projects', revision: 'projects-1', projects: [], next: null };
      }
      throw new Error(`Unexpected query: ${endpoint}.${method}`);
    },
  };
  return host;
}

const catalogSubscriptions = (host) =>
  host.subscriptions.filter(
    (entry) => entry.method === 'catalog' && entry.input.scope.kind === 'all',
  );

test('browsing retries a transient catalog failure, clears the error, and keeps the binding on a retired Host', async (t) => {
  t.mock.method(console, 'warn', () => {});
  globalThis.__makaCleanups = [];
  t.after(dispose);
  const host = fakeHost([
    new Error(
      'Host rejected call or control request: original Host registration is no longer available',
    ),
    snapshot('rev-1'),
  ]);
  const browsing = createBrowsing(host, 'agent', { sessionGroups: true });
  await waitFor(() => browsing.error() !== '');
  assert.match(browsing.error(), /original Host registration is no longer available/);
  await waitFor(() => catalogSubscriptions(host).length === 2);
  await waitFor(() => browsing.error() === '' && browsing.loading() === false);
});

test('browsing keeps deterministic catalog failures terminal', async (t) => {
  t.mock.method(console, 'warn', () => {});
  globalThis.__makaCleanups = [];
  t.after(dispose);
  const host = fakeHost([new Error('Invalid conversation scope')]);
  const browsing = createBrowsing(host, 'agent', { sessionGroups: true });
  await waitFor(() => browsing.error() !== '');
  await sleep(350);
  assert.equal(catalogSubscriptions(host).length, 1);
  assert.match(browsing.error(), /Invalid conversation scope/);
});

test('refresh resolves after a failed catalog attempt while reconnect continues', async (t) => {
  t.mock.method(console, 'warn', () => {});
  globalThis.__makaCleanups = [];
  t.after(dispose);
  const host = fakeHost([
    new Error('Host admission is paused'),
    new Error('Host admission is paused'),
  ]);
  const browsing = createBrowsing(host, 'agent', { sessionGroups: true });
  await waitFor(() => browsing.error() !== '');
  const refreshed = browsing.refresh();
  await waitFor(() => catalogSubscriptions(host).length === 2);
  const outcome = await Promise.race([
    refreshed.then(() => 'resolved'),
    sleep(150).then(() => 'pending'),
  ]);
  assert.equal(outcome, 'resolved');
});

test('disposing browsing cancels a pending reconnect', async (t) => {
  t.mock.method(console, 'warn', () => {});
  globalThis.__makaCleanups = [];
  t.after(dispose);
  const host = fakeHost([new Error('Host admission is paused')]);
  const browsing = createBrowsing(host, 'agent', { sessionGroups: true });
  await waitFor(() => browsing.error() !== '');
  dispose();
  await sleep(350);
  assert.equal(catalogSubscriptions(host).length, 1);
});
