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
import { build } from 'esbuild';
import { fileURLToPath } from 'node:url';

const entry = fileURLToPath(new URL('../app/screens/chats/NewChatSheet.tsx', import.meta.url));
const resolveDir = fileURLToPath(new URL('../app/screens/chats', import.meta.url));

const nshStub = [
  'let currentListener = null;',
  'let currentOwner = null;',
  'let batchDepth = 0;',
  'const pendingEffects = new Set();',
  'function disposeOwner(owner) {',
  '  if (owner.disposed) return;',
  '  owner.disposed = true;',
  '  for (const child of [...owner.children]) disposeOwner(child);',
  '  owner.children.clear();',
  '  for (const eff of [...owner.effects]) {',
  '    eff.disposed = true;',
  '    for (const source of eff.sources) source.delete(eff);',
  '    eff.sources.clear();',
  '    pendingEffects.delete(eff);',
  '  }',
  '  owner.effects.clear();',
  '  for (const fn of owner.cleanups.splice(0).reverse()) fn();',
  '  owner.parent?.children.delete(owner);',
  '}',
  'function makeOwner(parent) {',
  '  const owner = { cleanups: [], children: new Set(), effects: new Set(), parent, disposed: false };',
  '  parent?.children.add(owner);',
  '  return owner;',
  '}',
  'function runEffect(node) {',
  '  if (node.disposed || node.owner.disposed) return;',
  '  for (const child of [...node.owner.children]) disposeOwner(child);',
  '  for (const fn of node.owner.cleanups.splice(0).reverse()) fn();',
  '  for (const source of node.sources) source.delete(node);',
  '  node.sources.clear();',
  '  const prevListener = currentListener;',
  '  const prevOwner = currentOwner;',
  '  currentListener = node;',
  '  currentOwner = node.owner;',
  '  try { node.fn(); } finally {',
  '    currentListener = prevListener;',
  '    currentOwner = prevOwner;',
  '  }',
  '}',
  'let flushing = false;',
  'function flush() {',
  '  if (batchDepth > 0 || flushing) return;',
  '  flushing = true;',
  '  try {',
  '  let guard = 0;',
  '  while (pendingEffects.size > 0) {',
  "    if (++guard > 200) throw new Error('Reactive flush loop');",
  '    const node = pendingEffects.values().next().value;',
  '    pendingEffects.delete(node);',
  '    runEffect(node);',
  '  }',
  '  } finally { flushing = false; }',
  '}',
  'export function signal(value) {',
  '  const subs = new Set();',
  '  const read = () => {',
  '    if (currentListener && !currentListener.disposed) {',
  '      subs.add(currentListener);',
  '      currentListener.sources.add(subs);',
  '    }',
  '    return value;',
  '  };',
  '  read.set = (next) => {',
  '    if (Object.is(value, next)) return;',
  '    value = next;',
  '    for (const sub of subs) {',
  '      if (!sub.disposed && !sub.owner.disposed) pendingEffects.add(sub);',
  '    }',
  '    flush();',
  '  };',
  '  read.update = (fn) => untracked(() => read.set(fn(read())));',
  '  return read;',
  '}',
  'export const computed = (fn) => () => fn();',
  'export function effect(fn) {',
  '  const owner = makeOwner(currentOwner);',
  '  const node = { fn, sources: new Set(), owner, disposed: false };',
  '  owner.effects.add(node);',
  '  runEffect(node);',
  '}',
  'export function cleanup(fn) {',
  '  if (currentOwner && !currentOwner.disposed) currentOwner.cleanups.push(fn);',
  '}',
  'export function batch(fn) {',
  '  batchDepth++;',
  '  try { return fn(); } finally {',
  '    batchDepth--;',
  '    flush();',
  '  }',
  '}',
  'export function untracked(fn) {',
  '  const prev = currentListener;',
  '  currentListener = null;',
  '  try { return fn(); } finally { currentListener = prev; }',
  '}',
  'export function __mountRoot(fn) {',
  '  const owner = makeOwner(null);',
  '  const prev = currentOwner;',
  '  currentOwner = owner;',
  '  let result;',
  '  flushing = true;',
  '  try { result = fn(); } finally { currentOwner = prev; flushing = false; }',
  '  flush();',
  '  return { result, dispose: () => disposeOwner(owner) };',
  '}',
  "export const platform = { os: 'ios' };",
  'export const token = (name) => name;',
  "export const Scroll = 'Scroll';",
  "export const Text = 'Text';",
  "export const View = 'View';",
].join('\n');

const stubSources: Record<string, string> = {
  nsh: nshStub,
  'nsh/base':
    "export const Input = 'Input'; export const MenuButton = 'MenuButton'; export const Sheet = 'Sheet';",
  'nsh-system-controls': "export const SegmentedControl = 'SegmentedControl';",
  '../../bridge':
    'export class MutationRejected extends Error {} export const hasAgentEndpoint = () => true;',
  '../../locale':
    "export const tr = (s, vars) => vars ? s.replace(/\\{(\\w+)\\}/g, (_, k) => String(vars[k] ?? '')) : s;",
  '../../state/hostPool': [
    'export const activeHostInfo = (id) => globalThis.__newChatTest.activeHostInfo(id);',
    'export const connectedHosts = () => globalThis.__newChatTest.connectedHosts();',
    'export const hostById = (id) => globalThis.__newChatTest.hostById(id);',
    'export const savedHosts = () => globalThis.__newChatTest.savedHosts();',
    'export const selectedScopeRootId = () => globalThis.__newChatTest.selectedScopeRootId();',
  ].join('\n'),
  '../../state/preferences':
    'export const hapticNotification = () => {}; export const hapticSelection = () => {};',
  '../../state/sessions': [
    'export const createHostSession = (input) => globalThis.__newChatTest.createHostSession(input);',
    'export const hostSessions = () => [];',
    'export const spawnRoomMember = (...args) => globalThis.__newChatTest.spawnRoomMember(...args);',
    'export const manageRoom = (...args) => globalThis.__newChatTest.manageRoom(...args);',
    'export const listHostDirectoryRoots = (rootId) => globalThis.__newChatTest.listHostDirectoryRoots(rootId);',
    'export const listHostProjects = (rootId) => globalThis.__newChatTest.listHostProjects(rootId);',
  ].join('\n'),
  '../../state/settings/rpc':
    'export const settingsRpc = (rootId) => ({ query: (domain, method, params) => globalThis.__newChatTest.queryRoles(rootId, domain, method, params) });',
  '../settings/SettingsForm': "export const SettingChoice = 'SettingChoice';",
  '../../theme/tokens':
    'export const spacing = { pageX: 16, rowMinHeight: 44 }; export const type = { body: {}, subheadlineMedium: {} };',
  '../../ui':
    "export const ActionButton = 'ActionButton'; export const BannerNotice = 'BannerNotice'; export const GroupRow = 'GroupRow'; export const Icon = 'Icon'; export const InsetGroup = 'InsetGroup'; export const StatusDot = 'StatusDot';",
  '../../ui/SheetHeader':
    "export const confirmDiscard = () => globalThis.__newChatTest.confirmDiscard(); export const SheetHeader = 'SheetHeader'; export const sheetInsets = () => ({ extraGutters: () => ({}), keyboardBounds: () => ({}), bottomPadding: () => 0 });",
};

async function loadSheet() {
  const bundled = await build({
    stdin: {
      contents: [
        'export { NewChatSheet } from ' + JSON.stringify(entry) + ';',
        "export { signal, __mountRoot } from 'nsh';",
      ].join('\n'),
      resolveDir,
      loader: 'tsx',
    },
    bundle: true,
    write: false,
    format: 'esm',
    platform: 'node',
    jsx: 'transform',
    jsxFactory: '__h',
    jsxFragment: '__Frag',
    banner: {
      js: "const __h = (type, props, ...children) => ({ type, props: props ?? {}, children }); const __Frag = 'Frag'; const If = 'If'; const Each = 'Each';",
    },
    plugins: [
      {
        name: 'new-chat-sheet-stubs',
        setup(pluginBuild) {
          pluginBuild.onResolve({ filter: /.*/ }, (args) => {
            if (args.path in stubSources) return { path: args.path, namespace: 'stub' };
            return null;
          });
          pluginBuild.onLoad({ filter: /.*/, namespace: 'stub' }, (args) => ({
            contents: stubSources[args.path],
            loader: 'js',
          }));
        },
      },
    ],
  });
  const b64 = Buffer.from(bundled.outputFiles[0].contents).toString('base64');
  return import('data:text/javascript;base64,' + b64);
}

interface VNode {
  type: unknown;
  props: Record<string, any>;
  children: unknown[];
}

function findNode(node: unknown, match: (n: VNode) => boolean): VNode | undefined {
  if (!node || typeof node !== 'object') return undefined;
  if (Array.isArray(node)) {
    for (const item of node) {
      const hit = findNode(item, match);
      if (hit) return hit;
    }
    return undefined;
  }
  const candidate = node as VNode;
  if ('type' in candidate && 'props' in candidate && match(candidate)) return candidate;
  if (Array.isArray(candidate.children)) {
    for (const child of candidate.children) {
      const hit = findNode(child, match);
      if (hit) return hit;
    }
  }
  return undefined;
}

const flushMicrotasks = async () => {
  for (let i = 0; i < 8; i++) await Promise.resolve();
};

function setupEnv(signal: <T>(v: T) => (() => T) & { set: (next: T) => void }) {
  const scope = signal<string | null>('host-a');
  const hosts = ['host-a', 'host-b', 'host-c'].map((rootId) => ({
    rootId,
    hostName: rootId.toUpperCase(),
  }));
  const projectCalls: string[] = [];
  const createCalls: Array<Record<string, any>> = [];
  let confirmDiscardCalls = 0;
  let spawnRejectNext = true;

  (globalThis as any).__newChatTest = {
    activeHostInfo: (id: string) =>
      hosts.some((h) => h.rootId === id) ? { generation: 1 } : undefined,
    connectedHosts: () => hosts.map((host) => ({ host, connection: {} })),
    hostById: (id: string) => hosts.find((h) => h.rootId === id),
    savedHosts: () => hosts,
    selectedScopeRootId: scope,
    listHostProjects: async (rootId: string) => {
      projectCalls.push(rootId);
      return [{ reference: { id: 'p1' }, name: 'Proj', path: '/repo/' + rootId }];
    },
    listHostDirectoryRoots: async () => [],
    queryRoles: async () => ({
      roles: [
        {
          slug: 'coder',
          name: 'Coder',
          location: 'host',
          overridden: false,
          availability: { kind: 'available' },
          permissions: 'workspace_write',
          workspace: 'shared',
        },
      ],
    }),
    createHostSession: async (input: Record<string, any>) => {
      createCalls.push(input);
      return {
        key: input.rootId + '::s-' + createCalls.length,
        rootId: input.rootId,
        hostName: input.rootId.toUpperCase(),
        session: { id: 's-' + createCalls.length, kind: input.kind, title: input.title },
      };
    },
    spawnRoomMember: async () => {
      if (spawnRejectNext) {
        spawnRejectNext = false;
        throw new Error('spawn failed');
      }
      return 'member-1';
    },
    manageRoom: async () => {},
    confirmDiscard: async () => {
      confirmDiscardCalls++;
      return false;
    },
  };

  return {
    scope,
    projectCalls,
    createCalls,
    get confirmDiscardCalls() {
      return confirmDiscardCalls;
    },
  };
}

test('external close resets NewChatSheet fields without calling onClose and re-selects scope default host on reopen', async () => {
  const { NewChatSheet, signal, __mountRoot } = await loadSheet();
  const env = setupEnv(signal);
  const open = signal(false);
  let closeCalls = 0;
  let createdCalls = 0;

  const mounted = __mountRoot(() =>
    NewChatSheet({
      get open() {
        return open();
      },
      onClose: () => {
        closeCalls++;
        open.set(false);
      },
      onCreated: () => {
        createdCalls++;
      },
    }),
  );

  try {
    const tree = mounted.result;
    open.set(true);
    await flushMicrotasks();
    assert.deepEqual(env.projectCalls, ['host-a']);

    const hostMenu = findNode(
      tree,
      (n) => n.type === 'MenuButton' && n.props.accessibilityLabel === 'Target computer',
    );
    assert.ok(hostMenu, 'host MenuButton should exist');
    hostMenu.props.onSelect({ id: 'host-b' });
    await flushMicrotasks();
    assert.deepEqual(env.projectCalls, ['host-a', 'host-b']);

    const segmented = findNode(tree, (n) => n.type === 'SegmentedControl');
    assert.ok(segmented, 'SegmentedControl should exist');
    segmented.props.onChange({ index: 1 });

    const titleInput = findNode(tree, (n) => n.type === 'Input');
    assert.ok(titleInput, 'title Input should exist');
    titleInput.props.onChange({ value: 'Stale Room' });

    const membersEach = findNode(tree, (n) => n.type === 'Each');
    assert.ok(membersEach, 'members Each should exist');
    const renderMember = membersEach.children[0] as (
      item: () => { id: string; title: string },
      index: () => number,
    ) => VNode;
    const memberRow = renderMember(
      () => ({ id: 'role:coder', title: 'Coder' }),
      () => 0,
    );
    memberRow.props.onPress();

    const primary = findNode(
      tree,
      (n) => n.type === 'ActionButton' && n.props.variant === 'glassPrimary',
    );
    assert.ok(primary, 'primary ActionButton should exist');
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 1);
    assert.equal(env.createCalls[0].rootId, 'host-b');
    assert.equal(env.createCalls[0].kind, 'room');
    assert.equal(env.createCalls[0].title, 'Stale Room');
    const staleOperationId = env.createCalls[0].operationId;

    open.set(false);
    await flushMicrotasks();
    assert.equal(closeCalls, 0);

    env.scope.set('host-c');
    open.set(true);
    await flushMicrotasks();
    assert.deepEqual(env.projectCalls, ['host-a', 'host-b', 'host-c']);

    const sheet = findNode(tree, (n) => n.type === 'Sheet');
    assert.ok(sheet, 'Sheet should exist');
    sheet.props.onCancel();
    await flushMicrotasks();
    assert.equal(env.confirmDiscardCalls, 0);

    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 2);
    assert.equal(env.createCalls[1].rootId, 'host-c');
    assert.equal(env.createCalls[1].kind, 'agent');
    assert.equal(env.createCalls[1].automaticTitle, true);
    assert.notEqual(env.createCalls[1].operationId, staleOperationId);
    assert.equal(createdCalls, 1);
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});

test('internal Cancel close invokes onClose exactly once', async () => {
  const { NewChatSheet, signal, __mountRoot } = await loadSheet();
  setupEnv(signal);
  const open = signal(false);
  let closeCalls = 0;

  const mounted = __mountRoot(() =>
    NewChatSheet({
      get open() {
        return open();
      },
      onClose: () => {
        closeCalls++;
        open.set(false);
      },
      onCreated: () => {},
    }),
  );

  try {
    open.set(true);
    await flushMicrotasks();
    const header = findNode(mounted.result, (n) => n.type === 'SheetHeader');
    assert.ok(header, 'SheetHeader should exist');
    header.props.onPress();
    await flushMicrotasks();
    assert.equal(closeCalls, 1);
    assert.equal(open(), false);
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});
