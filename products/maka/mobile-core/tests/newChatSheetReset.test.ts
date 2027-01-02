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
  '  const owner = { cleanups: [], children: new Set(), effects: new Set(), signals: new Set(), parent, disposed: false };',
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
  '  if (currentOwner) currentOwner.signals.add(read);',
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
  '  return { result, dispose: () => disposeOwner(owner), signalValues: () => [...owner.signals].map((s) => untracked(s)) };',
  '}',
  "export const platform = { os: 'ios', idiom: 'phone' };",
  "export const colorScheme = () => 'light';",
  "export const locale = () => 'en';",
  "export const localeSettings = () => ({ languages: ['en'] });",
  'export function context(initial) { const read = () => initial; read.Provider = ({ children }) => children; return read; }',
  'export function split(props, keys) { const set = new Set(keys); const own = {}; const rest = {}; for (const k of Object.keys(props)) Object.defineProperty(set.has(k) ? own : rest, k, Object.getOwnPropertyDescriptor(props, k)); return [own, rest]; }',
  'export const token = (name) => name;',
  'export const reduceMotion = () => false;',
  'export const fontScale = () => 1;',
  'export const keyboardFrame = () => ({ height: 0 });',
  'export const windowSize = () => ({ width: 320, height: 640 });',
  'export const safeArea = () => ({ top: 0, right: 0, bottom: 0, left: 0 });',
  "export const LayoutAnimation = 'LayoutAnimation';",
  "export const Overlay = 'Overlay';",
  "export const Scroll = 'Scroll';",
  "export const Text = 'Text';",
  "export const View = 'View';",
].join('\n');

const stubSources: Record<string, string> = {
  nsh: nshStub,
  'nsh/base': [
    "export const Button = 'Button'; export const Input = 'Input'; export const MenuButton = 'MenuButton'; export const Sheet = 'Sheet'; export const Dialog = 'Dialog';",
    "export const Menu = 'Menu'; export const MenuItem = 'MenuItem'; export const MenuSeparator = 'MenuSeparator';",
    "export const Popover = 'Popover'; export const Presence = 'Presence'; export const Select = 'Select'; export const Switch = 'Switch';",
    "export const Tab = 'Tab'; export const Tabs = 'Tabs'; export const Tooltip = 'Tooltip';",
    "export const NavStack = 'NavStack'; export const NavPage = 'NavPage';",
    "export function createNavStack() { throw new Error('Unexpected navigation stack in new chat form'); }",
  ].join('\n'),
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
    'export const hapticNotification = (kind) => globalThis.__newChatTest.hapticNotification?.(kind); export const hapticSelection = () => {};',
  '../../state/sessions': [
    'export const createHostSession = (input) => globalThis.__newChatTest.createHostSession(input);',
    'export const hostBakaWorkItems = (rootId) => globalThis.__newChatTest.hostBakaWorkItems(rootId);',
    "import { signal } from 'nsh';",
    "export const roomInviteCandidates = () => ({ query: signal(''), agents: () => [], error: () => undefined });",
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
    "export const ActionButton = 'ActionButton'; export const BannerNotice = 'BannerNotice'; export const GroupRow = 'GroupRow'; export const Icon = 'Icon'; export const InsetGroup = 'InsetGroup'; export const StatusDot = 'StatusDot'; export const SearchField = 'SearchField';",
  '../../ui/SheetHeader':
    "export const confirmDiscard = () => globalThis.__newChatTest.confirmDiscard(); export const SheetHeader = 'SheetHeader';",
};

async function loadSheet() {
  const bundled = await build({
    stdin: {
      contents: [
        'export { NewChatSheet, buildNewChatWorkspaceOptions } from ' + JSON.stringify(entry) + ';',
        "export { MutationRejected } from '../../bridge';",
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
      js: `
        const __h = (type, props, ...children) => typeof type === 'function'
          ? type({ ...props, children })
          : { type, props: props ?? {}, children };
        const __Frag = 'Frag'; const If = 'If'; const Each = 'Each';
      `,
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
  const online = signal(hosts);
  const bakaSession = signal('baka-a');
  const projectCalls: string[] = [];
  const createCalls: Array<Record<string, any>> = [];
  const haptics: string[] = [];
  let confirmDiscardCalls = 0;
  let spawnCalls = 0;
  let manageRoomCalls = 0;
  let spawnRejectNext = true;
  const hooks: {
    onCreateHostSession?: (
      input: Record<string, any>,
      fallback: Record<string, any>,
    ) => Promise<any>;
    onSpawnRoomMember?: (...args: any[]) => Promise<string>;
    onManageRoom?: (...args: any[]) => Promise<void>;
  } = {};

  (globalThis as any).__newChatTest = {
    activeHostInfo: (id: string) =>
      online().some((h) => h.rootId === id) ? { generation: 1 } : undefined,
    connectedHosts: () => online().map((host) => ({ host, connection: {} })),
    hostById: (id: string) => hosts.find((h) => h.rootId === id),
    savedHosts: () => hosts,
    selectedScopeRootId: scope,
    hapticNotification: (kind: string) => {
      haptics.push(kind);
    },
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
    hostBakaWorkItems: (rootId: string) =>
      rootId === 'host-a' ? { sessionId: bakaSession() } : undefined,
    createHostSession: async (input: Record<string, any>) => {
      createCalls.push(input);
      const fallback = {
        key: input.rootId + '::s-' + createCalls.length,
        rootId: input.rootId,
        hostName: input.rootId.toUpperCase(),
        session: { id: 's-' + createCalls.length, kind: input.kind, title: input.title },
      };
      if (hooks.onCreateHostSession) return hooks.onCreateHostSession(input, fallback);
      return fallback;
    },
    spawnRoomMember: async (...args: any[]) => {
      spawnCalls++;
      if (hooks.onSpawnRoomMember) return hooks.onSpawnRoomMember(...args);
      if (spawnRejectNext) {
        spawnRejectNext = false;
        throw new Error('spawn failed');
      }
      return 'member-1';
    },
    manageRoom: async (...args: any[]) => {
      manageRoomCalls++;
      if (hooks.onManageRoom) return hooks.onManageRoom(...args);
    },
    confirmDiscard: async () => {
      confirmDiscardCalls++;
      return false;
    },
  };

  return {
    scope,
    online,
    bakaSession,
    projectCalls,
    createCalls,
    haptics,
    hooks,
    get confirmDiscardCalls() {
      return confirmDiscardCalls;
    },
    get spawnCalls() {
      return spawnCalls;
    },
    get manageRoomCalls() {
      return manageRoomCalls;
    },
  };
}

test('New Chat prefers the originating computer only while it is online', async () => {
  const { NewChatSheet, signal, __mountRoot } = await loadSheet();
  const env = setupEnv(signal);
  env.scope.set('host-c');
  const open = signal(false);
  const mounted = __mountRoot(() =>
    NewChatSheet({
      preferredRootId: 'host-b',
      get open() {
        return open();
      },
      onClose: () => open.set(false),
      onCreated: () => {},
    }),
  );

  try {
    const start = findNode(
      mounted.result,
      (n) => n.type === 'ActionButton' && n.props.variant === 'glassPrimary',
    );
    assert.ok(start);
    const startChat = async () => {
      open.set(true);
      await flushMicrotasks();
      start.props.onPress();
      await flushMicrotasks();
    };
    await startChat();
    env.online.set(env.online().filter((host) => host.rootId !== 'host-b'));
    await startChat();

    assert.deepEqual(
      env.createCalls.map((call) => call.rootId),
      ['host-b', 'host-c'],
    );
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});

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

    const sheet = findNode(tree, (n) => n.type === 'Dialog');
    assert.ok(sheet, 'Dialog should exist');
    assert.equal(sheet.props.presentation, 'pageSheet');
    sheet.props.onCancel({ reason: 'swipe' });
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
    const header = findNode(
      mounted.result,
      (n) => n.type === 'ActionButton' && n.props.title === 'Cancel',
    );
    assert.ok(header, 'Cancel should exist');
    header.props.onPress();
    await flushMicrotasks();
    assert.equal(closeCalls, 1);
    assert.equal(open(), false);
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('stale create resolving after external close and reopen does not pollute new draft or hijack navigation', async () => {
  const { NewChatSheet, signal, __mountRoot } = await loadSheet();
  const env = setupEnv(signal);
  const open = signal(false);
  let closeCalls = 0;
  const createdSessions: Array<Record<string, any>> = [];
  const pendingCreates: Array<ReturnType<typeof deferred<any>>> = [];
  env.hooks.onCreateHostSession = () => {
    const d = deferred<any>();
    pendingCreates.push(d);
    return d.promise;
  };

  const mounted = __mountRoot(() =>
    NewChatSheet({
      get open() {
        return open();
      },
      onClose: () => {
        closeCalls++;
        open.set(false);
      },
      onCreated: (session: Record<string, any>) => {
        createdSessions.push(session);
      },
    }),
  );

  try {
    const tree = mounted.result;
    open.set(true);
    await flushMicrotasks();

    const segmented = findNode(tree, (n) => n.type === 'SegmentedControl');
    assert.ok(segmented, 'SegmentedControl should exist');
    segmented.props.onChange({ index: 1 });

    const titleInput = findNode(tree, (n) => n.type === 'Input');
    assert.ok(titleInput, 'title Input should exist');
    titleInput.props.onChange({ value: 'Stale Room A' });

    const membersEach = findNode(tree, (n) => n.type === 'Each');
    assert.ok(membersEach, 'members Each should exist');
    const renderMember = membersEach.children[0] as (
      item: () => { id: string; title: string },
      index: () => number,
    ) => VNode;
    renderMember(
      () => ({ id: 'role:coder', title: 'Coder' }),
      () => 0,
    ).props.onPress();

    const primary = findNode(
      tree,
      (n) => n.type === 'ActionButton' && n.props.variant === 'glassPrimary',
    );
    assert.ok(primary, 'primary ActionButton should exist');
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 1);

    // Pressing again while submission A is in flight is ignored.
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 1);

    // External close followed by reopening for a new draft B.
    open.set(false);
    await flushMicrotasks();
    assert.equal(closeCalls, 0);

    env.scope.set('host-c');
    open.set(true);
    await flushMicrotasks();

    // ClearForm reset creating, so draft B is immediately editable.
    titleInput.props.onChange({ value: 'Draft B' });

    // Stale submission A resolves after draft B is open.
    const staleRoomA = {
      key: 'host-a::stale-a',
      rootId: 'host-a',
      hostName: 'HOST-A',
      session: { id: 'stale-a', kind: 'room', title: 'Stale Room A' },
    };
    pendingCreates[0].resolve(staleRoomA);
    await flushMicrotasks();

    assert.equal(open(), true);
    assert.equal(closeCalls, 0);
    assert.equal(createdSessions.length, 0);
    assert.equal(env.spawnCalls, 0);
    assert.equal(env.manageRoomCalls, 0);
    assert.deepEqual(env.haptics, []);
    assert.ok(!mounted.signalValues().includes(staleRoomA));

    // Draft B remains editable and dirty.
    titleInput.props.onChange({ value: 'Draft B Edited' });
    const sheet = findNode(tree, (n) => n.type === 'Dialog');
    assert.ok(sheet, 'Dialog should exist');
    assert.equal(sheet.props.presentation, 'pageSheet');
    sheet.props.onCancel({ reason: 'swipe' });
    await flushMicrotasks();
    assert.equal(env.confirmDiscardCalls, 1);
    assert.equal(open(), true);
    assert.equal(closeCalls, 0);

    // Submitting draft B succeeds cleanly with a fresh operationId.
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 2);
    assert.equal(env.createCalls[1].rootId, 'host-c');
    assert.equal(env.createCalls[1].kind, 'agent');
    assert.equal(env.createCalls[1].title, 'Draft B Edited');
    assert.notEqual(env.createCalls[1].operationId, env.createCalls[0].operationId);

    const roomB = {
      key: 'host-c::room-b',
      rootId: 'host-c',
      hostName: 'HOST-C',
      session: { id: 'room-b', kind: 'agent', title: 'Draft B Edited' },
    };
    pendingCreates[1].resolve(roomB);
    await flushMicrotasks();

    assert.equal(createdSessions.length, 1);
    assert.equal(createdSessions[0].rootId, 'host-c');
    assert.equal(closeCalls, 1);
    assert.equal(open(), false);
    assert.deepEqual(env.haptics, ['success']);
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});

test('stale create rejecting after external close and reopen does not pollute new form or reset active submission', async () => {
  const { NewChatSheet, MutationRejected, signal, __mountRoot } = await loadSheet();
  const env = setupEnv(signal);
  const open = signal(false);
  let closeCalls = 0;
  const createdSessions: Array<Record<string, any>> = [];
  const pendingCreates: Array<ReturnType<typeof deferred<any>>> = [];
  env.hooks.onCreateHostSession = () => {
    const d = deferred<any>();
    pendingCreates.push(d);
    return d.promise;
  };

  const mounted = __mountRoot(() =>
    NewChatSheet({
      get open() {
        return open();
      },
      onClose: () => {
        closeCalls++;
        open.set(false);
      },
      onCreated: (session: Record<string, any>) => {
        createdSessions.push(session);
      },
    }),
  );

  try {
    const tree = mounted.result;
    const primary = findNode(
      tree,
      (n) => n.type === 'ActionButton' && n.props.variant === 'glassPrimary',
    );
    const header = findNode(tree, (n) => n.type === 'ActionButton' && n.props.title === 'Cancel');
    assert.ok(primary, 'primary ActionButton should exist');
    assert.ok(header, 'Cancel should exist');

    // Case 1: stale A1 rejects while reopened draft B1 is idle.
    open.set(true);
    await flushMicrotasks();
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 1);

    open.set(false);
    await flushMicrotasks();
    env.scope.set('host-c');
    open.set(true);
    await flushMicrotasks();

    pendingCreates[0].reject(new Error('stale A1 failed'));
    await flushMicrotasks();
    assert.equal(open(), true);
    assert.equal(closeCalls, 0);
    assert.equal(createdSessions.length, 0);
    assert.deepEqual(env.haptics, []);
    assert.ok(!mounted.signalValues().includes('stale A1 failed'));

    // Case 2: stale A2 rejects with MutationRejected while draft B2 is in flight.
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 2);

    open.set(false);
    await flushMicrotasks();
    env.scope.set('host-b');
    open.set(true);
    await flushMicrotasks();

    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 3);

    pendingCreates[1].reject(new MutationRejected('stale A2 rejected'));
    await flushMicrotasks();

    assert.deepEqual(env.haptics, []);
    assert.ok(!mounted.signalValues().includes('stale A2 rejected'));

    // B2 must still be creating (cannot duplicate submit or cancel).
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 3);
    header.props.onPress();
    await flushMicrotasks();
    assert.equal(closeCalls, 0);
    assert.equal(open(), true);

    pendingCreates[2].resolve({
      key: 'host-b::b2',
      rootId: 'host-b',
      hostName: 'HOST-B',
      session: { id: 'b2', kind: 'agent', title: 'New Chat' },
    });
    await flushMicrotasks();

    assert.equal(createdSessions.length, 1);
    assert.equal(createdSessions[0].rootId, 'host-b');
    assert.equal(closeCalls, 1);
    assert.equal(open(), false);
    assert.deepEqual(env.haptics, ['success']);

    // Case 3: non-stale MutationRejected records the error and clears creating for retry.
    open.set(true);
    await flushMicrotasks();
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 4);
    const failedOpId = env.createCalls[3].operationId;

    pendingCreates[3].reject(new MutationRejected('rejected by host'));
    await flushMicrotasks();

    assert.ok(mounted.signalValues().includes('rejected by host'));
    assert.equal(env.haptics.at(-1), 'error');

    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 5);
    assert.notEqual(env.createCalls[4].operationId, failedOpId);

    pendingCreates[4].resolve({
      key: 'host-b::c2',
      rootId: 'host-b',
      hostName: 'HOST-B',
      session: { id: 'c2', kind: 'agent', title: 'New Chat' },
    });
    await flushMicrotasks();

    assert.equal(createdSessions.length, 2);
    assert.equal(closeCalls, 2);
    assert.equal(open(), false);
    assert.equal(env.haptics.at(-1), 'success');
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});

test('stale room spawnRoomMember settling after external close and reopen does not call manageRoom or navigate', async () => {
  const { NewChatSheet, signal, __mountRoot } = await loadSheet();
  const env = setupEnv(signal);
  const open = signal(false);
  let closeCalls = 0;
  const createdSessions: Array<Record<string, any>> = [];
  const pendingSpawns: Array<ReturnType<typeof deferred<string>>> = [];
  env.hooks.onSpawnRoomMember = () => {
    const d = deferred<string>();
    pendingSpawns.push(d);
    return d.promise;
  };

  const mounted = __mountRoot(() =>
    NewChatSheet({
      get open() {
        return open();
      },
      onClose: () => {
        closeCalls++;
        open.set(false);
      },
      onCreated: (session: Record<string, any>) => {
        createdSessions.push(session);
      },
    }),
  );

  try {
    const tree = mounted.result;
    open.set(true);
    await flushMicrotasks();

    const segmented = findNode(tree, (n) => n.type === 'SegmentedControl');
    assert.ok(segmented, 'SegmentedControl should exist');
    segmented.props.onChange({ index: 1 });

    const membersEach = findNode(tree, (n) => n.type === 'Each');
    assert.ok(membersEach, 'members Each should exist');
    const renderMember = membersEach.children[0] as (
      item: () => { id: string; title: string },
      index: () => number,
    ) => VNode;
    renderMember(
      () => ({ id: 'role:coder', title: 'Coder' }),
      () => 0,
    ).props.onPress();

    const primary = findNode(
      tree,
      (n) => n.type === 'ActionButton' && n.props.variant === 'glassPrimary',
    );
    assert.ok(primary, 'primary ActionButton should exist');
    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 1);
    assert.equal(env.spawnCalls, 1);

    open.set(false);
    await flushMicrotasks();
    env.scope.set('host-c');
    open.set(true);
    await flushMicrotasks();

    pendingSpawns[0].resolve('stale-member-1');
    await flushMicrotasks();

    assert.equal(env.manageRoomCalls, 0);
    assert.equal(open(), true);
    assert.equal(closeCalls, 0);
    assert.equal(createdSessions.length, 0);
    assert.deepEqual(env.haptics, []);
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});

test('NewChatSheet defaults to target host home directory, supports manual override, and updates home path when switching hosts', async () => {
  const { NewChatSheet, buildNewChatWorkspaceOptions, signal, __mountRoot } = await loadSheet();

  assert.deepEqual(
    buildNewChatWorkspaceOptions(
      [{ reference: { id: 'p1' }, name: 'Proj', path: '/repo/host-a' }],
      [
        { name: '/', path: '/' },
        { name: '~', path: '/Users/m4n5ter' },
      ],
    ).map((opt: any) => opt.id),
    ['dir:/Users/m4n5ter', 'proj:p1', 'dir:/'],
  );
  assert.deepEqual(
    buildNewChatWorkspaceOptions(
      [{ reference: { id: 'p-home' }, name: 'Home Project', path: '/Users/m4n5ter' }],
      [
        { name: '~', path: '/Users/m4n5ter' },
        { name: '/', path: '/' },
      ],
    ).map((opt: any) => ({ id: opt.id, kind: opt.selection.kind })),
    [
      { id: 'proj:p-home', kind: 'project' },
      { id: 'dir:/', kind: 'directory' },
    ],
  );
  assert.deepEqual(
    buildNewChatWorkspaceOptions(
      [{ reference: { id: 'p1' }, name: 'Proj', path: '/repo/host-a' }],
      [{ name: '/', path: '/' }],
    ).map((opt: any) => opt.id),
    ['proj:p1', 'dir:/'],
  );

  const env = setupEnv(signal);
  const homeByRoot: Record<string, string> = {
    'host-a': '/Users/m4n5ter',
    'host-b': '/home/linux-peer',
    'host-c': 'C:\\Users\\win-peer',
  };
  (globalThis as any).__newChatTest.listHostDirectoryRoots = async (rootId: string) => [
    { name: '~', path: homeByRoot[rootId] },
    { name: '/', path: '/' },
  ];

  const open = signal(false);
  const createdSessions: Array<Record<string, any>> = [];
  const mounted = __mountRoot(() =>
    NewChatSheet({
      get open() {
        return open();
      },
      onClose: () => open.set(false),
      onCreated: (session: Record<string, any>) => {
        createdSessions.push(session);
      },
    }),
  );

  try {
    const tree = mounted.result;
    const workspaceMenu = findNode(
      tree,
      (n) => n.type === 'MenuButton' && n.props.accessibilityLabel === 'Workspace',
    );
    const hostMenu = findNode(
      tree,
      (n) => n.type === 'MenuButton' && n.props.accessibilityLabel === 'Target computer',
    );
    const primary = findNode(
      tree,
      (n) => n.type === 'ActionButton' && n.props.variant === 'glassPrimary',
    );
    assert.ok(workspaceMenu, 'Workspace MenuButton should exist');
    assert.ok(hostMenu, 'Target computer MenuButton should exist');
    assert.ok(primary, 'primary ActionButton should exist');

    open.set(true);
    await flushMicrotasks();

    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 1);
    assert.equal(env.createCalls[0].rootId, 'host-a');
    assert.deepEqual(env.createCalls[0].workspace, {
      kind: 'directory',
      path: '/Users/m4n5ter',
    });

    open.set(true);
    await flushMicrotasks();
    hostMenu.props.onSelect({ id: 'host-b' });
    await flushMicrotasks();

    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 2);
    assert.equal(env.createCalls[1].rootId, 'host-b');
    assert.deepEqual(env.createCalls[1].workspace, {
      kind: 'directory',
      path: '/home/linux-peer',
    });

    open.set(true);
    await flushMicrotasks();
    hostMenu.props.onSelect({ id: 'host-b' });
    await flushMicrotasks();
    workspaceMenu.props.onSelect({ id: 'proj:p1' });
    await flushMicrotasks();

    primary.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 3);
    assert.equal(env.createCalls[2].rootId, 'host-b');
    assert.deepEqual(env.createCalls[2].workspace, {
      kind: 'project',
      projectId: 'p1',
      path: '/repo/host-b',
    });
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});

test('direct task creation stays on its Baka host and cancellation or an invalid manager creates nothing', async () => {
  const { NewChatSheet, signal, __mountRoot } = await loadSheet();
  const env = setupEnv(signal);
  env.scope.set('host-c');
  const host = (globalThis as any).__newChatTest;
  const { roles } = await host.queryRoles();
  roles[0].workspace = 'worktree';
  host.queryRoles = async () => ({ roles });
  host.listHostDirectoryRoots = async () => [{ name: '~', path: '/home/a' }];
  const open = signal(false);
  const created: Array<Record<string, any>> = [];
  const mounted = __mountRoot(() =>
    NewChatSheet({
      directTask: { rootId: 'host-a', sessionId: 'baka-a' },
      get open() {
        return open();
      },
      onClose: () => open.set(false),
      onCreated: (item: Record<string, any>) => created.push(item),
    }),
  );
  try {
    const tree = mounted.result;
    const create = findNode(
      tree,
      (n) => n.type === 'ActionButton' && n.props.variant === 'glassPrimary',
    );
    const cancel = findNode(tree, (n) => n.type === 'ActionButton' && n.props.title === 'Cancel');
    const name = findNode(
      tree,
      (n) => n.type === 'Input' && n.props.accessibilityLabel === 'Task name',
    );
    assert.ok(create && cancel && name);
    open.set(true);
    await flushMicrotasks();
    create.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 0);
    cancel.props.onPress();
    await flushMicrotasks();
    assert.equal(open(), false);
    assert.equal(env.createCalls.length, 0);

    open.set(true);
    await flushMicrotasks();
    const workspace = findNode(
      tree,
      (n) => n.type === 'MenuButton' && n.props.accessibilityLabel === 'Workspace',
    );
    const role = findNode(tree, (n) => n.type === 'SettingChoice' && n.props.title === 'Role');
    assert.ok(workspace && role);
    workspace.props.onSelect({ id: 'proj:p1' });
    await flushMicrotasks();
    role.props.change('coder');
    name.props.onChange({ value: '  Prepare release  ' });
    cancel.props.onPress();
    await flushMicrotasks();
    assert.equal(env.confirmDiscardCalls, 1);
    assert.equal(open(), true);
    assert.equal(env.createCalls.length, 0);
    env.bakaSession.set('another-baka');
    create.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 0);
    env.bakaSession.set('baka-a');
    env.online.set(env.online().filter((host: { rootId: string }) => host.rootId !== 'host-a'));
    create.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 0);
    const reload = deferred<{ roles: typeof roles }>();
    host.queryRoles = () => reload.promise;
    const online = [{ rootId: 'host-a', hostName: 'HOST-A' }];
    env.online.set(online);
    await flushMicrotasks();
    create.props.onPress();
    assert.equal(env.createCalls.length, 0, 'do not submit while the selected role is unresolved');
    reload.reject(new Error('roles unavailable'));
    await flushMicrotasks();
    create.props.onPress();
    assert.equal(env.createCalls.length, 0, 'a failed reload must not drop worktree isolation');

    env.online.set([]);
    host.queryRoles = async () => ({ roles });
    env.online.set(online);
    await flushMicrotasks();
    create.props.onPress();
    await flushMicrotasks();
    assert.equal(env.createCalls.length, 1);
    assert.equal(env.createCalls[0].rootId, 'host-a');
    assert.equal(env.createCalls[0].kind, 'agent');
    assert.deepEqual(env.createCalls[0].workspace, { kind: 'isolated_git', path: '/repo/host-a' });
    assert.equal(env.createCalls[0].role, 'coder');
    assert.equal(env.createCalls[0].title, 'Prepare release');
    assert.equal(env.createCalls[0].automaticTitle, false);
    assert.equal(env.createCalls[0].bakaWorkMode, 'direct');
    assert.equal(created.length, 1);
  } finally {
    mounted.dispose();
    delete (globalThis as any).__newChatTest;
  }
});
