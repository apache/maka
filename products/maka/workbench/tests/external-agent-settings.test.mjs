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
  nsh: `export const signal = initial => { let value = initial; const read = () => value; read.set = next => { value = next; }; return read; };
export const cleanup = () => {};
export const computed = fn => fn;
export const browser = {};
export const openUrl = async () => {};
export const Clipboard = {};
export const batch = fn => fn();`,
  locale: `export const tr = (key, values) => values ? key.replace(/\\{(\\w+)\\}/g, (_, name) => values[name]) : key;`,
};

const hooks = registerHooks({
  resolve(specifier, context, next) {
    let key = specifier;
    if (context.parentURL?.startsWith(appRoot.href) && specifier === './locale') key = 'locale';
    if (key in native) {
      return { url: `data:text/javascript,${encodeURIComponent(native[key])}`, shortCircuit: true };
    }
    if (
      specifier.endsWith('.js') &&
      (specifier.includes('/packages/plugin-sdk/src/') ||
        context.parentURL?.includes('/packages/plugin-sdk/src/'))
    ) {
      return next(`${specifier.slice(0, -3)}.ts`, context);
    }
    if (
      context.parentURL?.startsWith(appRoot.href) &&
      specifier.startsWith('.') &&
      !/\.\w+$/.test(specifier)
    ) {
      return next(`${specifier}.ts`, context);
    }
    if (specifier.includes('/plugins/shared/') && !/\.\w+$/.test(specifier)) {
      return next(`${specifier}.ts`, context);
    }
    return next(specifier, context);
  },
});

const { createExternalAgentSettings } = await import(
  new URL('externalAgentSettingsState.ts', appRoot)
);
const { peekUsageLimits, watchUsageLimits } = await import(
  new URL('usageLimitsReading.ts', appRoot)
);
const { createSettingsOperations } = await import(new URL('settingsOperations.ts', appRoot));
const { createModelSettings } = await import(new URL('settings.ts', appRoot));
hooks.deregister();

const flush = () => new Promise((resolve) => setImmediate(resolve));

const makeDeploymentRef = (revision) => ({
  stateDomain: 'domain-1',
  deployment: 'deploy-1',
  revision,
});

const target = {
  source: {
    stateDomain: 'domain-1',
    deployment: 'deploy-1',
    namespace: ['agent'],
  },
  path: ['external'],
};

const makeRuntimes = (antigravityEnabled) => [
  { id: 'antigravity', name: 'Antigravity', enabled: antigravityEnabled, usageLimits: true },
  { id: 'codex', name: 'Codex', enabled: false, usageLimits: false },
];

const readyStatus = (antigravityEnabled, count = 5) => ({
  target,
  configured: true,
  runtimes: makeRuntimes(antigravityEnabled),
  state: {
    kind: 'ready',
    runtimes: antigravityEnabled
      ? [
          {
            id: 'antigravity',
            name: 'Antigravity',
            installation: { kind: 'available' },
            authentication: { kind: 'authenticated', source: 'agy' },
            models: { kind: 'ready', count },
          },
        ]
      : [],
  },
});

function createOperations(onMutate) {
  const pendingKnown = () => true;
  const pending = () => [];
  const busy = () => false;
  const error = Object.assign(() => '', { set() {} });
  return {
    busy,
    pendingKnown,
    pending,
    error,
    report() {},
    run: (fn) => fn(),
    mutate: onMutate ?? (async () => ({ status: 'committed' })),
  };
}

const returned = (value) => ({
  receipt: {
    kind: 'recorded',
    outcome: { kind: 'returned', result: { kind: 'success', value } },
  },
});

test('missing agy: going Back waits for the write receipt, not Host refresh or Retry', async () => {
  const id = 'antigravity';
  const name = 'Antigravity';
  let enabled = false;
  let releaseMutation;
  let finishRefresh;
  let writes = 0;
  let refreshes = 0;
  let reads = 0;
  const runtime = { id, name };
  const identity = {
    packageId: 'maka.providers',
    entryId: 'maka.providers',
    scope: 'profile',
    name: 'google',
  };
  const status = () => ({
    target,
    configured: true,
    runtimes: [{ ...runtime, enabled, usageLimits: false }],
    state: {
      kind: 'ready',
      runtimes: enabled
        ? [
            {
              ...runtime,
              installation: { kind: 'not_found' },
              authentication: { kind: 'unknown' },
              models: { kind: 'unavailable' },
            },
          ]
        : [],
    },
  });
  const host = {
    pendingSettings: async () => [],
    settingsMutation: async (_, method, input) => {
      assert.equal(method, 'configureBatch');
      assert.deepEqual(input.edits[0].changes, [
        { path: ['external', 'runtimes', id], value: { kind: 'boolean', value: true } },
      ]);
      writes++;
      await new Promise((resolve) => {
        releaseMutation = resolve;
      });
      enabled = true;
      return { reply: returned({ status: 'committed' }) };
    },
    query: async (endpoint, method, input) => {
      if (endpoint === 'management' && method === 'read') {
        reads++;
        return { source: { reference: makeDeploymentRef(enabled ? 4 : 3) } };
      }
      if (endpoint === 'agent' && method === 'externalAgents')
        return input.inspect ? { ...status(), state: { kind: 'enabled' } } : status();
      if (endpoint === 'authentication' && method === 'provider')
        return {
          identity: input,
          descriptor: {
            label: 'API provider',
            authentication: [{ id: 'api-key', interactive: false, label: 'API key' }],
            configurationDefaults: {},
            configurationSchema: { properties: {} },
          },
        };
      if (method === 'providers') return { providers: [], next: null };
      if (method === 'connections')
        return { kind: 'page', connections: [], revision: 1, next: null, defaultTarget: null };
      if (method === 'models')
        return {
          kind: 'ready',
          revision: 1,
          choices: [],
          defaultModel: { kind: 'none' },
          next: null,
        };
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    refresh: () => {
      refreshes++;
      return new Promise((resolve, reject) => {
        finishRefresh = { resolve, reject };
      });
    },
  };

  const enabledCallbacks = [];
  const operations = createSettingsOperations(host);
  const owner = createExternalAgentSettings(
    host,
    operations,
    () => true,
    (rt) => enabledCallbacks.push(rt),
  );
  const models = createModelSettings(host, operations, () => true);
  owner.activate();
  await flush();
  models.newConnection();
  await flush();
  await models.chooseProvider(identity, 'providers', id);
  assert.equal(models.page(), 'connection');
  assert.equal(models.selectedExternal(), id);

  owner.requestEnable({ ...owner.action(), runtime: id });
  owner.acknowledge({ ...owner.action(), value: true });
  const write = owner.enable(owner.action());
  await flush();
  assert.ok(releaseMutation);
  assert.equal(operations.navigationBusy(), true);
  const readsDuringWrite = reads;
  owner.refresh();
  await flush();
  assert.equal(reads, readsDuringWrite, 'window refocus refresh skips active write');
  models.back();
  assert.equal(models.page(), 'connection', 'do not leave mid-write');

  releaseMutation();
  await write;
  assert.ok(finishRefresh);
  assert.equal(operations.error(), '');
  assert.deepEqual(operations.pending(), []);
  assert.equal(operations.busy(), false, 'Host refresh is not part of write settlement');
  assert.equal(owner.loading(), true, 'no anonymous Retry while binding adoption is in flight');
  assert.equal(owner.failure(), null);
  assert.deepEqual(owner.runtimes(), []);
  assert.equal(
    owner.runtimeOptions().some((item) => item.id === id),
    true,
    'read-only runtimeOptions stay available for catalog callers during Host refresh',
  );
  models.back();
  assert.equal(models.page(), 'providers', 'Back returns to Add connection while refresh is hung');

  finishRefresh.reject(new Error('Could not adopt Host binding'));
  await flush();
  assert.match(owner.failure(), /Could not adopt Host binding/);
  assert.equal(owner.disabled(), true, 'a failed refresh cannot make the old basis writable');
  assert.deepEqual(owner.runtimes(), []);
  assert.equal(
    owner.runtimeOptions().some((item) => item.id === id),
    true,
    'read-only runtimeOptions stay available after a failed Host refresh',
  );
  owner.reload(owner.action());
  assert.equal(refreshes, 2);
  finishRefresh.resolve();
  await flush();
  assert.equal(owner.failure(), null);
  assert.equal(owner.runtimes().find((item) => item.id === id)?.enabled, true);
  assert.equal(owner.status(id)?.installation.kind, 'not_found');
  assert.equal(writes, 1, 'Retry observes the commit without replaying it');
  assert.deepEqual(enabledCallbacks, []);
});

test('enabling an external runtime invokes onEnabled only when installation is available', async () => {
  const runCase = async (mode) => {
    let revision = 3;
    let enabled = false;
    const host = {
      pendingSettings: async () => [],
      settingsMutation: async (_, method, input) => {
        assert.equal(method, 'configureBatch');
        assert.deepEqual(input.edits[0].changes, [
          {
            path: ['external', 'runtimes', 'antigravity'],
            value: { kind: 'boolean', value: true },
          },
        ]);
        revision = 4;
        enabled = true;
        return { reply: returned({ status: 'committed' }) };
      },
      query: async (endpoint, method, input) => {
        if (endpoint === 'management' && method === 'read')
          return { source: { reference: makeDeploymentRef(revision) } };
        if (endpoint === 'agent' && method === 'externalAgents') {
          if (input.inspect) {
            return {
              target,
              configured: true,
              runtimes: makeRuntimes(enabled),
              state: { kind: 'enabled' },
            };
          }
          if (mode === 'available') return readyStatus(enabled, 5);
          if (mode === 'workspace_required')
            return {
              target,
              configured: true,
              runtimes: makeRuntimes(enabled),
              state: { kind: 'workspace_required' },
            };
          if (mode === 'unavailable')
            return {
              target,
              configured: true,
              runtimes: makeRuntimes(enabled),
              state: { kind: 'unavailable', message: 'External agents unavailable' },
            };
          return {
            target,
            configured: true,
            runtimes: makeRuntimes(enabled),
            state: {
              kind: 'ready',
              runtimes: enabled
                ? [
                    {
                      id: 'antigravity',
                      name: 'Antigravity',
                      installation: { kind: 'not_found' },
                      authentication: { kind: 'unknown' },
                      models: { kind: 'unavailable' },
                    },
                  ]
                : [],
            },
          };
        }
        throw new Error(`Unexpected query ${endpoint}.${method}`);
      },
      refresh: async () => {},
    };

    const enabledCallbacks = [];
    const operations = createSettingsOperations(host);
    const owner = createExternalAgentSettings(
      host,
      operations,
      () => true,
      (runtime) => enabledCallbacks.push(runtime),
    );
    owner.activate();
    await flush();
    await flush();

    owner.requestEnable({ ...owner.action(), runtime: 'antigravity' });
    owner.acknowledge({ ...owner.action(), value: true });
    await owner.enable(owner.action());
    await flush();
    await flush();
    return { owner, enabledCallbacks };
  };

  const missing = await runCase('not_found');
  assert.equal(missing.owner.status('antigravity')?.installation.kind, 'not_found');
  assert.deepEqual(missing.enabledCallbacks, []);

  const workspaceRequired = await runCase('workspace_required');
  assert.equal(workspaceRequired.owner.catalog()?.state.kind, 'workspace_required');
  assert.deepEqual(workspaceRequired.enabledCallbacks, []);

  const unavailable = await runCase('unavailable');
  assert.equal(unavailable.owner.catalog()?.state.kind, 'unavailable');
  assert.deepEqual(unavailable.enabledCallbacks, []);

  const ready = await runCase('available');
  assert.equal(ready.owner.status('antigravity')?.installation.kind, 'available');
  assert.deepEqual(ready.enabledCallbacks, ['antigravity']);
});

test('refreshDeployment coalesces concurrent refreshes, reports outcome, and invalidates cold-start usage limits', async () => {
  let refreshes = 0;
  const pendingRefreshes = [];
  const usageCalls = [];
  const host = {
    pendingSettings: async () => [],
    query: async (endpoint, method, input) => {
      if (endpoint === 'management' && method === 'read')
        return { source: { reference: makeDeploymentRef(3) } };
      if (endpoint === 'agent' && method === 'externalAgents')
        return input.inspect
          ? { target, configured: true, runtimes: makeRuntimes(true), state: { kind: 'enabled' } }
          : readyStatus(true, 5);
      if (endpoint === 'agent' && method === 'externalUsageLimits') {
        usageCalls.push(input);
        return { kind: 'ready', limits: [] };
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    refresh: () => {
      refreshes++;
      return new Promise((resolve, reject) => pendingRefreshes.push({ resolve, reject }));
    },
  };

  const stopWatch = watchUsageLimits(host, { kind: 'external', runtime: 'antigravity' }, () => {});
  await flush();
  assert.equal(usageCalls.length, 1);

  const owner = createExternalAgentSettings(host, createSettingsOperations(host), () => false);
  const p1 = owner.refreshDeployment();
  assert.equal(refreshes, 1);
  const p2 = owner.refreshDeployment();
  assert.equal(p2, p1);

  pendingRefreshes.shift().resolve();
  await flush();
  assert.equal(refreshes, 2, 'concurrent refreshDeployment queues a follow-up host.refresh()');
  pendingRefreshes.shift().resolve();
  assert.equal(await p1, true);
  await flush();
  assert.deepEqual(usageCalls.at(-1), { runtime: 'antigravity', refresh: true });

  const pFail = owner.refreshDeployment();
  assert.equal(refreshes, 3);
  pendingRefreshes.shift().reject(new Error('Rebind failed'));
  assert.equal(await pFail, false);
  assert.match(owner.failure(), /Rebind failed/);
  stopWatch();
});

test('save clears a stale readFailure before reporting a non-conflict write error', async () => {
  const host = {
    pendingSettings: async () => [],
    settingsMutation: async () => ({
      reply: returned({ status: 'rejected', diagnostic: 'Denied by policy' }),
    }),
    query: async (endpoint, method, input) => {
      if (endpoint === 'management' && method === 'read')
        return { source: { reference: makeDeploymentRef(3) } };
      if (endpoint === 'agent' && method === 'externalAgents') {
        if (input.inspect)
          return {
            target,
            configured: true,
            runtimes: makeRuntimes(true),
            state: { kind: 'enabled' },
          };
        throw new Error('Probe timed out');
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    refresh: async () => {},
  };

  const operations = createSettingsOperations(host);
  const owner = createExternalAgentSettings(host, operations, () => true);
  owner.activate();
  await flush();
  await flush();

  assert.ok(owner.basis());
  assert.equal(owner.failure(), 'Probe timed out');

  await owner.disable({ ...owner.action(), runtime: 'antigravity' });
  assert.equal(owner.failure(), null);
  assert.match(operations.error(), /Denied by policy/);
});

test('disabling a runtime during a slow status probe keeps controls visible with committed state', async () => {
  let revision = 3;
  let antigravityEnabled = true;
  const pendingStatuses = [];

  const host = {
    async query(endpoint, method, input) {
      if (endpoint === 'management' && method === 'read') {
        return { source: { reference: makeDeploymentRef(revision) } };
      }
      if (endpoint === 'agent' && method === 'externalAgents') {
        if (input.inspect) {
          return {
            target,
            configured: true,
            runtimes: makeRuntimes(antigravityEnabled),
            state: { kind: 'enabled' },
          };
        }
        return await new Promise((resolve) => pendingStatuses.push(resolve));
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    refresh: async () => {},
  };

  const operations = createOperations(async () => {
    revision = 4;
    antigravityEnabled = false;
    return { status: 'committed' };
  });

  const owner = createExternalAgentSettings(host, operations, () => true);
  owner.activate();
  await flush();

  // First stage is already rendered and interactive while slow status probe is in flight.
  assert.equal(owner.loading(), false);
  assert.equal(owner.checking(), true);
  assert.equal(owner.disabled(), false);
  assert.equal(owner.runtimes().find((r) => r.id === 'antigravity')?.enabled, true);

  // User disables Antigravity before the initial status probe resolves.
  await owner.disable({ ...owner.action(), runtime: 'antigravity' });
  await flush();

  assert.equal(owner.loading(), false);
  assert.equal(owner.checking(), false);
  assert.equal(owner.failure(), null);
  assert.equal(owner.runtimes().length, 2);
  assert.equal(owner.runtimes().find((r) => r.id === 'antigravity')?.enabled, false);

  // Late arrival of the pre-save status probe must not overwrite or hide the committed state.
  pendingStatuses.shift()(readyStatus(true, 7));
  await flush();

  assert.equal(owner.runtimes().length, 2);
  assert.equal(owner.runtimes().find((r) => r.id === 'antigravity')?.enabled, false);
  assert.equal(owner.status('antigravity'), undefined);
});

test('re-inspects instead of splicing status from a newer deployment revision onto an older basis', async () => {
  let revision = 3;
  let antigravityEnabled = true;
  let releaseStatus;

  const host = {
    async query(endpoint, method, input) {
      if (endpoint === 'management' && method === 'read') {
        return { source: { reference: makeDeploymentRef(revision) } };
      }
      if (endpoint === 'agent' && method === 'externalAgents') {
        if (input.inspect) {
          return {
            target,
            configured: true,
            runtimes: makeRuntimes(antigravityEnabled),
            state: { kind: 'enabled' },
          };
        }
        return await new Promise((resolve) => {
          releaseStatus = resolve;
        });
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    refresh: async () => {},
  };

  const owner = createExternalAgentSettings(host, createOperations(), () => true);
  owner.activate();
  await flush();
  assert.equal(owner.runtimes().find((r) => r.id === 'antigravity')?.enabled, true);

  // Another client disables Antigravity while the status probe is running.
  revision = 4;
  antigravityEnabled = false;
  releaseStatus(readyStatus(false, 0));
  await flush();
  await flush();

  assert.equal(owner.checking(), false);
  assert.equal(owner.failure(), null);
  assert.equal(owner.runtimes().find((r) => r.id === 'antigravity')?.enabled, false);
  assert.equal(owner.status('antigravity'), undefined);
});

test('retains cached runtimes across deactivate and propagates force refresh to status and usage limits', async () => {
  const externalCalls = [];
  const usageCalls = [];
  let cachedUsagePercent = 30;
  let liveUsagePercent = 30;

  const host = {
    async query(endpoint, method, input) {
      if (endpoint === 'management' && method === 'read') {
        return { source: { reference: makeDeploymentRef(3) } };
      }
      if (endpoint === 'agent' && method === 'externalAgents') {
        externalCalls.push(input);
        if (input.inspect) {
          return {
            target,
            configured: true,
            runtimes: makeRuntimes(true),
            state: { kind: 'enabled' },
          };
        }
        return readyStatus(true, input.refresh ? 9 : 4);
      }
      if (endpoint === 'agent' && method === 'externalUsageLimits') {
        usageCalls.push(input);
        if (input.refresh) cachedUsagePercent = liveUsagePercent;
        return {
          kind: 'ready',
          limits: [
            {
              kind: 'window',
              period: { kind: 'duration', seconds: 18000 },
              usedPercent: cachedUsagePercent,
            },
          ],
        };
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    refresh: async () => {},
  };

  const observedUsage = [];
  const stopWatch = watchUsageLimits(host, { kind: 'external', runtime: 'antigravity' }, (obs) => {
    observedUsage.push(obs);
  });

  let isActive = true;
  const owner = createExternalAgentSettings(host, createOperations(), () => isActive);
  owner.activate();
  await flush();
  await flush();

  assert.equal(owner.status('antigravity')?.models.count, 4);
  assert.equal(observedUsage.at(-1)?.reading.result.limits[0].usedPercent, 30);

  // Deactivate preserves cached view state for SWR while clearing pending confirmation.
  owner.requestEnable({ ...owner.action(), runtime: 'codex' });
  assert.ok(owner.confirmation());
  isActive = false;
  owner.deactivate();
  assert.equal(owner.confirmation(), null);
  assert.equal(owner.runtimes().length, 2);
  assert.equal(owner.status('antigravity')?.models.count, 4);

  // Re-activate keeps showing cached rows immediately; explicit reload forces both status and usage refresh.
  isActive = true;
  owner.activate();
  await flush();
  await flush();

  liveUsagePercent = 80;
  owner.reload(owner.action());
  await flush();
  await flush();

  assert.deepEqual(externalCalls.at(-1), { refresh: true });
  assert.deepEqual(usageCalls.at(-1), { runtime: 'antigravity', refresh: true });
  assert.equal(owner.status('antigravity')?.models.count, 9);
  assert.equal(observedUsage.at(-1)?.reading.result.limits[0].usedPercent, 80);
  stopWatch();
});

test('surfaces failure with retry on current inspect conflict and ignores stale inspect conflicts', async () => {
  // Case A: current inspect observes a revision change between before/after reads.
  let conflictReads = 0;
  const reports = [];
  const conflictHost = {
    async query(endpoint, method, input) {
      if (endpoint === 'management' && method === 'read') {
        conflictReads += 1;
        return { source: { reference: makeDeploymentRef(conflictReads === 1 ? 3 : 4) } };
      }
      if (endpoint === 'agent' && method === 'externalAgents' && input.inspect) {
        return {
          target,
          configured: true,
          runtimes: makeRuntimes(true),
          state: { kind: 'enabled' },
        };
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    refresh: async () => {},
  };
  const ops = createOperations();
  ops.report = (err) => reports.push(err);
  const conflictOwner = createExternalAgentSettings(conflictHost, ops, () => true);
  conflictOwner.activate();
  await flush();
  await flush();

  assert.equal(conflictOwner.loading(), false);
  assert.equal(conflictOwner.runtimes().length, 0);
  assert.ok(conflictOwner.failure(), 'current inspect conflict must expose failure for Retry');
  assert.equal(reports.length, 0, 'read failures stay scoped to the external agents section');

  // Case B: stale inspect from before deactivate settles with conflict after newer activate succeeded.
  let revision = 3;
  let releaseFirstInspect;
  let inspectCount = 0;
  const staleHost = {
    async query(endpoint, method, input) {
      if (endpoint === 'management' && method === 'read') {
        return { source: { reference: makeDeploymentRef(revision) } };
      }
      if (endpoint === 'agent' && method === 'externalAgents') {
        if (input.inspect) {
          inspectCount += 1;
          if (inspectCount === 1) {
            return await new Promise((resolve) => {
              releaseFirstInspect = resolve;
            });
          }
          return {
            target,
            configured: true,
            runtimes: makeRuntimes(true),
            state: { kind: 'enabled' },
          };
        }
        return readyStatus(true, 6);
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    refresh: async () => {},
  };

  let isActive = true;
  const owner = createExternalAgentSettings(staleHost, createOperations(), () => isActive);
  owner.activate();
  await flush();

  // Leave and re-enter on a newer revision; the second load completes cleanly.
  isActive = false;
  owner.deactivate();
  revision = 4;
  isActive = true;
  owner.activate();
  await flush();
  await flush();
  assert.equal(owner.runtimes().length, 2);
  assert.equal(owner.status('antigravity')?.models.count, 6);

  // Now the stale first inspect finally resolves and sees before(3) !== after(4).
  releaseFirstInspect({
    target,
    configured: true,
    runtimes: makeRuntimes(true),
    state: { kind: 'enabled' },
  });
  await flush();
  await flush();

  assert.equal(owner.failure(), null);
  assert.equal(owner.runtimes().length, 2);
  assert.equal(owner.status('antigravity')?.models.count, 6);
});

test('peekUsageLimits ignores cached connection readings whose revision does not match', async () => {
  const host = {
    async query(endpoint, method) {
      if (endpoint === 'settings' && method === 'connectionUsageLimits') {
        return {
          kind: 'ready',
          limits: [
            { kind: 'window', period: { kind: 'duration', seconds: 18000 }, usedPercent: 17 },
          ],
        };
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
  };
  const stop = watchUsageLimits(
    host,
    {
      kind: 'connection',
      connectionId: 'conn-1',
      basis: { connectionId: 'conn-1', revision: 1 },
      sourceName: 'OpenAI',
    },
    () => {},
  );
  await flush();
  stop();

  const sameRev = peekUsageLimits(host, {
    kind: 'connection',
    connectionId: 'conn-1',
    basis: { connectionId: 'conn-1', revision: 1 },
  });
  assert.equal(sameRev?.reading.result.limits[0].usedPercent, 17);

  const newerRev = peekUsageLimits(host, {
    kind: 'connection',
    connectionId: 'conn-1',
    basis: { connectionId: 'conn-1', revision: 2 },
  });
  assert.equal(newerRev, null);
});
