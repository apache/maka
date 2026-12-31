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
import { runInNewContext } from 'node:vm';
import { build } from 'esbuild';
import { serializeRoomCreateDraft } from '../app/roomSpacesCore.ts';

const roomWorkspaceBundle = await build({
  entryPoints: [fileURLToPath(new URL('../app/RoomWorkspace.tsx', import.meta.url))],
  bundle: true,
  write: false,
  format: 'cjs',
  platform: 'node',
  target: 'es2023',
  jsx: 'automatic',
  jsxImportSource: 'nsh',
  loader: { '.svg': 'text', '.png': 'dataurl', '.jpg': 'dataurl', '.webp': 'dataurl' },
  external: ['nsh', 'nsh/*', 'maka/host', '@maka-agent/ui', '@maka-agent/ui/*', './browsing'],
});
const roomWorkspaceCode = roomWorkspaceBundle.outputFiles[0].text;

function createRoomWorkspaceRuntime({ host, storedDraft = null }) {
  const signals = [];
  const signal = (initial) => {
    let value = initial;
    const read = () => value;
    read.set = (next) => {
      value = typeof next === 'function' ? next(value) : next;
    };
    read.update = (next) => {
      value = next(value);
    };
    signals.push(read);
    return read;
  };
  const computed = (compute) => {
    const read = () => compute();
    read.set = () => {};
    return read;
  };
  const component = (name) => {
    const Component = () => undefined;
    Component.displayName = name;
    return Component;
  };
  const base = new Proxy(
    {},
    { get: (target, key) => target[key] ?? component('base.' + String(key)) },
  );
  const deepStub = new Proxy(function () {}, {
    get(_target, key) {
      if (key === Symbol.toPrimitive) return () => 0;
      if (key === 'toString') return () => '';
      if (key === 'then') return undefined;
      return deepStub;
    },
    apply() {
      return deepStub;
    },
    construct() {
      return deepStub;
    },
  });
  const nsh = new Proxy(
    {
      batch: (run) => run(),
      cleanup() {},
      computed,
      context() {
        const read = () => undefined;
        read.Provider = component('ContextProvider');
        return read;
      },
      effect() {},
      platform: { idiom: 'desktop', os: 'macos', desktop: true },
      signal,
      Storage: {
        getItem: async () => storedDraft,
        setItem: async () => {},
        removeItem: async () => {},
      },
      untracked: (run) => run(),
      windowSize: signal({ width: 1200, height: 800 }),
    },
    { get: (target, key) => (key in target ? target[key] : () => undefined) },
  );
  const jsxRuntime = {
    Fragment: Symbol('Fragment'),
    jsx: (type, props, key) => ({ type, props: props ?? {}, key }),
    jsxs: (type, props, key) => ({ type, props: props ?? {}, key }),
  };
  let onRevision = null;
  const browsing = {
    createBrowsing(_host, _kind, options) {
      onRevision = options?.onRevision;
      return {
        scope: signal({ kind: 'all' }),
        filter: signal('all'),
        sessions: signal([]),
        groupedSessions: signal([]),
        needsYouCount: signal(0),
        projects: signal([]),
        sessionGroups: signal([]),
        sessionGroupsLoaded: signal(true),
        sessionGroupsError: signal(''),
        hasMore: signal(false),
        loading: signal(false),
        error: signal(''),
        projectError: signal(''),
        setScope() {},
        setFilter() {},
        acquireGroupedSessions() {
          return () => {};
        },
        loadMore: async () => 'complete',
        refresh: async () => {},
      };
    },
  };
  const modules = {
    nsh,
    'nsh/base': base,
    'nsh/desktop': base,
    'nsh/jsx-runtime': jsxRuntime,
    'nsh/base/plot': base,
    'maka/host': { host: { rootId: host.rootId } },
    '@maka-agent/ui': deepStub,
    '@maka-agent/ui/tokens': deepStub,
    './browsing': browsing,
    buffer: { Buffer },
  };
  const context = {
    Buffer,
    TextDecoder,
    TextEncoder,
    URL,
    atob,
    btoa,
    clearInterval,
    clearTimeout,
    console,
    crypto: globalThis.crypto,
    performance,
    queueMicrotask,
    setInterval,
    setTimeout,
  };
  context.If = function If(props) {
    return { type: If, props };
  };
  context.Each = function Each(props) {
    return { type: Each, props };
  };
  context.globalThis = context;
  const moduleRecord = { exports: {} };
  runInNewContext(
    roomWorkspaceCode,
    {
      ...context,
      module: moduleRecord,
      exports: moduleRecord.exports,
      require(name) {
        if (!(name in modules)) throw new Error('Unexpected bundled dependency: ' + name);
        return modules[name];
      },
    },
    { filename: 'RoomWorkspace.test.bundle.cjs' },
  );
  const selected = (() => {
    let value = null;
    const read = () => value;
    read.set = (next) => {
      value = next;
    };
    return read;
  })();
  signals.length = 0;
  const workspace = moduleRecord.exports.createRoomWorkspace({
    host,
    selected,
    selectRoom(id) {
      selected.set(id);
      return true;
    },
    agentSession: () => null,
    active: () => true,
    visible: () => true,
    foreground: () => true,
    browser: () => ({}),
    excludedRoomIds: () => [],
    closeNavigation() {},
    openAgent() {},
    openRoom() {},
    openLink: async () => {},
  });
  return {
    workspace,
    signals,
    refreshJoined() {
      onRevision();
    },
    async flush() {
      for (let index = 0; index < 20; index += 1) await Promise.resolve();
    },
  };
}

function makeHost(rootId, query) {
  return {
    rootId,
    query,
    async control() {
      return { reply: { kind: 'ok' } };
    },
    async subscribe() {
      return { next: () => new Promise(() => {}), close: async () => {} };
    },
    async refresh() {},
    async settingsMutation() {
      return { reply: {} };
    },
  };
}

function typeName(element) {
  if (!element) return '';
  if (typeof element.type === 'string') return element.type;
  return element.type?.displayName ?? element.type?.name ?? '';
}

function elements(root) {
  const result = [];
  const seen = new Set();
  const visit = (value, depth = 0) => {
    if (!value || typeof value !== 'object' || seen.has(value) || depth > 20) return;
    seen.add(value);
    if ('type' in value && value.props && typeof value.props === 'object') result.push(value);
    for (const child of Object.values(value)) visit(child, depth + 1);
  };
  visit(root);
  return result;
}

test('a stale installed-spaces response cannot clear the space selected by room creation', async () => {
  const poker = {
    packageId: 'acme.poker',
    packageRevision: 'sha256:poker',
    version: '1.0.0',
    spaceId: 'poker',
    displayName: 'Poker',
    description: '',
    defaultCompanionSpaces: [],
    capabilities: [],
  };
  const storedDraft = serializeRoomCreateDraft('root-1', {
    title: 'Saved draft',
    topic: '',
    workspace: null,
    workspaceLabel: '',
    space: poker,
    includeChat: true,
  });
  const spacesQueries = [];
  const host = makeHost('root-1', (endpoint, method) => {
    if (endpoint === 'management' && method === 'roomSpaces') {
      const pending = Promise.withResolvers();
      spacesQueries.push(pending);
      return pending.promise;
    }
    throw new Error('Unexpected query: ' + endpoint + '.' + method);
  });
  const runtime = createRoomWorkspaceRuntime({ host, storedDraft });
  await runtime.flush();

  const newRoom = elements(runtime.workspace.content()).find(
    (element) => typeName(element) === 'ActionButton' && element.props.label === 'New room',
  )?.props.onPress;
  assert.equal(typeof newRoom, 'function');

  const first = newRoom();
  const second = newRoom();
  await runtime.flush();
  assert.equal(spacesQueries.length, 2);

  spacesQueries[1].reject(new Error('spaces unavailable'));
  await second;
  await runtime.flush();

  const selectedSpace = runtime.signals.find((read) => {
    const value = read();
    return (
      value &&
      typeof value === 'object' &&
      !Array.isArray(value) &&
      value.packageId === poker.packageId &&
      value.spaceId === poker.spaceId
    );
  });
  assert.ok(selectedSpace);
  const selected = selectedSpace();
  const installedSpaces = runtime.signals.find((read) => {
    const value = read();
    return Array.isArray(value) && value.includes(selected);
  });
  assert.ok(installedSpaces);

  spacesQueries[0].resolve({ packages: [] });
  await first;
  await runtime.flush();

  assert.equal(selectedSpace(), selected);
  assert.equal(installedSpaces().length, 1);
  assert.equal(installedSpaces()[0], selected);
});

test('a stale joinedRooms rejection cannot replace a successful Rooms landing state', async () => {
  const joinedQueries = [];
  const host = makeHost('root-1', (endpoint, method) => {
    if (endpoint === 'agent' && method === 'joinedRooms') {
      const pending = Promise.withResolvers();
      joinedQueries.push(pending);
      return pending.promise;
    }
    throw new Error('Unexpected query: ' + endpoint + '.' + method);
  });
  const runtime = createRoomWorkspaceRuntime({ host });
  await runtime.flush();

  runtime.refreshJoined();
  runtime.refreshJoined();
  await runtime.flush();
  assert.equal(joinedQueries.length, 2);

  joinedQueries[1].resolve({ rooms: [] });
  await runtime.flush();
  joinedQueries[0].reject(new Error('stale joined failure'));
  await runtime.flush();

  const nodes = elements(runtime.workspace.content());
  const landing = nodes.find(
    (element) =>
      typeName(element) === 'If' &&
      typeName(element.props.else) === 'EmptyStateCard' &&
      element.props.else.props.title === 'No rooms yet',
  );
  assert.ok(landing);
  assert.equal(landing.props.when, false);
  assert.equal(
    nodes.some(
      (element) =>
        (typeName(element) === 'RegionEmptyError' || typeName(element) === 'InlineCallout') &&
        (element.props.title === 'stale joined failure' ||
          element.props.message === 'stale joined failure'),
    ),
    false,
  );
  const labels = nodes
    .filter((element) => typeName(element) === 'ActionButton')
    .map((element) => element.props.label);
  assert.ok(labels.includes('New room'));
  assert.ok(labels.includes('Join room'));
});
