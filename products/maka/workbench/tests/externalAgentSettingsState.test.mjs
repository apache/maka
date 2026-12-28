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
import { existsSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test, { after, before } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

function makeSignal(initial) {
  let value = initial;
  const getter = () => value;
  getter.set = (next) => {
    value = typeof next === 'function' ? next(value) : next;
  };
  return getter;
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function flushMicrotasks(turns = 8) {
  for (let i = 0; i < turns; i += 1) {
    await Promise.resolve();
  }
}

function makeOperations() {
  return {
    busy: () => false,
    pendingKnown: () => true,
    pending: () => [],
    run: async (fn) => fn(),
    mutate: async () => ({ status: 'committed' }),
  };
}

function snapshotFields({ name, executable, enabled = false }) {
  return {
    fields: [
      { key: 'name', value: { kind: 'text', text: name } },
      { key: 'executable', value: { kind: 'text', text: executable } },
      { key: 'enabled', value: { kind: 'boolean', value: enabled } },
    ],
    next: null,
  };
}

const REFERENCE = {
  stateDomain: 'domain-1',
  deployment: 'deploy-1',
  revision: 1,
};

const TARGET = {
  source: {
    stateDomain: 'domain-1',
    deployment: 'deploy-1',
    namespace: ['agent'],
  },
  path: ['external'],
};

const RUNTIMES = [
  { id: 'agent-a', name: 'Agent A', kind: 'acp', enabled: false, usageLimits: false },
  { id: 'agent-c', name: 'Agent C', kind: 'acp', enabled: false, usageLimits: false },
];

const CANDIDATES = [
  {
    name: 'Agent A',
    executable: '/usr/local/bin/agent-a',
    args: ['--acp'],
    configuredId: 'agent-a',
  },
  { name: 'Agent B', executable: '/usr/local/bin/agent-b', args: ['--acp'] },
  {
    name: 'Agent C',
    executable: '/usr/local/bin/agent-c',
    args: ['--acp'],
    configuredId: 'agent-c',
  },
];

let createExternalAgentSettings;
let teardownRuntime;

before(async () => {
  const cleanups = [];
  globalThis.__makaExternalAgentTestNsh = {
    signal: makeSignal,
    batch: (fn) => fn(),
    cleanup: (fn) => {
      cleanups.push(fn);
    },
  };
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier === 'nsh') {
        return { url: 'maka-test:///nsh-external-agent', shortCircuit: true };
      }
      if (specifier === 'maka/host') {
        return { url: 'maka-test:///maka-host-external-agent', shortCircuit: true };
      }
      if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
        try {
          return nextResolve(specifier, context);
        } catch {
          const base = new URL(specifier, context.parentURL);
          const filePath = fileURLToPath(base);
          const candidates = filePath.endsWith('.js')
            ? [filePath.slice(0, -3) + '.ts', filePath]
            : [filePath + '.ts', filePath + '/index.ts'];
          for (const candidate of candidates) {
            if (existsSync(candidate)) {
              return { url: pathToFileURL(candidate).href, shortCircuit: true };
            }
          }
        }
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (url === 'maka-test:///nsh-external-agent') {
        return {
          format: 'module',
          shortCircuit: true,
          source:
            'const api = globalThis.__makaExternalAgentTestNsh; export const { batch, cleanup, signal } = api;',
        };
      }
      if (url === 'maka-test:///maka-host-external-agent') {
        return {
          format: 'module',
          shortCircuit: true,
          source: "export const host = { systemLocale: 'en-US' };",
        };
      }
      return nextLoad(url, context);
    },
  });
  teardownRuntime = () => {
    for (const fn of cleanups.splice(0)) fn();
    hooks.deregister();
    delete globalThis.__makaExternalAgentTestNsh;
  };
  ({ createExternalAgentSettings } = await import('../app/externalAgentSettingsState.ts'));
});

after(() => {
  teardownRuntime?.();
});

function createHarness(onReadSettings, { onControl } = {}) {
  const host = {
    async query(endpoint, method, input) {
      if (endpoint === 'management' && method === 'read') {
        return { source: { reference: REFERENCE } };
      }
      if (endpoint === 'agent' && method === 'externalAgents') {
        return {
          target: TARGET,
          configured: true,
          runtimes: RUNTIMES,
          state: { kind: 'enabled' },
        };
      }
      if (endpoint === 'agent' && method === 'externalAcpCandidates') {
        return { candidates: CANDIDATES };
      }
      if (endpoint === 'management' && method === 'readSettings') {
        return onReadSettings(input);
      }
      throw new Error(`Unexpected host.query: ${endpoint}.${method}`);
    },
    async control(method, input) {
      if (onControl) return onControl(method, input);
      throw new Error(`Unexpected host.control: ${method}`);
    },
  };
  return createExternalAgentSettings(host, makeOperations(), () => true);
}

test('add-to-edit read failure preserves add draft and candidates and shows error on editor', async () => {
  const owner = createHarness(async () => {
    throw new Error('settings read failed');
  });

  owner.activate();
  await flushMicrotasks();
  owner.openAddAcp(owner.action());
  await flushMicrotasks();

  owner.updateEditor({ name: 'My Draft', executable: '/tmp/custom' });
  assert.equal(owner.discovery().candidates.length, 3);

  owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
  await flushMicrotasks();

  assert.equal(owner.editor()?.mode, 'add');
  assert.equal(owner.editor()?.name, 'My Draft');
  assert.equal(owner.editor()?.executable, '/tmp/custom');
  assert.equal(owner.editor()?.error, 'settings read failed');
  assert.equal(owner.discovery().candidates.length, 3);
  assert.equal(owner.failure(), null);

  owner.closeEditor();
  owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
  await flushMicrotasks();
  assert.equal(owner.editor(), null);
  assert.equal(owner.failure(), 'settings read failed');
});

test('late Edit A completion does not overwrite subsequent Use B, draft edits, or Save', async () => {
  {
    const editA = deferred();
    const owner = createHarness(() => editA.promise);
    owner.activate();
    await flushMicrotasks();
    owner.openAddAcp(owner.action());
    await flushMicrotasks();

    owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
    owner.useAcpCandidate({ ...owner.action(), candidate: CANDIDATES[1] });
    assert.equal(owner.editor()?.mode, 'add');
    assert.equal(owner.editor()?.name, 'Agent B');
    assert.equal(owner.editor()?.executable, '/usr/local/bin/agent-b');

    editA.resolve(snapshotFields({ name: 'Agent A', executable: '/usr/local/bin/agent-a' }));
    await flushMicrotasks();

    assert.equal(owner.editor()?.mode, 'add');
    assert.equal(owner.editor()?.name, 'Agent B');
    assert.equal(owner.editor()?.executable, '/usr/local/bin/agent-b');
    assert.equal(owner.discovery().candidates.length, 3);
  }

  {
    const editA = deferred();
    const owner = createHarness(() => editA.promise);
    owner.activate();
    await flushMicrotasks();
    owner.openAddAcp(owner.action());
    await flushMicrotasks();

    owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
    owner.updateEditor({ name: 'Typed Name' });

    editA.resolve(snapshotFields({ name: 'Agent A', executable: '/usr/local/bin/agent-a' }));
    await flushMicrotasks();

    assert.equal(owner.editor()?.mode, 'add');
    assert.equal(owner.editor()?.name, 'Typed Name');
    assert.equal(owner.discovery().candidates.length, 3);
  }

  {
    const editA = deferred();
    const owner = createHarness(() => editA.promise);
    owner.activate();
    await flushMicrotasks();
    owner.openAddAcp(owner.action());
    await flushMicrotasks();

    owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
    owner.saveAcp(owner.action());
    assert.equal(owner.editor()?.mode, 'add');
    assert.ok(owner.editor()?.error);

    editA.resolve(snapshotFields({ name: 'Agent A', executable: '/usr/local/bin/agent-a' }));
    await flushMicrotasks();

    assert.equal(owner.editor()?.mode, 'add');
    assert.ok(owner.editor()?.error);
    assert.equal(owner.discovery().candidates.length, 3);
  }
});

test('late Edit A completion is ignored after switching to Edit C or closing editor', async () => {
  {
    const editA = deferred();
    const editC = deferred();
    const owner = createHarness((input) => {
      const agentId = input.path.at(-1);
      if (agentId === 'agent-a') return editA.promise;
      if (agentId === 'agent-c') return editC.promise;
      throw new Error(`Unexpected agent id: ${agentId}`);
    });
    owner.activate();
    await flushMicrotasks();
    owner.openAddAcp(owner.action());
    await flushMicrotasks();

    const addAction = owner.action();
    owner.openEditAcp({ ...addAction, runtime: 'agent-a' });
    assert.equal(owner.discovery().candidates.length, 3);

    owner.openEditAcp({ ...addAction, runtime: 'agent-c' });
    editC.resolve(snapshotFields({ name: 'Agent C', executable: '/usr/local/bin/agent-c' }));
    await flushMicrotasks();

    assert.equal(owner.editor()?.mode, 'edit');
    assert.equal(owner.editor()?.id, 'agent-c');
    assert.equal(owner.editor()?.name, 'Agent C');
    assert.equal(owner.discovery().candidates.length, 0);

    editA.resolve(snapshotFields({ name: 'Agent A', executable: '/usr/local/bin/agent-a' }));
    await flushMicrotasks();

    assert.equal(owner.editor()?.mode, 'edit');
    assert.equal(owner.editor()?.id, 'agent-c');
    assert.equal(owner.editor()?.name, 'Agent C');
  }

  {
    const editA = deferred();
    const owner = createHarness(() => editA.promise);
    owner.activate();
    await flushMicrotasks();
    owner.openAddAcp(owner.action());
    await flushMicrotasks();

    owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
    owner.closeEditor();
    assert.equal(owner.editor(), null);
    assert.equal(owner.discovery().candidates.length, 0);

    editA.resolve(snapshotFields({ name: 'Agent A', executable: '/usr/local/bin/agent-a' }));
    await flushMicrotasks();

    assert.equal(owner.editor(), null);
    assert.equal(owner.failure(), null);
  }
});

test('testAcpConnection enforces consent, routes validation errors inline, calls control mutation, and resets on edits and close', async () => {
  const calls = [];
  let pendingControl = null;
  const owner = createHarness(
    async () =>
      snapshotFields({ name: 'Agent A', executable: '/usr/local/bin/agent-a', enabled: false }),
    {
      onControl(method, input) {
        calls.push({ method, input });
        pendingControl = deferred();
        return pendingControl.promise;
      },
    },
  );

  owner.activate();
  await flushMicrotasks();
  owner.openAddAcp(owner.action());
  await flushMicrotasks();

  owner.updateEditor({ name: 'Demo', executable: '/usr/local/bin/demo', argsText: '--acp' });
  // Unacknowledged Add mode must block Test connection silently (button is disabled in UI).
  owner.testAcpConnection(owner.action());
  assert.equal(calls.length, 0);
  assert.equal(owner.editor()?.error, null);
  assert.equal(owner.connectionTest().kind, 'idle');

  // Acknowledged but invalid args must also route to connectionTest, not editor.error.
  owner.updateEditor({ acknowledged: true, argsText: '"unterminated' });
  owner.testAcpConnection(owner.action());
  assert.equal(calls.length, 0);
  assert.equal(owner.editor()?.error, null);
  assert.equal(owner.connectionTest().kind, 'failed');

  // Valid acknowledged input invokes host.control('testExternalAcpAgent', ...).
  owner.updateEditor({ argsText: '--acp', envText: 'FOO=bar' });
  owner.testAcpConnection(owner.action());
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'testExternalAcpAgent');
  assert.deepEqual(calls[0].input, {
    executable: '/usr/local/bin/demo',
    args: ['--acp'],
    env: { FOO: 'bar' },
  });
  assert.equal(owner.connectionTest().kind, 'testing');

  // Editing executable resets connectionTest and invalidates the in-flight response.
  const stale = pendingControl;
  owner.updateEditor({ executable: '/usr/local/bin/demo-2' });
  assert.equal(owner.connectionTest().kind, 'idle');
  stale.resolve({
    operationId: 'op-1',
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: { kind: 'success', value: { kind: 'connected', protocolVersion: 'ACP v2' } },
        },
      },
    },
  });
  await flushMicrotasks();
  assert.equal(owner.connectionTest().kind, 'idle');

  // Re-test succeeds and updates connectionTest to connected.
  owner.testAcpConnection(owner.action());
  pendingControl.resolve({
    operationId: 'op-2',
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: {
            kind: 'success',
            value: { kind: 'connected', protocolVersion: 'ACP v2', agent: 'Demo 1.0' },
          },
        },
      },
    },
  });
  await flushMicrotasks();
  assert.deepEqual(owner.connectionTest(), {
    kind: 'connected',
    protocolVersion: 'ACP v2',
    agent: 'Demo 1.0',
  });

  // Switch to Edit mode on disabled Agent A: no-op saveAcp and confirmRemoveAcp reset connectionTest.
  owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
  await flushMicrotasks();
  assert.equal(owner.connectionTest().kind, 'idle');
  owner.updateEditor({ acknowledged: true });
  owner.testAcpConnection(owner.action());
  pendingControl.resolve({
    operationId: 'op-3',
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: { kind: 'success', value: { kind: 'connected', protocolVersion: 'ACP v1' } },
        },
      },
    },
  });
  await flushMicrotasks();
  assert.equal(owner.connectionTest().kind, 'connected');
  await owner.saveAcp(owner.action());
  assert.equal(owner.editor(), null);
  assert.equal(owner.connectionTest().kind, 'idle');

  owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
  await flushMicrotasks();
  owner.updateEditor({ acknowledged: true });
  owner.testAcpConnection(owner.action());
  pendingControl.resolve({
    operationId: 'op-4',
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: { kind: 'success', value: { kind: 'connected', protocolVersion: 'ACP v1' } },
        },
      },
    },
  });
  await flushMicrotasks();
  assert.equal(owner.connectionTest().kind, 'connected');
  owner.requestRemoveAcp({ ...owner.action(), runtime: 'agent-a' });
  await owner.confirmRemoveAcp(owner.action());
  assert.equal(owner.editor(), null);
  assert.equal(owner.connectionTest().kind, 'idle');
});

test('conflict refresh after another window disables an enabled ACP agent leaves acknowledged false', async () => {
  let revision = 1;
  let remoteEnabled = true;
  const controlCalls = [];
  const host = {
    async query(endpoint, method) {
      if (endpoint === 'management' && method === 'read') {
        return { source: { reference: { ...REFERENCE, revision } } };
      }
      if (endpoint === 'agent' && method === 'externalAgents') {
        return {
          target: TARGET,
          configured: true,
          runtimes: [
            {
              id: 'agent-a',
              name: 'Agent A',
              kind: 'acp',
              enabled: remoteEnabled,
              usageLimits: false,
            },
          ],
          state: { kind: 'enabled' },
        };
      }
      if (endpoint === 'management' && method === 'readSettings') {
        return snapshotFields({
          name: 'Agent A',
          executable: '/usr/local/bin/agent-a',
          enabled: remoteEnabled,
        });
      }
      throw new Error(`Unexpected host.query: ${endpoint}.${method}`);
    },
    async control(method, input) {
      controlCalls.push({ method, input });
      return {
        operationId: 'op-enabled',
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: { kind: 'success', value: { kind: 'connected', protocolVersion: 'ACP v2' } },
            },
          },
        },
      };
    },
  };
  const owner = createExternalAgentSettings(host, makeOperations(), () => true);

  owner.activate();
  await flushMicrotasks();
  owner.openEditAcp({ ...owner.action(), runtime: 'agent-a' });
  await flushMicrotasks();

  // Already-enabled agent initializes acknowledged=false yet allows Test connection via wasEnabled=true.
  assert.equal(owner.editor()?.wasEnabled, true);
  assert.equal(owner.editor()?.acknowledged, false);
  owner.testAcpConnection(owner.action());
  await flushMicrotasks();
  assert.equal(controlCalls.length, 1);
  assert.equal(owner.connectionTest().kind, 'connected');

  // Another window disables Agent A and bumps revision; saving triggers keepEditorOnConflict.
  revision = 2;
  remoteEnabled = false;
  owner.updateEditor({ name: 'Agent A Renamed' });
  await owner.saveAcp(owner.action());
  await flushMicrotasks();

  assert.equal(owner.editor()?.mode, 'edit');
  assert.equal(owner.editor()?.wasEnabled, false);
  assert.equal(owner.editor()?.acknowledged, false);
  owner.testAcpConnection(owner.action());
  assert.equal(controlCalls.length, 1);
  assert.equal(owner.connectionTest().kind, 'idle');
});
