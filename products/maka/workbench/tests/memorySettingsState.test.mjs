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

const { createMemorySettings } = await import('../app/memorySettingsState.ts');

const project = { reference: { id: 'p' }, name: 'Project', path: '/project', available: true };
const scope = { kind: 'registered_project', projectId: 'p', path: project.path };
const model = { connectionId: 'local', modelId: 'configured' };
const original = { id: 'a', revision: 1, assertion: 1, body: 'Old text' };
const compare = { kind: 'retryable', reason: 'semantic comparison requires resolution.model' };

async function settings(t, enabled = true) {
  const data = { projects: [project], records: [original], model, changes: [], replies: [] };
  const host = {
    async query(service, method) {
      switch (service + '.' + method) {
        case 'settings.assistantPreferences':
          return { revision: 1, memory: { enabled, agentReadEnabled: enabled } };
        case 'settings.models':
          return {
            kind: 'ready',
            defaultModel: data.model
              ? { kind: 'ready', choice: { selection: data.model } }
              : { kind: 'missing' },
          };
        case 'agent.projects':
          if (data.projects instanceof Error) throw data.projects;
          return { kind: 'projects', projects: data.projects };
        case 'agent.memorySection':
          return { records: data.records };
        case 'agent.memoryEvidence':
          return { evidence: [] };
        default:
          assert.fail('Unexpected query ' + method);
      }
    },
  };
  const operations = {
    notice: { set() {} },
    report: assert.fail,
    run: async (action) => action(),
    async mutate(service, method, input) {
      assert.equal(service + '.' + method, 'agent.changeMemory');
      data.changes.push(input);
      assert.ok(data.replies.length);
      return data.replies.shift();
    },
  };
  const owner = createMemorySettings(host, operations, () => true);
  t.after(() => {
    owner.deactivate();
    drainCleanups();
  });
  await owner.refresh();
  const group = owner.always;
  group.toggle();
  await settle();
  assert.deepEqual(group.page().records, [original]);
  group.chooseProject('p');
  await settle();
  return { data, owner, group };
}

test('delete confirms the displayed revision even after a foreground refresh with memory off', async (t) => {
  const { data, owner, group } = await settings(t, false);
  group.choose(original);
  group.requestDelete();
  data.records = [{ ...original, revision: 2, body: 'New text' }];
  await owner.refresh();
  assert.equal(group.selected().revision, 2);
  data.replies.push({ kind: 'conflict', actual: 2 });
  await assert.rejects(group.remove(), /changed elsewhere/);
  assert.deepEqual(data.changes, [
    { scope, edit: { kind: 'delete', id: original.id, expectedRevision: 1 } },
  ]);
  assert.equal(owner.deleting(), null);
  assert.equal(group.page().records[0].revision, 2);
});

test('saving a draft follows the refreshed worktree of the same registered project', async (t) => {
  const { data, owner, group } = await settings(t);
  group.add();
  owner.changeBody('Project only');
  const path = '/other-worktree';
  data.projects = [{ ...project, path }];
  await owner.refresh();
  data.replies.push(compare, { kind: 'saved' });
  await group.save();
  const input = {
    scope: { ...scope, path },
    edit: { kind: 'create_always', body: 'Project only' },
  };
  assert.deepEqual(data.changes, [input, { ...input, resolution: { model } }]);
  assert.equal(group.editing(), null);
});

test('a project without conversations uses the default model and keeps a skipped draft', async (t) => {
  const { data, owner, group } = await settings(t);
  group.add();
  owner.changeBody('Second pin');
  data.replies.push(compare, { kind: 'skipped_conflict' });
  await assert.rejects(group.save(), /conflicts with an existing memory/);
  const edit = { kind: 'create_always', body: 'Second pin' };
  assert.deepEqual(data.changes, [
    { scope, edit },
    { scope, edit, resolution: { model } },
  ]);
  await assert.rejects(
    owner.recovered({ kind: 'skipped_conflict' }),
    /conflicts with an existing memory/,
  );
  assert.equal(group.editing().body, edit.body);
  assert.equal(group.projectId(), 'p');
});

for (const enabled of [true, false]) {
  test(
    enabled
      ? 'no default model keeps the draft without a fallback'
      : 'memory off blocks semantic comparison but allows local management',
    async (t) => {
      const { data, owner, group } = await settings(t, enabled);
      if (enabled) data.model = null;
      group.add();
      owner.changeBody('Second pin');
      data.replies.push(compare);
      await assert.rejects(group.save(), enabled ? /Choose a default model/ : /Enable memory/);
      assert.equal(data.changes.length, 1);
      assert.equal(group.editing().body, 'Second pin');
      if (!enabled) {
        owner.cancel();
        group.choose(original);
        group.requestDelete();
        data.records = [];
        data.replies.push({ kind: 'deleted' });
        await group.remove();
        assert.deepEqual(group.page().records, []);
        assert.equal(owner.enabled(), false);
      }
    },
  );
}

test('archived projects reset idle sections and never redirect a draft to global memory', async (t) => {
  const { data, owner, group } = await settings(t);
  owner.automatic.toggle();
  owner.automatic.chooseProject('p');
  await settle();
  owner.automatic.choose(original);
  group.add();
  owner.changeBody('Project only');
  data.projects = new Error('offline');
  await owner.refresh();
  assert.equal(owner.automatic.projectId(), 'p');
  data.projects = [{ ...project, archived: true }];
  await owner.refresh();
  assert.equal(owner.automatic.projectId(), '');
  assert.equal(owner.automatic.selected(), null);
  assert.equal(group.projectId(), 'p');
  assert.equal(group.editing().body, 'Project only');
  await assert.rejects(group.save(), /Projects are unavailable/);
  assert.deepEqual(data.changes, []);
  owner.cancel();
  await settle();
  assert.equal(group.projectId(), '');
  assert.equal(group.problem(), '');
  assert.ok(group.page());
});
