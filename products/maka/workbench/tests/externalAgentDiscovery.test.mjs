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
import { setImmediate as settle } from 'node:timers/promises';
import { drainCleanups } from './settingsTestHost.mjs';

const { createExternalAgentSettings, filterAcpCandidates } = await import(
  '../app/externalAgentSettingsState.ts'
);

function deferred() {
  let resolve;
  const promise = new Promise((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

async function waitFor(predicate) {
  for (let attempt = 0; attempt < 50; attempt += 1) {
    if (predicate()) return;
    await settle();
  }
  assert.ok(predicate(), 'condition did not settle');
}

function createHarness(t, overrides = {}) {
  let active = false;
  let candidateCalls = 0;
  let failCandidates = overrides.failCandidates ?? false;
  let gate = null;
  const candidates = [
    overrides.candidate ?? {
      name: 'Gemini CLI',
      executable: '/opt/homebrew/bin/gemini',
      args: ['--acp'],
    },
  ];
  const target = () => ({
    source: { stateDomain: 'profile', deployment: 'root', namespace: ['agent'] },
    path: ['externalAgents'],
  });
  const runtimes = [
    { id: 'codex', name: 'Codex', kind: 'native', enabled: false, usageLimits: false },
    { id: 'claude', name: 'Claude Code', kind: 'native', enabled: false, usageLimits: false },
    { id: 'antigravity', name: 'Antigravity', kind: 'native', enabled: false, usageLimits: false },
  ];
  const host = {
    async query(endpoint, method, input) {
      if (endpoint === 'management' && method === 'read') {
        return {
          source: { reference: { stateDomain: 'profile', deployment: 'root', revision: 1 } },
        };
      }
      if (endpoint === 'agent' && method === 'externalAgents') {
        return {
          target: target(),
          configured: false,
          runtimes,
          state: input?.inspect ? { kind: 'enabled' } : { kind: 'disabled' },
        };
      }
      if (endpoint === 'agent' && method === 'externalAcpCandidates') {
        candidateCalls += 1;
        if (gate) await gate.promise;
        if (failCandidates) throw new Error('discovery unavailable');
        return { candidates };
      }
      assert.fail(`Unexpected query ${endpoint}.${method}`);
    },
  };
  const operations = {
    busy: () => false,
    pendingKnown: () => true,
    pending: () => [],
    report: () => {},
    run: async (action) => {
      await action();
    },
    mutate: async () => {
      assert.fail('Unexpected mutation');
    },
  };
  const owner = createExternalAgentSettings(host, operations, () => active);
  t.after(() => {
    active = false;
    owner.deactivate();
    drainCleanups();
  });
  return {
    owner,
    activate() {
      active = true;
      owner.activate();
    },
    holdCandidates() {
      gate = deferred();
      return gate;
    },
    failCandidates(next) {
      failCandidates = next;
    },
    get candidateCalls() {
      return candidateCalls;
    },
  };
}

test('opening the add editor discovers candidates and selection fills the command', async (t) => {
  const h = createHarness(t);
  h.activate();
  await waitFor(() => h.owner.basis() !== null);

  h.owner.openAddAcp(h.owner.action());
  assert.equal(h.owner.editor()?.mode, 'add');
  assert.equal(h.owner.discovery().loading, true);
  await waitFor(() => !h.owner.discovery().loading);
  assert.deepEqual(h.owner.discovery().candidates, [
    { name: 'Gemini CLI', executable: '/opt/homebrew/bin/gemini', args: ['--acp'] },
  ]);

  h.owner.useAcpCandidate({
    ...h.owner.action(),
    candidate: h.owner.discovery().candidates[0],
  });
  assert.equal(h.owner.editor()?.name, 'Gemini CLI');
  assert.equal(h.owner.editor()?.executable, '/opt/homebrew/bin/gemini');
  assert.equal(h.owner.editor()?.argsText, '--acp');
});

test('closing the add editor discards an in-flight candidate scan', async (t) => {
  const h = createHarness(t);
  h.activate();
  await waitFor(() => h.owner.basis() !== null);
  const gate = h.holdCandidates();

  h.owner.openAddAcp(h.owner.action());
  await waitFor(() => h.candidateCalls === 1);
  h.owner.closeEditor();
  gate.resolve();
  await settle();
  await settle();

  assert.equal(h.owner.discovery().loading, false);
  assert.deepEqual(h.owner.discovery().candidates, []);
});

test('failed discovery keeps manual entry usable and refresh recovers', async (t) => {
  const h = createHarness(t, { failCandidates: true });
  h.activate();
  await waitFor(() => h.owner.basis() !== null);

  h.owner.openAddAcp(h.owner.action());
  await waitFor(() => h.owner.discovery().error !== null);
  assert.match(h.owner.discovery().error, /discovery unavailable/);
  h.owner.updateEditor({ name: 'Manual', executable: '/usr/bin/custom', argsText: '' });
  assert.equal(h.owner.editor()?.name, 'Manual');

  h.failCandidates(false);
  h.owner.refreshAcpDiscovery(h.owner.action());
  await waitFor(() => h.owner.discovery().candidates.length === 1);
  assert.equal(h.owner.discovery().error, null);
});

test('discovery query filters candidates by name, executable, and args and resets on close', async (t) => {
  const candidates = [
    { name: 'Gemini CLI', executable: '/opt/homebrew/bin/gemini', args: ['--acp'] },
    { name: 'DeepSeek Harness', executable: '/usr/local/bin/dsh', args: ['--profile', 'acp'] },
    { name: 'Antigravity', executable: '/Users/demo/.local/bin/agy', args: ['acp'] },
  ];
  assert.equal(filterAcpCandidates(candidates, '').length, 3);
  assert.deepEqual(
    filterAcpCandidates(candidates, 'deepseek').map((c) => c.name),
    ['DeepSeek Harness'],
  );
  assert.deepEqual(
    filterAcpCandidates(candidates, '/.local/bin/agy').map((c) => c.name),
    ['Antigravity'],
  );
  assert.deepEqual(
    filterAcpCandidates(candidates, '--profile').map((c) => c.name),
    ['DeepSeek Harness'],
  );
  assert.deepEqual(filterAcpCandidates(candidates, 'nonexistent'), []);

  const h = createHarness(t);
  h.activate();
  await waitFor(() => h.owner.basis() !== null);

  h.owner.openAddAcp(h.owner.action());
  await waitFor(() => !h.owner.discovery().loading);
  h.owner.setAcpDiscoveryQuery({ ...h.owner.action(), value: 'gem' });
  assert.equal(h.owner.discovery().query, 'gem');

  h.owner.closeEditor();
  assert.equal(h.owner.discovery().query, '');
});
