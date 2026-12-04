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
const native = {
  nsh: `export const signal = initial => {
      let value = initial;
      const read = () => value;
      read.set = next => { value = next; };
      return read;
    };
    export const batch = fn => fn();
    export const cleanup = () => {};
    export const platform = { idiom: 'desktop' };`,
  locale: `export const tr = key => key;`,
};
const hooks = registerHooks({
  resolve(specifier, context, next) {
    const key =
      context.parentURL?.startsWith(appRoot.href) && specifier === './locale'
        ? 'locale'
        : specifier;
    if (key in native)
      return { url: `data:text/javascript,${encodeURIComponent(native[key])}`, shortCircuit: true };
    if (
      context.parentURL?.startsWith(appRoot.href) &&
      specifier.startsWith('.') &&
      !/\.\w+$/.test(specifier)
    )
      return next(`${specifier}.ts`, context);
    return next(specifier, context);
  },
});
const { createBrowsing } = await import(new URL('browsing.ts', appRoot));
const { evaluateAutoLoad } = await import(new URL('scopedRoots.ts', appRoot));
hooks.deregister();

async function flush() {
  for (let i = 0; i < 30; i++) await Promise.resolve();
}

const session = (id, title = id) => ({
  id,
  revision: 1,
  title,
  archived: false,
  pinned: false,
  activity: 'idle',
  createdAt: 1,
  updatedAt: 1,
});

function setup() {
  const streams = [];
  const subscribeInputs = [];
  let projectReads = 0;
  let projects = [{ reference: { id: 'p1' }, name: 'Alpha', path: '/alpha', archived: false }];
  const host = {
    subscribe: async (endpoint, method, input) => {
      assert.equal(endpoint, 'agent');
      assert.equal(method, 'catalog');
      subscribeInputs.push(input);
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
            queued.push({ ok: page });
          }
        },
        fail(reason) {
          if (pending) {
            const { reject } = pending;
            pending = null;
            reject(reason);
          } else {
            queued.push({ err: reason });
          }
        },
        next: () => {
          if (queued.length) {
            const item = queued.shift();
            return 'err' in item ? Promise.reject(item.err) : Promise.resolve(item.ok);
          }
          return new Promise((resolve, reject) => {
            pending = { resolve, reject };
          });
        },
        close: async () => {
          stream.closed = true;
        },
      };
      streams.push(stream);
      return stream;
    },
    query: async (_endpoint, method) => {
      if (method === 'projects') {
        projectReads += 1;
        return { kind: 'projects', revision: String(projectReads), projects, next: null };
      }
      throw new Error(`unexpected query: ${method}`);
    },
  };
  return {
    host,
    streams,
    subscribeInputs,
    get projectReads() {
      return projectReads;
    },
    setProjects(next) {
      projects = next;
    },
  };
}

test('catalog observation cancellation rebinds without surfacing a browser error or clearing sessions', async () => {
  const harness = setup();
  const browser = createBrowsing(harness.host);
  await flush();
  assert.equal(harness.streams.length, 1);

  harness.streams[0].push({
    revision: 'rev-1',
    sessions: [session('s1', 'First conversation')],
    needsYouCount: 1,
    before: null,
    after: null,
  });
  await flush();
  assert.deepEqual(
    browser.sessions().map((entry) => entry.id),
    ['s1'],
  );
  assert.equal(browser.error(), '');
  assert.equal(harness.projectReads, 1);

  harness.setProjects([
    { reference: { id: 'p1' }, name: 'Alpha', path: '/alpha', archived: false },
    { reference: { id: 'p2' }, name: 'Beta', path: '/beta', archived: false },
  ]);
  harness.streams[0].fail(new Error('agent_observation_cancelled'));
  await flush();

  assert.equal(browser.error(), '', 'reconfiguration cancellation must not flash a browser error');
  assert.deepEqual(
    browser.sessions().map((entry) => entry.id),
    ['s1'],
    'mounted sessions remain visible across rebind',
  );
  assert.equal(harness.streams.length, 2);
  assert.equal(harness.streams[0].closed, true);
  assert.equal(harness.projectReads, 2);

  harness.streams[1].push({
    revision: 'rev-2',
    sessions: [session('s1', 'First conversation'), session('s2', 'Second conversation')],
    needsYouCount: 0,
    before: null,
    after: null,
  });
  await flush();
  assert.deepEqual(
    browser.sessions().map((entry) => entry.id),
    ['s1', 's2'],
  );
  assert.equal(browser.projects().length, 2);
  assert.equal(browser.error(), '');
});

test('non-cancellation catalog failures remain visible for explicit browser refresh', async () => {
  const harness = setup();
  const browser = createBrowsing(harness.host);
  await flush();
  harness.streams[0].push({
    revision: 'rev-1',
    sessions: [session('s1')],
    needsYouCount: 0,
    before: null,
    after: null,
  });
  await flush();

  harness.streams[0].fail(new Error('agent_closed'));
  await flush();
  assert.equal(harness.streams.length, 1);
  assert.equal(browser.error(), 'Connection interrupted. Your draft is kept.');
});

test('rootsOnly applies only to the ordinary agent thread list, keeping archived children and agent-created rooms visible', async () => {
  const agentHarness = setup();
  const agentBrowser = createBrowsing(agentHarness.host, 'agent');
  await flush();
  assert.equal(agentHarness.subscribeInputs.at(-1).rootsOnly, true);

  agentBrowser.setFilter('archived');
  await flush();
  assert.equal(agentHarness.subscribeInputs.at(-1).rootsOnly, false);

  agentBrowser.setFilter('needs_you');
  await flush();
  assert.equal(agentHarness.subscribeInputs.at(-1).rootsOnly, false);

  const roomHarness = setup();
  const roomBrowser = createBrowsing(roomHarness.host, 'room');
  await flush();
  assert.equal(roomHarness.subscribeInputs.at(-1).rootsOnly, false);

  roomBrowser.setFilter('archived');
  await flush();
  assert.equal(roomHarness.subscribeInputs.at(-1).rootsOnly, false);
});

test('catalog updates referencing an unknown project id reload projects once without looping on absent projects', async () => {
  const harness = setup();
  const browser = createBrowsing(harness.host);
  await flush();
  assert.equal(harness.projectReads, 1);

  // A session created elsewhere registers a new project after startup.
  harness.setProjects([
    { reference: { id: 'p1' }, name: 'Alpha', path: '/alpha', archived: false },
    { reference: { id: 'p2' }, name: 'Beta', path: '/beta', archived: false },
  ]);
  harness.streams[0].push({
    revision: 'rev-1',
    sessions: [
      { ...session('s1'), workspace: { path: '/beta', projectId: 'p2' } },
      { ...session('s2'), workspace: { path: '/archived', projectId: 'p-archived' } },
    ],
    needsYouCount: 0,
    before: null,
    after: null,
  });
  await flush();
  assert.equal(harness.projectReads, 2);
  assert.deepEqual(
    browser.projects().map((project) => project.reference.id),
    ['p1', 'p2'],
  );

  // Subsequent catalog revisions with the same absent project id do not re-query projects.
  harness.streams[0].push({
    revision: 'rev-2',
    sessions: [
      { ...session('s1', 'Updated'), workspace: { path: '/beta', projectId: 'p2' } },
      { ...session('s2'), workspace: { path: '/archived', projectId: 'p-archived' } },
    ],
    needsYouCount: 0,
    before: null,
    after: null,
  });
  await flush();
  assert.equal(harness.projectReads, 2);
});

test('page-1-only catalog updates do not trigger background list queries when new sessions shift the tail', async () => {
  const listCalls = [];
  const harness = setup();
  const baseQuery = harness.host.query;
  harness.host.query = async (endpoint, method, input) => {
    if (method === 'list') {
      listCalls.push(input);
      throw new Error('unexpected agent:list call for page-1-only catalog');
    }
    return baseQuery(endpoint, method, input);
  };

  const browser = createBrowsing(harness.host);
  await flush();

  harness.streams[0].push({
    revision: 'rev-1',
    sessions: [session('s1'), session('s2')],
    needsYouCount: 0,
    before: null,
    after: 'cursor-2',
  });
  await flush();
  assert.deepEqual(
    browser.sessions().map((entry) => entry.id),
    ['s1', 's2'],
  );

  // A brand-new session s0 pushes s2 onto Page 2; without an explicit loadMore(),
  // browsing stays on Page 1 and sends zero agent:list queries.
  harness.streams[0].push({
    revision: 'rev-2',
    sessions: [session('s0'), session('s1')],
    needsYouCount: 0,
    before: null,
    after: 'cursor-1',
  });
  await flush();
  assert.deepEqual(
    browser.sessions().map((entry) => entry.id),
    ['s0', 's1'],
  );
  assert.equal(listCalls.length, 0);
});

test('loadMore racing with agent_catalog_changed on page 1 extends by one page on the next revision', async () => {
  const listCalls = [];
  const harness = setup();
  const baseQuery = harness.host.query;
  harness.host.query = async (endpoint, method, input) => {
    if (method === 'list') {
      listCalls.push(input.position);
      if (input.position.kind === 'after' && input.position.revision === 'rev-1') {
        throw new Error('agent_catalog_changed');
      }
      if (input.position.kind === 'after' && input.position.revision === 'rev-2') {
        return {
          revision: 'rev-2',
          sessions: [session('s3'), session('s4')],
          needsYouCount: 0,
          before: null,
          after: 'cursor-4',
        };
      }
      if (input.position.kind === 'at' && input.position.cursor === 's4') {
        return {
          revision: 'rev-3',
          sessions: [session('s3'), session('s4')],
          needsYouCount: 0,
          before: null,
          after: 'cursor-4',
        };
      }
      if (input.position.kind === 'after' && input.position.revision === 'rev-3') {
        return {
          revision: 'rev-3',
          sessions: [session('s3'), session('s4')],
          needsYouCount: 0,
          before: null,
          after: 'cursor-4',
        };
      }
    }
    return baseQuery(endpoint, method, input);
  };

  const browser = createBrowsing(harness.host);
  await flush();

  harness.streams[0].push({
    revision: 'rev-1',
    sessions: [session('s1'), session('s2')],
    needsYouCount: 0,
    before: null,
    after: 'cursor-2',
  });
  await flush();

  const status = await browser.loadMore();
  assert.equal(status, 'waiting');
  assert.equal(browser.waitingForRevision(), true);

  // WorkspaceBrowser auto-load must remain idle while waitingForRevision() is true (no microtask spin).
  const blockedStep = evaluateAutoLoad({
    request: { startVisibleRows: 2, contextKey: 'all:all', pagesWithoutProgress: 0 },
    contextKey: 'all:all',
    visibleRows: 2,
    viewportRows: 10,
    hasMore: browser.hasMore(),
    loading: browser.loading(),
    blocked: Boolean(browser.error()) || browser.waitingForRevision(),
  });
  assert.equal(blockedStep.kind, 'idle');

  // Next catalog revision honors the pending extend by fetching exactly one additional page.
  harness.streams[0].push({
    revision: 'rev-2',
    sessions: [session('s0'), session('s1')],
    needsYouCount: 0,
    before: null,
    after: 'cursor-1',
  });
  await flush();
  assert.deepEqual(
    browser.sessions().map((entry) => entry.id),
    ['s0', 's1', 's3', 's4'],
  );
  assert.equal(browser.waitingForRevision(), false);
  assert.equal(listCalls.length, 2);

  // Subsequent updates preserve the user's extended boundary (s4).
  harness.streams[0].push({
    revision: 'rev-3',
    sessions: [session('s0', 'Updated'), session('s1')],
    needsYouCount: 0,
    before: null,
    after: 'cursor-1',
  });
  await flush();
  assert.deepEqual(
    browser.sessions().map((entry) => entry.id),
    ['s0', 's1', 's3', 's4'],
  );
});
