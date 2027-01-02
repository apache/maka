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

const entry = fileURLToPath(new URL('../app/state/hostPool.ts', import.meta.url));
const resolveDir = fileURLToPath(new URL('../app/state', import.meta.url));

const nshStub = `
  export function signal(initial) {
    let value = initial;
    const read = () => value;
    read.set = (next) => { value = next; };
    read.update = (fn) => { value = fn(value); };
    return read;
  }
  export const computed = (fn) => fn;
  export const effect = (fn) => {
    (globalThis.__hostRetryTest.effects ??= []).push(fn);
    return fn();
  };
  export const batch = (fn) => fn();
  export const untracked = (fn) => fn();
  export const lifecycle = () => globalThis.__hostRetryTest.lifecycle ?? 'active';
  export const network = () => globalThis.__hostRetryTest.network;
  export const platform = { os: 'ios' };
  export const openUrl = () => Promise.resolve();
  export const UrlScheme = { on: () => {} };
  export const Storage = {
    getItem: () => Promise.resolve(null),
    setItem: () => Promise.resolve(),
    removeItem: () => Promise.resolve(),
  };
`;

const bridgeStub = `
  import { signal } from 'nsh';
  export const hostSnapshot = signal(null);
  export const bootstrap = () => globalThis.__hostRetryTest.bootstrap();
  export const connectHost = (...args) => globalThis.__hostRetryTest.connectHost(...args);
  export const refreshServer = (...args) => globalThis.__hostRetryTest.refreshServer(...args);
  export const onHostState = (listener) => { globalThis.__hostRetryTest.emit = listener; };
  export const beginPairing = () => Promise.reject(new Error('unused'));
  export const cancelPairing = () => Promise.resolve();
  export const confirmPairing = () => Promise.reject(new Error('unused'));
  export const connectWebSocket = () => Promise.reject(new Error('unused'));
  export const disconnectHost = () => Promise.reject(new Error('unused'));
  export const enrollServer = () => Promise.reject(new Error('unused'));
  export const hostQuery = () => Promise.reject(new Error('unused'));
  export const liveActivity = () => Promise.resolve();
  export const networkChange = () => {
    globalThis.__hostRetryTest.networkChanges = (globalThis.__hostRetryTest.networkChanges ?? 0) + 1;
    return Promise.resolve();
  };
  export const onHostPath = () => {};
  export const removeHost = () => Promise.reject(new Error('unused'));
  export const renameHost = () => Promise.reject(new Error('unused'));
  export const setDictation = () => Promise.reject(new Error('unused'));
`;

const stubSources: Record<string, string> = {
  nsh: nshStub,
  '../bridge': bridgeStub,
  '../locale': `
    export const tr = (value, vars) => vars
      ? value.replace(/\\{(\\w+)\\}/g, (_, key) => String(vars[key] ?? ''))
      : value;
  `,
  './connectionDiagnostics': `
    export const recordStep = () => {};
    export const startConnectionDiagnostics = () => {};
    export const setDiagnosticEpoch = () => {};
    export const diagnosticTimers = { startProbe: () => undefined, take: () => undefined };
  `,
  './roomInvite': 'export const parseRoomInviteUri = () => null;',
  './lastConversation': 'export const restoreConversation = () => null;',
  './usageHosts': 'export const createUsageHosts = () => ({ prune: () => {} });',
  './pendingDeepLink': `
    export const followScanLink = () => {};
    export const isPendingDeepLink = () => false;
    export const sessionLink = () => null;
  `,
  '../../../../../plugins/shared/makaServer': 'export const parseServerInviteLink = () => null;',
  './preferences':
    'export const hapticNotification = () => {}; export const hapticSelection = () => {};',
};

let moduleSequence = 0;
async function loadHostPool() {
  const bundled = await build({
    stdin: {
      contents: `
        export {
          startHostPool,
          connectSavedHost,
          retryDisconnectedHosts,
          currentToastMessage,
          directoryFeedback,
          hostConnectionErrorDetail,
          hostConnectionProgress,
          hostListConnectionNotice,
          hostReconnectNotice,
          hostStatusText
        } from ${JSON.stringify(entry)};
      `,
      resolveDir,
      loader: 'ts',
    },
    bundle: true,
    write: false,
    format: 'esm',
    platform: 'node',
    banner: {
      js: 'const setInterval = () => 0; const setTimeout = () => 0; const clearTimeout = () => {};',
    },
    plugins: [
      {
        name: 'host-pool-stubs',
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
  const encoded = Buffer.from(bundled.outputFiles[0].contents).toString('base64');
  return import('data:text/javascript;base64,' + encoded + '#' + ++moduleSequence);
}

const flushMicrotasks = async () => {
  for (let i = 0; i < 12; i++) await Promise.resolve();
};

function snapshot(connection = { status: 'offline', autoReconnect: true }, revision = 1) {
  return {
    revision,
    devicePeerId: 'phone',
    server: { origin: 'https://server.example', generation: 7, sync: 'unavailable' },
    hosts: [
      {
        rootId: 'mac',
        hostName: 'Mac',
        peerId: 'peer',
        endpoints: [],
        paired: false,
        mirrored: true,
      },
    ],
    connections: { mac: connection },
  };
}

async function startPool(connectHost: (...args: unknown[]) => Promise<unknown>) {
  const connectCalls: unknown[][] = [];
  const refreshCalls: unknown[][] = [];
  globalThis.__hostRetryTest = {
    network: { online: true },
    bootstrap: () => Promise.resolve(snapshot()),
    connectHost: (...args: unknown[]) => {
      connectCalls.push(args);
      return connectHost(...args);
    },
    refreshServer: (...args: unknown[]) => {
      refreshCalls.push(args);
      return Promise.resolve(snapshot(undefined, 2));
    },
  };
  const pool = await loadHostPool();
  pool.startHostPool();
  await flushMicrotasks();
  connectCalls.length = 0;
  refreshCalls.length = 0;
  return { pool, connectCalls, refreshCalls };
}

test('Baka only hides Add Computer while the empty directory can actually sync', async () => {
  const { pool } = await startPool(() => Promise.resolve(snapshot()));
  const device = globalThis.__hostRetryTest;
  const empty = { ...snapshot(undefined, 3), hosts: [], connections: {} };
  device.network = { online: false };
  device.emit({ ...empty, server: { ...empty.server, sync: 'loading' } });
  assert.deepEqual(pool.directoryFeedback(), {
    status: 'Can’t reach Maka Server',
    canAddComputer: true,
  });

  device.network = { online: true };
  assert.deepEqual(pool.directoryFeedback(), {
    status: 'Syncing computers…',
    canAddComputer: false,
  });

  device.emit({ ...empty, revision: 4, server: { ...empty.server, sync: 'ready' } });
  assert.deepEqual(pool.directoryFeedback(), { status: undefined, canAddComputer: true });
});

test('directory retry refreshes an unavailable directory without redialing a connected mirror', async () => {
  const { pool, connectCalls, refreshCalls } = await startPool(() => Promise.resolve(snapshot()));
  globalThis.__hostRetryTest.emit(
    snapshot(
      {
        status: 'connected',
        connection: {
          rootId: 'mac',
          hostName: 'Mac',
          epoch: 'epoch',
          session: 'session',
          generation: 1,
          endpoints: ['agent'],
          pathSummary: null,
          transport: 'quic',
        },
      },
      3,
    ),
  );
  assert.equal(await pool.retryDisconnectedHosts('mac'), false);
  assert.equal(connectCalls.length, 0);
  assert.equal(refreshCalls.length, 0);
  pool.retryDisconnectedHosts();
  await flushMicrotasks();
  assert.deepEqual(refreshCalls, [[7]]);
  assert.equal(connectCalls.length, 0);
});

test('pull to refresh respects paused and temporary Hosts; explicit reconnect resumes a paused Host', async () => {
  const { pool, connectCalls, refreshCalls } = await startPool(() => Promise.resolve(snapshot()));
  const temporary = snapshot(undefined, 3);
  Object.assign(temporary.hosts[0], { ephemeral: true, mirrored: false });
  for (const state of [
    temporary,
    snapshot({ status: 'connecting' }, 4),
    snapshot({ status: 'offline', autoReconnect: false }, 5),
  ]) {
    globalThis.__hostRetryTest.emit(state);
    pool.retryDisconnectedHosts('mac');
    await flushMicrotasks();
    assert.equal(connectCalls.length, 0);
    assert.equal(refreshCalls.length, 0);
  }
  await pool.connectSavedHost('mac');
  assert.equal(connectCalls.length, 1);
});

test('scoped refresh of an eligible mirror refreshes Directory without a manual dial', async () => {
  const { pool, connectCalls, refreshCalls } = await startPool(() => Promise.resolve(snapshot()));
  for (const [index, status] of ['offline', 'error'].entries()) {
    globalThis.__hostRetryTest.emit(snapshot({ status, autoReconnect: true }, 3 + index));
    pool.retryDisconnectedHosts('mac');
    await flushMicrotasks();
    assert.equal(refreshCalls.length, index + 1);
    assert.equal(connectCalls.length, 0);
  }
});

test('manual retry shows phases without persistent toasts, deduplicates taps and confirms a live connection', async () => {
  let finish: (value: unknown) => void = () => {};
  const { pool, connectCalls, refreshCalls } = await startPool(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );

  const pending = pool.connectSavedHost('mac');
  assert.equal(connectCalls.length, 1);
  assert.notEqual(connectCalls[0][3], true, 'a button must not become an automatic retry');
  assert.equal(refreshCalls.length, 0, 'manual connect owns the Directory refresh');
  assert.equal(pool.hostConnectionProgress('mac'), 'reconnecting');
  assert.equal(pool.hostReconnectNotice('mac').phase, 'directory');
  assert.equal(pool.hostStatusText('mac'), 'Contacting Maka Server…');
  assert.equal(pool.currentToastMessage(), undefined, 'Directory progress has no persistent toast');

  assert.equal(await pool.connectSavedHost('mac'), false);
  assert.equal(connectCalls.length, 1, 'a duplicate tap joins the visible attempt');
  assert.equal(pool.currentToastMessage(), undefined, 'a duplicate tap adds no toast');

  globalThis.__hostRetryTest.emit(snapshot({ status: 'connecting' }, 3));
  assert.equal(pool.hostReconnectNotice('mac').phase, 'host');
  assert.equal(pool.hostStatusText('mac'), 'Reconnecting…');
  assert.equal(pool.currentToastMessage(), undefined, 'Host progress has no persistent toast');

  const connected = snapshot(
    {
      status: 'connected',
      connection: {
        rootId: 'mac',
        hostName: 'Mac',
        epoch: 'epoch',
        session: 'session',
        generation: 1,
        endpoints: ['agent'],
        pathSummary: null,
        transport: 'quic',
      },
    },
    4,
  );
  globalThis.__hostRetryTest.emit(connected);
  finish({ ...connected, revision: 5 });
  assert.equal(await pending, true);
  assert.equal(pool.currentToastMessage(), 'Connected to Mac');
  assert.equal(pool.hostConnectionProgress('mac'), null);
});

test('manual retry reports Directory failure and explains an offline tap', async () => {
  const { pool, connectCalls } = await startPool(() =>
    Promise.reject(new Error('Directory unavailable')),
  );

  assert.equal(await pool.connectSavedHost('mac'), false);
  assert.equal(
    pool.currentToastMessage(),
    'Could not reconnect to Mac. Maka Server: Directory unavailable',
  );
  assert.equal(pool.hostConnectionProgress('mac'), null);

  globalThis.__hostRetryTest.network = { online: false };
  assert.equal(await pool.connectSavedHost('mac'), false);
  assert.equal(connectCalls.length, 1, 'an offline tap does not start another dial');
  assert.equal(pool.currentToastMessage(), 'You’re offline. Connect to a network and try again.');
});

test('a resolved retry without a connection reports its Host timeout instead of success', async () => {
  const failed = snapshot(
    {
      status: 'error',
      error: 'deadline elapsed',
      serverConnectFailure: 'timedOut',
      autoReconnect: true,
    },
    3,
  );
  const { pool } = await startPool(() => Promise.resolve(failed));

  assert.equal(await pool.connectSavedHost('mac'), false);
  assert.equal(pool.hostStatusText('mac'), 'Connection timed out.');
  assert.equal(pool.currentToastMessage(), 'Could not reconnect to Mac. Connection timed out.');
});

test('unrecognized serverConnectFailure values never leak raw error strings', async () => {
  const raw = 'nsh/host: ios.hostQuery timed out after 30000 ms';
  for (const failure of ['futureReason', '']) {
    const failed = snapshot(
      {
        status: 'error',
        error: raw,
        serverConnectFailure: failure,
        autoReconnect: false,
      },
      3,
    );
    const { pool } = await startPool(() => Promise.resolve(failed));

    assert.equal(pool.hostConnectionErrorDetail(raw, failure), 'Could not connect.');
    assert.equal(await pool.connectSavedHost('mac'), false);
    assert.equal(pool.hostStatusText('mac'), failure ? 'Could not connect.' : 'Connection error');
    assert.equal(pool.currentToastMessage(), 'Could not reconnect to Mac. Could not connect.');
  }
});

test('list notices distinguish connection progress, offline actions, and safe access guidance', async () => {
  const { pool } = await startPool(() => Promise.reject(new Error('unexpected dial')));
  assert.equal(pool.hostListConnectionNotice('mac', false), undefined);
  assert.equal(pool.hostListConnectionNotice('mac', true).kind, 'offline');
  globalThis.__hostRetryTest.emit(snapshot({ status: 'connecting' }, 3));
  assert.deepEqual(pool.hostListConnectionNotice('mac', true), {
    kind: 'progress',
    title: 'Connecting…',
  });
  let revision = 3;
  for (const [serverConnectFailure, detail] of [
    ['localAccessBlocked', 'This computer has blocked this device.'],
    ['accessDenied', 'Access denied.'],
    ['serverRevoked', 'Server revoked access.'],
    ['serverNotAuthorized', 'This device is not authorized by Server.'],
    [undefined, 'Check the connection and try again.'],
  ]) {
    globalThis.__hostRetryTest.emit(
      snapshot(
        {
          status: 'error',
          autoReconnect: false,
          error: 'nsh/host: ios.hostQuery timed out',
          serverConnectFailure,
        },
        ++revision,
      ),
    );
    assert.deepEqual(pool.hostListConnectionNotice('mac', false), { kind: 'offline', detail });
  }
});

test('foreground resume and route change invoke networkChange even when zero hosts are connected', async () => {
  await startPool(() => Promise.resolve(snapshot()));
  const state = globalThis.__hostRetryTest;
  const runEffects = () => {
    for (const fn of state.effects ?? []) fn();
  };
  assert.equal(state.networkChanges ?? 0, 0);

  // Move to background then resume to foreground with zero connected hosts.
  state.lifecycle = 'background';
  runEffects();
  assert.equal(state.networkChanges ?? 0, 0);

  state.lifecycle = 'active';
  runEffects();
  assert.equal(state.networkChanges, 1);

  // Network route change while active with zero connected hosts must also notify.
  state.network = { online: true, interface: 'wifi' };
  runEffects();
  assert.equal(state.networkChanges, 2);
});
